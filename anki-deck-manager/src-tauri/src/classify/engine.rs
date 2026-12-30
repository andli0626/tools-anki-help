//! 分类调整：只读快照扫描、规则匹配与预览内核。

use super::ledger;
use super::rules::{apply_deck_rename_to_rule_set, remap_deck_prefix, validate_rule_set, KEEP_TARGET};
use super::*;
use crate::collection;
use regex::Regex;
use rusqlite::params_from_iter;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::sync::{Mutex, OnceLock};

/// 解析器语义版本：解析逻辑变化时递增，使 scan_cache 自动失效。
pub const PARSER_VERSION: &str = "rich-v3-stem-20261230";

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

fn unescape_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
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
    unescape_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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

/// 判断某个元信息标记的值是否符合该字段的形态（避免把正文中部的「生成：示例」误当尾巴截断）。
fn meta_value_looks_valid(name: &str, value: &str) -> bool {
    let v = value.trim();
    if v.is_empty() || v.chars().count() > 120 {
        return false;
    }
    let starts_digit4 = v.chars().take(4).all(|c| c.is_ascii_digit()) && v.chars().count() >= 4;
    match name {
        "分类" => v.chars().count() <= 40 && !v.contains(|c: char| "。！？!?；;".contains(c)),
        "生成时间" | "生成日期" | "日期" => starts_digit4 || v.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false),
        "生成" => starts_digit4,
        "来源" | "出处" => !v.contains(|c: char| "。！？!?".contains(c)),
        _ => false,
    }
}

/// 只剥掉答案**尾部连续**的元信息块（「… 分类：xxx 生成：xxx 来源：xxx」），
/// 不误伤正文中部的「生成：示例」等普通文本。从最后一个标记向前逐块验证形态。
fn strip_answer_meta(answer: &str) -> String {
    static EXT_RE: OnceLock<Regex> = OnceLock::new();
    let re = EXT_RE.get_or_init(|| {
        Regex::new(r"(?:^|\s)(分类|生成时间|生成日期|生成|来源|出处|日期)\s*[:：]").unwrap()
    });
    let matches: Vec<(usize, usize, String)> = re
        .captures_iter(answer)
        .map(|c| {
            let m = c.get(0).unwrap();
            // 记录标记自身起点（跳过前导空白）
            let name = c[1].to_string();
            let lead = if answer[m.start()..].chars().next().map(|c| c.is_whitespace()).unwrap_or(false) { 1 } else { 0 };
            (m.start() + lead, m.end(), name)
        })
        .collect();
    if matches.is_empty() {
        return answer.trim_end().to_string();
    }
    let mut cut: Option<usize> = None;
    for idx in (0..matches.len()).rev() {
        let (mstart, vstart, ref name) = matches[idx];
        let vend = if idx + 1 < matches.len() { matches[idx + 1].0 } else { answer.len() };
        let value = &answer[vstart..vend];
        if !meta_value_looks_valid(name, value) {
            break;
        }
        cut = Some(mstart);
    }
    match cut {
        Some(pos) => answer[..pos].trim_end().to_string(),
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
        || l == "textfront"
        || l == "clozefront"
        || l == "q"
        || l.starts_with("question")
}

fn name_is_answer_primary(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("背面")
        || l.contains("答案")
        || l == "答"
        || l == "answer"
        || l == "back"
        || l.ends_with("back")
        || l.starts_with("back extra")
        || l == "a"
}

fn name_is_answer(n: &str) -> bool {
    name_is_answer_primary(n) || name_is_answer_secondary(n)
}

fn name_is_answer_secondary(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("解析") || l.contains("参考分析") || l.contains("解析补充")
}

/// 题干字段优先级：正面/题干/问题/问题文本/Front/Question/Text 优先，
/// 避免「标题/书名/备注」等字段抢题干；数值越小越优先。
fn q_field_priority(n: &str) -> i32 {
    let l = norm_name(n);
    if l == "正面" || l == "front" || l.starts_with("question") || l == "问题文本" {
        return 0;
    }
    if l == "clozefront" || l == "textfront" {
        return 1;
    }
    if l == "题干" || l == "问题" || l == "text" || l == "正文" {
        return 1;
    }
    if l == "问" || l == "q" {
        return 2;
    }
    if l.contains("题干") || l.contains("问题") || l.contains("正面") {
        return 3;
    }
    9
}

/// 答案字段优先级：背面/答案/Answer/Back 优先于 解析/参考分析/解析补充。
fn a_field_priority(n: &str) -> i32 {
    if name_is_answer_primary(n) {
        return if norm_name(n) == "背面" || norm_name(n) == "答案" || norm_name(n) == "answer" || norm_name(n) == "back" { 0 } else { 1 };
    }
    if name_is_answer_secondary(n) {
        return 2;
    }
    9
}

fn name_is_meta(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("分类")
        || l.contains("来源")
        || l.contains("出处")
        || l.contains("生成")
        || l.contains("日期")
        || l.contains("备注")
        || l.contains("remark")
        || l == "category"
        || l == "source"
        || l == "url"
        || l == "link"
        || l == "mnlink"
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
/// 字段索引选择：供生产 `parse_note_fields` 与富文本解析 `parse_note_fields_rich` 共用，
/// 保证两者选出的题干/答案字段下标完全一致。
fn resolve_q_a_indices(cleaned: &[String], field_names: &[String]) -> (Option<usize>, Option<usize>) {
    let n = cleaned.len();
    let has_names = field_names.len() == n && n > 0;
    let mut q_idx: Option<usize> = None;
    let mut a_idx: Option<usize> = None;

    if has_names {
        // 显式字段名优先级（不依赖字段顺序）：标题/书名/备注等不会被当作题干
        q_idx = (0..n)
            .filter(|&i| {
                !cleaned[i].trim().is_empty()
                    && name_is_question(&field_names[i])
                    && !name_is_category(&field_names[i])
                    && !name_is_answer_primary(&field_names[i])
            })
            .min_by_key(|&i| (q_field_priority(&field_names[i]), i));
        if q_idx.is_none() {
            q_idx = (0..n)
                .filter(|&i| {
                    let t = cleaned[i].trim();
                    !t.is_empty()
                        && !name_is_category(&field_names[i])
                        && !name_is_meta(&field_names[i])
                        && !name_is_answer(&field_names[i])
                        && !is_meta_only(t)
                })
                .min_by_key(|&i| (q_field_priority(&field_names[i]), i));
        }
        // 答案：背面/答案 优先于 解析；同优先级按字段顺序
        a_idx = (0..n)
            .filter(|&i| {
                Some(i) != q_idx
                    && !cleaned[i].trim().is_empty()
                    && name_is_answer(&field_names[i])
                    && !name_is_meta(&field_names[i])
            })
            .min_by_key(|&i| (a_field_priority(&field_names[i]), i));
        if a_idx.is_none() {
            a_idx = (0..n)
                .filter(|&i| {
                    let t = cleaned[i].trim();
                    Some(i) != q_idx
                        && !t.is_empty()
                        && !name_is_category(&field_names[i])
                        && !name_is_meta(&field_names[i])
                        && !name_is_answer(&field_names[i])
                        && !is_meta_only(t)
                })
                .min_by_key(|&i| i);
        }
    } else {
        let content: Vec<usize> = (0..n)
            .filter(|&i| !cleaned[i].trim().is_empty() && !is_meta_only(&cleaned[i]))
            .collect();
        q_idx = content.first().copied();
        a_idx = content.get(1).copied();
    }
    if q_idx.is_none() {
        q_idx = (0..n).find(|&i| !cleaned[i].trim().is_empty());
    }
    (q_idx, a_idx)
}

pub(crate) fn parse_note_fields(flds: &str, field_names: &[String]) -> ParsedFields {
    let raw_parts: Vec<&str> = flds.split('\u{1f}').collect();
    let raw_join = raw_parts.join("\n");
    let cleaned: Vec<String> = raw_parts.iter().map(|p| strip_tags_entities(p)).collect();
    let n = raw_parts.len();

    let mut category = String::new();
    if field_names.len() == n && n > 0 {
        if let Some(i) =
            (0..n).find(|&i| name_is_category(&field_names[i]) && !cleaned[i].trim().is_empty())
        {
            category = cleaned[i].trim().to_string();
        }
    }
    let (q_idx, a_idx) = resolve_q_a_indices(&cleaned, field_names);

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

/// 富文本解析结果：在生产 `ParsedFields` 之外，额外保留题干行结构并切出「题干主干（stem）」与选项区。
/// 注意：生产 `parse_note_fields` 会把 `<br>`/块标签折叠成空格，导致选项与题干混在同一行，
/// 因此 `stem` 必须先对原始题干字段做换行还原，再切掉选项区与尾部元信息，供 schema v2 `stem_regex` 使用。
#[derive(Debug, Clone, PartialEq)]
pub struct RichParsedFields {
    pub legacy: ParsedFields,
    /// 去掉题型标签、选项区与尾部元信息后的题干主干（可含多行题干原文换行）
    pub stem: String,
    /// 识别出的题型（单选题/多选题/填空题/判断题/问答题 等；无则为空串）
    pub card_kind: String,
    /// 切出的选项区文本（未识别到 A+B 成对选项时为空串）
    pub options: String,
    pub has_options: bool,
    /// 显式来源字段或 `来源：…` 提取出的来源文本
    pub source_text: String,
    /// 去掉被吞入的「生成：/来源：」尾巴后的干净分类（供 schema v2 category_regex 使用）
    pub clean_category: String,
    /// 书名/章节字段（若笔记类型提供；供明细展示与筛选）
    pub book: String,
    pub chapter: String,
}

fn html_to_lines(raw: &str) -> String {
    static BR_BLOCK: OnceLock<Regex> = OnceLock::new();
    let re = BR_BLOCK.get_or_init(|| {
        Regex::new(r"(?i)<br\s*/?>|</?(?:div|p|li|tr|h[1-6]|section|blockquote)\b[^>]*>").unwrap()
    });
    let marked = re.replace_all(raw, "\n");
    let mut out = String::with_capacity(marked.len());
    let mut in_tag = false;
    for ch in marked.chars() {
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
    unescape_entities(&out)
        .split('\n')
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn opt_a_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)(?:^|\s|[？?。.!！:：])\s*(?P<a>A\s*(?:[、．)]|[.])\s*|（\s*A\s*）\s*|\(\s*A\s*\)\s*)").unwrap()
    })
}

fn opt_b_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?m)(?:^|\s|[？?。.!！:：])\s*(?:B\s*(?:[、．)]|[.])\s*|（\s*B\s*）\s*|\(\s*B\s*\)\s*)").unwrap()
    })
}

fn stem_gen_tail_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?:^|\s)(?:生成时间|生成日期|生成)\s*[:：]\s*20\d\d").unwrap())
}

fn kind_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(单选题|多选题|填空题|判断题|问答题|简答题|代码题|论述题|选择题)\s*[:：]?\s*").unwrap())
}

fn name_is_source(n: &str) -> bool {
    let l = norm_name(n);
    l.contains("来源")
        || l.contains("出处")
        || l.contains("book")
        || l == "source"
        || l == "url"
        || l == "link"
}

/// 按生产同一题干字段下标，解析出保留换行的题干、无选项题干主干、选项与来源。
pub fn parse_note_fields_rich(flds: &str, field_names: &[String]) -> RichParsedFields {
    let legacy = parse_note_fields(flds, field_names);
    let raw_parts: Vec<&str> = flds.split('\u{1f}').collect();
    let raw_join = raw_parts.join("\n");
    let cleaned: Vec<String> = raw_parts.iter().map(|p| strip_tags_entities(p)).collect();
    let (q_idx, _) = resolve_q_a_indices(&cleaned, field_names);
    let q_raw = q_idx.map(|i| raw_parts[i]).unwrap_or("");
    let lines_text = html_to_lines(q_raw);

    // 丢掉独立成行的分类/生成/来源元信息行与从“答案：/解析：”开始的答案混入行
    static META_LINE_RE: OnceLock<Regex> = OnceLock::new();
    static ANS_LINE_RE: OnceLock<Regex> = OnceLock::new();
    static CAPTION_LINE_RE: OnceLock<Regex> = OnceLock::new();
    let meta_line_re = META_LINE_RE.get_or_init(|| {
        Regex::new(r"^(?:分类|生成时间|生成日期|生成|来源|出处)\s*[:：]").unwrap()
    });
    let ans_line_re = ANS_LINE_RE
        .get_or_init(|| Regex::new(r"^(?:正确答案|答案|解析)\s*[:：]").unwrap());
    // 图注行（HTML <div class="figure">/<span class="hint"> 剥标签后独立成行）：
    // 只匹配明确图注前缀（如「原文图07：」「原文图：」「自绘：」「专题图：」「图注：」），
    // 不匹配「看图：」「图1.3中…」等真实题干问法。
    let caption_line_re = CAPTION_LINE_RE.get_or_init(|| {
        Regex::new(r"^(?:原文配图|原文图|专题图|自绘|图注)\s*(?:[0-9]+(?:[.\-][0-9]+)*|图\s*[0-9]+)?\s*[:：]").unwrap()
    });
    let mut kept_lines: Vec<&str> = Vec::new();
    for line in lines_text.split('\n') {
        let lt = line.trim();
        if meta_line_re.is_match(lt) {
            continue;
        }
        if caption_line_re.is_match(lt) {
            continue;
        }
        if !kept_lines.is_empty() && ans_line_re.is_match(lt) {
            break;
        }
        kept_lines.push(line);
    }
    let mut joined = kept_lines.join("\n");
    if let Some(m) = stem_gen_tail_re().find(&joined) {
        joined = joined[..m.start()].trim_end().to_string();
    }

    // 选项切点：第一个后面能再找到 B 选项的 A 选项标记；兼容单行内联选项与多行选项
    let mut cut_pos: Option<usize> = None;
    for caps in opt_a_re().captures_iter(&joined) {
        let m = caps.get(0).unwrap();
        let after = &joined[m.end()..];
        if opt_b_re().is_match(after) {
            // 切到 A 标记本身（保留题干末尾的问号/句号等标点）
            cut_pos = caps.name("a").map(|g| g.start()).or(Some(m.start()));
            break;
        }
    }
    let (mut stem, options, has_options) = match cut_pos {
        Some(pos) => {
            let opt_raw = joined[pos..].trim();
            let opt_clean = match meta_marker_re().find(opt_raw) {
                Some(m) => opt_raw[..m.start()].trim_end().to_string(),
                None => opt_raw.to_string(),
            };
            (joined[..pos].trim().to_string(), opt_clean, true)
        }
        None => (joined.trim().to_string(), String::new(), false),
    };

    let mut card_kind = String::new();
    if let Some(c) = kind_prefix_re().captures(&stem) {
        card_kind = c[1].to_string();
        stem = stem[c.get(0).unwrap().end()..].trim().to_string();
    }

    let mut source_text = String::new();
    if field_names.len() == raw_parts.len() {
        for (i, name) in field_names.iter().enumerate() {
            if name_is_source(name) {
                let mut vt = strip_tags_entities(raw_parts[i]).trim().to_string();
                for p in ["来源：", "来源:", "出处：", "出处:"] {
                    if let Some(rest) = vt.strip_prefix(p) {
                        vt = rest.trim().to_string();
                        break;
                    }
                }
                if !vt.is_empty() && !vt.starts_with("生成：") {
                    source_text = if source_text.is_empty() {
                        vt
                    } else {
                        format!("{} | {}", source_text, vt)
                    };
                }
            }
        }
    }
    if source_text.is_empty() {
        static SRC_RE: OnceLock<Regex> = OnceLock::new();
        let re = SRC_RE.get_or_init(|| Regex::new(r"来源\s*[:：]\s*([^<\n\r}]+)").unwrap());
        if let Some(c) = re.captures(&raw_join) {
            source_text = strip_tags_entities(&c[1]).trim().to_string();
        }
    }

    static CAT_PREFIX_RE: OnceLock<Regex> = OnceLock::new();
    let cat_prefix_re = CAT_PREFIX_RE.get_or_init(|| Regex::new(r"(?i)^(?:分类|category)\s*[:：]\s*").unwrap());
    let cat_body = cat_prefix_re.replace(legacy.category.trim(), "").to_string();
    let clean_category = match meta_marker_re().find(&cat_body) {
        Some(m) if m.start() == 0 => String::new(),
        Some(m) => cat_body[..m.start()].trim_end().to_string(),
        None => cat_body.trim().to_string(),
    };

    let mut book = String::new();
    let mut chapter = String::new();
    if field_names.len() == raw_parts.len() {
        for (i, name) in field_names.iter().enumerate() {
            let l = norm_name(name);
            let vt = cleaned[i].trim().to_string();
            if vt.is_empty() {
                continue;
            }
            if book.is_empty() && (l.contains("书名") || l == "书" || l.contains("book")) {
                book = vt;
            } else if chapter.is_empty() && (l.contains("章节") || l.contains("chapter") || l == "章") {
                chapter = vt;
            }
        }
    }

    RichParsedFields {
        legacy,
        stem,
        card_kind,
        options,
        has_options,
        source_text,
        clean_category,
        book,
        chapter,
    }
}

/// 兼容旧测试入口：返回（题干, 答案），按无字段名规则解析。
#[cfg(test)]
fn pick_q_a(flds: &str) -> (String, String) {
    let p = parse_note_fields(flds, &[]);
    (p.question, p.answer)
}

/// 按笔记类型 ID 读取字段名（来自 col.models JSON 的 flds[].name，顺序即 ord）。
pub(crate) fn load_field_names(conn: &rusqlite::Connection) -> HashMap<i64, Vec<String>> {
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

pub(crate) fn load_note_types(conn: &rusqlite::Connection) -> HashMap<i64, String> {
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

pub(crate) struct CompiledRule {
    pub(crate) rule: Rule,
    /// schema_version >= 2：category_regex 匹配 clean_category，full 文本用 stem+clean_category+answer
    v2_mode: bool,
    deck_re: Option<Regex>,
    cat_re: Option<Regex>,
    q_re: Option<Regex>,
    stem_re: Option<Regex>,
    text_re: Option<Regex>,
    excl_re: Option<Regex>,
    nt_re: Option<Regex>,
    excl_stem_re: Option<Regex>,
    excl_cat_re: Option<Regex>,
    tags_any: Vec<String>,
    tags_all: Vec<String>,
    exclude_deck_prefixes: Vec<String>,
    source_deck_prefixes: Vec<String>,
    stem_terms_any: Vec<String>,
    stem_context_all: Vec<Vec<String>>,
    exclude_stem_terms: Vec<String>,
    excl_scope: String,
}

fn opt_re(pat: &str) -> Result<Option<Regex>, String> {
    if pat.trim().is_empty() {
        Ok(None)
    } else {
        Regex::new(pat).map(Some).map_err(|e| e.to_string())
    }
}

pub(crate) fn compile_rules(rs: &RuleSet) -> Result<Vec<CompiledRule>, String> {
    let mut out = Vec::new();
    for r in &rs.rules {
        if !r.enabled {
            continue;
        }
        let m = &r.match_rule;
        let scope = m.exclude_regex_scope.trim().to_lowercase();
        out.push(CompiledRule {
            rule: r.clone(),
            v2_mode: rs.schema_version >= 2,
            deck_re: opt_re(&m.deck_regex)?,
            cat_re: opt_re(&m.category_regex)?,
            q_re: opt_re(&m.question_regex)?,
            stem_re: opt_re(&m.stem_regex)?,
            text_re: opt_re(&m.text_regex)?,
            excl_re: opt_re(&m.exclude_regex)?,
            nt_re: opt_re(&m.note_type_regex)?,
            excl_stem_re: opt_re(&m.exclude_stem_regex)?,
            excl_cat_re: opt_re(&m.exclude_category_regex)?,
            tags_any: m.tags_any.iter().map(|t| t.trim().to_lowercase()).collect(),
            tags_all: m.tags_all.iter().map(|t| t.trim().to_lowercase()).collect(),
            exclude_deck_prefixes: m.exclude_deck_prefixes.clone(),
            source_deck_prefixes: m.source_deck_prefixes.clone(),
            stem_terms_any: m.stem_terms_any.iter().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect(),
            stem_context_all: m
                .stem_context_all
                .iter()
                .map(|g| g.split('|').map(|a| a.trim().to_lowercase()).filter(|a| !a.is_empty()).collect::<Vec<_>>())
                .filter(|g| !g.is_empty())
                .collect(),
            exclude_stem_terms: m.exclude_stem_terms.iter().map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect(),
            excl_scope: if scope.is_empty() { "full".into() } else { scope },
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RuleCheck {
    pub matched: bool,
    pub excluded: bool,
    pub exclude_hit: Option<String>,
    pub reason: String,
    pub signals: Vec<&'static str>,
}

fn hit_snippet(text: &str, start: usize, end: usize) -> String {
    let cs: Vec<char> = text.chars().collect();
    // byte 偏移转字符窗口：足够用于 UI 展示命中位置附近 24 字
    let byte_to_char = |b: usize| text[..b.min(text.len())].chars().count();
    let cstart = byte_to_char(start).min(cs.len());
    let cend = byte_to_char(end).min(cs.len());
    let a = cstart.saturating_sub(12);
    let b = (cend + 12).min(cs.len());
    let mut out: String = cs[a..b].iter().collect();
    if a > 0 {
        out.insert(0, '…');
    }
    if b < cs.len() {
        out.push('…');
    }
    out.replace('\n', " ")
}

fn tag_hit(pat: &str, tags: &HashSet<String>) -> bool {
    if let Some(prefix) = pat.strip_suffix("::") {
        let p_colon = format!("{}::", prefix);
        tags.iter().any(|t| t == prefix || t.starts_with(&p_colon))
    } else if let Some(prefix) = pat.strip_suffix('*') {
        tags.iter().any(|t| t.starts_with(prefix))
    } else {
        tags.contains(pat)
    }
}

fn term_in(lower_haystack: &str, term: &str) -> bool {
    !term.is_empty() && lower_haystack.contains(term)
}

pub(crate) struct NoteCtx {
    pub(crate) deck_ui: String,
    pub(crate) category: String,
    pub(crate) question: String,
    pub(crate) answer: String,
    pub(crate) note_type: String,
    pub(crate) tags_lower: HashSet<String>,
    /// 题干主干（schema v2 使用）
    pub(crate) stem: String,
    /// 去掉被吞入元信息后的干净分类
    pub(crate) clean_category: String,
    /// 选项区文本
    pub(crate) options: String,
}

impl NoteCtx {
    fn qt(&self) -> String {
        format!("{}\n{}", self.question, self.category)
    }
    fn full_legacy(&self) -> String {
        format!("{}\n{}\n{}", self.question, self.category, self.answer)
    }
    fn full_v2(&self) -> String {
        format!("{}\n{}\n{}", self.stem, self.clean_category, self.answer)
    }
    fn cat_text<'a>(&'a self, c: &CompiledRule) -> &'a str {
        if c.v2_mode {
            &self.clean_category
        } else {
            &self.category
        }
    }
    pub(crate) fn matches(&self, c: &CompiledRule) -> bool {
        self.check(c).matched
    }

    /// 返回完整可解释检查结果（命中/被排除/首个未满足条件/命中信号）。
    pub(crate) fn check(&self, c: &CompiledRule) -> RuleCheck {
        let mut signals: Vec<&'static str> = Vec::new();
        let m = &c.rule.match_rule;
        let mut fail = |label: String| RuleCheck { matched: false, excluded: false, exclude_hit: None, reason: label, signals: Vec::new() };

        // 规则级牌组作用域（来源轴）
        if !c.exclude_deck_prefixes.is_empty() && is_protected(&self.deck_ui, &c.exclude_deck_prefixes) {
            return fail(format!("当前牌组位于规则排除前缀内（{}）", self.deck_ui));
        }
        if !c.source_deck_prefixes.is_empty() && !is_protected(&self.deck_ui, &c.source_deck_prefixes) {
            return fail(format!("来源轴不满足：当前牌组「{}」不在限定来源前缀内", self.deck_ui));
        }
        if let Some(re) = &c.deck_re {
            if !re.is_match(&self.deck_ui) {
                return fail("未满足：当前牌组正则".into());
            }
            signals.push("当前牌组");
        }
        let cat_text = self.cat_text(c);
        if let Some(re) = &c.cat_re {
            if !re.is_match(cat_text) {
                return fail("未满足：分类正则".into());
            }
            signals.push("分类");
        }
        if let Some(re) = &c.q_re {
            if !re.is_match(&self.qt()) {
                return fail("未满足：题干+分类正则（旧口径，含选项）".into());
            }
            signals.push("题干");
        }
        if let Some(re) = &c.stem_re {
            if !re.is_match(&self.stem) {
                return fail("未满足：题干主干正则".into());
            }
            signals.push("题干主干");
        }
        let full_owned = if c.v2_mode { self.full_v2() } else { self.full_legacy() };
        if let Some(re) = &c.text_re {
            if !re.is_match(&full_owned) {
                return fail("未满足：全文正则".into());
            }
            signals.push("正文");
        }
        if let Some(re) = &c.nt_re {
            if !re.is_match(&self.note_type) {
                return fail("未满足：笔记类型正则".into());
            }
            signals.push("笔记类型");
        }
        if !c.tags_any.is_empty() && !c.tags_any.iter().any(|t| tag_hit(t, &self.tags_lower)) {
            return fail("未满足：标签任一".into());
        }
        if !c.tags_all.is_empty() && !c.tags_all.iter().all(|t| tag_hit(t, &self.tags_lower)) {
            return fail("未满足：标签全部".into());
        }
        if c.tags_any.len() + c.tags_all.len() > 0 {
            signals.push("标签");
        }
        let stem_lower = self.stem.to_lowercase();
        let terms_used = !c.stem_terms_any.is_empty() || !c.stem_context_all.is_empty();
        if !c.stem_terms_any.is_empty() && !c.stem_terms_any.iter().any(|t| term_in(&stem_lower, t)) {
            return fail("未满足：题干关键词任一".into());
        }
        for group in &c.stem_context_all {
            if !group.iter().any(|t| term_in(&stem_lower, t)) {
                return fail(format!("未满足：题干语境词组「{}」", group.join("|")));
            }
        }
        if terms_used {
            signals.push("题干关键词");
        }

        // 排除条件（任一命中即排除本规则）
        let mut excluded_hit: Option<String> = None;
        if let Some(re) = &c.excl_re {
            let scope_text: std::borrow::Cow<str> = match c.excl_scope.as_str() {
                "stem" => std::borrow::Cow::Borrowed(&self.stem),
                "category" => std::borrow::Cow::Borrowed(cat_text),
                "answer" => std::borrow::Cow::Borrowed(&self.answer),
                "options" => std::borrow::Cow::Borrowed(&self.options),
                _ => std::borrow::Cow::Borrowed(&full_owned),
            };
            if let Some(mm) = re.find(&scope_text) {
                excluded_hit = Some(format!(
                    "排除正则（{}）命中：「{}」",
                    match c.excl_scope.as_str() { "stem" => "题干主干", "category" => "分类", "answer" => "答案", "options" => "选项", _ => "全文" },
                    hit_snippet(&scope_text, mm.start(), mm.end())
                ));
            }
        }
        if excluded_hit.is_none() {
            if let Some(re) = &c.excl_stem_re {
                if let Some(mm) = re.find(&self.stem) {
                    excluded_hit = Some(format!("题干主干排除正则命中：「{}」", hit_snippet(&self.stem, mm.start(), mm.end())));
                }
            }
        }
        if excluded_hit.is_none() {
            if let Some(re) = &c.excl_cat_re {
                if let Some(mm) = re.find(cat_text) {
                    excluded_hit = Some(format!("分类排除正则命中：「{}」", hit_snippet(cat_text, mm.start(), mm.end())));
                }
            }
        }
        if excluded_hit.is_none() {
            if let Some(term) = c.exclude_stem_terms.iter().find(|t| term_in(&stem_lower, t)) {
                excluded_hit = Some(format!("题干排除词命中：「{}」", term));
            }
        }
        let _ = m;
        if let Some(hit) = excluded_hit {
            return RuleCheck { matched: false, excluded: true, exclude_hit: Some(hit.clone()), reason: hit, signals };
        }
        RuleCheck {
            matched: true,
            excluded: false,
            exclude_hit: None,
            reason: format!("命中：{}", if signals.is_empty() { "规则条件".to_string() } else { signals.join(" + ") }),
            signals,
        }
    }
}

pub(crate) fn is_protected(deck: &str, prefixes: &[String]) -> bool {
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
    cards: Vec<(i64, i64)>, // (cid, did)，升序；首张卡（最小 cid）决定当前牌组
}

/// 流式扫描累加器：一次只保留当前笔记；跳过（保护 / 手动锁定 / 外部移动 / 未变缓存 / 台账）的笔记不再解析匹配。
struct PreviewAcc<'a> {
    compiled: &'a [CompiledRule],
    rs: &'a RuleSet,
    ui_by_did: &'a HashMap<i64, String>,
    did_by_ui: &'a HashMap<String, i64>,
    existing: &'a HashSet<String>,
    nt_map: &'a HashMap<i64, String>,
    nt_fields: &'a HashMap<i64, Vec<String>>,
    ledger_map: &'a HashMap<i64, LedgerPlacementRow>,
    cache_map: &'a HashMap<i64, String>,
    source_dids: &'a HashSet<i64>,
    reclassify: bool,
    rule_set_version: &'a str,
    rule_pack_hash: &'a str,
    parser_version: &'a str,
    scanned_notes: usize,
    kept_notes: usize,
    kept_by_rule_notes: usize,
    kept_same_deck_notes: usize,
    kept_subtree_notes: usize,
    ledger_skipped_notes: usize,
    ledger_stale_rechecked_notes: usize,
    manual_locked_notes: usize,
    external_moved_notes: usize,
    cache_skipped_notes: usize,
    cross_deck_notes: usize,
    cross_deck_review: Vec<CrossDeckReview>,
    auto_pool_notes: usize,
    review_pool_notes: usize,
    auto_demoted_notes: usize,
    protected_notes: usize,
    unmatched_notes: usize,
    invalid_target_notes: usize,
    missing_targets: HashSet<String>,
    target_map: BTreeMap<String, (usize, usize)>,
    rule_hits: Vec<usize>,
    rule_matched_hits: Vec<usize>,
    entries: Vec<PlanEntry>,
    ledger_marks: Vec<LedgerMark>,
    cache_marks: Vec<(i64, String)>,
    external_marks: Vec<(i64, String, String)>,
}

fn rule_display_name(c: &CompiledRule) -> String {
    if c.rule.name.trim().is_empty() {
        "(未命名规则)".into()
    } else {
        c.rule.name.clone()
    }
}

fn rule_pool(c: &CompiledRule) -> String {
    let p = c.rule.meta.pool.trim().to_lowercase();
    if p == "review" { "review".into() } else { "auto".into() }
}

/// 是否具备实质内容匹配条件（题干、分类、全文、笔记类型、标签或题干关键词）。
/// 仅靠 `deck_regex` 或 `source_deck_prefixes` 等牌组位置条件做迁移，等于把整批牌组内容无差别搬走。
fn has_content_condition(c: &CompiledRule) -> bool {
    c.q_re.is_some()
        || c.stem_re.is_some()
        || c.text_re.is_some()
        || c.cat_re.is_some()
        || c.nt_re.is_some()
        || !c.tags_any.is_empty()
        || !c.tags_all.is_empty()
        || !c.stem_terms_any.is_empty()
        || !c.stem_context_all.is_empty()
}

/// auto 池安全护栏（生产预览与试炼台共用）：
/// 1. `__keep__` 显式保留规则与原本就是 review 的规则不降级；
/// 2. 缺少实质内容条件（仅牌组/来源范围条件）的 auto 迁移规则强制降为 review；
/// 3. 与另一条同样配置为 auto、priority_rank 相同但目标牌组不同的命中规则冲突时，降为 review
///    （数组顺序仍决定首条胜者候选，但不再默认勾选自动执行）。
/// 返回 (最终 pool, 是否降级, 降级原因说明)。
pub(crate) fn auto_guardrails(
    compiled: &[CompiledRule],
    hits: &[(usize, RuleCheck)],
    win_i: usize,
) -> (String, bool, String) {
    let c = &compiled[win_i];
    let base_pool = rule_pool(c);
    if base_pool != "auto" || c.rule.target_deck.trim() == KEEP_TARGET {
        return (base_pool, false, String::new());
    }
    let mut reasons: Vec<String> = Vec::new();
    if !has_content_condition(c) {
        reasons.push("仅按牌组/来源范围匹配、缺少题干/分类/标签等实质内容条件".to_string());
    }
    let target = c.rule.target_deck.trim();
    let conflicts: Vec<String> = hits
        .iter()
        .filter(|(i, _)| *i != win_i)
        .map(|(i, _)| &compiled[*i])
        .filter(|oc| {
            rule_pool(oc) == "auto"
                && oc.rule.target_deck.trim() != target
                && oc.rule.meta.priority_rank == c.rule.meta.priority_rank
        })
        .map(|oc| format!("「{}」→ {}", rule_display_name(oc), oc.rule.target_deck.trim()))
        .collect();
    if !conflicts.is_empty() {
        reasons.push(format!(
            "与同优先级(priority_rank={})的其它 auto 规则目标冲突（{}）",
            c.rule.meta.priority_rank,
            conflicts.join("；")
        ));
    }
    if reasons.is_empty() {
        (base_pool, false, String::new())
    } else {
        ("review".into(), true, format!("护栏降级复核：{}", reasons.join("；")))
    }
}

impl<'a> PreviewAcc<'a> {
    fn kept_mark(&self, nid: i64, deck: &str, sig: &str, c: &CompiledRule) -> LedgerMark {
        LedgerMark {
            nid,
            deck: deck.to_string(),
            kind: ledger::KIND_RULE_KEPT,
            card_sig: sig.to_string(),
            rule_id: c.rule.id.clone(),
            rule_set_version: self.rule_set_version.to_string(),
            locked: false,
        }
    }

    fn handle(&mut self, nid: i64, agg: NoteAgg) {
        self.scanned_notes += 1;
        let (_, first_did) = agg.cards[0];
        let deck_ui = self
            .ui_by_did
            .get(&first_did)
            .cloned()
            .unwrap_or_else(|| "(未知牌组)".into());
        // 1) 保护牌组：首卡所在牌组位于保护前缀内 → 直接跳过，不解析
        if is_protected(&deck_ui, &self.rs.defaults.protected_deck_prefixes) {
            self.protected_notes += 1;
            self.kept_notes += 1;
            return;
        }
        let cur_sig = ledger::card_sig(&agg.cards);
        // 2) 分类台账 v2：
        //    - 卡片映射摘要变了（手动/外部移动）→ 标 manual_external 并锁定跳过（无论是否重新分类历史）
        //    - 已锁定（人工确认/外部移动）→ 始终跳过（保护与手动锁定优先于「重新分类历史」）
        //    - 未锁定规则台账且摘要一致：仅当台账记录时的规则版本与当前规则版本一致才默认跳过；
        //      规则包版本已变化（或旧台账无版本号）时自动重新评估，避免改规则后旧记录永久挡住新规则。
        if let Some(p) = self.ledger_map.get(&nid) {
            let sig_match = if p.card_sig.is_empty() {
                p.deck == deck_ui
            } else {
                p.card_sig == cur_sig
            };
            if !sig_match {
                self.external_moved_notes += 1;
                self.kept_notes += 1;
                self.external_marks.push((nid, cur_sig.clone(), deck_ui.clone()));
                return;
            }
            if p.locked {
                if p.kind == ledger::KIND_MANUAL_EXTERNAL {
                    self.external_moved_notes += 1;
                } else {
                    self.manual_locked_notes += 1;
                }
                self.kept_notes += 1;
                return;
            }
            let version_match =
                !p.rule_set_version.is_empty() && p.rule_set_version == self.rule_set_version;
            if !self.reclassify {
                if version_match {
                    self.ledger_skipped_notes += 1;
                    self.kept_notes += 1;
                    return;
                }
                self.ledger_stale_rechecked_notes += 1;
            }
        }
        // 3) 未命中缓存：内容+规则包+解析器版本均未变，且上次为 unmatched → 只计数跳过（不冒充已明确分类）
        let chash = ledger::content_hash(agg.mid, &agg.tags, &agg.flds);
        if !self.reclassify
            && self
                .cache_map
                .get(&nid)
                .map(|h| h == &chash)
                .unwrap_or(false)
        {
            self.cache_skipped_notes += 1;
            self.kept_notes += 1;
            return;
        }
        // 4) 富文本解析 + 规则匹配（评估全部启用规则以得到 Top-2 候选与重叠信息）
        let field_names: &[String] = self
            .nt_fields
            .get(&agg.mid)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let rich = parse_note_fields_rich(&agg.flds, field_names);
        let tags_lower: HashSet<String> = agg
            .tags
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        let note_type = self.nt_map.get(&agg.mid).cloned().unwrap_or_default();
        let ctx = NoteCtx {
            deck_ui: deck_ui.clone(),
            category: rich.legacy.category.clone(),
            question: rich.legacy.question.clone(),
            answer: rich.legacy.answer.clone(),
            note_type,
            tags_lower,
            stem: rich.stem.clone(),
            clean_category: rich.clean_category.clone(),
            options: rich.options.clone(),
        };
        let mut hits: Vec<(usize, RuleCheck)> = Vec::new();
        for (i, c) in self.compiled.iter().enumerate() {
            let ck = ctx.check(c);
            if ck.matched {
                hits.push((i, ck));
            }
        }
        if hits.is_empty() {
            self.unmatched_notes += 1;
            self.kept_notes += 1;
            self.cache_marks.push((nid, chash));
            return;
        }
        let (win_i, win_ck) = hits[0].clone();
        for (i, _) in &hits {
            self.rule_matched_hits[*i] += 1;
        }
        self.rule_hits[win_i] += 1;
        let c: &'a CompiledRule = &self.compiled[win_i];
        let target = c.rule.target_deck.trim().to_string();
        let decision = decide_target(&deck_ui, &target, self.existing);
        let (pool, demoted, demote_reason) = auto_guardrails(self.compiled, &hits, win_i);
        if demoted {
            self.auto_demoted_notes += 1;
        }
        let display_question = if rich.stem.trim().is_empty() {
            rich.legacy.question.clone()
        } else {
            rich.stem.replace('\n', " ")
        };
        let display_category = if !rich.clean_category.trim().is_empty() {
            rich.clean_category.clone()
        } else {
            rich.legacy.category.clone()
        };
        // 跨牌组多卡笔记前置拦截：除显式 __keep__ 与目标缺失外，只要卡片分散在多个 did，
        // 一律进跨牌组复核（包括首卡 KeepSameDeck / KeepSubtree 的情况），且不写 rule_kept 冻结台账。
        let distinct_dids: HashSet<i64> = agg.cards.iter().map(|x| x.1).collect();
        if target != KEEP_TARGET
            && distinct_dids.len() > 1
            && !matches!(decision, TargetDecision::MissingTarget)
        {
            self.cross_deck_notes += 1;
            self.kept_notes += 1;
            if self.cross_deck_review.len() < 300 {
                let any_protected = agg
                    .cards
                    .iter()
                    .any(|(_, d)| self.ui_by_did.get(d).map(|n| is_protected(n, &self.rs.defaults.protected_deck_prefixes)).unwrap_or(false));
                let cards = agg
                    .cards
                    .iter()
                    .map(|(cid, did)| {
                        let dn = self.ui_by_did.get(did).cloned().unwrap_or_else(|| "(未知牌组)".into());
                        CrossDeckCard {
                            cid: *cid,
                            did: *did,
                            protected: is_protected(&dn, &self.rs.defaults.protected_deck_prefixes),
                            in_scope: self.source_dids.contains(did),
                            deck: dn,
                        }
                    })
                    .collect();
                let reason = if any_protected {
                    "跨牌组多卡（含保护牌组）：默认不自动迁移/合并，请逐卡确认或手动处理".to_string()
                } else {
                    match decision {
                        TargetDecision::KeepSameDeck => {
                            "跨牌组多卡（首卡已在目标牌组）：其余卡片仍分散在其它牌组，不自动合并，请逐卡确认".to_string()
                        }
                        TargetDecision::KeepSubtree => {
                            "跨牌组多卡（首卡在目标子树内）：卡片跨牌组分布，不自动上提或合并，请逐卡确认".to_string()
                        }
                        _ => "跨牌组多卡：默认不自动迁移，需显式选择合并目标或逐卡处理".to_string(),
                    }
                };
                self.cross_deck_review.push(CrossDeckReview {
                    nid,
                    question: truncate(&display_question, 140),
                    category: truncate(&display_category, 80),
                    cards,
                    target_deck: target,
                    rule_id: c.rule.id.clone(),
                    rule_name: rule_display_name(c),
                    reason,
                });
            }
            return;
        }
        match decision {
            TargetDecision::KeepByRule => {
                self.kept_by_rule_notes += 1;
                self.kept_notes += 1;
                // 仅显式 __keep__ 规则写 rule_kept 台账；同版本下默认跳过
                self.ledger_marks.push(self.kept_mark(nid, &deck_ui, &cur_sig, c));
            }
            TargetDecision::MissingTarget => {
                self.invalid_target_notes += 1;
                self.kept_notes += 1;
                self.missing_targets.insert(target);
            }
            TargetDecision::KeepSameDeck => {
                self.kept_same_deck_notes += 1;
                self.kept_notes += 1;
                // 隐式保留（已在目标牌组）不写 rule_kept，避免宽泛规则冻结后续规则升级
            }
            TargetDecision::KeepSubtree => {
                self.kept_subtree_notes += 1;
                self.kept_notes += 1;
                // 隐式保留（位于目标子树内）不写 rule_kept
            }
            TargetDecision::Move => {
                let card_ids: Vec<i64> = agg.cards.iter().map(|x| x.0).collect();
                let cards_n = card_ids.len();
                let target_did = self.did_by_ui.get(&target).copied().unwrap_or(first_did);
                let after_sig = ledger::card_sig(
                    &agg.cards.iter().map(|(cid, _)| (*cid, target_did)).collect::<Vec<_>>(),
                );
                let t = self.target_map.entry(target.clone()).or_insert((0, 0));
                t.0 += 1;
                t.1 += cards_n;
                if pool == "review" {
                    self.review_pool_notes += 1;
                } else {
                    self.auto_pool_notes += 1;
                }
                self.ledger_marks.push(LedgerMark {
                    nid,
                    deck: target.clone(),
                    kind: ledger::KIND_RULE_MOVED,
                    card_sig: after_sig,
                    rule_id: c.rule.id.clone(),
                    rule_set_version: self.rule_set_version.to_string(),
                    locked: false,
                });
                let other_rules: Vec<OtherRuleCandidate> = hits
                    .iter()
                    .skip(1)
                    .take(2)
                    .map(|(i, _)| {
                        let oc = &self.compiled[*i];
                        OtherRuleCandidate {
                            rule_id: oc.rule.id.clone(),
                            rule_name: rule_display_name(oc),
                            target_deck: oc.rule.target_deck.clone(),
                            pool: rule_pool(oc),
                        }
                    })
                    .collect();
                // score 仅为启发式「置信参考分」（非统计概率），与最终分池保持一致
                let score = (55 + (win_ck.signals.len() as i32) * 10 + if pool == "auto" { 15 } else { 0 }).min(99);
                let top2 = if hits.len() > 1 {
                    format!("；Top-2 其它候选：{}", hits.iter().skip(1).take(2).map(|(i, _)| rule_display_name(&self.compiled[*i])).collect::<Vec<_>>().join(" / "))
                } else {
                    String::new()
                };
                let pool_desc = if demoted {
                    format!("{}（由 auto 降级）", "复核池（默认不勾选）")
                } else if pool == "review" {
                    "复核池（默认不勾选）".to_string()
                } else {
                    "高置信自动池（默认勾选）".to_string()
                };
                let reason = format!(
                    "{}；{}{}{}",
                    win_ck.reason,
                    pool_desc,
                    if demote_reason.is_empty() { String::new() } else { format!("；{}", demote_reason) },
                    top2
                );
                self.entries.push(PlanEntry {
                    row: PlanRow {
                        nid,
                        current_deck: deck_ui.clone(),
                        target_deck: target,
                        rule_id: c.rule.id.clone(),
                        rule_name: rule_display_name(c),
                        category: truncate(&display_category, 80),
                        question: truncate(&display_question, 140),
                        stem: truncate(&rich.stem, 300),
                        answer_preview: truncate(&rich.legacy.answer, 100),
                        tags: truncate(agg.tags.trim(), 120),
                        source_text: truncate(&rich.source_text, 120),
                        book: truncate(&rich.book, 80),
                        chapter: truncate(&rich.chapter, 80),
                        cards: cards_n,
                        pool: pool.clone(),
                        demoted,
                        score,
                        reason,
                        other_rules,
                    },
                    card_ids,
                });
            }
        }
    }
}

pub(crate) struct PreviewCoreResult {
    pub summary: PreviewSummary,
    pub entries: Vec<PlanEntry>,
    pub ledger_marks: Vec<LedgerMark>,
    /// 需要写回 scan_cache 的未命中笔记（nid, content_hash）
    pub cache_marks: Vec<(i64, String)>,
    /// 需要写回台账的外部移动记录（nid, 当前卡片摘要, 当前牌组）
    pub external_marks: Vec<(i64, String, String)>,
    pub rule_pack_hash: String,
    pub rule_set_version: String,
}

/// 兼容旧离线评测调用：把旧 `nid → deck` 台账表转成 v2 placement 行（摘要为空→按牌组相等判断）。
pub(crate) fn build_preview_on_conn(
    conn: &rusqlite::Connection,
    req: &PreviewRequest,
    ledger_map: &HashMap<i64, String>,
    warnings: Vec<String>,
) -> Result<PreviewCoreResult, String> {
    let placements: HashMap<i64, LedgerPlacementRow> = ledger_map
        .iter()
        .map(|(nid, deck)| {
            (
                *nid,
                LedgerPlacementRow {
                    nid: *nid,
                    card_sig: String::new(),
                    deck: deck.clone(),
                    kind: ledger::KIND_RULE_KEPT.to_string(),
                    locked: false,
                    rule_id: String::new(),
                    rule_set_version: String::new(),
                    run_id: String::new(),
                    updated_at: String::new(),
                },
            )
        })
        .collect();
    let empty_cache: HashMap<i64, String> = HashMap::new();
    let hash = super::rules::rule_pack_hash(&req.rule_set);
    let version = super::rules::rule_set_version(&req.rule_set);
    build_preview_on_conn_v2(conn, req, &placements, &empty_cache, warnings, &hash, &version)
}

/// 生产预览核心（不写 JOBS、不写台账/缓存、不碰 AnkiConnect）：
/// 在线预览与离线只读评测 example 共用 parse + match + decide 同一套逻辑。
fn deck_segments(name: &str) -> Vec<&str> {
    name.split("::").map(str::trim).filter(|s| !s.is_empty()).collect()
}

/// 归一化牌组名（仅保留字母/数字/汉字，忽略大小写与空格符号），用于识别「仅空格或符号变化」的改名。
fn deck_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 推断规则方案中「已改名」的牌组前缀（扫描期自动适配，避免改名牌组后整套规则报缺失目标）：
/// 对每个被引用但当前集合不存在的牌组名，找层级相同、尾部层级完全一致且唯一的现有牌组候选；
/// 仅当同一组「旧前缀→新前缀」被至少 2 个引用名共同印证（或仅空格/符号差异）时才采纳，
/// 且同一旧前缀出现多个新前缀候选时全部丢弃，避免把不相关牌组误配。
pub(crate) fn infer_deck_prefix_renames(
    existing: &HashSet<String>,
    referenced: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let mut votes: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for raw in referenced {
        let name = raw.trim();
        if name.is_empty() || existing.contains(name) {
            continue;
        }
        let ts = deck_segments(name);
        let d = ts.len();
        if d == 0 {
            continue;
        }
        let mut best: Vec<String> = Vec::new();
        let mut max_k = 0usize;
        for e in existing {
            let es = deck_segments(e);
            if es.len() != d {
                continue;
            }
            let k = ts.iter().rev().zip(es.iter().rev()).take_while(|(a, b)| a == b).count();
            if k == 0 || k == d {
                continue;
            }
            if k > max_k {
                max_k = k;
                best.clear();
            }
            if k == max_k {
                best.push(e.clone());
            }
        }
        if best.len() != 1 {
            continue;
        }
        let cs = deck_segments(&best[0]);
        let old_prefix = ts[..d - max_k].join("::");
        let new_prefix = cs[..d - max_k].join("::");
        if old_prefix.is_empty() || new_prefix.is_empty() {
            continue;
        }
        votes.entry((old_prefix, new_prefix)).or_default().insert(name.to_string());
    }
    let mut new_by_old: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (old, new) in votes.keys() {
        new_by_old.entry(old.clone()).or_default().insert(new.clone());
    }
    votes
        .into_iter()
        .filter(|((old, new), names)| {
            let conflict_free = new_by_old.get(old).map(|s| s.len() == 1).unwrap_or(false);
            conflict_free && (names.len() >= 2 || deck_key(old) == deck_key(new))
        })
        .map(|((old, new), _)| (old, new))
        .collect()
}

/// 调用方负责的「规则方案牌组引用自动适配」：返回 (有效方案, 改名映射说明)。
/// 若方案中引用的牌组在当前集合缺失、但能按改名推断唯一匹配到现有牌组，则在副本上改写目标牌组与
/// 保护/来源/排除前缀（原方案对象不动，由界面决定是否写回保存）。
pub(crate) fn adapt_rule_set_to_deck_renames(
    rs: &RuleSet,
    existing: &HashSet<String>,
) -> (RuleSet, Vec<DeckRenameHint>) {
    let mut referenced: BTreeSet<String> = BTreeSet::new();
    for p in &rs.defaults.protected_deck_prefixes {
        let p = p.trim().trim_end_matches("::");
        if !p.is_empty() {
            referenced.insert(p.to_string());
        }
    }
    for r in &rs.rules {
        let t = r.target_deck.trim();
        if !t.is_empty() && t != KEEP_TARGET {
            referenced.insert(t.to_string());
        }
        for p in r
            .match_rule
            .exclude_deck_prefixes
            .iter()
            .chain(r.match_rule.source_deck_prefixes.iter())
        {
            let p = p.trim().trim_end_matches("::");
            if !p.is_empty() {
                referenced.insert(p.to_string());
            }
        }
    }
    let pairs = infer_deck_prefix_renames(existing, &referenced);
    if pairs.is_empty() {
        return (rs.clone(), Vec::new());
    }
    let mut hints: Vec<DeckRenameHint> = Vec::new();
    for (old, new) in &pairs {
        let mut targets: Vec<String> = Vec::new();
        let mut prefixes: Vec<String> = Vec::new();
        for p in rs
            .defaults
            .protected_deck_prefixes
            .iter()
            .chain(rs.rules.iter().flat_map(|r| {
                r.match_rule
                    .exclude_deck_prefixes
                    .iter()
                    .chain(r.match_rule.source_deck_prefixes.iter())
            }))
        {
            if remap_deck_prefix(p, old, new).is_some() && !prefixes.contains(p) {
                prefixes.push(p.clone());
            }
        }
        for r in &rs.rules {
            let t = r.target_deck.trim();
            if t != KEEP_TARGET && remap_deck_prefix(t, old, new).is_some() && !targets.contains(&t.to_string()) {
                targets.push(t.to_string());
            }
        }
        hints.push(DeckRenameHint {
            from: old.clone(),
            to: new.clone(),
            target_decks: targets,
            prefixes,
        });
    }
    let mut adapted = rs.clone();
    for (old, new) in &pairs {
        apply_deck_rename_to_rule_set(&mut adapted, old, new);
    }
    (adapted, hints)
}

pub(crate) fn build_preview_on_conn_v2(
    conn: &rusqlite::Connection,
    req: &PreviewRequest,
    ledger_map: &HashMap<i64, LedgerPlacementRow>,
    cache_map: &HashMap<i64, String>,
    mut warnings: Vec<String>,
    rule_pack_hash: &str,
    rule_set_version: &str,
) -> Result<PreviewCoreResult, String> {
    validate_rule_set(&req.rule_set)?;
    if req.decks.is_empty() {
        return Err("请先选择源牌组".into());
    }
    let include_children = req.include_children;
    let selected = req.decks.clone();
    let reclassify = req.reclassify_history;

    let mut deck_stmt = conn.prepare("SELECT id, name FROM decks").map_err(|e| e.to_string())?;
    let deck_rows = deck_stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    let mut ui_by_did: HashMap<i64, String> = HashMap::new();
    for row in deck_rows {
        let (id, name) = row.map_err(|e| e.to_string())?;
        ui_by_did.insert(id, name.replace('\u{1f}', "::"));
    }
    let existing: HashSet<String> = ui_by_did.values().cloned().collect();
    let did_by_ui: HashMap<String, i64> = ui_by_did.iter().map(|(d, n)| (n.clone(), *d)).collect();

    // 改名牌组自动适配：规则方案里写的旧牌组名若在当前集合缺失但能唯一匹配现有牌组，
    // 在内存副本上按改名映射生效（保护前缀 / 目标牌组 / 来源与排除前缀一起适配），不修改方案文件。
    let (rs, deck_renames) = adapt_rule_set_to_deck_renames(&req.rule_set, &existing);
    let effective_hash: Option<String> = if deck_renames.is_empty() {
        None
    } else {
        Some(super::rules::rule_pack_hash(&rs))
    };
    let effective_pack_hash = effective_hash.as_deref().unwrap_or(rule_pack_hash);
    let effective_version = effective_hash
        .as_ref()
        .map(|h| format!("{}:{}", rs.id.chars().take(16).collect::<String>(), &h[..12]))
        .unwrap_or_else(|| rule_set_version.to_string());
    let rule_set_name = rs.name.clone();
    let compiled = compile_rules(&rs)?;
    if compiled.is_empty() {
        return Err("当前方案没有启用的规则，请先添加或启用规则".into());
    }
    // 改名适配生效时规则包内容与原方案不同，旧未命中缓存不可复用（退回全量评估，避免误跳过）。
    let empty_cache: HashMap<i64, String> = HashMap::new();
    let cache_map: &HashMap<i64, String> = if deck_renames.is_empty() { cache_map } else { &empty_cache };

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

    let nt_map = load_note_types(conn);
    let nt_fields = load_field_names(conn);

    let mut dids: Vec<i64> = source_dids.iter().copied().collect();
    dids.sort_unstable();
    let placeholders = dids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    // 先取「在源范围内有至少一张卡」的笔记，再把这些笔记的**全部卡片**取出来：
    // 多卡笔记若跨牌组（含跨出源范围/跨保护）必须全量可见，不能只看范围内那几张卡。
    let sql = format!(
        "SELECT n.id, n.mid, n.tags, n.flds, c.id, c.did FROM notes n JOIN cards c ON c.nid = n.id WHERE n.id IN (SELECT nid FROM cards WHERE did IN ({})) ORDER BY n.id, c.id",
        placeholders
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query(params_from_iter(dids.iter()))
        .map_err(|e| e.to_string())?;

    let mut acc = PreviewAcc {
        compiled: &compiled,
        rs: &rs,
        ui_by_did: &ui_by_did,
        did_by_ui: &did_by_ui,
        existing: &existing,
        nt_map: &nt_map,
        nt_fields: &nt_fields,
        ledger_map,
        cache_map,
        source_dids: &source_dids,
        reclassify,
        rule_set_version: &effective_version,
        rule_pack_hash: effective_pack_hash,
        parser_version: PARSER_VERSION,
        scanned_notes: 0,
        kept_notes: 0,
        kept_by_rule_notes: 0,
        kept_same_deck_notes: 0,
        kept_subtree_notes: 0,
        ledger_skipped_notes: 0,
        ledger_stale_rechecked_notes: 0,
        manual_locked_notes: 0,
        external_moved_notes: 0,
        cache_skipped_notes: 0,
        cross_deck_notes: 0,
        cross_deck_review: Vec::new(),
        auto_pool_notes: 0,
        review_pool_notes: 0,
        auto_demoted_notes: 0,
        protected_notes: 0,
        unmatched_notes: 0,
        invalid_target_notes: 0,
        missing_targets: HashSet::new(),
        target_map: BTreeMap::new(),
        rule_hits: vec![0; compiled.len()],
        rule_matched_hits: vec![0; compiled.len()],
        entries: Vec::new(),
        ledger_marks: Vec::new(),
        cache_marks: Vec::new(),
        external_marks: Vec::new(),
    };

    // 流式扫描：按 nid 顺序逐条处理，只保留当前笔记的字段
    let mut scanned_cards = 0usize;
    let mut cur_nid = i64::MIN;
    let mut cur: Option<NoteAgg> = None;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let nid: i64 = row.get(0).map_err(|e| e.to_string())?;
        let cid: i64 = row.get(4).map_err(|e| e.to_string())?;
        let did: i64 = row.get(5).map_err(|e| e.to_string())?;
        if source_dids.contains(&did) {
            scanned_cards += 1;
        }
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
    let orphan_notes: i64 = conn
        .query_row("SELECT count(*) FROM notes WHERE id NOT IN (SELECT nid FROM cards)", [], |r| r.get(0))
        .unwrap_or(0);
    let (unknown_did_notes, unknown_did_cards): (i64, i64) = conn
        .query_row(
            "SELECT count(DISTINCT c.nid), count(*) FROM cards c LEFT JOIN decks d ON d.id = c.did WHERE d.id IS NULL",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or((0, 0));

    let entries = acc.entries;
    let ledger_marks = acc.ledger_marks;
    let cache_marks = acc.cache_marks;
    let external_marks = acc.external_marks;
    let target_map = acc.target_map;
    let rule_hits = acc.rule_hits;
    let rule_matched_hits = acc.rule_matched_hits;
    let missing_targets = acc.missing_targets;
    let invalid_target_notes = acc.invalid_target_notes;
    let protected_notes = acc.protected_notes;
    let kept_notes = acc.kept_notes;
    let kept_by_rule_notes = acc.kept_by_rule_notes;
    let kept_same_deck_notes = acc.kept_same_deck_notes;
    let kept_subtree_notes = acc.kept_subtree_notes;
    let ledger_skipped_notes = acc.ledger_skipped_notes;
    let ledger_stale_rechecked_notes = acc.ledger_stale_rechecked_notes;
    let manual_locked_notes = acc.manual_locked_notes;
    let external_moved_notes = acc.external_moved_notes;
    let cache_skipped_notes = acc.cache_skipped_notes;
    let cross_deck_notes = acc.cross_deck_notes;
    let cross_deck_review = acc.cross_deck_review;
    let auto_pool_notes = acc.auto_pool_notes;
    let review_pool_notes = acc.review_pool_notes;
    let auto_demoted_notes = acc.auto_demoted_notes;
    let auto_nids: Vec<i64> = entries.iter().filter(|e| e.row.pool == "auto").map(|e| e.row.nid).collect();
    let review_nids: Vec<i64> = entries.iter().filter(|e| e.row.pool == "review").map(|e| e.row.nid).collect();
    let unmatched_notes = acc.unmatched_notes;

    let mut by_target: Vec<TargetStat> = target_map
        .into_iter()
        .map(|(target_deck, (n, c))| TargetStat { target_deck, notes: n, cards: c })
        .collect();
    by_target.sort_by(|a, b| b.notes.cmp(&a.notes).then(a.target_deck.cmp(&b.target_deck)));
    let by_rule: Vec<RuleStat> = compiled
        .iter()
        .enumerate()
        .map(|(i, c)| RuleStat {
            rule_id: c.rule.id.clone(),
            rule_name: rule_display_name(c),
            target_deck: c.rule.target_deck.clone(),
            notes: rule_hits[i],
            matched_notes: rule_matched_hits[i],
            pool: rule_pool(c),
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
    if unknown_did_cards > 0 {
        warnings.push(format!(
            "库内有 {} 条笔记 / {} 张卡片的 did 指向不存在的牌组（口径差来源之一），已按未知牌组计入。",
            unknown_did_notes, unknown_did_cards
        ));
    }
    if ledger_skipped_notes > 0 {
        warnings.push(format!(
            "规则台账命中：{} 条已明确分类且规则版本未变的笔记默认跳过；如需强制重新评估，可开启「重新分类历史笔记」。",
            ledger_skipped_notes
        ));
    }
    if ledger_stale_rechecked_notes > 0 {
        warnings.push(format!(
            "规则版本已更新：{} 条旧未锁定台账笔记已自动重新评估（锁定或外部移动的笔记仍保持跳过）。",
            ledger_stale_rechecked_notes
        ));
    }
    if manual_locked_notes > 0 {
        warnings.push(format!(
            "手动锁定跳过 {} 条（人工确认 / 外部移动保护）：即使开启「重新分类历史笔记」也不会改动，需在台账中解锁。",
            manual_locked_notes
        ));
    }
    if external_moved_notes > 0 {
        warnings.push(format!(
            "检测到 {} 条台账记录之后被手动/外部移动过的笔记，已自动标为「外部移动」并锁定跳过（不再交给规则搬回）。",
            external_moved_notes
        ));
    }
    if cache_skipped_notes > 0 {
        warnings.push(format!(
            "未变缓存跳过 {} 条（内容、规则包与解析器版本均未变，且上次未命中任何规则）。",
            cache_skipped_notes
        ));
    }
    if cross_deck_notes > 0 {
        warnings.push(format!(
            "有 {} 条多卡笔记的卡片分布在多个牌组，默认不自动迁移，已列入跨牌组复核清单。",
            cross_deck_notes
        ));
    }
    if review_pool_notes > 0 {
        warnings.push(format!(
            "另有 {} 条进入复核池（review）的迁移候选，界面上默认不勾选（其中 {} 条由 auto 规则被安全护栏降级）；确认后再逐条勾选执行。",
            review_pool_notes, auto_demoted_notes
        ));
    } else if auto_demoted_notes > 0 {
        warnings.push(format!("有 {} 条 auto 规则候选被安全护栏降级到复核池。", auto_demoted_notes));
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
        ledger_stale_rechecked_notes,
        auto_demoted_notes,
        reclassify_history: reclassify,
        protected_notes,
        manual_locked_notes,
        external_moved_notes,
        cache_skipped_notes,
        cross_deck_notes,
        cross_deck_review,
        unknown_did_notes: unknown_did_notes as usize,
        unknown_did_cards: unknown_did_cards as usize,
        auto_pool_notes,
        review_pool_notes,
        auto_nids,
        review_nids,
        unmatched_notes,
        invalid_target_notes,
        orphan_notes: orphan_notes as usize,
        missing_targets: missing_vec,
        deck_renames,
        by_target,
        by_rule,
        warnings,
    };
    Ok(PreviewCoreResult {
        summary,
        entries,
        ledger_marks,
        cache_marks,
        external_marks,
        rule_pack_hash: effective_pack_hash.to_string(),
        rule_set_version: effective_version.to_string(),
    })
}

pub(crate) fn build_preview(req: PreviewRequest) -> Result<PreviewSummary, String> {
    let reclassify = req.reclassify_history;
    let mut warnings: Vec<String> = Vec::new();
    let pack_hash = super::rules::rule_pack_hash(&req.rule_set);
    let rs_version = super::rules::rule_set_version(&req.rule_set);
    let ledger_map: HashMap<i64, LedgerPlacementRow> = match ledger::load_placements() {
        Ok(m) => m,
        Err(e) => {
            warnings.push(format!("读取分类台账失败，已按无台账全量扫描：{e}"));
            HashMap::new()
        }
    };
    let cache_map: HashMap<i64, String> = if reclassify {
        HashMap::new()
    } else {
        match ledger::load_cache_map(&pack_hash, PARSER_VERSION) {
            Ok(m) => m,
            Err(e) => {
                warnings.push(format!("读取扫描缓存失败，本次全量重算：{e}"));
                HashMap::new()
            }
        }
    };
    let snap = collection::snapshot()?;
    let mut core = build_preview_on_conn_v2(&snap.conn, &req, &ledger_map, &cache_map, warnings, &pack_hash, &rs_version)?;
    let job_id = format!(
        "job-{}-{:x}",
        now_stamp(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    );
    core.summary.job_id = job_id.clone();
    core.summary.created_at = now_iso();

    // 持久化台账 v2 的预览期副作用（均为幂等缓存/检测，不影响集合）：
    if !core.external_marks.is_empty() {
        match ledger::mark_external_batch(&core.external_marks) {
            Ok(n) => {
                core.summary.warnings.push(format!(
                    "已把 {} 条外部移动笔记写入台账并锁定（manual_external）。",
                    n
                ));
            }
            Err(e) => core.summary.warnings.push(format!("外部移动写入台账失败（不影响预览）：{e}")),
        }
    }
    if !core.cache_marks.is_empty() {
        let mut failed: Option<String> = None;
        for chunk in core.cache_marks.chunks(5000) {
            if let Err(e) = ledger::save_cache_batch(&core.rule_pack_hash, PARSER_VERSION, chunk) {
                failed = Some(e);
                break;
            }
        }
        if let Some(e) = failed {
            core.summary.warnings.push(format!("写入未命中缓存失败（不影响预览）：{e}"));
        }
    }
    let _ = &rs_version;

    // 限制驻留内存的预览数量（每次预览可能包含数万行字符串，旧实现从不清理 JOBS，长时间使用会累积数百 MB）。
    {
        static JOB_ORDER: OnceLock<Mutex<std::collections::VecDeque<String>>> = OnceLock::new();
        const MAX_JOBS: usize = 8;
        let mut order = JOB_ORDER.get_or_init(|| Mutex::new(std::collections::VecDeque::new())).lock().map_err(|e| e.to_string())?;
        let mut g = jobs().lock().map_err(|e| e.to_string())?;
        if let Some(pos) = order.iter().position(|id| id == &job_id) {
            order.remove(pos);
        }
        order.push_back(job_id.clone());
        while order.len() > MAX_JOBS {
            if let Some(old) = order.pop_front() {
                g.remove(&old);
            }
        }
        g.insert(
            job_id,
            Job {
                summary: core.summary.clone(),
                entries: core.entries,
                ledger_marks: core.ledger_marks,
            },
        );
    }
    Ok(core.summary)
}

pub(crate) fn job_entries(job_id: &str) -> Result<Vec<PlanRow>, String> {
    let guard = jobs().lock().map_err(|e| e.to_string())?;
    let job = guard
        .get(job_id)
        .ok_or_else(|| "预览任务不存在或已过期，请重新预览".to_string())?;
    Ok(job.entries.iter().map(|e| e.row.clone()).collect())
}

/// 零分配的子串包含匹配：纯中文等无大小写字符直接 contains；ASCII 关键词用字节窗口 eq_ignore_ascii_case；
/// 仅当关键词含非 ASCII 字母（如带重音符号拉丁字母）时才退回 to_lowercase。
fn contains_kw(hay: &str, kw: &str) -> bool {
    if kw.is_ascii() {
        let hb = hay.as_bytes();
        let nb = kw.as_bytes();
        return hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb));
    }
    if !kw.chars().any(|c| c.is_alphabetic()) {
        return hay.contains(kw);
    }
    hay.to_lowercase().contains(kw)
}

fn row_matches_filter(
    r: &PlanRow,
    target: Option<&str>,
    rule_id: Option<&str>,
    pool: Option<&str>,
    kw: Option<&str>,
) -> bool {
    if target.map(|t| r.target_deck != t).unwrap_or(false) {
        return false;
    }
    if rule_id.map(|rid| r.rule_id != rid).unwrap_or(false) {
        return false;
    }
    if pool.map(|p| r.pool != p).unwrap_or(false) {
        return false;
    }
    match kw {
        None => true,
        Some(k) => {
            contains_kw(&r.question, k)
                || contains_kw(&r.stem, k)
                || contains_kw(&r.category, k)
                || contains_kw(&r.current_deck, k)
                || contains_kw(&r.target_deck, k)
                || contains_kw(&r.answer_preview, k)
                || contains_kw(&r.tags, k)
                || contains_kw(&r.source_text, k)
                || contains_kw(&r.reason, k)
        }
    }
}

pub(crate) fn job_rows(job_id: &str, filter: RowFilter) -> Result<RowPage, String> {
    let guard = jobs().lock().map_err(|e| e.to_string())?;
    let job = guard
        .get(job_id)
        .ok_or_else(|| "预览任务不存在或已过期，请重新预览".to_string())?;
    let page_size = filter.page_size.unwrap_or(50).clamp(10, 500);
    let page = filter.page.unwrap_or(1).max(1);
    let target = filter.target_deck.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let rule_id = filter.rule_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let pool = filter.pool.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let kw = filter.keyword.as_deref().map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty());
    let start = page.saturating_sub(1).saturating_mul(page_size);
    let end = start.saturating_add(page_size);
    // 单趟扫描只计数 + 克隆落在当前页窗口内的行（旧实现先克隆全部命中行再 skip/take，命中几万行时白白克隆几万份）。
    let mut total = 0usize;
    let mut slice: Vec<PlanRow> = Vec::with_capacity(page_size.min(64));
    for e in &job.entries {
        if !row_matches_filter(&e.row, target, rule_id, pool, kw.as_deref()) {
            continue;
        }
        if total >= start && total < end {
            slice.push(e.row.clone());
        }
        total += 1;
    }
    Ok(RowPage { total, page, page_size, rows: slice })
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub(crate) fn export_plan_csv(job_id: &str, approved: Option<&HashSet<i64>>) -> Result<String, String> {
    let guard = jobs().lock().map_err(|e| e.to_string())?;
    let job = guard
        .get(job_id)
        .ok_or_else(|| "预览任务不存在或已过期，请重新预览".to_string())?;
    let dir = super::rules::classify_dir().join("exports");
    fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败：{e}"))?;
    let suffix = if approved.is_some() { "批准子集" } else { "全量计划" };
    let path = dir.join(format!("分类调整计划_{}_{}.csv", suffix, job_id));
    let mut out = String::from("\u{feff}nid,current_deck,target_deck,rule_id,rule_name,category,question,cards,pool,score,reason,tags,source_text,other_rule_ids\n");
    for e in &job.entries {
        let r = &e.row;
        if let Some(set) = approved {
            if !set.contains(&r.nid) {
                continue;
            }
        }
        let others = r.other_rules.iter().map(|o| o.rule_id.as_str()).collect::<Vec<_>>().join("|");
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{}\n",
            r.nid,
            csv_escape(&r.current_deck),
            csv_escape(&r.target_deck),
            csv_escape(&r.rule_id),
            csv_escape(&r.rule_name),
            csv_escape(&r.category),
            csv_escape(&r.question),
            r.cards,
            csv_escape(&r.pool),
            r.score,
            csv_escape(&r.reason),
            csv_escape(&r.tags),
            csv_escape(&r.source_text),
            csv_escape(&others)
        ));
    }
    fs::write(&path, out).map_err(|e| format!("写入 CSV 失败：{e}"))?;
    Ok(path.display().to_string())
}

fn clean_test_category(raw: &str) -> String {
    match meta_marker_re().find(raw.trim()) {
        Some(m) if m.start() > 0 => raw[..m.start()].trim_end().to_string(),
        _ => raw.trim().to_string(),
    }
}

pub(crate) fn rule_test(req: RuleTestRequest) -> Result<RuleTestResponse, String> {
    let compiled = compile_rules(&req.rule_set)?;
    let mut existing: HashSet<String> = req.deck_names.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    for s in &req.samples {
        if !s.deck.trim().is_empty() {
            existing.insert(s.deck.trim().to_string());
        }
    }
    let mut warnings = Vec::new();
    if compiled.is_empty() {
        warnings.push("当前方案没有启用的规则".into());
    }
    let field_names = vec!["正面".to_string(), "背面".to_string(), "分类".to_string()];
    let mut results = Vec::new();
    for (idx, s) in req.samples.iter().enumerate() {
        let tags_lower: HashSet<String> = s
            .tags
            .replace([',', '，', ';', '；'], " ")
            .split_whitespace()
            .map(|t| t.to_lowercase())
            .collect();
        // 与生产一致的富解析：剥离题型前缀、选项区与尾部元信息，得到 stem / clean_category
        let flds = format!("{}\x1f{}\x1f{}", s.question, s.answer, s.category);
        let rich = parse_note_fields_rich(&flds, &field_names);
        let extra_opts = s.options.trim();
        let options = match (rich.options.trim().is_empty(), extra_opts.is_empty()) {
            (true, true) => String::new(),
            (false, true) => rich.options.clone(),
            (true, false) => extra_opts.to_string(),
            (false, false) => format!("{}\n{}", rich.options.trim(), extra_opts),
        };
        let deck_ui = s.deck.trim().to_string();
        let ctx = NoteCtx {
            deck_ui: deck_ui.clone(),
            category: rich.legacy.category.clone(),
            clean_category: rich.clean_category.clone(),
            question: rich.legacy.question.clone(),
            stem: rich.stem.clone(),
            answer: rich.legacy.answer.clone(),
            note_type: s.note_type.trim().to_string(),
            tags_lower,
            options,
        };
        let protected_hit = !deck_ui.is_empty()
            && is_protected(&deck_ui, &req.rule_set.defaults.protected_deck_prefixes);
        let checks: Vec<RuleCheck> = compiled.iter().map(|c| ctx.check(c)).collect();
        let hits: Vec<(usize, RuleCheck)> = checks
            .iter()
            .enumerate()
            .filter(|(_, ck)| ck.matched)
            .map(|(i, ck)| (i, ck.clone()))
            .collect();
        // 计算每条命中规则在实际命中集合下的最终分池（供 trace 标注降级）
        let final_pools: HashMap<usize, (String, bool, String)> = hits
            .iter()
            .map(|(i, _)| (*i, auto_guardrails(&compiled, &hits, *i)))
            .collect();
        let traces: Vec<RuleTrace> = compiled
            .iter()
            .zip(checks.into_iter())
            .enumerate()
            .map(|(i, (c, ck))| {
                let mut reason = ck.reason.clone();
                if let Some((fp, true, why)) = final_pools.get(&i) {
                    reason = format!("{}；{}（最终分池：{}）", reason, why, fp);
                }
                RuleTrace {
                    rule_id: c.rule.id.clone(),
                    rule_name: rule_display_name(c),
                    target_deck: c.rule.target_deck.clone(),
                    pool: rule_pool(c),
                    matched: ck.matched,
                    excluded: !ck.matched && ck.excluded,
                    reason,
                    exclude_hit: ck.exclude_hit,
                }
            })
            .collect();

        if protected_hit {
            results.push(RuleTestSampleResult {
                index: idx,
                winner_rule_id: None,
                decision: format!("keep（保护牌组跳过：{}）", deck_ui),
                traces,
            });
            continue;
        }

        let winner_info: Option<(String, String, String, bool, String)> = hits.first().map(|(win_i, _)| {
            let c = &compiled[*win_i];
            let target = c.rule.target_deck.trim().to_string();
            let (fp, dem, why) = final_pools
                .get(win_i)
                .cloned()
                .unwrap_or_else(|| (rule_pool(c), false, String::new()));
            (c.rule.id.clone(), target, fp, dem, why)
        });
        let winner_id = winner_info.as_ref().map(|w| w.0.clone());

        let decision = match &winner_info {
            None => "unmatched（未命中任何启用规则）".to_string(),
            Some((_, target, final_pool, demoted, demote_reason)) => {
                let pool_suffix = if target == KEEP_TARGET {
                    String::new()
                } else if *final_pool == "review" {
                    if *demoted {
                        format!("（复核池·默认不勾选；{}）", demote_reason)
                    } else {
                        "（复核池·默认不勾选）".to_string()
                    }
                } else {
                    "（自动池·默认勾选）".to_string()
                };
                if req.deck_names.is_empty() {
                    if target == KEEP_TARGET {
                        "keep（保留原位）".to_string()
                    } else {
                        format!("move → {}{}", target, pool_suffix)
                    }
                } else {
                    let d = decide_target(deck_ui.as_str(), target, &existing);
                    match d {
                        TargetDecision::Move => format!("move → {}{}", target, pool_suffix),
                        TargetDecision::KeepByRule => "keep（保留原位并终止）".into(),
                        TargetDecision::KeepSameDeck => "keep（已在目标牌组）".into(),
                        TargetDecision::KeepSubtree => "keep（当前在目标子树内，不降级）".into(),
                        TargetDecision::MissingTarget => format!("invalid（目标牌组不存在：{}）", target),
                    }
                }
            }
        };
        results.push(RuleTestSampleResult {
            index: idx,
            winner_rule_id: winner_id,
            decision,
            traces,
        });
    }
    Ok(RuleTestResponse { results, warnings })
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
        let did_by_ui: HashMap<String, i64> = ui_by_did.iter().map(|(d, n)| (n.clone(), *d)).collect();
        let source_dids: HashSet<i64> = [1i64, 2, 3].into_iter().collect();
        let cache_map: HashMap<i64, String> = HashMap::new();
        let placement = |nid: i64, deck: &str| LedgerPlacementRow {
            nid,
            card_sig: String::new(),
            deck: deck.to_string(),
            kind: ledger::KIND_RULE_KEPT.to_string(),
            locked: false,
            rule_set_version: "v".into(),
            ..Default::default()
        };
        let ledger_map: HashMap<i64, LedgerPlacementRow> =
            [(10i64, placement(10, "源")), (11, placement(11, "旧牌组"))].into_iter().collect();
        let make = |reclassify: bool| PreviewAcc {
            compiled: &compiled,
            rs: &rs,
            ui_by_did: &ui_by_did,
            did_by_ui: &did_by_ui,
            existing: &existing,
            nt_map: &nt_map,
            nt_fields: &nt_fields,
            ledger_map: &ledger_map,
            cache_map: &cache_map,
            source_dids: &source_dids,
            reclassify,
            rule_set_version: "v",
            rule_pack_hash: "h",
            parser_version: PARSER_VERSION,
            scanned_notes: 0,
            kept_notes: 0,
            kept_by_rule_notes: 0,
            kept_same_deck_notes: 0,
            kept_subtree_notes: 0,
            ledger_skipped_notes: 0,
            ledger_stale_rechecked_notes: 0,
            manual_locked_notes: 0,
            external_moved_notes: 0,
            cache_skipped_notes: 0,
            cross_deck_notes: 0,
            cross_deck_review: Vec::new(),
            auto_pool_notes: 0,
            review_pool_notes: 0,
            auto_demoted_notes: 0,
            protected_notes: 0,
            unmatched_notes: 0,
            invalid_target_notes: 0,
            missing_targets: HashSet::new(),
            target_map: BTreeMap::new(),
            rule_hits: Vec::new(),
            rule_matched_hits: Vec::new(),
            entries: Vec::new(),
            ledger_marks: Vec::new(),
            cache_marks: Vec::new(),
            external_marks: Vec::new(),
        };
        let note = |did: i64| NoteAgg { mid: 1, tags: String::new(), flds: "题干\x1f答案".into(), cards: vec![(100 + did, did)] };

        // 默认：台账命中且牌组未变 → 跳过
        let mut acc = make(false);
        acc.handle(10, note(1));
        assert_eq!((acc.scanned_notes, acc.ledger_skipped_notes, acc.unmatched_notes), (1, 1, 0));
        // 牌组已变（旧牌组→新牌组）→ 判定为外部移动：自动锁定跳过，不再交规则搬回（也不计入 unmatched）
        acc.handle(11, note(3));
        assert_eq!((acc.scanned_notes, acc.ledger_skipped_notes, acc.unmatched_notes, acc.external_moved_notes), (2, 1, 0, 1));
        assert_eq!(acc.external_marks.len(), 1);
        // 有台账但位于保护牌组 → 保护优先
        acc.handle(10, note(2));
        assert_eq!((acc.protected_notes, acc.ledger_skipped_notes), (1, 1));

        // 开启重新分类历史：未锁定规则台账被忽略、重新评估（但锁定/外部移动始终跳过）
        let mut acc2 = make(true);
        acc2.handle(10, note(1));
        assert_eq!((acc2.scanned_notes, acc2.ledger_skipped_notes, acc2.unmatched_notes), (1, 0, 1));

        // 规则版本变化（或旧台账版本号为空）：即使未开启「重新分类历史」，未锁定台账也自动重评
        let mut old_ver = placement(10, "源");
        old_ver.rule_set_version = "v-old".into();
        old_ver.locked = false;
        let ledger_map_old: HashMap<i64, LedgerPlacementRow> = [(10i64, old_ver)].into_iter().collect();
        let mut acc3 = PreviewAcc {
            ledger_map: &ledger_map_old,
            reclassify: false,
            ..make(false)
        };
        acc3.handle(10, note(1));
        assert_eq!(
            (acc3.ledger_skipped_notes, acc3.ledger_stale_rechecked_notes, acc3.unmatched_notes),
            (0, 1, 1),
            "规则版本不同的未锁定台账应重评而不是永久跳过"
        );
        // 版本不同的已锁定台账依然跳过，不重评
        let mut locked_old = placement(10, "源");
        locked_old.rule_set_version = "v-old".into();
        locked_old.locked = true;
        locked_old.kind = ledger::KIND_MANUAL_CONFIRMED.into();
        let ledger_map_locked: HashMap<i64, LedgerPlacementRow> = [(10i64, locked_old)].into_iter().collect();
        let mut acc4 = PreviewAcc {
            ledger_map: &ledger_map_locked,
            reclassify: false,
            ..make(false)
        };
        acc4.handle(10, note(1));
        assert_eq!((acc4.ledger_stale_rechecked_notes, acc4.manual_locked_notes), (0, 1));
    }

    #[test]
    fn rich_parsing_separates_stem_inline_and_multiline_options() {
        let flds = "单选题 页面请求列表接口提示找不到地址，第一步最应检查什么？ A. 数据库是否有数据 B. VITE_API_BASE_URL 与后端路径 C. 直接改 Dify 配置<br>分类：Spring 基础 生成：2026-12-27 12:11 来源：notes.md\x1f<b>答案：B</b>".to_string();
        let ns1 = names(&["正面", "背面"]);
        let legacy = parse_note_fields(&flds, &ns1);
        let rich = parse_note_fields_rich(&flds, &ns1);
        assert_eq!(rich.legacy, legacy);
        assert_eq!(rich.card_kind, "单选题");
        assert!(rich.has_options);
        assert_eq!(rich.stem, "页面请求列表接口提示找不到地址，第一步最应检查什么？");
        assert!(rich.options.contains("Dify"));
        assert!(!rich.stem.contains("Dify"));
        assert_eq!(rich.clean_category, "Spring 基础");
        assert!(rich.legacy.category.contains("生成：")); // 生产旧解析原样保留（记录在报告里供阶段 2 修正）
        assert_eq!(rich.source_text, "notes.md");

        let flds2 = "<div>什么是 Skills 的按需加载？</div><div>A、每次全量塞入上下文</div><div>B、用到时再读取 SKILL.md</div>\x1f答：B\x1f技能工程\x1f<a href='https://x'>a.md</a>".to_string();
        let ns2 = names(&["问题", "答案", "分类", "来源"]);
        let rich2 = parse_note_fields_rich(&flds2, &ns2);
        assert!(rich2.has_options);
        assert_eq!(rich2.stem, "什么是 Skills 的按需加载？");
        assert!(!rich2.stem.contains("SKILL.md"));
        assert_eq!(rich2.legacy.category, "技能工程");
        assert_eq!(rich2.source_text, "a.md");

        // 只有 A 没有 B 时不误判为选项（例如正文里出现“方案 A.”）
        let rich3 = parse_note_fields_rich("方案 A. 先对比两种架构再决定？", &[]);
        assert!(!rich3.has_options);
        assert!(rich3.stem.contains("方案 A."));
    }

    fn mk_v2_match() -> MatchRule {
        MatchRule::default()
    }

    fn mk_v2_rule(id: &str, name: &str, target: &str, pool: &str, f: impl FnOnce(&mut MatchRule)) -> Rule {
        let mut m = mk_v2_match();
        f(&mut m);
        Rule {
            id: id.into(),
            name: name.into(),
            enabled: true,
            target_deck: target.into(),
            match_rule: m,
            note: String::new(),
            meta: RuleMeta { axis: "测试轴".into(), pool: pool.into(), priority_rank: 0, rationale: "单测".into() },
        }
    }

    fn mk_v2_ruleset(rules: Vec<Rule>, protected: &[&str]) -> RuleSet {
        RuleSet {
            schema_version: 2,
            id: "test-v2".into(),
            name: "单测 v2".into(),
            description: String::new(),
            defaults: RuleDefaults {
                protected_deck_prefixes: protected.iter().map(|s| s.to_string()).collect(),
                keep_unmatched: true,
            },
            rules,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    fn mk_test_conn(
        decks: &[(i64, &str)],
        notes: &[(i64, &str, &str)],
        cards: &[(i64, i64, i64)],
    ) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, models TEXT);
             CREATE TABLE notetypes (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE fields (ntid INTEGER NOT NULL, ord INTEGER NOT NULL, name TEXT NOT NULL);
             CREATE TABLE notes (id INTEGER PRIMARY KEY, mid INTEGER NOT NULL, tags TEXT NOT NULL, flds TEXT NOT NULL);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER NOT NULL, did INTEGER NOT NULL);
             CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute("INSERT INTO col VALUES (1, '')", []).unwrap();
        conn.execute("INSERT INTO notetypes VALUES (1, '问答题')", []).unwrap();
        conn.execute("INSERT INTO fields VALUES (1, 0, '正面'), (1, 1, '背面')", []).unwrap();
        for (id, name) in decks {
            conn.execute("INSERT INTO decks VALUES (?1, ?2)", rusqlite::params![id, name.replace("::", "\u{1f}")]).unwrap();
        }
        for (id, tags, flds) in notes {
            conn.execute("INSERT INTO notes VALUES (?1, 1, ?2, ?3)", rusqlite::params![id, tags, flds]).unwrap();
        }
        for (cid, nid, did) in cards {
            conn.execute("INSERT INTO cards VALUES (?1, ?2, ?3)", rusqlite::params![cid, nid, did]).unwrap();
        }
        conn
    }

    #[test]
    fn rich_parsing_prefers_answer_field_and_keeps_body_meta_words() {
        let flds = "<div>示例：如何理解生成：示例说明？</div>\x1f<b>答案：B</b>\x1f解析：很长的解析文字，不应被当成答案\x1f分类：测试 生成：2026-12-28 来源：a.md";
        let p = parse_note_fields_rich(flds, &names(&["正面", "背面", "解析", "分类"]));
        assert!(p.legacy.answer.contains('B'));
        assert!(!p.legacy.answer.contains("解析文字"));
        assert_eq!(p.clean_category, "测试");
        assert_eq!(p.source_text, "a.md");
        assert!(p.stem.contains("生成：示例说明"));
        // A./B. 紧贴正文也识别为选项并剥离出主干
        let inline = parse_note_fields_rich("页面请求失败第一步应检查什么？A.看数据库 B.检查接口路径 C.改配置", &[]);
        assert!(inline.has_options);
        assert_eq!(inline.stem, "页面请求失败第一步应检查什么？");
    }

    #[test]
    fn schema_v2_rule_test_uses_production_semantics_and_excludes_with_trace() {
        let rs = mk_v2_ruleset(
            vec![
                mk_v2_rule("rag-move", "RAG 迁移", "AI::RAG", "auto", |m| {
                    m.stem_terms_any = vec!["切片".into(), "向量库".into()];
                    m.category_regex = "^RAG".into();
                    m.exclude_category_regex = "^RAG.*(习题|测验)$".into();
                }),
                mk_v2_rule("review-move", "复核候选", "AI::其他", "review", |m| {
                    m.stem_context_all = vec!["埋点".into(), "上报|采集".into()];
                    m.exclude_stem_terms = vec!["隐私".into()];
                }),
            ],
            &[],
        );
        let res = rule_test(RuleTestRequest {
            rule_set: rs,
            samples: vec![
                RuleTestSample {
                    // 题干里混入 A/B 选项：stem 匹配不应把选项里的词当题干命中（clean_category 同理）
                    question: "Guide 知识库切片与对话消息为何物理分开？<br>A. 向量库独立扩容 B. 提升并发".into(),
                    answer: "为了隔离更新频率".into(),
                    category: "RAG".into(),
                    ..Default::default()
                },
                RuleTestSample {
                    question: "RAG 切片测验题".into(),
                    answer: "".into(),
                    category: "RAG 测验".into(),
                    ..Default::default()
                },
                RuleTestSample {
                    question: "埋点如何上报？".into(),
                    answer: "".into(),
                    category: "统计".into(),
                    ..Default::default()
                },
                RuleTestSample {
                    question: "埋点如何上报隐私数据？".into(),
                    answer: "".into(),
                    category: "统计".into(),
                    ..Default::default()
                },
            ],
            deck_names: vec!["未分类".into(), "AI::RAG".into(), "AI::其他".into()],
        })
        .unwrap();
        assert_eq!(res.results.len(), 4);
        assert_eq!(res.results[0].winner_rule_id.as_deref(), Some("rag-move"));
        assert!(res.results[0].decision.starts_with("move"));
        assert!(res.results[1].winner_rule_id.is_none());
        let rag_trace = res.results[1].traces.iter().find(|t| t.rule_id == "rag-move").unwrap();
        assert!(rag_trace.excluded && rag_trace.exclude_hit.is_some(), "分类排除应给出命中片段");
        assert_eq!(res.results[2].winner_rule_id.as_deref(), Some("review-move"));
        assert!(res.results[3].winner_rule_id.is_none(), "排除主干词应 veto 本规则");
        let rev_trace = res.results[3].traces.iter().find(|t| t.rule_id == "review-move").unwrap();
        assert!(rev_trace.excluded);
    }

    #[test]
    fn production_preview_v2_pools_multicard_crossdeck_protection_and_source_axis() {
        let rs = mk_v2_ruleset(
            vec![
                mk_v2_rule("rag-auto", "RAG 自动", "AI::RAG", "auto", |m| {
                    m.stem_terms_any = vec!["RAG".into()];
                    m.source_deck_prefixes = vec!["未分类".into()];
                }),
                mk_v2_rule("track-review", "埋点复核", "AI::其他", "review", |m| {
                    m.stem_terms_any = vec!["埋点".into()];
                }),
            ],
            &["保护"],
        );
        let conn = mk_test_conn(
            &[(1, "未分类"), (2, "AI::RAG"), (3, "保护::专题"), (4, "AI::其他")],
            &[
                (100, "", "RAG 切片为什么要分开？\x1f答案一"),
                (101, "", "埋点事件如何上报？\x1f答案二"),
                (102, "", "RAG 多卡同牌组问题？\x1f答案三"),
                (103, "", "RAG 跨牌组多卡问题？\x1f答案四"),
                (104, "", "RAG 保护牌组问题？\x1f答案五"),
                (105, "", "完全无关的普通笔记？\x1f答案六"),
                (106, "", "RAG 来自非未分类的问题？\x1f答案七"),
            ],
            &[
                (1000, 100, 1),
                (1001, 101, 1),
                (1002, 102, 1), (1003, 102, 1),
                (1004, 103, 1), (1005, 103, 3),
                (1006, 104, 3),
                (1007, 105, 1),
                (1008, 106, 4),
            ],
        );
        let req = PreviewRequest {
            decks: vec!["未分类".into(), "保护".into(), "AI::其他".into()],
            include_children: true,
            rule_set: rs.clone(),
            reclassify_history: false,
        };
        let core = build_preview_on_conn_v2(
            &conn,
            &req,
            &HashMap::new(),
            &HashMap::new(),
            Vec::new(),
            "hash-1",
            "ver-1",
        )
        .unwrap();
        let s = &core.summary;
        assert_eq!(s.scanned_notes, 7);
        assert_eq!(s.scanned_cards, 9, "scanned_cards 只应计源范围内卡片（nid103 在保护::专题的 3 号卡因保护也在范围内，共 9 张）");
        assert_eq!(s.to_move_notes, 3, "nid100 auto + nid101 review + nid102 同牌组多卡");
        assert_eq!(s.auto_pool_notes, 2);
        assert_eq!(s.review_pool_notes, 1);
        assert_eq!(s.auto_nids, vec![100, 102]);
        assert_eq!(s.review_nids, vec![101]);
        assert_eq!(s.cross_deck_notes, 1);
        assert_eq!(s.cross_deck_review.len(), 1);
        assert_eq!(s.cross_deck_review[0].nid, 103);
        assert_eq!(s.cross_deck_review[0].cards.len(), 2);
        assert!(s.cross_deck_review[0].cards.iter().any(|c| c.protected && c.did == 3));
        assert_eq!(s.protected_notes, 1);
        let n102 = core.entries.iter().find(|e| e.row.nid == 102).unwrap();
        assert_eq!(n102.card_ids.len(), 2, "同一笔记两张同牌组卡片应一起迁移");
        assert_eq!(n102.row.cards, 2);
        assert_eq!(n102.row.pool, "auto");
        // nid106 位于 AI::其他，source_deck_prefixes=[未分类] 不满足；且 AI::其他 != 未分类，不迁移
        assert!(core.entries.iter().all(|e| e.row.nid != 106));
        let n100 = core.entries.iter().find(|e| e.row.nid == 100).unwrap();
        assert!(n100.row.reason.contains("关键词") || n100.row.reason.contains("命中"), "应带可解释理由: {}", n100.row.reason);
        assert!(core.rule_pack_hash == "hash-1" && core.rule_set_version == "ver-1");

        // 未变缓存：nid105 上次 unmatched 且内容哈希一致 → 走缓存跳过（不再计入 unmatched）
        let mut cache = HashMap::new();
        cache.insert(105i64, content_hash_of(&conn, 105));
        let core2 = build_preview_on_conn_v2(&conn, &req, &HashMap::new(), &cache, Vec::new(), "hash-1", "ver-1").unwrap();
        assert_eq!(core2.summary.cache_skipped_notes, 1);
        assert_eq!(core2.summary.unmatched_notes, 1, "nid105 走缓存跳过，但 nid106（来源轴不满足）仍应计未命中");
        // 内容变化（缓存哈希不匹配）→ 缓存失效，重新评估
        cache.insert(105, "different-hash".into());
        let core3 = build_preview_on_conn_v2(&conn, &req, &HashMap::new(), &cache, Vec::new(), "hash-1", "ver-1").unwrap();
        assert_eq!(core3.summary.cache_skipped_notes, 0);
        assert_eq!(core3.summary.unmatched_notes, 2, "缓存失效后 nid105 与 nid106 都重新计未命中");
    }

    fn content_hash_of(conn: &rusqlite::Connection, nid: i64) -> String {
        let (mid, tags, flds): (i64, String, String) = conn
            .query_row("SELECT mid, tags, flds FROM notes WHERE id=?1", [nid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        super::ledger::content_hash(mid, &tags, &flds)
    }

    #[test]
    fn preview_v2_honors_locked_ledger_and_external_move_detection() {
        use super::ledger::{KIND_MANUAL_CONFIRMED, KIND_RULE_KEPT};
        let rs = mk_v2_ruleset(
            vec![mk_v2_rule("rag-auto", "RAG 自动", "AI::RAG", "auto", |m| m.stem_terms_any = vec!["RAG".into()])],
            &[],
        );
        let conn = mk_test_conn(
            &[(1, "未分类"), (2, "AI::RAG"), (3, "其他")],
            &[(100, "", "RAG 问题一？\x1f答"), (101, "", "RAG 问题二？\x1f答")],
            &[(1000, 100, 1), (1001, 101, 3)],
        );
        // nid100 手动锁定 → 始终跳过；nid101 台账记录牌组=未分类但实际已在其他 → 外部移动
        let ledger_map = HashMap::from([
            (100i64, LedgerPlacementRow { nid: 100, deck: "未分类".into(), kind: KIND_MANUAL_CONFIRMED.into(), locked: true, ..Default::default() }),
            (101i64, LedgerPlacementRow { nid: 101, card_sig: String::new(), deck: "未分类".into(), kind: KIND_RULE_KEPT.into(), locked: false, ..Default::default() }),
        ]);
        let req = PreviewRequest { decks: vec!["未分类".into(), "其他".into()], include_children: true, rule_set: rs.clone(), reclassify_history: true };
        let core = build_preview_on_conn_v2(&conn, &req, &ledger_map, &HashMap::new(), Vec::new(), "h", "v").unwrap();
        assert_eq!(core.summary.manual_locked_notes, 1, "即使开启重分类历史，手动锁定仍跳过");
        assert_eq!(core.summary.external_moved_notes, 1);
        assert_eq!(core.summary.to_move_notes, 0);
        assert_eq!(core.external_marks.len(), 1);
        assert_eq!(core.external_marks[0].0, 101);
    }

    #[test]
    fn job_rows_paginates_and_matches_all_keyword_fields() {
        let jid = "test-job-rows-pagination".to_string();
        let entries: Vec<PlanEntry> = (1..=100i64)
            .map(|n| {
                let mut r = PlanRow {
                    nid: n,
                    current_deck: "未分类".into(),
                    target_deck: if n % 2 == 0 { "目标A".into() } else { "目标B".into() },
                    rule_id: "r1".into(),
                    rule_name: "规则".into(),
                    category: "分类".into(),
                    question: format!("Q-{n}"),
                    stem: format!("S-{n}"),
                    answer_preview: String::new(),
                    tags: if n == 7 { "RAG-Tag".into() } else { String::new() },
                    source_text: if n == 9 { "仅正文命中关键词".into() } else { String::new() },
                    book: String::new(),
                    chapter: String::new(),
                    cards: 1,
                    pool: if n % 2 == 0 { "auto".into() } else { "review".into() },
                    demoted: false,
                    score: 0,
                    reason: if n == 11 { "特殊原因ABC".into() } else { String::new() },
                    other_rules: Vec::new(),
                };
                if n == 3 { r.question = "RAG 基础问题".into(); }
                PlanEntry { row: r, card_ids: vec![n] }
            })
            .collect();
        jobs().lock().unwrap().insert(jid.clone(), Job { summary: Default::default(), entries, ledger_marks: Vec::new() });

        let p2 = job_rows(&jid, RowFilter { page: Some(2), page_size: Some(10), target_deck: None, rule_id: None, pool: None, keyword: None }).unwrap();
        assert_eq!(p2.total, 100);
        assert_eq!(p2.rows.len(), 10);
        assert_eq!(p2.rows[0].nid, 11);

        let p_empty = job_rows(&jid, RowFilter { page: Some(99), page_size: Some(50), target_deck: None, rule_id: None, pool: None, keyword: None }).unwrap();
        assert_eq!(p_empty.total, 100);
        assert!(p_empty.rows.is_empty());

        // 大小写不敏感 ASCII 关键词匹配 tags 中的 RAG-Tag
        let kr = job_rows(&jid, RowFilter { page: None, page_size: Some(50), target_deck: None, rule_id: None, pool: None, keyword: Some("rag".into()) }).unwrap();
        assert_eq!(kr.total, 2, "n=3 question 与 n=7 tags 均应命中: {:?}", kr.rows.iter().map(|r| r.nid).collect::<Vec<_>>());
        // 正文（source_text）关键词同样保留搜索能力
        let ks = job_rows(&jid, RowFilter { page: None, page_size: Some(50), target_deck: None, rule_id: None, pool: None, keyword: Some("仅正文".into()) }).unwrap();
        assert_eq!(ks.total, 1);
        assert_eq!(ks.rows[0].nid, 9);
        // 组合筛选 target_deck + pool + 分页
        let kf = job_rows(&jid, RowFilter { page: Some(1), page_size: Some(50), target_deck: Some("目标A".into()), rule_id: None, pool: Some("auto".into()), keyword: None }).unwrap();
        assert_eq!(kf.total, 50);
        jobs().lock().unwrap().remove(&jid);
    }

    #[test]
    fn infer_deck_prefix_renames_requires_consistent_unique_tail_match() {
        let existing: HashSet<String> = [
            "未分类",
            "AI 智能工程师",
            "AI 智能工程师::01-提示词",
            "AI 智能工程师::04-智能体",
            "AI 智能工程师::04-智能体::三方平台::Dify",
            "AI 智能工程师::开发基础::LangChain",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let referenced: BTreeSet<String> = [
            "AI智能体::01-提示词",
            "AI智能体::04-智能体",
            "AI智能体::04-智能体::三方平台::Dify",
            "AI智能体::开发基础::LangChain",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert_eq!(
            infer_deck_prefix_renames(&existing, &referenced),
            vec![("AI智能体".to_string(), "AI 智能工程师".to_string())]
        );

        // 仅一个孤立引用（无第二处印证，且不是纯空格差异）→ 不采纳，避免误配
        let single: BTreeSet<String> = ["AI智能体::01-提示词"].iter().map(|s| s.to_string()).collect();
        assert!(infer_deck_prefix_renames(&existing, &single).is_empty());

        // 纯空格/符号差异即使只有单个引用也可采纳
        assert_eq!(
            infer_deck_prefix_renames(
                &HashSet::from(["AI 智能工程师::01-提示词".to_string()]),
                &BTreeSet::from(["AI智能工程师::01-提示词".to_string()])
            ),
            vec![("AI智能工程师".to_string(), "AI 智能工程师".to_string())]
        );

        // 同一旧前缀出现两个不同新前缀候选 → 冲突，全部不采纳
        let conflict_existing: HashSet<String> = ["A 1::x", "A 2::y"].iter().map(|s| s.to_string()).collect();
        let conflict_ref: BTreeSet<String> = ["A::x", "A::y"].iter().map(|s| s.to_string()).collect();
        assert!(infer_deck_prefix_renames(&conflict_existing, &conflict_ref).is_empty());
    }

    #[test]
    fn preview_auto_adapts_renamed_target_and_protected_prefix() {
        let rs = mk_v2_ruleset(
            vec![
                mk_v2_rule("prompt-move", "提示词", "AI智能体::01-提示词", "auto", |m| {
                    m.stem_terms_any = vec!["提示词".into()];
                }),
                mk_v2_rule("agent-move", "智能体", "AI智能体::04-智能体", "auto", |m| {
                    m.stem_terms_any = vec!["MCP".into()];
                }),
            ],
            &["AI智能体"],
        );
        let conn = mk_test_conn(
            &[(1, "未分类"), (2, "AI 智能工程师"), (3, "AI 智能工程师::01-提示词"), (4, "AI 智能工程师::04-智能体")],
            &[
                (200, "", "提示词工程怎么写？\x1f答案"),
                (201, "", "MCP 工具调用是什么？\x1f答案"),
            ],
            &[(2000, 200, 1), (2001, 201, 4)],
        );
        let req = PreviewRequest {
            decks: vec!["未分类".into(), "AI 智能工程师".into()],
            include_children: true,
            rule_set: rs.clone(),
            reclassify_history: false,
        };
        let core = build_preview_on_conn_v2(&conn, &req, &HashMap::new(), &HashMap::new(), Vec::new(), "h", "v").unwrap();
        let s = &core.summary;
        assert_eq!(s.deck_renames.len(), 1);
        assert_eq!(s.deck_renames[0].from, "AI智能体");
        assert_eq!(s.deck_renames[0].to, "AI 智能工程师");
        assert_eq!(
            s.deck_renames[0].target_decks,
            vec!["AI智能体::01-提示词".to_string(), "AI智能体::04-智能体".to_string()]
        );
        assert!(s.deck_renames[0].prefixes.contains(&"AI智能体".to_string()));
        assert!(s.missing_targets.is_empty(), "改名牌组应被自动适配，不再报缺失目标");
        assert_eq!(s.protected_notes, 1, "旧保护前缀 AI智能体 应自动适配为 AI 智能工程师，继续保护子牌组");
        assert_eq!(s.to_move_notes, 1);
        let row = core.entries.iter().find(|e| e.row.nid == 200).unwrap();
        assert_eq!(row.row.target_deck, "AI 智能工程师::01-提示词");
        assert!(core.entries.iter().all(|e| e.row.nid != 201));
        assert_eq!(
            s.by_rule.iter().find(|r| r.rule_id == "prompt-move").unwrap().target_deck,
            "AI 智能工程师::01-提示词"
        );
        // 适配后规则包内容已变化：摘要/版本号随之变化，不复用旧缓存
        assert_ne!(core.rule_pack_hash, "h");
        assert_ne!(core.rule_set_version, "v");
    }

    #[test]
    fn rich_v3_recognizes_textfront_and_strips_figure_captions() {
        let ns = names(&["Front", "ClozeFront", "TextFront", "Back", "ClozeBack", "TextBack", "Remarks", "MNLink", "MNMindMap"]);
        // Front 为空时选 ClozeFront / TextFront，而不是 Remarks 或 MNLink
        let flds = "\x1f\x1f<div>RAG 检索增强中为什么要做混合检索？</div><div class=\"figure\"><img src=\"a.png\"><span class=\"hint\">原文图07：RAG 架构示意</span></div><div>自绘：补充图</div><div>图1.3中提到的架构是什么？</div>\x1f答：为了兼顾精确与召回\x1f\x1f\x1f重要备注不要当题干\x1fmnlink://x\x1f";
        let rich = parse_note_fields_rich(flds, &ns);
        assert!(rich.stem.contains("为什么要做混合检索"), "应选中 TextFront 题干: {}", rich.stem);
        assert!(!rich.stem.contains("原文图"), "图注行应剥离: {}", rich.stem);
        assert!(!rich.stem.contains("自绘："), "自绘图注应剥离: {}", rich.stem);
        assert!(rich.stem.contains("图1.3中提到的架构是什么？"), "真实图题问句不得误删: {}", rich.stem);
        assert!(rich.legacy.answer.contains("兼顾精确与召回"));

        // Category: 前缀清洗
        let c_rich = parse_note_fields_rich("Q?\x1fA\x1fCategory: RAG 生成：2026-12-30", &names(&["Front", "Back", "Category"]));
        assert_eq!(c_rich.clean_category, "RAG");
    }

    #[test]
    fn preview_crossdeck_keep_and_implicit_keep_ledger_marks() {
        let mut r_move = mk_v2_rule("move-target", "迁到RAG", "AI::RAG", "auto", |m| m.stem_terms_any = vec!["RAG".into()]);
        r_move.meta.priority_rank = 10;
        let mut r_keep_sub = mk_v2_rule("keep-parent", "父级宽泛规则", "AI", "auto", |m| m.stem_terms_any = vec!["宽泛父级".into()]);
        r_keep_sub.meta.priority_rank = 20;
        let mut r_keep_exp = mk_v2_rule("explicit-keep", "显式保留", KEEP_TARGET, "auto", |m| m.stem_terms_any = vec!["明确不动".into()]);
        r_keep_exp.meta.priority_rank = 30;
        let rs = mk_v2_ruleset(vec![r_move, r_keep_sub, r_keep_exp], &[]);
        let conn = mk_test_conn(
            &[(1, "未分类"), (2, "AI::RAG"), (3, "AI::RAG::进阶"), (4, "AI"), (5, "其它")],
            &[
                (200, "", "RAG 跨牌组但首卡已在目标？\x1f答"),
                (201, "", "宽泛父级命中但当前在目标子树？\x1f答"),
                (202, "", "明确不动就留在原位？\x1f答"),
            ],
            &[
                (2000, 200, 2), (2001, 200, 5), // 首卡在目标牌组、第二卡在其它牌组
                (2010, 201, 3), // 位于 AI::RAG::进阶（AI 的子树）
                (2020, 202, 5),
            ],
        );
        let req = PreviewRequest {
            decks: vec!["未分类".into(), "AI::RAG".into(), "AI".into(), "其它".into()],
            include_children: true,
            rule_set: rs,
            reclassify_history: false,
        };
        let core = build_preview_on_conn_v2(&conn, &req, &HashMap::new(), &HashMap::new(), Vec::new(), "h", "v").unwrap();
        let s = &core.summary;
        // nid200 首卡虽已在 AI::RAG，但跨牌组多卡 → 前置进跨牌组复核，不写 rule_kept
        assert_eq!(s.cross_deck_notes, 1);
        assert_eq!(s.cross_deck_review[0].nid, 200);
        // nid201 命中宽泛父级规则 AI（当前在子树内 → KeepSubtree）：不写 rule_kept，避免冻结后续升级
        assert_eq!(s.kept_subtree_notes, 1);
        // nid202 显式 __keep__：写 rule_kept
        assert_eq!(s.kept_by_rule_notes, 1);
        assert_eq!(core.ledger_marks.len(), 1, "只应产生 1 条 rule_kept: {:?}", core.ledger_marks.iter().map(|m| (m.nid, &m.kind)).collect::<Vec<_>>());
        assert_eq!(core.ledger_marks[0].nid, 202);
        assert_eq!(core.ledger_marks[0].kind, ledger::KIND_RULE_KEPT);
        assert!(core.ledger_marks.iter().all(|m| m.rule_set_version == "v"));
    }

    #[test]
    fn auto_guardrails_demote_deck_only_and_same_rank_conflicts() {
        // deck_regex-only 规则 + 同 priority_rank 不同目标冲突规则
        let mut r_deck_only = mk_v2_rule("deck-only", "仅按牌组", "AI::RAG", "auto", |m| {
            m.deck_regex = "^未分类$".into();
        });
        r_deck_only.meta.priority_rank = 5;
        let mut r_content = mk_v2_rule("content-rule", "题干条件", "AI::Prompt", "auto", |m| {
            m.stem_terms_any = vec!["提示词".into()];
        });
        r_content.meta.priority_rank = 5; // 与下一条测试分开

        // 1) 单独 deck-only 规则也降级
        let rs1 = mk_v2_ruleset(vec![r_deck_only.clone()], &[]);
        let conn1 = mk_test_conn(&[(1, "未分类"), (2, "AI::RAG")], &[(1, "", "普通问题\x1f答")], &[(10, 1, 1)]);
        let req1 = PreviewRequest { decks: vec!["未分类".into()], include_children: true, rule_set: rs1, reclassify_history: false };
        let core1 = build_preview_on_conn_v2(&conn1, &req1, &HashMap::new(), &HashMap::new(), Vec::new(), "h", "v").unwrap();
        assert_eq!(core1.summary.auto_pool_notes, 0);
        assert_eq!(core1.summary.review_pool_notes, 1);
        assert_eq!(core1.summary.auto_demoted_notes, 1);
        assert!(core1.summary.auto_nids.is_empty());
        assert_eq!(core1.summary.review_nids, vec![1]);
        assert!(core1.entries[0].row.demoted);
        assert!(core1.entries[0].row.reason.contains("缺少题干/分类/标签"));

        // 2) 同 priority_rank 不同目标 auto 规则冲突 → 降级；不同 priority_rank → 不降级
        let mut r_other = mk_v2_rule("other-auto", "另一条同优先级", "AI::其它", "auto", |m| m.stem_terms_any = vec!["提示词".into()]);
        r_other.meta.priority_rank = 5;
        r_content.meta.priority_rank = 5;
        let rs2 = mk_v2_ruleset(vec![r_content.clone(), r_other.clone()], &[]);
        let conn2 = mk_test_conn(&[(1, "未分类"), (2, "AI::Prompt"), (3, "AI::其它")], &[(2, "", "提示词怎么写？\x1f答")], &[(20, 2, 1)]);
        let req2 = PreviewRequest { decks: vec!["未分类".into()], include_children: true, rule_set: rs2, reclassify_history: false };
        let core2 = build_preview_on_conn_v2(&conn2, &req2, &HashMap::new(), &HashMap::new(), Vec::new(), "h", "v").unwrap();
        assert_eq!(core2.summary.auto_demoted_notes, 1);
        assert_eq!(core2.summary.auto_nids.len(), 0);
        assert_eq!(core2.entries[0].row.target_deck, "AI::Prompt", "数组顺序仍决定胜者候选");
        assert!(core2.entries[0].row.reason.contains("目标冲突"));

        // priority_rank 不同（明确排出先后）→ 不触发冲突降级
        r_other.meta.priority_rank = 6;
        let rs3 = mk_v2_ruleset(vec![r_content.clone(), r_other], &[]);
        let compiled3 = compile_rules(&rs3).unwrap();
        let mut ctx = NoteCtx {
            deck_ui: "未分类".into(), category: String::new(), question: "提示词怎么写？".into(), answer: String::new(),
            note_type: String::new(), tags_lower: HashSet::new(), stem: "提示词怎么写？".into(), clean_category: String::new(), options: String::new(),
        };
        let ck = ctx.check(&compiled3[0]);
        let hits = vec![(0usize, ck)];
        let (pool, dem, _) = auto_guardrails(&compiled3, &hits, 0);
        assert_eq!((pool.as_str(), dem), ("auto", false));

        // __keep__ 仅按牌组匹配也不降级
        let mut r_keep = mk_v2_rule("keep-deck", "整牌组保留", KEEP_TARGET, "auto", |m| m.deck_regex = "^未分类".into());
        r_keep.meta.priority_rank = 7;
        let compiled_k = compile_rules(&mk_v2_ruleset(vec![r_keep], &[])).unwrap();
        ctx.stem = "任意".into();
        let ck_k = ctx.check(&compiled_k[0]);
        let (pk, dk, _) = auto_guardrails(&compiled_k, &[(0usize, ck_k)], 0);
        assert_eq!((pk.as_str(), dk), ("auto", false));
    }

    #[test]
    fn rule_test_matches_production_pool_and_protection_semantics() {
        let mut r_deck = mk_v2_rule("deck-rule", "按牌组迁移", "AI::RAG", "auto", |m| m.deck_regex = "未分类".into());
        r_deck.meta.priority_rank = 1;
        let mut r_stem = mk_v2_rule("stem-rule", "题干含向量", "AI::向量", "auto", |m| m.stem_terms_any = vec!["向量".into()]);
        r_stem.meta.priority_rank = 2;
        let rs = mk_v2_ruleset(vec![r_deck, r_stem], &["受保护牌组"]);
        let res = rule_test(RuleTestRequest {
            rule_set: rs,
            samples: vec![
                // 选项里才有「向量」→ 生产 stem 剥离选项后 stem-rule 不命中，只有 deck-rule 命中并降级 review
                RuleTestSample { question: "缓存更新怎么做？<br>A. 用向量库 B. 定时刷新".into(), deck: "未分类".into(), ..Default::default() },
                // 保护牌组 → 与生产一致直接跳过，winner 为 None
                RuleTestSample { question: "向量检索原理？".into(), deck: "受保护牌组::子".into(), ..Default::default() },
            ],
            deck_names: vec!["未分类".into(), "AI::RAG".into(), "AI::向量".into()],
        }).unwrap();
        assert_eq!(res.results[0].winner_rule_id.as_deref(), Some("deck-rule"));
        assert!(res.results[0].decision.starts_with("move"), "前端依赖 startsWith('move') 判断迁移候选: {}", res.results[0].decision);
        assert!(res.results[0].decision.contains("默认不勾选") && res.results[0].decision.contains("降级"));
        assert!(res.results[0].traces[0].reason.contains("最终分池：review"));
        assert_eq!(res.results[1].winner_rule_id, None);
        assert!(res.results[1].decision.starts_with("keep（保护牌组跳过"));
    }
}
