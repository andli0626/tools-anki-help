//! 分类调整：只读快照扫描、规则匹配与预览内核。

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

fn extract_category(raw: &str) -> String {
    let re = Regex::new(r"分类\s*[:：]\s*([^<\n\r}]+)").unwrap();
    if let Some(c) = re.captures(raw) {
        let v = strip_tags_entities(&c[1]);
        return v.trim().trim_matches(|ch: char| ch == '：' || ch == ':').trim().to_string();
    }
    String::new()
}

fn pick_q_a(flds: &str) -> (String, String) {
    let mut parts: Vec<String> = flds
        .split('\u{1f}')
        .map(strip_tags_entities)
        .filter(|s| !s.trim().is_empty())
        .collect();
    if parts.is_empty() {
        return (String::new(), String::new());
    }
    let q = parts.remove(0);
    let a = if parts.is_empty() {
        q.clone()
    } else {
        parts.remove(0)
    };
    (q, a)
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

struct NoteAgg {
    mid: i64,
    tags: String,
    flds: String,
    cards: Vec<(i64, i64)>, // (cid, did)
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
    let mut dids: Vec<i64> = source_dids.iter().copied().collect();
    dids.sort_unstable();
    let placeholders = dids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT n.id, n.mid, n.tags, n.flds, c.id, c.did FROM notes n JOIN cards c ON c.nid = n.id WHERE c.did IN ({}) ORDER BY n.id, c.id",
        placeholders
    );
    let mut stmt = snap.conn.prepare(&sql).map_err(|e| e.to_string())?;
    let mut notes: BTreeMap<i64, NoteAgg> = BTreeMap::new();
    let rows = stmt
        .query_map(params_from_iter(dids.iter()), |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut scanned_cards = 0usize;
    for row in rows {
        let (nid, mid, tags, flds, cid, did) = row.map_err(|e| e.to_string())?;
        scanned_cards += 1;
        let e = notes.entry(nid).or_insert_with(|| NoteAgg {
            mid,
            tags,
            flds,
            cards: Vec::new(),
        });
        e.cards.push((cid, did));
    }
    let scanned_notes = notes.len();
    let orphan_notes: i64 = snap
        .conn
        .query_row(
            "SELECT count(*) FROM notes WHERE id NOT IN (SELECT nid FROM cards)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let mut entries: Vec<PlanEntry> = Vec::new();
    let mut kept_notes = 0usize;
    let mut kept_by_rule_notes = 0usize;
    let mut kept_same_deck_notes = 0usize;
    let mut protected_notes = 0usize;
    let mut unmatched_notes = 0usize;
    let mut invalid_target_notes = 0usize;
    let mut missing_targets: HashSet<String> = HashSet::new();
    let mut target_map: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut rule_hits: Vec<usize> = vec![0; compiled.len()];

    for (nid, agg) in notes {
        let (first_cid, first_did) = agg.cards[0];
        let _ = first_cid;
        let deck_ui = ui_by_did
            .get(&first_did)
            .cloned()
            .unwrap_or_else(|| "(未知牌组)".into());
        if is_protected(&deck_ui, &rs.defaults.protected_deck_prefixes) {
            protected_notes += 1;
            kept_notes += 1;
            continue;
        }
        let (question, answer) = pick_q_a(&agg.flds);
        let raw_all: String = agg
            .flds
            .split('\u{1f}')
            .collect::<Vec<_>>()
            .join("\n");
        let category = extract_category(&raw_all);
        let tags_lower: HashSet<String> = agg
            .tags
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        let ctx = NoteCtx {
            deck_ui: deck_ui.clone(),
            category: category.clone(),
            question: question.clone(),
            answer: answer.clone(),
            note_type: nt_map.get(&agg.mid).cloned().unwrap_or_default(),
            tags_lower,
        };
        let mut hit: Option<(usize, &CompiledRule)> = None;
        for (i, c) in compiled.iter().enumerate() {
            if ctx.matches(c) {
                hit = Some((i, c));
                break;
            }
        }
        match hit {
            None => {
                unmatched_notes += 1;
                kept_notes += 1;
            }
            Some((i, c)) => {
                rule_hits[i] += 1;
                let target = c.rule.target_deck.trim().to_string();
                if target == KEEP_TARGET {
                    kept_by_rule_notes += 1;
                    kept_notes += 1;
                    continue;
                }
                if !existing.contains(&target) {
                    invalid_target_notes += 1;
                    kept_notes += 1;
                    missing_targets.insert(target);
                    continue;
                }
                if target == deck_ui {
                    kept_same_deck_notes += 1;
                    kept_notes += 1;
                    continue;
                }
                let card_ids: Vec<i64> = agg.cards.iter().map(|x| x.0).collect();
                let cards_n = card_ids.len();
                let t = target_map.entry(target.clone()).or_insert((0, 0));
                t.0 += 1;
                t.1 += cards_n;
                entries.push(PlanEntry {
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
                        category: truncate(&category, 80),
                        question: truncate(&question, 140),
                        answer_preview: truncate(&answer, 100),
                        cards: cards_n,
                    },
                    card_ids,
                });
            }
        }
    }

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
    let mut warnings = Vec::new();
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
        .insert(job_id, Job { summary: summary.clone(), entries });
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
}
