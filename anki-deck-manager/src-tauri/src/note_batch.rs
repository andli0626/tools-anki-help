//! 按多维度条件批量删除笔记（牌组删除页 · 按条件批量删除）。
//!
//! - 预览：基于只读快照（`collection::snapshot()`）按条件筛选，统计命中数量、
//!   按牌组 / 笔记类型 / 创建年份分布与状态分布，并返回前 500 条明细供核对与排除；
//! - 删除：在同一条件 + 新快照上重新计算命中集合（防预览后库变化），
//!   执行前自动整库备份并保存待删笔记明文快照，再通过 AnkiConnect `deleteNotes` 分批删除。
//!
//! 维度：牌组范围（全部 / 指定子树）、笔记创建或修改时间、关键词（任意/全部/排除，
//! 正背面/全部字段/标签，包含/正则，大小写，去 HTML）、笔记类型、标签包含/排除、
//! 卡片状态（新卡/学习中/复习中/已暂停/已埋藏）、复习情况（从未学习/有复习记录）与遗忘次数阈值。

use crate::anki::{ac, backup_dir, write_log};
use crate::collection;
use chrono::{Local, NaiveDate, TimeZone};
use regex::{Regex, RegexBuilder};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::OnceLock;
use std::time::Instant;
use tauri::{AppHandle, Emitter};

/// 预览明细最多返回条数（总计数不受限制）。
pub const MAX_ITEMS: usize = 500;
const DELETE_CHUNK: usize = 300;

const ST_NEW: u16 = 1;
const ST_LEARNING: u16 = 2;
const ST_REVIEW: u16 = 4;
const ST_SUSPENDED: u16 = 8;
const ST_BURIED: u16 = 16;

// —— 条件与结果数据结构 ——

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct NoteBatchFilter {
    /// 界面牌组路径（`::` 分隔）；None/空 = 全部牌组
    pub decks: Option<Vec<String>>,
    /// created | modified
    pub time_basis: Option<String>,
    /// YYYY-MM-DD：早于该日 00:00（本地时区，不含当日）
    pub before_date: Option<String>,
    /// YYYY-MM-DD：不早于该日 00:00（本地时区，含当日）
    pub after_date: Option<String>,
    pub keywords: Vec<String>,
    /// any | all | exclude
    pub keyword_mode: Option<String>,
    /// all | front | back | tags
    pub keyword_scope: Option<String>,
    pub keyword_regex: bool,
    pub case_sensitive: bool,
    /// 默认 true：先剥离 HTML 标签与常见实体再匹配
    pub strip_html: Option<bool>,
    pub note_types: Vec<String>,
    pub tags_any: Vec<String>,
    pub tags_exclude: Vec<String>,
    /// new | learning | review | suspended | buried（多选，任一卡片满足任一状态）
    pub card_states: Vec<String>,
    /// any | never | reviewed
    pub review_filter: Option<String>,
    pub min_lapses: Option<u32>,
    pub exclude_note_ids: Vec<i64>,
}

impl NoteBatchFilter {
    /// 至少启用一个有效条件才允许预览 / 删除（排除列表不算条件）。
    pub fn has_conditions(&self) -> bool {
        let non_empty = |v: &Vec<String>| v.iter().any(|s| !s.trim().is_empty());
        let opt_non_empty = |s: &Option<String>| {
            s.as_deref()
                .map(|x| !x.trim().is_empty())
                .unwrap_or(false)
        };
        let decks_on = self
            .decks
            .as_ref()
            .map(|v| v.iter().any(|s| !s.trim().is_empty()))
            .unwrap_or(false);
        let time_on = opt_non_empty(&self.before_date) || opt_non_empty(&self.after_date);
        let kw_on = non_empty(&self.keywords);
        let types_on = non_empty(&self.note_types);
        let tags_on = non_empty(&self.tags_any) || non_empty(&self.tags_exclude);
        let states_on = non_empty(&self.card_states);
        let review = self.review_filter.as_deref().unwrap_or("any").trim();
        let review_on = !review.is_empty() && review != "any";
        let lapses_on = self.min_lapses.map(|n| n > 0).unwrap_or(false);
        decks_on || time_on || kw_on || types_on || tags_on || states_on || review_on || lapses_on
    }
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteTypeCount {
    pub name: String,
    pub notes: usize,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteBatchOptions {
    pub note_types: Vec<NoteTypeCount>,
    pub total_notes: usize,
    pub oldest_created: Option<i64>,
    pub newest_created: Option<i64>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteBatchCount {
    pub key: String,
    pub notes: usize,
    pub cards: usize,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteBatchStateSummary {
    pub new_cards: usize,
    pub learning_cards: usize,
    pub review_cards: usize,
    pub suspended_cards: usize,
    pub buried_cards: usize,
    pub reviewed_cards: usize,
    pub never_reviewed_notes: usize,
    pub reviewed_notes: usize,
    pub lapses_total: i64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteBatchItem {
    pub note_id: i64,
    pub deck_names: Vec<String>,
    pub note_type: String,
    /// 笔记创建时间（epoch 毫秒，同 notes.id）
    pub created_at: i64,
    /// 最后修改时间（epoch 秒）
    pub modified_at: Option<i64>,
    pub tags: Vec<String>,
    pub front: String,
    pub back: String,
    pub card_count: usize,
    pub card_states: Vec<String>,
    pub reps_sum: i64,
    pub lapses_sum: i64,
    pub max_interval: i64,
    pub reviewed: bool,
    pub suspended: bool,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteBatchReport {
    pub matched_notes: usize,
    pub matched_cards: usize,
    pub total_before_exclude: usize,
    pub excluded_notes: usize,
    pub oldest_created: Option<i64>,
    pub newest_created: Option<i64>,
    pub by_deck: Vec<NoteBatchCount>,
    pub by_notetype: Vec<NoteBatchCount>,
    pub by_year: Vec<NoteBatchCount>,
    pub state_summary: NoteBatchStateSummary,
    pub items: Vec<NoteBatchItem>,
    pub truncated: bool,
    pub elapsed_ms: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct NoteBatchDeleteSummary {
    pub requested: usize,
    pub deleted: usize,
    pub failed: usize,
    pub cards: usize,
    pub backup: String,
    pub snapshot_file: String,
    pub condition_summary: String,
    pub failed_examples: Vec<String>,
}

/// 待删笔记明文快照（写入备份目录 note_batch_deleted_notes.json）。
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct DeletedNoteRow {
    note_id: i64,
    note_type: String,
    tags: Vec<String>,
    fields: Vec<String>,
    created_at: i64,
    modified_at: Option<i64>,
}

// —— 内部编译后的筛选条件 ——

struct CompiledFilter {
    scope: Vec<String>,
    time_basis_modified: bool,
    after_sec: Option<i64>,
    before_sec: Option<i64>,
    keyword: Option<CompiledKeyword>,
    note_types: HashSet<String>,
    tags_any: HashSet<String>,
    tags_exclude: HashSet<String>,
    states_mask: u16,
    review_filter: String,
    min_lapses: Option<i64>,
    exclude: HashSet<i64>,
}

struct CompiledKeyword {
    mode: String,
    scope: String,
    regex: bool,
    case_sensitive: bool,
    strip_html: bool,
    terms: Vec<String>,
    regexes: Vec<Regex>,
}

#[derive(Clone, Debug)]
struct CardAgg {
    card_count: usize,
    in_scope_cards: usize,
    states_mask: u16,
    /// 主状态桶：new / learning / review / suspended / buried
    primary: [usize; 5],
    /// 是否全部卡片都是「未学过」的新卡（type=0 且 reps=0）
    never_all: bool,
    any_reviewed: bool,
    reps_sum: i64,
    lapses_sum: i64,
    max_ivl: i64,
    reviewed_cards: usize,
    all_decks: BTreeMap<String, usize>,
    scope_decks: BTreeMap<String, usize>,
}

impl Default for CardAgg {
    fn default() -> Self {
        CardAgg {
            card_count: 0,
            in_scope_cards: 0,
            states_mask: 0,
            primary: [0; 5],
            never_all: true,
            any_reviewed: false,
            reps_sum: 0,
            lapses_sum: 0,
            max_ivl: 0,
            reviewed_cards: 0,
            all_decks: BTreeMap::new(),
            scope_decks: BTreeMap::new(),
        }
    }
}

struct MatchData {
    ids: Vec<i64>,
    report: NoteBatchReport,
    snapshot_rows: Vec<DeletedNoteRow>,
}

fn html_tag_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<[^>]*>").expect("valid html tag regex"))
}

/// 剥离 HTML 标签并解码常见实体，折叠空白，用于关键词匹配与内容预览。
fn strip_html_text(s: &str) -> String {
    let no_tags = html_tag_re().replace_all(s, " ");
    let decoded = no_tags
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

fn clean_list(v: &[String]) -> Vec<String> {
    v.iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn clean_decks(decks: Option<&Vec<String>>) -> Vec<String> {
    decks
        .map(|v| {
            v.iter()
                .map(|s| s.trim().trim_end_matches("::").to_string())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn deck_in_scope(deck: &str, scope: &[String]) -> bool {
    if scope.is_empty() {
        return true;
    }
    scope.iter().any(|s| {
        let prefix = format!("{s}::");
        deck == s.as_str() || deck.starts_with(&prefix)
    })
}

/// 把界面牌组路径解析为集合中真实存在的顶层牌组（界面格式 `::` 分隔，含子树）。
fn resolve_scope_from_map(
    deck_map: &HashMap<i64, String>,
    requested: &[String],
) -> Result<Vec<String>, String> {
    let mut scope: Vec<String> = Vec::new();
    for ui_full in requested {
        let ui = ui_full.trim().trim_end_matches("::");
        if ui.is_empty() {
            continue;
        }
        // deck_map 的值已统一为界面格式（`::` 分隔）
        let root = ui;
        let prefix = format!("{root}::");
        let mut names: Vec<String> = deck_map
            .values()
            .filter(|n| n.as_str() == root || n.starts_with(&prefix))
            .cloned()
            .collect();
        if names.is_empty() {
            continue;
        }
        let all: HashSet<String> = names.iter().cloned().collect();
        names.retain(|n| match n.rfind("::") {
            Some(pos) => !all.contains(&n[..pos]),
            None => true,
        });
        for ui_name in names {
            if !scope.contains(&ui_name) {
                scope.push(ui_name);
            }
        }
        scope.sort();
    }
    if !requested.is_empty() && scope.is_empty() {
        return Err("未在 Anki 集合中找到所选牌组对应的真实牌组".into());
    }
    Ok(scope)
}

/// 本地时区某自然日 00:00 的 Unix 时间戳（秒）。
fn local_day_start_sec(date: &str) -> Result<i64, String> {
    let d = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d")
        .map_err(|_| format!("日期格式无效：{date}（应为 YYYY-MM-DD）"))?;
    let naive = d
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| format!("日期无效：{date}"))?;
    let dt = Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| format!("本地时区无法解析日期：{date}"))?;
    Ok(dt.timestamp())
}

fn compile_filter(filter: &NoteBatchFilter) -> Result<CompiledFilter, String> {
    let requested_decks = clean_decks(filter.decks.as_ref());
    let time_basis = filter
        .time_basis
        .as_deref()
        .unwrap_or("created")
        .trim()
        .to_string();
    let time_basis_modified = match time_basis.as_str() {
        "" | "created" => false,
        "modified" => true,
        other => return Err(format!("不支持的时间依据：{other}")),
    };
    let after_sec = match filter.after_date.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(local_day_start_sec(s)?),
        _ => None,
    };
    let before_sec = match filter.before_date.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => Some(local_day_start_sec(s)?),
        _ => None,
    };
    if let (Some(a), Some(b)) = (after_sec, before_sec) {
        if a >= b {
            return Err("日期范围无效：起始日期必须早于截止日期".into());
        }
    }

    // 关键词
    let terms = clean_list(&filter.keywords);
    let keyword = if terms.is_empty() {
        None
    } else {
        let mode = filter
            .keyword_mode
            .as_deref()
            .unwrap_or("any")
            .trim()
            .to_string();
        let mode = if mode.is_empty() {
            "any".to_string()
        } else {
            mode
        };
        if !["any", "all", "exclude"].contains(&mode.as_str()) {
            return Err(format!("不支持的关键词逻辑：{mode}"));
        }
        let scope = filter
            .keyword_scope
            .as_deref()
            .unwrap_or("all")
            .trim()
            .to_string();
        let scope = if scope.is_empty() {
            "all".to_string()
        } else {
            scope
        };
        if !["all", "front", "back", "tags"].contains(&scope.as_str()) {
            return Err(format!("不支持的关键词范围：{scope}"));
        }
        let regex = filter.keyword_regex;
        let regexes = if regex {
            let mut v = Vec::with_capacity(terms.len());
            for t in &terms {
                let r = RegexBuilder::new(t)
                    .case_insensitive(!filter.case_sensitive)
                    .build()
                    .map_err(|e| format!("正则表达式无效（{t}）：{e}"))?;
                v.push(r);
            }
            v
        } else {
            Vec::new()
        };
        Some(CompiledKeyword {
            mode,
            scope,
            regex,
            case_sensitive: filter.case_sensitive,
            strip_html: filter.strip_html.unwrap_or(true),
            terms,
            regexes,
        })
    };

    let note_types: HashSet<String> = clean_list(&filter.note_types).into_iter().collect();
    let tags_any: HashSet<String> = clean_list(&filter.tags_any)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();
    let tags_exclude: HashSet<String> = clean_list(&filter.tags_exclude)
        .into_iter()
        .map(|s| s.to_lowercase())
        .collect();

    let mut states_mask: u16 = 0;
    for s in clean_list(&filter.card_states) {
        match s.as_str() {
            "new" => states_mask |= ST_NEW,
            "learning" => states_mask |= ST_LEARNING,
            "review" => states_mask |= ST_REVIEW,
            "suspended" => states_mask |= ST_SUSPENDED,
            "buried" => states_mask |= ST_BURIED,
            other => return Err(format!("不支持的卡片状态：{other}")),
        }
    }
    let review_filter = filter
        .review_filter
        .as_deref()
        .unwrap_or("any")
        .trim()
        .to_string();
    let review_filter = if review_filter.is_empty() {
        "any".to_string()
    } else {
        review_filter
    };
    if !["any", "never", "reviewed"].contains(&review_filter.as_str()) {
        return Err(format!("不支持的复习情况：{review_filter}"));
    }
    let min_lapses = filter.min_lapses.filter(|n| *n > 0).map(|n| n as i64);
    let exclude: HashSet<i64> = filter.exclude_note_ids.iter().copied().collect();

    Ok(CompiledFilter {
        scope: requested_decks, // 占位，真正 scope 由 load_scope 填充（需要牌组表）
        time_basis_modified,
        after_sec,
        before_sec,
        keyword,
        note_types,
        tags_any,
        tags_exclude,
        states_mask,
        review_filter,
        min_lapses,
        exclude,
    })
}

fn keyword_matches(
    kw: &CompiledKeyword,
    front: &str,
    back: &str,
    all_text: &str,
    tags_text: &str,
) -> bool {
    let raw = match kw.scope.as_str() {
        "front" => front,
        "back" => back,
        "tags" => tags_text,
        _ => all_text,
    };
    let text_owned: String;
    let text: &str = if kw.strip_html && kw.scope != "tags" {
        text_owned = strip_html_text(raw);
        &text_owned
    } else {
        raw
    };
    let lower_text: Option<String> = if kw.regex || kw.case_sensitive {
        None
    } else {
        Some(text.to_lowercase())
    };
    let term_hit = |idx: usize| -> bool {
        let term = &kw.terms[idx];
        if kw.regex {
            kw.regexes[idx].is_match(text)
        } else if kw.case_sensitive {
            text.contains(term.as_str())
        } else {
            let lowered = term.to_lowercase();
            lower_text
                .as_deref()
                .map(|t| t.contains(lowered.as_str()))
                .unwrap_or(false)
        }
    };
    match kw.mode.as_str() {
        "all" => (0..kw.terms.len()).all(term_hit),
        "exclude" => !(0..kw.terms.len()).any(term_hit),
        _ => (0..kw.terms.len()).any(term_hit),
    }
}

/// 核心匹配：一次遍历读取牌组、笔记类型、卡片聚合与笔记，返回命中 ID、统计报告（及可选明文快照行）。
fn run_match(
    conn: &Connection,
    filter: &NoteBatchFilter,
    collect_snapshot: bool,
) -> Result<MatchData, String> {
    let t0 = Instant::now();
    let mut compiled = compile_filter(filter)?;

    // 牌组表
    let mut deck_names: HashMap<i64, String> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, name FROM decks")
            .map_err(|e| format!("读取牌组失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let id: i64 = r.get(0).map_err(|e| e.to_string())?;
            let name: String = r.get(1).map_err(|e| e.to_string())?;
            deck_names.insert(id, name.replace('\u{1f}', "::"));
        }
    }
    let requested_decks = clean_decks(filter.decks.as_ref());
    compiled.scope = resolve_scope_from_map(&deck_names, &requested_decks)?;
    let scope = compiled.scope.clone();

    // 笔记类型
    let mut type_names: HashMap<i64, String> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, name FROM notetypes")
            .map_err(|e| format!("读取笔记类型失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let id: i64 = r.get(0).map_err(|e| e.to_string())?;
            let name: String = r.get(1).map_err(|e| e.to_string())?;
            type_names.insert(id, name);
        }
    }

    // 卡片聚合：nid -> CardAgg
    let mut cards_by_note: HashMap<i64, CardAgg> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT nid, did, type, queue, reps, lapses, ivl FROM cards")
            .map_err(|e| format!("读取卡片失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let nid: i64 = r.get(0).map_err(|e| e.to_string())?;
            let did: i64 = r.get(1).map_err(|e| e.to_string())?;
            let ctype: i64 = r.get(2).map_err(|e| e.to_string())?;
            let queue: i64 = r.get(3).map_err(|e| e.to_string())?;
            let reps: i64 = r.get(4).map_err(|e| e.to_string())?;
            let lapses: i64 = r.get(5).map_err(|e| e.to_string())?;
            let ivl: i64 = r.get(6).map_err(|e| e.to_string())?;
            let agg = cards_by_note.entry(nid).or_default();
            agg.card_count += 1;
            agg.never_all &= ctype == 0 && reps == 0;
            if reps > 0 {
                agg.any_reviewed = true;
                agg.reviewed_cards += 1;
            }
            agg.reps_sum += reps;
            agg.lapses_sum += lapses;
            if ivl > agg.max_ivl {
                agg.max_ivl = ivl;
            }
            // 状态标志（多选，任一卡片满足任一选中状态即命中）
            if ctype == 0 {
                agg.states_mask |= ST_NEW;
            }
            if ctype == 1 || ctype == 3 {
                agg.states_mask |= ST_LEARNING;
            }
            if ctype == 2 {
                agg.states_mask |= ST_REVIEW;
            }
            if queue == -1 {
                agg.states_mask |= ST_SUSPENDED;
            }
            if queue == -2 || queue == -3 {
                agg.states_mask |= ST_BURIED;
            }
            // 主状态桶（用于预览统计）
            if queue == -1 {
                agg.primary[3] += 1;
            } else if queue == -2 || queue == -3 {
                agg.primary[4] += 1;
            } else if ctype == 0 {
                agg.primary[0] += 1;
            } else if ctype == 1 || ctype == 3 {
                agg.primary[1] += 1;
            } else if ctype == 2 {
                agg.primary[2] += 1;
            } else {
                agg.primary[0] += 1;
            }
            // 牌组分布（按卡片所在牌组）
            if let Some(d) = deck_names.get(&did) {
                if !d.is_empty() {
                    *agg.all_decks.entry(d.clone()).or_insert(0) += 1;
                    if deck_in_scope(d, &scope) {
                        agg.in_scope_cards += 1;
                        *agg.scope_decks.entry(d.clone()).or_insert(0) += 1;
                    }
                }
            }
        }
    }

    let mut by_deck: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut by_notetype: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut by_year: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut state_summary = NoteBatchStateSummary::default();
    let mut items: Vec<NoteBatchItem> = Vec::new();
    let mut ids: Vec<i64> = Vec::new();
    let mut snapshot_rows: Vec<DeletedNoteRow> = Vec::new();

    let mut matched_notes = 0usize;
    let mut matched_cards = 0usize;
    let mut total_before_exclude = 0usize;
    let mut excluded_notes = 0usize;
    let mut oldest_created: Option<i64> = None;
    let mut newest_created: Option<i64> = None;

    let mut stmt = conn
        .prepare("SELECT id, mid, tags, flds, mod FROM notes ORDER BY id ASC")
        .map_err(|e| format!("读取笔记失败：{e}"))?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let nid: i64 = r.get(0).map_err(|e| e.to_string())?;
        let mid: i64 = r.get(1).map_err(|e| e.to_string())?;
        let tags_raw: String = r
            .get::<_, Option<String>>(2)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let flds: String = r
            .get::<_, Option<String>>(3)
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let mod_sec: Option<i64> = r.get(4).map_err(|e| e.to_string())?;
        let agg = cards_by_note.get(&nid);

        // 牌组范围：必须至少有一张卡片落在所选牌组子树内
        if !scope.is_empty() {
            let Some(a) = agg else { continue };
            if a.in_scope_cards == 0 {
                continue;
            }
        }

        // 时间维度
        if compiled.after_sec.is_some() || compiled.before_sec.is_some() {
            let ts_sec = if compiled.time_basis_modified {
                match mod_sec {
                    Some(m) => m,
                    None => continue,
                }
            } else {
                nid / 1000
            };
            if let Some(a) = compiled.after_sec {
                if ts_sec < a {
                    continue;
                }
            }
            if let Some(b) = compiled.before_sec {
                if ts_sec >= b {
                    continue;
                }
            }
        }

        let note_type_name = type_names.get(&mid).cloned().unwrap_or_default();
        if !compiled.note_types.is_empty() && !compiled.note_types.contains(&note_type_name) {
            continue;
        }

        let tags: Vec<String> = tags_raw.split_whitespace().map(String::from).collect();
        if !compiled.tags_any.is_empty() {
            let hit = tags
                .iter()
                .any(|t| compiled.tags_any.contains(&t.to_lowercase()));
            if !hit {
                continue;
            }
        }
        if !compiled.tags_exclude.is_empty() {
            let hit = tags
                .iter()
                .any(|t| compiled.tags_exclude.contains(&t.to_lowercase()));
            if hit {
                continue;
            }
        }

        let fields: Vec<&str> = flds.split('\u{1f}').collect();
        let front_raw = fields.first().copied().unwrap_or("");
        let back_raw = if fields.len() > 1 {
            fields[1..].join("\n")
        } else {
            String::new()
        };
        let all_raw = fields.join("\n");

        if let Some(kw) = &compiled.keyword {
            let tags_text = tags.join(" ");
            if !keyword_matches(kw, front_raw, &back_raw, &all_raw, &tags_text) {
                continue;
            }
        }

        // 卡片类条件
        if compiled.states_mask != 0 {
            let Some(a) = agg else { continue };
            if a.card_count == 0 || (a.states_mask & compiled.states_mask) == 0 {
                continue;
            }
        }
        match compiled.review_filter.as_str() {
            "never" => {
                let Some(a) = agg else { continue };
                if a.card_count == 0 || !a.never_all {
                    continue;
                }
            }
            "reviewed" => {
                let Some(a) = agg else { continue };
                if !a.any_reviewed {
                    continue;
                }
            }
            _ => {}
        }
        if let Some(min_l) = compiled.min_lapses {
            let Some(a) = agg else { continue };
            if a.lapses_sum < min_l {
                continue;
            }
        }

        // 命中（排除前计数）
        total_before_exclude += 1;
        if compiled.exclude.contains(&nid) {
            excluded_notes += 1;
            continue;
        }

        // 最终命中统计
        matched_notes += 1;
        let card_count = agg.map(|a| a.card_count).unwrap_or(0);
        matched_cards += card_count;
        oldest_created = Some(match oldest_created {
            Some(v) => v.min(nid),
            None => nid,
        });
        newest_created = Some(match newest_created {
            Some(v) => v.max(nid),
            None => nid,
        });
        ids.push(nid);

        // 按笔记类型分布
        {
            let e = by_notetype
                .entry(if note_type_name.is_empty() {
                    "（未知类型）".to_string()
                } else {
                    note_type_name.clone()
                })
                .or_default();
            e.0 += 1;
            e.1 += card_count;
        }
        // 按创建年份分布
        let year = Local
            .timestamp_millis_opt(nid)
            .single()
            .map(|d| d.format("%Y").to_string())
            .unwrap_or_else(|| "未知".to_string());
        {
            let e = by_year.entry(year).or_default();
            e.0 += 1;
            e.1 += card_count;
        }
        // 按牌组分布（选了范围时只统计范围内牌组）
        let deck_map_ref = if scope.is_empty() {
            agg.map(|a| &a.all_decks)
        } else {
            agg.map(|a| &a.scope_decks)
        };
        let mut deck_names_vec: Vec<String> = Vec::new();
        if let Some(dm) = deck_map_ref {
            for (d, cnt) in dm {
                deck_names_vec.push(d.clone());
                let e = by_deck.entry(d.clone()).or_default();
                e.0 += 1;
                e.1 += *cnt;
            }
        }
        deck_names_vec.sort();

        // 状态聚合
        if let Some(a) = agg {
            state_summary.new_cards += a.primary[0];
            state_summary.learning_cards += a.primary[1];
            state_summary.review_cards += a.primary[2];
            state_summary.suspended_cards += a.primary[3];
            state_summary.buried_cards += a.primary[4];
            state_summary.reviewed_cards += a.reviewed_cards;
            state_summary.lapses_total += a.lapses_sum;
            if a.card_count > 0 && a.never_all {
                state_summary.never_reviewed_notes += 1;
            }
            if a.any_reviewed {
                state_summary.reviewed_notes += 1;
            }
        }

        // 明细（最多前 MAX_ITEMS 条，按创建时间升序即最早在前）
        if items.len() < MAX_ITEMS {
            let mut card_states: Vec<String> = Vec::new();
            if let Some(a) = agg {
                // 明细里展示每张卡片的主状态集合（去重）
                let mut seen = HashSet::new();
                for (idx, label) in [
                    "new", "learning", "review", "suspended", "buried",
                ]
                .iter()
                .enumerate()
                {
                    if a.primary[idx] > 0 && seen.insert(*label) {
                        card_states.push(label.to_string());
                    }
                }
            }
            items.push(NoteBatchItem {
                note_id: nid,
                deck_names: deck_names_vec.clone(),
                note_type: note_type_name.clone(),
                created_at: nid,
                modified_at: mod_sec,
                tags: tags.clone(),
                front: truncate_chars(&strip_html_text(front_raw), 90),
                back: truncate_chars(&strip_html_text(&back_raw), 120),
                card_count,
                card_states,
                reps_sum: agg.map(|a| a.reps_sum).unwrap_or(0),
                lapses_sum: agg.map(|a| a.lapses_sum).unwrap_or(0),
                max_interval: agg.map(|a| a.max_ivl).unwrap_or(0),
                reviewed: agg.map(|a| a.any_reviewed).unwrap_or(false),
                suspended: agg.map(|a| a.primary[3] > 0).unwrap_or(false),
            });
        }

        if collect_snapshot {
            snapshot_rows.push(DeletedNoteRow {
                note_id: nid,
                note_type: note_type_name.clone(),
                tags: tags.clone(),
                fields: fields.iter().map(|s| s.to_string()).collect(),
                created_at: nid,
                modified_at: mod_sec,
            });
        }
    }

    let sort_counts = |m: BTreeMap<String, (usize, usize)>, by_key: bool| -> Vec<NoteBatchCount> {
        let mut v: Vec<NoteBatchCount> = m
            .into_iter()
            .map(|(key, (notes, cards))| NoteBatchCount { key, notes, cards })
            .collect();
        if by_key {
            v.sort_by(|a, b| a.key.cmp(&b.key));
        } else {
            v.sort_by(|a, b| b.notes.cmp(&a.notes).then_with(|| a.key.cmp(&b.key)));
        }
        v
    };

    let truncated = matched_notes > items.len();
    let report = NoteBatchReport {
        matched_notes,
        matched_cards,
        total_before_exclude,
        excluded_notes,
        oldest_created,
        newest_created,
        by_deck: sort_counts(by_deck, false),
        by_notetype: sort_counts(by_notetype, false),
        by_year: sort_counts(by_year, true),
        state_summary,
        items,
        truncated,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    };

    Ok(MatchData {
        ids,
        report,
        snapshot_rows,
    })
}

fn options_from_conn(conn: &Connection) -> Result<NoteBatchOptions, String> {
    let mut type_names: HashMap<i64, String> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, name FROM notetypes")
            .map_err(|e| format!("读取笔记类型失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            type_names.insert(
                r.get(0).map_err(|e| e.to_string())?,
                r.get(1).map_err(|e| e.to_string())?,
            );
        }
    }
    let total_notes: i64 = conn
        .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get(0))
        .map_err(|e| format!("统计笔记失败：{e}"))?;
    let oldest_created: Option<i64> = conn
        .query_row("SELECT MIN(id) FROM notes", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let newest_created: Option<i64> = conn
        .query_row("SELECT MAX(id) FROM notes", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let mut counts: Vec<NoteTypeCount> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT mid, COUNT(*) FROM notes GROUP BY mid")
            .map_err(|e| format!("统计笔记类型失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let mid: i64 = r.get(0).map_err(|e| e.to_string())?;
            let cnt: i64 = r.get(1).map_err(|e| e.to_string())?;
            counts.push(NoteTypeCount {
                name: type_names
                    .get(&mid)
                    .cloned()
                    .unwrap_or_else(|| "（未知类型）".to_string()),
                notes: cnt.max(0) as usize,
            });
        }
    }
    counts.sort_by(|a, b| b.notes.cmp(&a.notes).then_with(|| a.name.cmp(&b.name)));
    Ok(NoteBatchOptions {
        note_types: counts,
        total_notes: total_notes.max(0) as usize,
        oldest_created,
        newest_created,
    })
}

fn describe_filter(filter: &NoteBatchFilter) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(decks) = &filter.decks {
        let d = clean_decks(Some(decks));
        if !d.is_empty() {
            let shown = if d.len() <= 3 {
                d.join("、")
            } else {
                format!("{} 等 {} 个牌组", d[..3].join("、"), d.len())
            };
            parts.push(format!("范围：{shown}"));
        }
    }
    let basis = match filter.time_basis.as_deref().unwrap_or("created") {
        "modified" => "修改时间",
        _ => "创建时间",
    };
    let before = filter.before_date.as_deref().map(str::trim).unwrap_or("");
    let after = filter.after_date.as_deref().map(str::trim).unwrap_or("");
    if !before.is_empty() {
        parts.push(format!("{basis}早于 {before}"));
    }
    if !after.is_empty() {
        parts.push(format!("{basis}不早于 {after}"));
    }
    let terms = clean_list(&filter.keywords);
    if !terms.is_empty() {
        let mode = match filter.keyword_mode.as_deref().unwrap_or("any") {
            "all" => "包含全部",
            "exclude" => "不包含",
            _ => "包含任一",
        };
        let scope = match filter.keyword_scope.as_deref().unwrap_or("all") {
            "front" => "正面",
            "back" => "背面",
            "tags" => "标签",
            _ => "全部字段",
        };
        let kind = if filter.keyword_regex { "正则" } else { "关键词" };
        parts.push(format!(
            "{kind}（{scope}·{mode}）：{}",
            terms.join(" / ")
        ));
    }
    let types = clean_list(&filter.note_types);
    if !types.is_empty() {
        parts.push(format!("笔记类型：{}", types.join("、")));
    }
    let ta = clean_list(&filter.tags_any);
    if !ta.is_empty() {
        parts.push(format!("含标签：{}", ta.join("、")));
    }
    let te = clean_list(&filter.tags_exclude);
    if !te.is_empty() {
        parts.push(format!("排除标签：{}", te.join("、")));
    }
    let states = clean_list(&filter.card_states);
    if !states.is_empty() {
        let labels: Vec<&str> = states
            .iter()
            .map(|s| match s.as_str() {
                "new" => "新卡",
                "learning" => "学习中",
                "review" => "复习中",
                "suspended" => "已暂停",
                "buried" => "已埋藏",
                other => other,
            })
            .collect();
        parts.push(format!("卡片状态：{}", labels.join("/")));
    }
    match filter.review_filter.as_deref().unwrap_or("any") {
        "never" => parts.push("复习情况：从未学习".into()),
        "reviewed" => parts.push("复习情况：有复习记录".into()),
        _ => {}
    }
    if let Some(n) = filter.min_lapses.filter(|n| *n > 0) {
        parts.push(format!("累计遗忘≥{n}"));
    }
    if !filter.exclude_note_ids.is_empty() {
        parts.push(format!("排除 {} 条", filter.exclude_note_ids.len()));
    }
    if parts.is_empty() {
        "（无条件）".to_string()
    } else {
        parts.join(" · ")
    }
}

// —— Tauri 命令 ——

#[tauri::command]
pub async fn note_batch_options() -> Result<NoteBatchOptions, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<NoteBatchOptions, String> {
        let snap = collection::snapshot()?;
        options_from_conn(&snap.conn)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn note_batch_preview(filter: NoteBatchFilter) -> Result<NoteBatchReport, String> {
    if !filter.has_conditions() {
        return Err("请至少设置一个筛选条件（时间 / 关键词 / 笔记类型 / 标签 / 卡片状态 / 复习情况 / 牌组范围）".into());
    }
    tauri::async_runtime::spawn_blocking(move || -> Result<NoteBatchReport, String> {
        let snap = collection::snapshot()?;
        let data = run_match(&snap.conn, &filter, false)?;
        Ok(data.report)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn note_batch_delete(
    app: AppHandle,
    filter: NoteBatchFilter,
) -> Result<NoteBatchDeleteSummary, String> {
    if !filter.has_conditions() {
        return Err("请至少设置一个筛选条件后再删除".into());
    }
    let condition_summary = describe_filter(&filter);
    let f_match = filter.clone();
    let matched = tauri::async_runtime::spawn_blocking(move || -> Result<MatchData, String> {
        let snap = collection::snapshot()?;
        run_match(&snap.conn, &f_match, true)
    })
    .await
    .map_err(|e| e.to_string())??;
    if matched.ids.is_empty() {
        return Err("当前条件下没有匹配的笔记（或已被排除）".into());
    }
    let ids = matched.ids;
    let total = ids.len();
    let matched_cards = matched.report.matched_cards;

    ac("version", json!({}))
        .await
        .map_err(|e| format!("AnkiConnect 未连接，请先打开 Anki：{e}"))?;
    let backup = tauri::async_runtime::spawn_blocking(backup_dir)
        .await
        .map_err(|e| e.to_string())??;

    // 待删笔记明文快照（整库备份之外的第二份可读凭据）
    let snapshot_path = backup.join("note_batch_deleted_notes.json");
    let mut snapshot_file = String::new();
    {
        let payload = json!({
            "deletedAt": Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            "filter": &filter,
            "conditionSummary": &condition_summary,
            "count": matched.snapshot_rows.len(),
            "matchedCards": matched_cards,
            "notes": &matched.snapshot_rows,
        });
        match File::create(&snapshot_path) {
            Ok(file) => {
                let mut w = BufWriter::new(file);
                if serde_json::to_writer(&mut w, &payload).is_ok() && w.flush().is_ok() {
                    snapshot_file = snapshot_path.display().to_string();
                }
            }
            Err(_) => {}
        }
    }

    let mut summary = NoteBatchDeleteSummary {
        requested: total,
        cards: matched_cards,
        backup: backup.display().to_string(),
        snapshot_file,
        condition_summary: condition_summary.clone(),
        ..Default::default()
    };
    let mut done = 0usize;
    let _ = app.emit(
        "note-batch-progress",
        json!({"phase":"delete","done":0,"total":total,"failed":0}),
    );
    for chunk in ids.chunks(DELETE_CHUNK) {
        match ac("deleteNotes", json!({ "notes": chunk })).await {
            Ok(_) => {
                summary.deleted += chunk.len();
                done += chunk.len();
            }
            Err(e) => {
                summary.failed += chunk.len();
                done += chunk.len();
                if summary.failed_examples.len() < 12 {
                    summary
                        .failed_examples
                        .push(format!("删除 {} 条失败：{e}", chunk.len()));
                }
            }
        }
        let _ = app.emit(
            "note-batch-progress",
            json!({"phase":"delete","done":done,"total":total,"failed":summary.failed}),
        );
    }
    collection::invalidate_snapshot_cache();
    let _ = app.emit("deck-refresh", json!({}));
    let _ = app.emit(
        "note-batch-progress",
        json!({"phase":"delete","done":total,"total":total,"failed":summary.failed,"finished":true}),
    );
    write_log(
        "按条件批量删除笔记",
        &truncate_chars(&condition_summary, 180),
        summary.deleted as i64,
        &format!(
            "已删除 {} 条 / 失败 {} 条 · 连带卡片 {} 张 · 备份 {}（含待删笔记明文快照 note_batch_deleted_notes.json）",
            summary.deleted,
            summary.failed,
            summary.cards,
            backup.display()
        ),
    );
    Ok(summary)
}

// —— 单元测试 ——

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        conn: Connection,
    }

    impl Fixture {
        fn new() -> Self {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(
                "CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                 CREATE TABLE notetypes (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                 CREATE TABLE notes (id INTEGER PRIMARY KEY, mid INTEGER NOT NULL, tags TEXT, flds TEXT, mod INTEGER);
                 CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER NOT NULL, did INTEGER NOT NULL, ord INTEGER DEFAULT 0, type INTEGER DEFAULT 0, queue INTEGER DEFAULT 0, reps INTEGER DEFAULT 0, lapses INTEGER DEFAULT 0, ivl INTEGER DEFAULT 0);",
            )
            .unwrap();
            conn.execute_batch(
                "INSERT INTO decks(id,name) VALUES (1,'DeckA'),(2,'DeckA::Sub'),(3,'DeckB');
                 INSERT INTO notetypes(id,name) VALUES (1,'问答'),(2,'填空');",
            )
            .unwrap();
            Fixture { conn }
        }

        fn add_note(
            &self,
            note_id: i64,
            mid: i64,
            tags: &str,
            flds: &str,
            mod_sec: i64,
            cards: &[(i64 /*did*/, i64 /*type*/, i64 /*queue*/, i64 /*reps*/, i64 /*lapses*/, i64 /*ivl*/)],
        ) {
            self.conn
                .execute(
                    "INSERT INTO notes(id,mid,tags,flds,mod) VALUES (?1,?2,?3,?4,?5)",
                    rusqlite::params![note_id, mid, format!(" {tags} "), flds, mod_sec],
                )
                .unwrap();
            for (i, c) in cards.iter().enumerate() {
                let cid = note_id + 100000 + i as i64;
                let (did, ctype, queue, reps, lapses, ivl) = *c;
                self.conn
                    .execute(
                        "INSERT INTO cards(id,nid,did,type,queue,reps,lapses,ivl) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                        rusqlite::params![cid, note_id, did, ctype, queue, reps, lapses, ivl],
                    )
                    .unwrap();
            }
        }
    }

    fn ms(date: &str) -> i64 {
        local_day_start_sec(date).unwrap() * 1000
    }

    fn ids(report: &NoteBatchReport) -> Vec<i64> {
        report.items.iter().map(|i| i.note_id).collect()
    }

    #[test]
    fn time_filter_created_modified_and_range() {
        let f = Fixture::new();
        // 2020-06-01 / 2021-06-01 / 2022-06-01 创建的笔记
        let n1 = ms("2020-06-01");
        let n2 = ms("2021-06-01");
        let n3 = ms("2022-06-01");
        f.add_note(n1, 1, "", "旧笔记\x1f答案", 1_700_000_000, &[(1, 0, 0, 0, 0, 0)]);
        f.add_note(n2, 1, "", "中笔记\x1f答案", 1_700_000_000, &[(1, 0, 0, 0, 0, 0)]);
        f.add_note(n3, 1, "", "新笔记\x1f答案", 1_700_000_000, &[(1, 0, 0, 0, 0, 0)]);

        // 创建时间早于 2022-01-01 → n1, n2
        let mut filter = NoteBatchFilter {
            before_date: Some("2022-01-01".into()),
            ..Default::default()
        };
        let rep = run_match(&f.conn, &filter, false).unwrap().report;
        assert_eq!(rep.matched_notes, 2);
        assert_eq!(ids(&rep), vec![n1, n2]);

        // 区间 2021-01-01 ~ 2022-01-01 → n2
        filter.after_date = Some("2021-01-01".into());
        let rep = run_match(&f.conn, &filter, false).unwrap().report;
        assert_eq!(ids(&rep), vec![n2]);

        // 修改时间早于 2023-01-01（所有 mod 都是 2023-11-14 → 不命中）
        let filter_mod = NoteBatchFilter {
            time_basis: Some("modified".into()),
            before_date: Some("2023-01-01".into()),
            ..Default::default()
        };
        let rep = run_match(&f.conn, &filter_mod, false).unwrap().report;
        assert_eq!(rep.matched_notes, 0);

        // 起始晚于截止 → 报错
        let bad = NoteBatchFilter {
            after_date: Some("2022-01-01".into()),
            before_date: Some("2021-01-01".into()),
            ..Default::default()
        };
        assert!(run_match(&f.conn, &bad, false).is_err());
    }

    #[test]
    fn keyword_modes_scope_regex_case_html() {
        let f = Fixture::new();
        let n1 = ms("2020-01-01");
        let n2 = ms("2020-01-02");
        let n3 = ms("2020-01-03");
        f.add_note(
            n1,
            1,
            "vue",
            "<div class=\"q\">Vue 的 <b>Ref</b> 是什么？</div>\u{1f}<div class=\"a\">响应式 API</div>",
            0,
            &[(1, 0, 0, 0, 0, 0)],
        );
        f.add_note(
            n2,
            1,
            "",
            "<div class=\"q\">React hooks</div>\u{1f}<div class=\"a\">useState 示例</div>",
            0,
            &[(1, 0, 0, 0, 0, 0)],
        );
        f.add_note(
            n3,
            1,
            "tagx",
            "<div class=\"q\">普通题</div>\u{1f}<div class=\"a\">含关键词 Vue 的答案</div>",
            0,
            &[(1, 0, 0, 0, 0, 0)],
        );

        // 包含任一（不区分大小写，去 HTML）：「vue」「hooks」→ n1, n2, n3（n3 答案中含 vue）
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["vue".into(), "hooks".into()],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(rep.matched_notes, 3);

        // 范围=正面：n3 背面含 vue 不算 → n1, n2
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["vue".into(), "hooks".into()],
                keyword_scope: Some("front".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1, n2]);

        // 包含全部：「vue」「响应式」→ n1
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["vue".into(), "响应式".into()],
                keyword_mode: Some("all".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1]);

        // 不包含 vue → n2
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["vue".into()],
                keyword_mode: Some("exclude".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n2]);

        // 正则 + 大小写敏感：^Vue → n1（n3 小写 vue 不命中）
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["^Vue".into()],
                keyword_regex: true,
                case_sensitive: true,
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1]);

        // 不去 HTML：匹配标签名 div 不命中任何；匹配 class= 命中 3 条
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["class=".into()],
                strip_html: Some(false),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(rep.matched_notes, 3);

        // 标签范围：tagx → n3；vue 标签 → n1
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["tagx".into()],
                keyword_scope: Some("tags".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n3]);

        // 非法正则报错
        assert!(run_match(
            &f.conn,
            &NoteBatchFilter {
                keywords: vec!["(".into()],
                keyword_regex: true,
                ..Default::default()
            },
            false
        )
        .is_err());
    }

    #[test]
    fn notetype_tags_states_review_lapses_deck_scope_exclude() {
        let f = Fixture::new();
        let n1 = ms("2020-01-01");
        let n2 = ms("2020-01-02");
        let n3 = ms("2020-01-03");
        // n1：DeckA 新卡，未学习，标签 a
        f.add_note(n1, 1, "a", "Q1\x1fA1", 0, &[(1, 0, 0, 0, 0, 0)]);
        // n2：DeckA::Sub 复习中，有复习且遗忘 3 次，标签 b
        f.add_note(
            n2,
            2,
            "b",
            "Q2\x1fA2",
            0,
            &[(2, 2, 2, 5, 3, 30), (2, 0, 0, 0, 0, 0)],
        );
        // n3：DeckB 已暂停 + 已埋藏，有复习 1 次，遗忘 1 次
        f.add_note(
            n3,
            1,
            "c",
            "Q3\x1fA3",
            0,
            &[(3, 2, -1, 1, 1, 10), (3, 0, -2, 0, 0, 0)],
        );

        // 牌组子树 DeckA → n1, n2
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                decks: Some(vec!["DeckA".into()]),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1, n2]);
        assert_eq!(rep.matched_cards, 3); // n2 有 2 张卡，整条笔记连带删除
        assert_eq!(rep.by_deck.iter().find(|d| d.key == "DeckA").unwrap().notes, 1);

        // 笔记类型 = 问答 → n1, n3
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                note_types: vec!["问答".into()],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1, n3]);

        // 标签包含 b → n2；排除 b → n1, n3
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                tags_any: vec!["b".into()],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n2]);
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                tags_exclude: vec!["B".into()],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1, n3]);

        // 卡片状态：已暂停 → n3；新卡 → n1, n2, n3（n3 的埋藏卡 type=0，任一卡满足）
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                card_states: vec!["suspended".into()],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n3]);
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                card_states: vec!["new".into()],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1, n2, n3]);

        // 从未学习 → n1；有复习记录 → n2, n3
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                review_filter: Some("never".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n1]);
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                review_filter: Some("reviewed".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n2, n3]);

        // 累计遗忘 ≥ 2 → n2（n3 只有 1）
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                min_lapses: Some(2),
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n2]);

        // 排除 ID：n1 → 只剩 n2, n3
        let rep = run_match(
            &f.conn,
            &NoteBatchFilter {
                before_date: Some("2021-01-01".into()),
                exclude_note_ids: vec![n1],
                ..Default::default()
            },
            false,
        )
        .unwrap()
        .report;
        assert_eq!(ids(&rep), vec![n2, n3]);
        assert_eq!(rep.excluded_notes, 1);
        assert_eq!(rep.total_before_exclude, 3);

        // 无有效条件（仅排除 ID）→ has_conditions 为 false
        assert!(!NoteBatchFilter {
            exclude_note_ids: vec![n1],
            ..Default::default()
        }
        .has_conditions());
    }

    #[test]
    fn report_aggregates_snapshot_and_options() {
        let f = Fixture::new();
        let n1 = ms("2020-01-01");
        let n2 = ms("2021-01-01");
        f.add_note(n1, 1, "t", "Q1\x1fA1", 111, &[(1, 0, 0, 0, 0, 0)]);
        f.add_note(n2, 2, "", "Q2\x1fA2", 222, &[(2, 2, 2, 4, 1, 15)]);

        let filter = NoteBatchFilter {
            before_date: Some("2022-01-01".into()),
            ..Default::default()
        };
        let data = run_match(&f.conn, &filter, true).unwrap();
        let rep = &data.report;
        assert_eq!(rep.matched_notes, 2);
        assert_eq!(rep.matched_cards, 2);
        assert!(!rep.truncated);
        assert_eq!(rep.oldest_created, Some(n1));
        assert_eq!(rep.newest_created, Some(n2));
        assert_eq!(rep.by_year.len(), 2);
        assert_eq!(rep.by_notetype.iter().find(|t| t.key == "问答").unwrap().notes, 1);
        assert_eq!(rep.by_notetype.iter().find(|t| t.key == "填空").unwrap().notes, 1);
        assert_eq!(rep.state_summary.new_cards, 1);
        assert_eq!(rep.state_summary.review_cards, 1);
        assert_eq!(rep.state_summary.reviewed_cards, 1);
        assert_eq!(rep.state_summary.never_reviewed_notes, 1);
        assert_eq!(rep.state_summary.reviewed_notes, 1);
        assert_eq!(rep.state_summary.lapses_total, 1);
        assert_eq!(rep.items[0].note_id, n1);
        assert_eq!(rep.items[0].front, "Q1");
        assert_eq!(rep.items[0].back, "A1");
        assert_eq!(data.ids, vec![n1, n2]);
        // 明文快照
        assert_eq!(data.snapshot_rows.len(), 2);
        assert_eq!(data.snapshot_rows[0].fields, vec!["Q1", "A1"]);
        assert_eq!(data.snapshot_rows[0].modified_at, Some(111));

        // 选项接口
        let opts = options_from_conn(&f.conn).unwrap();
        assert_eq!(opts.total_notes, 2);
        assert_eq!(opts.oldest_created, Some(n1));
        assert_eq!(opts.newest_created, Some(n2));
        assert_eq!(opts.note_types.len(), 2);
        assert_eq!(opts.note_types[0].notes, 1);
    }

    #[test]
    fn has_conditions_matrix_and_bad_inputs() {
        assert!(!NoteBatchFilter::default().has_conditions());
        assert!(NoteBatchFilter {
            keywords: vec!["x".into()],
            ..Default::default()
        }
        .has_conditions());
        assert!(NoteBatchFilter {
            before_date: Some("2025-01-01".into()),
            ..Default::default()
        }
        .has_conditions());
        assert!(NoteBatchFilter {
            review_filter: Some("never".into()),
            ..Default::default()
        }
        .has_conditions());
        assert!(NoteBatchFilter {
            min_lapses: Some(1),
            ..Default::default()
        }
        .has_conditions());
        assert!(NoteBatchFilter {
            decks: Some(vec!["DeckA".into()]),
            ..Default::default()
        }
        .has_conditions());
        assert!(!NoteBatchFilter {
            review_filter: Some("any".into()),
            min_lapses: Some(0),
            keywords: vec!["  ".into()],
            ..Default::default()
        }
        .has_conditions());

        let f = Fixture::new();
        assert!(run_match(
            &f.conn,
            &NoteBatchFilter {
                keyword_mode: Some("bogus".into()),
                keywords: vec!["a".into()],
                ..Default::default()
            },
            false
        )
        .is_err());
        assert!(run_match(
            &f.conn,
            &NoteBatchFilter {
                before_date: Some("2025-13-99".into()),
                ..Default::default()
            },
            false
        )
        .is_err());
        assert!(run_match(
            &f.conn,
            &NoteBatchFilter {
                decks: Some(vec!["NotExist".into()]),
                ..Default::default()
            },
            false
        )
        .is_err());
    }
}
