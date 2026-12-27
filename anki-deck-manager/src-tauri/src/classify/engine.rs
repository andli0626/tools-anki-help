//! 分类调整：只读快照扫描、规则匹配与预览内核。

use super::ledger;
use super::rules::{validate_rule_set, KEEP_TARGET};
use super::*;
use crate::collection;
use regex::Regex;
use rusqlite::params_from_iter;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Debug)]
pub(crate) struct PlanEntry {
    pub row: PlanRow,
    pub card_ids: Vec<i64>,
}

#[derive(Clone)]
pub(crate) struct Job {
    pub summary: PreviewSummary,
    pub entries: Vec<PlanEntry>,
    /// 执行成功后写入分类台账的记录（迁移 + 规则明确保留）
    pub ledger_marks: Vec<LedgerMark>,
}

static JOBS: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();

pub(crate) fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn strip_tags_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        if ch == '<' {
            in_tag = true;
            out.push(' ');
        } else if ch == '>' {
            in_tag = false;
            out.push(' ');
        } else if !in_tag {
            out.push(ch);
        }
    }
    let mut t = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t
}

fn category_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"分类\s*[:：]\s*([^<\n\r}]+)").unwrap())
}

/// 笔记尾部的元信息行（「分类：…」「生成：…」「来源：…」等）。
/// 兼容 HTML 被剥成单行后以空格分隔的情况：标记前允许是开头或空白。
fn meta_marker_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?:^|\s)(?:分类|生成时间|生成日期|生成|来源|出处|日期)\s*[:：]").unwrap()
    })
}

fn extract_category(raw: &str) -> String {
    if let Some(c) = category_re().captures(raw) {
        let v = strip_tags_entities(&c[1]);
        return v.trim().trim_matches(|ch: char| ch == '：' || ch == ':').trim().to_string();
    }
    String::new()
}

/// 整个字段内容是否只是一条元信息（例如首字段就是「分类：AI视频」的问答类型）。
fn is_meta_only(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    meta_marker_re().find(t).map(|m| m.start() == 0).unwrap_or(false)
}

/// 去掉答案尾部的元信息尾巴（「… 分类：xxx 生成：xxx 来源：xxx」），避免污染全文匹配。
fn strip_answer_meta(answer: &str) -> String {
    match meta_marker_re().find(answer) {
        Some(m) => answer[..m.start()].trim_end().to_string(),
        None => answer.trim_end().to_string(),
    }
}

fn norm_name(name: &str) -> String {
    name.trim().to_lowercase()
}

fn name_is_category(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("分类") || l == "category"
}

fn name_is_question(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("正面")
        || l.contains("问题")
        || l.contains("题干")
        || l == "问"
        || l == "front"
        || l == "q"
        || l.starts_with("question")
}

fn name_is_answer(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("背面")
        || l.contains("答案")
        || l.contains("解析")
        || l == "答"
        || l == "answer"
        || l == "back"
        || l == "a"
}

fn name_is_meta(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("分类")
        || l.contains("来源")
        || l.contains("出处")
        || l.contains("生成")
        || l.contains("日期")
        || l == "category"
        || l == "source"
        || l == "url"
        || l == "link"
}

/// 字段感知解析结果：题干、答案（已剔除尾部元信息）、分类。
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedFields {
    pub category: String,
    pub question: String,
    pub answer: String,
}

/// 按笔记类型的字段名解析：优先「正面/问题/题干」为题干、「背面/答案/解析」为答案、「分类」为分类；
/// 没有字段名时，跳过整字段都是元信息（如首字段是「分类：xxx」）的字段，取前两个非元信息字段作为题干与答案。
pub(crate) fn parse_note_fields(flds: &str, field_names: &[String]) -> ParsedFields {
    let raw_parts: Vec<&str> = flds.split('\u{1f}').collect();
    let raw_join = raw_parts.join("\n");
    let cleaned: Vec<String> = raw_parts.iter().map(|p| strip_tags_entities(p)).collect();
    let n = raw_parts.len();
    let has_names = field_names.len() == n && n > 0;

    let mut category = String::new();
    if has_names {
        if let Some(i) =
            (0..n).find(|&i| name_is_category(&field_names[i]) && !cleaned[i].trim().is_empty())
        {
            category = cleaned[i].trim().to_string();
        }
    }

    let mut q_idx: Option<usize> = None;
    let mut a_idx: Option<usize> = None;

    if has_names {
        q_idx = (0..n).find(|&i| {
            !cleaned[i].trim().is_empty()
                && name_is_question(&field_names[i])
                && !name_is_category(&field_names[i])
        });
        if q_idx.is_none() {
            q_idx = (0..n).find(|&i| {
                let t = cleaned[i].trim();
                !t.is_empty()
                    && !name_is_category(&field_names[i])
                    && !name_is_meta(&field_names[i])
                    && !name_is_answer(&field_names[i])
                    && !is_meta_only(t)
            });
        }
        a_idx = (0..n).find(|&i| {
            Some(i) != q_idx
                && !cleaned[i].trim().is_empty()
                && name_is_answer(&field_names[i])
                && !name_is_meta(&field_names[i])
        });
        if a_idx.is_none() {
            a_idx = (0..n).find(|&i| {
                let t = cleaned[i].trim();
                Some(i) != q_idx
                    && !t.is_empty()
                    && !name_is_category(&field_names[i])
                    && !name_is_meta(&field_names[i])
                    && !name_is_answer(&field_names[i])
                    && !is_meta_only(t)
            });
        }
    } else {
        let content: Vec<usize> = (0..n)
            .filter(|&i| !cleaned[i].trim().is_empty() && !is_meta_only(&cleaned[i]))
            .collect();
        q_idx = content.first().copied();
        a_idx = content.get(1).copied();
    }
    // 兜底：所有字段都是元信息（或全为空）时退化为第一个非空字段
    if q_idx.is_none() {
        q_idx = (0..n).find(|&i| !cleaned[i].trim().is_empty());
    }

    let question = q_idx.map(|i| cleaned[i].trim().to_string()).unwrap_or_default();
    let answer = match a_idx {
        Some(i) => strip_answer_meta(cleaned[i].trim()),
        None => question.clone(),
    };
    if category.is_empty() {
        category = extract_category(&raw_join);
    }
    ParsedFields {
        category,
        question,
        answer,
    }
}

/// 兼容旧测试入口：返回（题干, 答案），按无字段名规则解析。
#[cfg(test)]
fn pick_q_a(flds: &str) -> (String, String) {
    let p = parse_note_fields(flds, &[]);
    (p.question, p.answer)
}

/// 按笔记类型 ID 读取字段名（来自 col.models JSON 的 flds[].name，顺序即 ord）。
fn load_field_names(conn: &rusqlite::Connection) -> HashMap<i64, Vec<String>> {
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    // 1) 现代 Anki schema（2.1.45+，schema 15+）：字段名在 fields / notetypes 表里，
    //    此时 col.models 列是空的（真实 24.8 万条笔记的集合就是这种结构）。
    if let Ok(mut stmt) = conn.prepare("SELECT ntid, ord, name FROM fields ORDER BY ntid, ord") {
        let mut tmp: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        }) {
            for (ntid, ord, name) in rows.flatten() {
                tmp.entry(ntid).or_default().push((ord, name));
            }
        }
        for (ntid, mut v) in tmp {
            v.sort_by_key(|x| x.0);
            let names: Vec<String> = v.into_iter().map(|x| x.1).collect();
            if !names.is_empty() {
                map.insert(ntid, names);
            }
        }
    }
    if !map.is_empty() {
        return map;
    }
    // 2) 旧 schema（或仅含 col.models 的测试夹具）：从 col.models JSON 的 flds[].name 取
    if let Ok(raw) = conn.query_row::<String, _, _>("SELECT models FROM col", [], |r| r.get(0)) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    if let Ok(id) = k.parse::<i64>() {
                        if let Some(arr) = val.get("flds").and_then(|f| f.as_array()) {
                            let names: Vec<String> = arr
                                .iter()
                                .map(|f| {
                                    f.get("name")
                                        .and_then(|x| x.as_str())
                                        .unwrap_or("")
                                        .to_string()
                                })
                                .collect();
                            if !names.is_empty() {
                                map.insert(id, names);
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n).collect();
    t.push('…');
    t
}

fn load_note_types(conn: &rusqlite::Connection) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, name FROM notetypes") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))) {
            for row in rows.flatten() {
                map.insert(row.0, row.1);
            }
        }
    }
    if map.is_empty() {
        if let Ok(raw) = conn.query_row::<String, _, _>("SELECT models FROM col", [], |r| r.get(0)) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(obj) = v.as_object() {
                    for (k, val) in obj {
                        if let Ok(id) = k.parse::<i64>() {
                            if let Some(name) = val.get("name").and_then(|n| n.as_str()) {
                                map.insert(id, name.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

struct CompiledRule {
    rule: Rule,
    deck_re: Option<Regex>,
    cat_re: Option<Regex>,
    q_re: Option<Regex>,
    text_re: Option<Regex>,
    excl_re: Option<Regex>,
    nt_re: Option<Regex>,
    tags_any: Vec<String>,
    tags_all: Vec<String>,
}

fn opt_re(pat: &str) -> Result<Option<Regex>, String> {
    if pat.trim().is_empty() {
        Ok(None)
    } else {
        Regex::new(pat).map(Some).map_err(|e| e.to_string())
    }
}

fn compile_rules(rs: &RuleSet) -> Result<Vec<CompiledRule>, String> {
    let mut out = Vec::new();
    for r in &rs.rules {
        if !r.enabled {
            continue;
        }
        let m = &r.match_rule;
        out.push(CompiledRule {
            rule: r.clone(),
            deck_re: opt_re(&m.deck_regex)?,
            cat_re: opt_re(&m.category_regex)?,
            q_re: opt_re(&m.question_regex)?,
            text_re: opt_re(&m.text_regex)?,
            excl_re: opt_re(&m.exclude_regex)?,
            nt_re: opt_re(&m.note_type_regex)?,
            tags_any: m.tags_any.iter().map(|t| t.to_lowercase()).collect(),
            tags_all: m.tags_all.iter().map(|t| t.to_lowercase()).collect(),
        });
    }
    Ok(out)
}

struct NoteCtx {
    deck_ui: String,
    category: String,
    question: String,
    answer: String,
    note_type: String,
    tags_lower: HashSet<String>,
}

impl NoteCtx {
    fn qt(&self) -> String {
        format!("{}\n{}", self.question, self.category)
    }
    fn full(&self) -> String {
        format!("{}\n{}\n{}", self.question, self.category, self.answer)
    }
    fn matches(&self, c: &CompiledRule) -> bool {
        if let Some(re) = &c.deck_re {
            if !re.is_match(&self.deck_ui) {
                return false;
            }
        }
        if let Some(re) = &c.cat_re {
            if !re.is_match(&self.category) {
                return false;
            }
        }
        if let Some(re) = &c.q_re {
            if !re.is_match(&self.qt()) {
                return false;
            }
        }
        if let Some(re) = &c.text_re {
            if !re.is_match(&self.full()) {
                return false;
            }
        }
        if let Some(re) = &c.nt_re {
            if !re.is_match(&self.note_type) {
                return false;
            }
        }
        if !c.tags_any.is_empty() && !c.tags_any.iter().any(|t| self.tags_lower.contains(t)) {
            return false;
        }
        if !c.tags_all.is_empty() && !c.tags_all.iter().all(|t| self.tags_lower.contains(t)) {
            return false;
        }
        if let Some(re) = &c.excl_re {
            if re.is_match(&self.full()) {
                return false;
            }
        }
        true
    }
}

fn is_protected(deck: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|p| {
        let p = p.trim().trim_end_matches("::");
        if p.is_empty() {
            return false;
        }
        deck == p || deck.starts_with(&format!("{}::", p))
    })
}

/// 规则命中后的去向判定。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetDecision {
    /// 迁移到目标牌组
    Move,
    /// 规则显式保留原位（__keep__）
    KeepByRule,
    /// 已经在目标牌组
    KeepSameDeck,
    /// 当前牌组位于目标牌组的子树内（例如在目标的下级专题牌组里）→ 不降级、不上提
    KeepSubtree,
    /// 目标牌组不存在
    MissingTarget,
}

/// 统一的目标判定入口（便于单测）：
/// 目标不存在 → MissingTarget；命中 __keep__ → KeepByRule；已在目标 → KeepSameDeck；
/// 当前牌组在目标子树内 → KeepSubtree（不把下级专题笔记上提到父牌组）；其余 → Move。
pub(crate) fn decide_target(deck_ui: &str, target: &str, existing: &HashSet<String>) -> TargetDecision {
    let target = target.trim();
    if target == KEEP_TARGET {
        return TargetDecision::KeepByRule;
    }
    if target.is_empty() || !existing.contains(target) {
        return TargetDecision::MissingTarget;
    }
    if target == deck_ui {
        return TargetDecision::KeepSameDeck;
    }
    if deck_ui.starts_with(&format!("{}::", target)) {
        return TargetDecision::KeepSubtree;
    }
    TargetDecision::Move
}

struct NoteAgg {
    mid: i64,
    tags: String,
    flds: String,
    cards: Vec<(i64, i64)>, // (cid, did)，首张卡决定当前牌组
}

/// 流式扫描累加器：一次只保留当前笔记，跳过（保护牌组 / 台账命中）的笔记不再解析匹配。
struct PreviewAcc<'a> {
    compiled: &'a [CompiledRule],
    rs: &'a RuleSet,
    ui_by_did: &'a HashMap<i64, String>,
    existing: &'a HashSet<String>,
    nt_map: &'a HashMap<i64, String>,
    nt_fields: &'a HashMap<i64, Vec<String>>,
    ledger_map: &'a HashMap<i64, String>,
    reclassify: bool,
    scanned_notes: usize,
    kept_notes: usize,
    kept_by_rule_notes: usize,
    kept_same_deck_notes: usize,
    kept_subtree_notes: usize,
    ledger_skipped_notes: usize,
    protected_notes: usize,
    unmatched_notes: usize,
    invalid_target_notes: usize,
    missing_targets: HashSet<String>,
    target_map: BTreeMap<String, (usize, usize)>,
    rule_hits: Vec<usize>,
    entries: Vec<PlanEntry>,
    ledger_marks: Vec<LedgerMark>,
}

impl<'a> PreviewAcc<'a> {
    fn handle(&mut self, nid: i64, agg: NoteAgg) {
        self.scanned_notes += 1;
        let (_, first_did) = agg.cards[0];
        let deck_ui = self
            .ui_by_did
            .get(&first_did)
            .cloned()
            .unwrap_or_else(|| "(未知牌组)".into());
        // 1) 保护牌组：直接跳过，不解析
        if is_protected(&deck_ui, &self.rs.defaults.protected_deck_prefixes) {
            self.protected_notes += 1;
            self.kept_notes += 1;
            return;
        }
        // 2) 分类台账：已明确分类且牌组未变 → 默认跳过（开启重新分类历史时忽略台账）
        if !self.reclassify {
            if let Some(led_deck) = self.ledger_map.get(&nid) {
                if led_deck == &deck_ui {
                    self.ledger_skipped_notes += 1;
                    self.kept_notes += 1;
                    return;
                }
            }
        }
        // 3) 字段感知解析 + 规则匹配
        let field_names: &[String] = self
            .nt_fields
            .get(&agg.mid)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let parsed = parse_note_fields(&agg.flds, field_names);
        let tags_lower: HashSet<String> = agg
            .tags
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        let ctx = NoteCtx {
            deck_ui: deck_ui.clone(),
            category: parsed.category.clone(),
            question: parsed.question.clone(),
            answer: parsed.answer.clone(),
            note_type: self.nt_map.get(&agg.mid).cloned().unwrap_or_default(),
            tags_lower,
        };
        let mut hit: Option<(usize, &CompiledRule)> = None;
        for (i, c) in self.compiled.iter().enumerate() {
            if ctx.matches(c) {
                hit = Some((i, c));
                break;
            }
        }
        let (i, c) = match hit {
            None => {
                self.unmatched_notes += 1;
                self.kept_notes += 1;
                return;
            }
            Some(x) => x,
        };
        self.rule_hits[i] += 1;
        let target = c.rule.target_deck.trim().to_string();
        match decide_target(&deck_ui, &target, self.existing) {
            TargetDecision::KeepByRule => {
                self.kept_by_rule_notes += 1;
                self.kept_notes += 1;
                self.ledger_marks.push(LedgerMark {
                    nid,
                    deck: deck_ui,
                    kind: ledger::KIND_RULE_KEPT,
                });
            }
            TargetDecision::MissingTarget => {
                self.invalid_target_notes += 1;
                self.kept_notes += 1;
                self.missing_targets.insert(target);
            }
            TargetDecision::KeepSameDeck => {
                self.kept_same_deck_notes += 1;
                self.kept_notes += 1;
                self.ledger_marks.push(LedgerMark {
                    nid,
                    deck: deck_ui,
                    kind: ledger::KIND_RULE_KEPT,
                });
            }
            TargetDecision::KeepSubtree => {
                self.kept_subtree_notes += 1;
                self.kept_notes += 1;
                self.ledger_marks.push(LedgerMark {
                    nid,
                    deck: deck_ui,
                    kind: ledger::KIND_RULE_KEPT,
                });
            }
            TargetDecision::Move => {
                let card_ids: Vec<i64> = agg.cards.iter().map(|x| x.0).collect();
                let cards_n = card_ids.len();
                let t = self.target_map.entry(target.clone()).or_insert((0, 0));
                t.0 += 1;
                t.1 += cards_n;
                self.ledger_marks.push(LedgerMark {
                    nid,
                    deck: target.clone(),
                    kind: ledger::KIND_RULE_MOVED,
                });
                self.entries.push(PlanEntry {
                    row: PlanRow {
                        nid,
                        current_deck: deck_ui.clone(),
                        target_deck: target,
                        rule_id: c.rule.id.clone(),
                        rule_name: if c.rule.name.trim().is_empty() {
                            "(未命名规则)".into()
                        } else {
                            c.rule.name.clone()
                        },
                        category: truncate(&parsed.category, 80),
                        question: truncate(&parsed.question, 140),
                        answer_preview: truncate(&parsed.answer, 100),
                        cards: cards_n,
                    },
                    card_ids,
                });
            }
        }
    }
}

pub(crate) fn build_preview(req: PreviewRequest) -> Result<PreviewSummary, String> {
    validate_rule_set(&req.rule_set)?;
    if req.decks.is_empty() {
        return Err("请先选择源牌组".into());
    }
    let compiled = compile_rules(&req.rule_set)?;
    if compiled.is_empty() {
        return Err("当前方案没有启用的规则，请先添加或启用规则".into());
    }
    let rs = req.rule_set.clone();
    let include_children = req.include_children;
    let selected = req.decks.clone();
    let rule_set_name = rs.name.clone();
    let reclassify = req.reclassify_history;

    let snap = collection::snapshot()?;
    let deck_db = collection::deck_map(&snap)?;
    let ui_by_did: HashMap<i64, String> = deck_db
        .iter()
        .map(|(id, n)| (*id, n.replace('\u{1f}', "::")))
        .collect();
    let existing: HashSet<String> = ui_by_did.values().cloned().collect();

    let mut source_dids: HashSet<i64> = HashSet::new();
    for (did, ui) in &ui_by_did {
        for sel in &selected {
            let sel = sel.trim().trim_end_matches("::");
            if sel.is_empty() {
                continue;
            }
            if ui == sel || (include_children && ui.starts_with(&format!("{}::", sel))) {
                source_dids.insert(*did);
            }
        }
    }
    if source_dids.is_empty() {
        return Err("所选源牌组在当前集合中不存在或没有卡片，请重新同步牌组".into());
    }

    let nt_map = load_note_types(&snap.conn);
    let nt_fields = load_field_names(&snap.conn);
    let mut warnings: Vec<String> = Vec::new();
    let ledger_map: HashMap<i64, String> = if reclassify {
        HashMap::new()
    } else {
        match ledger::load_map() {
            Ok(m) => m,
            Err(e) => {
                warnings.push(format!("读取分类台账失败，已按无台账全量扫描：{e}"));
                HashMap::new()
            }
        }
    };

    let mut dids: Vec<i64> = source_dids.iter().copied().collect();
    dids.sort_unstable();
    let placeholders = dids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT n.id, n.mid, n.tags, n.flds, c.id, c.did FROM notes n JOIN cards c ON c.nid = n.id WHERE c.did IN ({}) ORDER BY n.id, c.id",
        placeholders
    );
    let mut stmt = snap.conn.prepare(&sql).map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params_from_iter(dids.iter()))
        .map_err(|e| e.to_string())?;

    let mut acc = PreviewAcc {
        compiled: &compiled,
        rs: &rs,
        ui_by_did: &ui_by_did,
        existing: &existing,
        nt_map: &nt_map,
        nt_fields: &nt_fields,
        ledger_map: &ledger_map,
        reclassify,
        scanned_notes: 0,
        kept_notes: 0,
        kept_by_rule_notes: 0,
        kept_same_deck_notes: 0,
        kept_subtree_notes: 0,
        ledger_skipped_notes: 0,
        protected_notes: 0,
        unmatched_notes: 0,
        invalid_target_notes: 0,
        missing_targets: HashSet::new(),
        target_map: BTreeMap::new(),
        rule_hits: vec![0; compiled.len()],
        entries: Vec::new(),
        ledger_marks: Vec::new(),
    };

    // 流式扫描：按 nid 顺序逐条处理，只保留当前笔记的字段，不再把整库装入 BTreeMap
    let mut scanned_cards = 0usize;
    let mut cur_nid = i64::MIN;
    let mut cur: Option<NoteAgg> = None;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let nid: i64 = row.get(0).map_err(|e| e.to_string())?;
        let cid: i64 = row.get(4).map_err(|e| e.to_string())?;
        let did: i64 = row.get(5).map_err(|e| e.to_string())?;
        scanned_cards += 1;
        if cur_nid != nid {
            if let Some(agg) = cur.take() {
                acc.handle(cur_nid, agg);
            }
            cur_nid = nid;
            let mid: i64 = row.get(1).map_err(|e| e.to_string())?;
            let tags: String = row.get(2).map_err(|e| e.to_string())?;
            let flds: String = row.get(3).map_err(|e| e.to_string())?;
            cur = Some(NoteAgg {
                mid,
                tags,
                flds,
                cards: vec![(cid, did)],
            });
        } else if let Some(agg) = cur.as_mut() {
            agg.cards.push((cid, did));
        }
    }
    if let Some(agg) = cur.take() {
        acc.handle(cur_nid, agg);
    }
    let scanned_notes = acc.scanned_notes;

    let orphan_notes: i64 = snap
        .conn
        .query_row(
            "SELECT count(*) FROM notes WHERE id NOT IN (SELECT nid FROM cards)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let entries = acc.entries;
    let ledger_marks = acc.ledger_marks;
    let target_map = acc.target_map;
    let rule_hits = acc.rule_hits;
    let missing_targets = acc.missing_targets;
    let invalid_target_notes = acc.invalid_target_notes;
    let protected_notes = acc.protected_notes;
    let kept_notes = acc.kept_notes;
    let kept_by_rule_notes = acc.kept_by_rule_notes;
    let kept_same_deck_notes = acc.kept_same_deck_notes;
    let kept_subtree_notes = acc.kept_subtree_notes;
    let ledger_skipped_notes = acc.ledger_skipped_notes;
    let unmatched_notes = acc.unmatched_notes;

    let mut by_target: Vec<TargetStat> = target_map
        .into_iter()
        .map(|(target_deck, (n, c))| TargetStat {
            target_deck,
            notes: n,
            cards: c,
        })
        .collect();
    by_target.sort_by(|a, b| b.notes.cmp(&a.notes).then(a.target_deck.cmp(&b.target_deck)));
    let by_rule: Vec<RuleStat> = compiled
        .iter()
        .enumerate()
        .map(|(i, c)| RuleStat {
            rule_id: c.rule.id.clone(),
            rule_name: if c.rule.name.trim().is_empty() {
                "(未命名规则)".into()
            } else {
                c.rule.name.clone()
            },
            target_deck: c.rule.target_deck.clone(),
            notes: rule_hits[i],
        })
        .collect();

    let to_move_notes = entries.len();
    let to_move_cards: usize = entries.iter().map(|e| e.row.cards).sum();
    let mut missing_vec: Vec<String> = missing_targets.into_iter().collect();
    missing_vec.sort();
    if !missing_vec.is_empty() {
        warnings.push(format!(
            "有 {} 个目标牌组在当前集合中不存在，涉及 {} 条笔记未纳入迁移；请先创建牌组或修正规则（不会自动新建牌组）。",
            missing_vec.len(),
            invalid_target_notes
        ));
    }
    if orphan_notes > 0 {
        warnings.push(format!(
            "库内存在 {} 条无卡孤立笔记（不属于任何牌组），已跳过。",
            orphan_notes
        ));
    }
    if ledger_skipped_notes > 0 {
        warnings.push(format!(
            "分类台账命中：{} 条已明确分类的笔记默认跳过；如需重新评估它们，请开启「重新分类历史笔记」后重新扫描。",
            ledger_skipped_notes
        ));
    }
    if to_move_notes == 0 {
        warnings.push("没有需要迁移的笔记。".into());
    }

    let job_id = format!(
        "job-{}-{:x}",
        now_stamp(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    );
    let summary = PreviewSummary {
        job_id: job_id.clone(),
        created_at: now_iso(),
        rule_set_name,
        source_decks: selected,
        include_children,
        scanned_notes,
        scanned_cards,
        to_move_notes,
        to_move_cards,
        kept_notes,
        kept_by_rule_notes,
        kept_same_deck_notes,
        kept_subtree_notes,
        ledger_skipped_notes,
        reclassify_history: reclassify,
        protected_notes,
        unmatched_notes,
        invalid_target_notes,
        orphan_notes: orphan_notes as usize,
        missing_targets: missing_vec,
        by_target,
        by_rule,
        warnings,
    };
    jobs()
        .lock()
        .map_err(|e| e.to_string())?
        .insert(
            job_id,
            Job {
                summary: summary.clone(),
                entries,
                ledger_marks,
            },
        );
    Ok(summary)
}

pub(crate) fn job_rows(job_id: &str, filter: RowFilter) -> Result<RowPage, String> {
    let guard = jobs().lock().map_err(|e| e.to_string())?;
    let job = guard
        .get(job_id)
        .ok_or_else(|| "预览任务不存在或已过期，请重新预览".to_string())?;
    let page_size = filter.page_size.unwrap_or(50).clamp(10, 500);
    let page = filter.page.unwrap_or(1).max(1);
    let target = filter
        .target_deck
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let rule_id = filter
        .rule_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let kw = filter
        .keyword
        .as_deref()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());
    let rows: Vec<PlanRow> = job
        .entries
        .iter()
        .map(|e| &e.row)
        .filter(|r| target.map(|t| r.target_deck == t).unwrap_or(true))
        .filter(|r| rule_id.map(|rid| r.rule_id == rid).unwrap_or(true))
        .filter(|r| {
            kw.as_ref()
                .map(|k| {
                    r.question.to_lowercase().contains(k)
                        || r.category.to_lowercase().contains(k)
                        || r.current_deck.to_lowercase().contains(k)
                        || r.target_deck.to_lowercase().contains(k)
                        || r.answer_preview.to_lowercase().contains(k)
                })
                .unwrap_or(true)
        })
        .cloned()
        .collect();
    let total = rows.len();
    let start = (page - 1) * page_size;
    let slice = if start >= total {
        Vec::new()
    } else {
        rows.into_iter().skip(start).take(page_size).collect()
    };
    Ok(RowPage {
        total,
        page,
        page_size,
        rows: slice,
    })
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub(crate) fn export_plan_csv(job_id: &str) -> Result<String, String> {
    let guard = jobs().lock().map_err(|e| e.to_string())?;
    let job = guard
        .get(job_id)
        .ok_or_else(|| "预览任务不存在或已过期，请重新预览".to_string())?;
    let dir = super::rules::classify_dir().join("exports");
    fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败：{e}"))?;
    let path = dir.join(format!("分类调整计划_{}.csv", job_id));
    let mut out = String::from("\u{feff}");
    out.push_str("nid,current_deck,target_deck,rule_id,rule_name,category,question,cards\n");
    for e in &job.entries {
        let r = &e.row;
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            r.nid,
            csv_escape(&r.current_deck),
            csv_escape(&r.target_deck),
            csv_escape(&r.rule_id),
            csv_escape(&r.rule_name),
            csv_escape(&r.category),
            csv_escape(&r.question),
            r.cards
        ));
    }
    fs::write(&path, out).map_err(|e| format!("写入 CSV 失败：{e}"))?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_html_and_entities() {
        assert_eq!(strip_tags_entities("<div>分类：AI视频&nbsp;</div><b>Hello</b> &amp; world"), "分类：AI视频 Hello & world");
    }

    #[test]
    fn extracts_category_from_html_and_plain_text() {
        assert_eq!(extract_category("<div>分类：视频制作</div><div>正文</div>"), "视频制作");
        assert_eq!(extract_category("分类: AI生图}"), "AI生图");
        assert_eq!(extract_category("没有分类字段"), "");
    }

    #[test]
    fn picks_question_answer_and_single_field() {
        let (q, a) = pick_q_a("<div>问：什么是 Seedance？</div>\x1f<div>答：视频生成模型</div>\x1f");
        assert_eq!(q, "问：什么是 Seedance？");
        assert_eq!(a, "答：视频生成模型");
        let (q, a) = pick_q_a("<p>MarginNote 单字段</p>");
        assert_eq!(q, "MarginNote 单字段");
        assert_eq!(a, "MarginNote 单字段");
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn field_aware_parsing_uses_field_names() {
        // 正面/背面/分类/来源：分类字段优先，答案不取到来源字段
        let flds = "<div>什么是 Seedance？</div>\x1f<div>视频生成模型</div>\x1fAI视频\x1f<div>来源：notes.md:12</div>";
        let p = parse_note_fields(flds, &names(&["正面", "背面", "分类", "来源"]));
        assert_eq!(p.question, "什么是 Seedance？");
        assert_eq!(p.answer, "视频生成模型");
        assert_eq!(p.category, "AI视频");
    }

    #[test]
    fn load_field_names_prefers_fields_table_over_empty_col_models() {
        // 真实 Anki（schema 15+）col.models 为空，字段名只在 fields 表里（无序插入也要按 ord 排好）
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, models TEXT);
             CREATE TABLE notetypes (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE fields (ntid INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL, PRIMARY KEY (ntid, ord));
             INSERT INTO col (id, models) VALUES (1, '');
             INSERT INTO notetypes (id, name) VALUES (100, '问答·全字段');
             INSERT INTO fields (ntid, ord, name) VALUES (100, 2, '来源'), (100, 0, '分类'), (100, 1, '问题'), (100, 3, '答案');",
        )
        .unwrap();
        let map = load_field_names(&conn);
        assert_eq!(
            map.get(&100).unwrap(),
            &vec!["分类".to_string(), "问题".to_string(), "来源".to_string(), "答案".to_string()]
        );
        let flds = "视频教程\x1fSeedance 怎么用？\x1fa.md\x1f视频生成模型";
        let p = parse_note_fields(flds, map.get(&100).unwrap());
        assert_eq!(p.category, "视频教程");
        assert_eq!(p.question, "Seedance 怎么用？");
        assert_eq!(p.answer, "视频生成模型");
    }

    #[test]
    fn load_field_names_falls_back_to_col_models_json() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, models TEXT);
             INSERT INTO col (id, models) VALUES (1, '{\"200\":{\"flds\":[{\"name\":\"正面\"},{\"name\":\"背面\"},{\"name\":\"分类\"}]}}');",
        )
        .unwrap();
        let map = load_field_names(&conn);
        assert_eq!(map.get(&200).unwrap(), &vec!["正面".to_string(), "背面".to_string(), "分类".to_string()]);
    }

    #[test]
    fn field_aware_parsing_skips_category_first_field_without_names() {
        // 首字段是「分类：…」的 8 种问答类型：不能把分类字段当成题干
        let flds = "<div>分类：AI智能体</div>\x1f<div>MCP 是什么？</div>\x1f<div>模型上下文协议</div>\x1f<div>分类：AI智能体 生成：2026-10-01 来源：a.md</div>";
        let p = parse_note_fields(flds, &[]);
        assert_eq!(p.question, "MCP 是什么？");
        assert_eq!(p.answer, "模型上下文协议");
        assert_eq!(p.category, "AI智能体");
    }

    #[test]
    fn strips_trailing_meta_from_answer() {
        let flds = "<div>问：提示词工程是什么？</div>\x1f<div>答：设计提示词的方法</div><div>分类：AI智能体</div><div>生成：2026-10-01 10:00</div><div>来源：book.md:3</div>";
        let p = parse_note_fields(flds, &[]);
        assert_eq!(p.answer, "答：设计提示词的方法");
        // 元信息不应影响全文匹配（用 v2 的排除词不误伤）
        assert!(!p.answer.contains("来源"));
    }

    #[test]
    fn field_aware_falls_back_when_names_mismatch() {
        // 字段名数量与字段数不一致（比如类型元数据缺失）→ 回退到无字段名逻辑
        let flds = "<div>问题一</div>\x1f<div>答案一</div>";
        let p = parse_note_fields(flds, &names(&["正面", "背面", "多余"]));
        assert_eq!(p.question, "问题一");
        assert_eq!(p.answer, "答案一");
    }

    #[test]
    fn decide_target_guards_against_subtree_downgrade() {
        let existing: HashSet<String> = ["AI智能体", "AI智能体::04-智能体", "管个人::一人公司::AI视频", "AI智能体::02-Skills", "AI智能体2"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        // 目标子树内（AI智能体::04-智能体::xx 或 AI智能体::05-工作流）→ 不把笔记上提到 AI智能体
        assert_eq!(decide_target("AI智能体::04-智能体::LangChain", "AI智能体", &existing), TargetDecision::KeepSubtree);
        assert_eq!(decide_target("AI智能体::05-工作流", "AI智能体", &existing), TargetDecision::KeepSubtree);
        // 已在目标牌组
        assert_eq!(decide_target("AI智能体::02-Skills", "AI智能体::02-Skills", &existing), TargetDecision::KeepSameDeck);
        // 正常迁移
        assert_eq!(decide_target("默认::问答", "AI智能体::02-Skills", &existing), TargetDecision::Move);
        // 保留原位
        assert_eq!(decide_target("随便", KEEP_TARGET, &existing), TargetDecision::KeepByRule);
        // 目标缺失
        assert_eq!(decide_target("随便", "不存在的牌组", &existing), TargetDecision::MissingTarget);
        // 前缀相似但不是子树（AI智能体2::x 不在 AI智能体:: 子树内）→ 正常迁移
        assert_eq!(decide_target("AI智能体2::x", "AI智能体", &existing), TargetDecision::Move);
    }

    #[test]
    fn rule_skip_ledger_semantics() {
        // 台账命中且牌组未变 → 跳过；牌组变化 → 不跳过；开启重新分类 → 不跳过
        use std::collections::HashMap as HM;
        let compiled: Vec<CompiledRule> = Vec::new();
        let rs = RuleSet {
            schema_version: 1,
            id: "t".into(),
            name: "t".into(),
            description: String::new(),
            defaults: RuleDefaults { protected_deck_prefixes: vec!["保护".into()], keep_unmatched: true },
            rules: Vec::new(),
            created_at: String::new(),
            updated_at: String::new(),
        };
        let ui_by_did: HM<i64, String> = [(1i64, "源".to_string()), (2, "保护::子".to_string()), (3, "新牌组".to_string())].into_iter().collect();
        let existing: HashSet<String> = ui_by_did.values().cloned().collect();
        let nt_map = HashMap::new();
        let nt_fields = HashMap::new();
        let ledger_map: HM<i64, String> = [(10i64, "源".to_string()), (11, "旧牌组".to_string())].into_iter().collect();
        let make = |reclassify: bool| PreviewAcc {
            compiled: &compiled,
            rs: &rs,
            ui_by_did: &ui_by_did,
            existing: &existing,
            nt_map: &nt_map,
            nt_fields: &nt_fields,
            ledger_map: &ledger_map,
            reclassify,
            scanned_notes: 0,
            kept_notes: 0,
            kept_by_rule_notes: 0,
            kept_same_deck_notes: 0,
            kept_subtree_notes: 0,
            ledger_skipped_notes: 0,
            protected_notes: 0,
            unmatched_notes: 0,
            invalid_target_notes: 0,
            missing_targets: HashSet::new(),
            target_map: BTreeMap::new(),
            rule_hits: Vec::new(),
            entries: Vec::new(),
            ledger_marks: Vec::new(),
        };
        let note = |did: i64| NoteAgg { mid: 1, tags: String::new(), flds: "题干\x1f答案".into(), cards: vec![(100 + did, did)] };

        // 默认：台账命中且牌组未变 → 跳过
        let mut acc = make(false);
        acc.handle(10, note(1));
        assert_eq!((acc.scanned_notes, acc.ledger_skipped_notes, acc.unmatched_notes), (1, 1, 0));
        // 牌组已变（旧牌组→新牌组）→ 不跳过，继续匹配（无规则命中 → unmatched）
        acc.handle(11, note(3));
        assert_eq!((acc.scanned_notes, acc.ledger_skipped_notes, acc.unmatched_notes), (2, 1, 1));
        // 有台账但位于保护牌组 → 保护优先
        acc.handle(10, note(2));
        assert_eq!((acc.protected_notes, acc.ledger_skipped_notes), (1, 1));

        // 开启重新分类历史：忽略台账
        let mut acc2 = make(true);
        acc2.handle(10, note(1));
        assert_eq!((acc2.scanned_notes, acc2.ledger_skipped_notes, acc2.unmatched_notes), (1, 0, 1));
    }
}
