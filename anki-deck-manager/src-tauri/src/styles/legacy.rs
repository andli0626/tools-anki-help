//! 历史笔记只读扫描：统计候选历史类型（MarginNote 等）中各类「兼容层要修复的历史形态」命中数，
//! 让「一键替换」在替换前就能告诉用户本次会修复多少条历史笔记的哪些问题。
//!
//! 只读：仅对快照连接执行 `SELECT mid, flds FROM notes`；结果按 `col.mod` 进程内缓存。

use crate::styles::detect::TypeInfo;
use crate::styles::scope::{self, ScopeReq};
use regex::Regex;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// 候选历史类型的字段名（MarginNote 系导出字段），或类型名含 `marginnote`。
const CANDIDATE_FIELDS: &[&str] = &["MNLink", "ClozeFront", "TextFront", "MNMindMap", "Remarks"];

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LegacyPatterns {
    /// 题/答正文里的 `class="b"`（被默认 CSS 的 `.b` 辅助信息样式误伤）
    pub b_conflict: i64,
    /// 任意 `<a>` 链接
    pub anchors: i64,
    /// `marginnote3app://` 来源链接
    pub mnapp_links: i64,
    /// 内联 style 里的 `font-size`
    pub inline_font_size: i64,
    /// 内联 style 里的 `color`
    pub inline_color: i64,
    /// 内联 style 里的 `background`
    pub inline_bg: i64,
    /// `<font>` 标签
    pub font_tag: i64,
    /// 旧容器：`mbooks-*` 类名或 `class="section"`
    pub old_container: i64,
    /// `<img>` 标签
    pub images: i64,
    /// `<img class="c">` 思维导图
    pub img_class_c: i64,
    /// 含 cloze 标记 `{{cN::`
    pub cloze_markup: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyTypeStat {
    pub name: String,
    pub note_count: i64,
    pub patterns: LegacyPatterns,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LegacyScan {
    /// 扫描的候选类型数
    pub candidate_types: usize,
    /// 扫描的候选类型笔记数
    pub scanned_notes: i64,
    /// 命中任一历史形态的笔记数（去重）
    pub affected_notes: i64,
    pub patterns: LegacyPatterns,
    /// 按受影响笔记数/笔记数排序的候选类型明细（最多 12 个）
    pub types: Vec<LegacyTypeStat>,
    /// 无笔记且模板不含 `.sheet` 的历史类型数
    pub empty_history_types: usize,
    /// 含 cloze 标记的笔记数
    pub cloze_notes: i64,
    pub compat_version: u32,
    pub compat_enabled: bool,
    pub elapsed_ms: u64,
}

struct Patterns {
    b: Regex,
    anchor: Regex,
    mnapp: Regex,
    fs: Regex,
    color: Regex,
    bg: Regex,
    font: Regex,
    container: Regex,
    img: Regex,
    img_c: Regex,
    cloze: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        b: Regex::new(r#"class\s*=\s*["']b["']"#).unwrap(),
        anchor: Regex::new(r"<a\s").unwrap(),
        mnapp: Regex::new(r"marginnote3app://").unwrap(),
        fs: Regex::new(r#"(?i)style\s*=\s*["'][^"']*font-size"#).unwrap(),
        color: Regex::new(r#"(?i)style\s*=\s*["'][^"']*color\s*:"#).unwrap(),
        bg: Regex::new(r#"(?i)style\s*=\s*["'][^"']*background"#).unwrap(),
        font: Regex::new(r"(?i)<font\b").unwrap(),
        container: Regex::new(r#"(?i)mbooks-|class\s*=\s*["']section["']"#).unwrap(),
        img: Regex::new(r"(?i)<img\b").unwrap(),
        img_c: Regex::new(r#"(?i)<img\b[^>]*class\s*=\s*["']c["']"#).unwrap(),
        cloze: Regex::new(r"\{\{c\d+::").unwrap(),
    })
}

fn is_candidate(t: &TypeInfo) -> bool {
    t.fields.iter().any(|f| CANDIDATE_FIELDS.iter().any(|c| c == f))
        || t.name.to_lowercase().contains("marginnote")
}

/// 对快照连接执行只读扫描（不缓存）。`totals` 为各类型笔记总数。
pub fn scan_conn(
    conn: &rusqlite::Connection,
    types: &[TypeInfo],
    totals: &HashMap<i64, i64>,
    compat_enabled: bool,
) -> Result<LegacyScan, String> {
    let t0 = Instant::now();
    let p = patterns();
    let cand: HashMap<i64, &TypeInfo> = types.iter().filter(|t| is_candidate(t)).map(|t| (t.id, t)).collect();
    let mut total = LegacyPatterns::default();
    let mut per: HashMap<i64, LegacyPatterns> = HashMap::new();
    let mut scanned_notes = 0i64;
    let mut affected_notes = 0i64;

    let mut stmt = conn
        .prepare("SELECT mid, flds FROM notes")
        .map_err(|e| format!("读取笔记失败：{e}"))?;
    let mut rows = stmt.query([]).map_err(|e| format!("读取笔记失败：{e}"))?;
    while let Some(r) = rows.next().map_err(|e| format!("读取笔记失败：{e}"))? {
        let mid: i64 = r.get(0).map_err(|e| e.to_string())?;
        if !cand.contains_key(&mid) {
            continue;
        }
        let flds: String = r.get(1).map_err(|e| e.to_string())?;
        scanned_notes += 1;
        let mut hit = LegacyPatterns::default();
        let mut any = false;
        for field in flds.split('\u{1f}') {
            if field.is_empty() {
                continue;
            }
            macro_rules! mark {
                ($slot:expr, $re:expr) => {
                    if $slot == 0 && $re.is_match(field) {
                        $slot = 1;
                    }
                };
            }
            mark!(hit.b_conflict, p.b);
            mark!(hit.anchors, p.anchor);
            mark!(hit.mnapp_links, p.mnapp);
            mark!(hit.inline_font_size, p.fs);
            mark!(hit.inline_color, p.color);
            mark!(hit.inline_bg, p.bg);
            mark!(hit.font_tag, p.font);
            mark!(hit.old_container, p.container);
            mark!(hit.images, p.img);
            mark!(hit.img_class_c, p.img_c);
            mark!(hit.cloze_markup, p.cloze);
        }
        macro_rules! accum {
            ($($f:ident),*) => {
                $(
                    if hit.$f > 0 {
                        total.$f += 1;
                        any = true;
                    }
                )*
            };
        }
        accum!(
            b_conflict,
            anchors,
            mnapp_links,
            inline_font_size,
            inline_color,
            inline_bg,
            font_tag,
            old_container,
            images,
            img_class_c,
            cloze_markup
        );
        if any {
            affected_notes += 1;
        }
        let e = per.entry(mid).or_default();
        macro_rules! per_accum {
            ($($f:ident),*) => {
                $(
                    if hit.$f > 0 { e.$f += 1; }
                )*
            };
        }
        per_accum!(
            b_conflict,
            anchors,
            mnapp_links,
            inline_font_size,
            inline_color,
            inline_bg,
            font_tag,
            old_container,
            images,
            img_class_c,
            cloze_markup
        );
    }

    let mut type_stats: Vec<LegacyTypeStat> = cand
        .keys()
        .map(|mid| {
            let t = cand[mid];
            LegacyTypeStat {
                name: t.name.clone(),
                note_count: totals.get(mid).copied().unwrap_or(0),
                patterns: per.remove(mid).unwrap_or_default(),
            }
        })
        .collect();
    type_stats.sort_by(|a, b| b.note_count.cmp(&a.note_count).then(a.name.cmp(&b.name)));
    type_stats.truncate(12);

    let empty_history_types = types
        .iter()
        .filter(|t| totals.get(&t.id).copied().unwrap_or(0) <= 0 && !(t.q_sheet && t.a_sheet))
        .count();

    Ok(LegacyScan {
        candidate_types: cand.len(),
        scanned_notes,
        affected_notes,
        cloze_notes: total.cloze_markup,
        patterns: total,
        types: type_stats,
        empty_history_types,
        compat_version: crate::styles::compat::COMPAT_VERSION,
        compat_enabled,
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

/// 进程内缓存：按 (col.mod, notes 行数, compat 版本) 失效。
fn cache() -> &'static Mutex<Option<(i64, i64, u32, LegacyScan)>> {
    static C: OnceLock<Mutex<Option<(i64, i64, u32, LegacyScan)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// 公开入口：从当前快照扫描（带缓存）。
pub fn scan_cached(compat_enabled: bool) -> Result<LegacyScan, String> {
    let snap = crate::collection::snapshot()?;
    let col_mod: i64 = snap.conn.query_row("SELECT mod FROM col", [], |r| r.get(0)).unwrap_or_default();
    let notes_rows: i64 = snap
        .conn
        .query_row("SELECT COUNT(*) FROM notes", [], |r| r.get::<_, i64>(0))
        .unwrap_or_default();
    if let Some((m, n, v, s)) = cache().lock().ok().and_then(|g| g.clone()) {
        if m == col_mod && n == notes_rows && v == crate::styles::compat::COMPAT_VERSION {
            let mut out = s;
            out.compat_enabled = compat_enabled;
            out.elapsed_ms = 0;
            return Ok(out);
        }
    }
    let types = scope::load_type_infos(&snap.conn)?;
    let sc = scope::compute_scope(&snap.conn, &ScopeReq::all())?;
    let scan = scan_conn(&snap.conn, &types, &sc.totals_by_mid, compat_enabled)?;
    if let Ok(mut g) = cache().lock() {
        *g = Some((col_mod, notes_rows, crate::styles::compat::COMPAT_VERSION, scan.clone()));
    }
    Ok(scan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regexes() -> (&'static Regex, &'static Regex, &'static Regex, &'static Regex) {
        let p = patterns();
        (&p.b, &p.fs, &p.mnapp, &p.bg)
    }

    #[test]
    fn patterns_match_marginnote_forms() {
        let (b, fs, mnapp, bg) = regexes();
        assert!(b.is_match(r#"<div class="b"  >正文</div>"#));
        assert!(b.is_match(r#"<div class='b'>正文</div>"#));
        assert!(!b.is_match(r#"class="big""#));
        // MarginNote 导出的内联样式等号两侧可带空格
        assert!(fs.is_match(r#"<a href = "x" style = "font-size:70%;margin-left: 10px;">"#));
        assert!(mnapp.is_match(r#"href = "marginnote3app://note/ABC""#));
        assert!(bg.is_match(r#"<span style="background-color: rgb(255,255,255);">"#));
    }
}