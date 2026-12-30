//! 笔记本内容压缩：对 `notes.flds` 做保守 HTML 压缩，只去冗余、不改渲染语义。
//!
//! 规则（仅这些，输出严格更短才写入）：
//! 1) 删除 `<!-- ... -->` 注释（未闭合的原样保留）；
//! 2) `<pre>` / `<code>` / `<textarea>` / `<script>` / `<style>` 内部原样保留；
//! 3) 普通文本节点内连续 ASCII 空白折叠为单个空格；紧邻标签/块边界的纯空白去掉；字段首尾空白去掉；
//! 4) 删除空属性 `class=""` / `id=""` / `style=""`（含纯空白值）；
//! 5) 其他标签、属性顺序、实体、cloze、LaTeX 一律不动；多字段分隔符 `\x1f` 原样保留。

use rusqlite::{params, Connection};
use serde::Serialize;

#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContentStats {
    pub total_notes: u64,
    pub changed_notes: u64,
    pub raw_before: u64,
    pub raw_after: u64,
    pub saved: u64,
}

const RAW_TAGS: [&str; 5] = ["pre", "code", "textarea", "script", "style"];

/// 快速判定字段是否**绝不可能**被 `minify_field` 改短：
/// 不含 `<`（注释、标签清理、raw 标签块都需要 `<`），首尾无 HTML 空白，内部也没有
/// 连续空白或非普通空格（Tab/换行/回车/换页）的空白。
/// 满足上述条件时 tokenize/collapse_ws/trim 均为恒等变换，跳过全部字符串分配。
fn field_may_change(text: &str) -> bool {
    let b = text.as_bytes();
    if b.is_empty() {
        return false;
    }
    // 1) 空白折叠或首尾 trim 的必要条件（str::contains 使用 SIMD 子串查找，零分配）
    if is_html_ws(b[0])
        || is_html_ws(b[b.len() - 1])
        || text.contains("  ")
        || text.contains('\t')
        || text.contains('\n')
        || text.contains('\r')
        || b.contains(&0x0c)
    {
        return true;
    }
    // 2) 闭合注释删除的必要条件（未闭合注释不走删除分支）
    if let Some(open) = text.find("<!--") {
        if text[open + 4..].contains("-->") {
            return true;
        }
    }
    // 3) 空属性清理的必要条件：属性值为空字符串或纯空白（单空格/其它空白已由上方覆盖或显式检查）
    if text.contains("\"\"")
        || text.contains("''")
        || text.contains("=\" ")
        || text.contains("=' ")
    {
        return true;
    }
    false
}

fn is_html_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

fn is_ascii_alpha(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// 解析 `<` 之后紧跟的标签名（返回小写比较用切片，避免每次分配 String）
fn tag_name_after(text: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = text.as_bytes();
    let mut i = start;
    while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
        i += 1;
    }
    if i == start {
        return None;
    }
    Some((&text[start..i], i))
}

/// 从 `from` 开始找不区分大小写的 `needle`（needle 必须是小写 ASCII）
fn find_ci_lower(hay: &str, from: usize, needle: &str) -> Option<usize> {
    let hb = hay.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || hb.len() < nb.len() {
        return None;
    }
    let last = hb.len() - nb.len();
    let mut i = from;
    while i <= last {
        let mut ok = true;
        for k in 0..nb.len() {
            if hb[i + k].to_ascii_lowercase() != nb[k] {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 找到标签在引号之外的结束 `>`，返回其字节下标
fn find_tag_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(i);
                }
            }
        }
        i += 1;
    }
    None
}

/// 清理标签里的空 `class=""` / `id=""` / `style=""` 属性（仅当值全为 ASCII 空白/空）
fn clean_tag(tag: &str) -> String {
    let bytes = tag.as_bytes();
    if bytes.len() < 3 || bytes[0] != b'<' {
        return tag.to_string();
    }
    // 结束标签与声明标签不动
    if bytes[1] == b'/' || bytes[1] == b'!' || bytes[1] == b'?' {
        return tag.to_string();
    }
    let Some((_name, name_end)) = tag_name_after(tag, 1) else {
        return tag.to_string();
    };
    // 没有 '=' 就不可能出现空属性，直接零拷贝返回（避免给每个标签分配 String）
    if !bytes.contains(&b'=') {
        return tag.to_string();
    }
    let mut out = String::with_capacity(tag.len());
    out.push_str(&tag[..name_end]);
    let mut i = name_end;
    while i < bytes.len() {
        let b = bytes[i];
        if !is_html_ws(b) {
            // 非空白部分（'/'、'>' 或意外字符）原样拷到下一个空白
            let ch_len = tag[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            out.push_str(&tag[i..i + ch_len]);
            i += ch_len;
            continue;
        }
        // 记录空白起点，尝试匹配一个空属性
        let ws_start = i;
        while i < bytes.len() && is_html_ws(bytes[i]) {
            i += 1;
        }
        if i >= bytes.len() {
            // 尾部空白（理论上 tag 以 '>' 结尾，不会到这）
            out.push_str(&tag[ws_start..i]);
            break;
        }
        // 属性名（借用切片比较，不分配小写 String）
        let attr_start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_' || bytes[i] == b':')
        {
            i += 1;
        }
        let attr_name = &tag[attr_start..i];
        let is_target_attr = attr_name.eq_ignore_ascii_case("class")
            || attr_name.eq_ignore_ascii_case("id")
            || attr_name.eq_ignore_ascii_case("style");
        let mut matched_empty = false;
        if is_target_attr {
            let mut j = i;
            while j < bytes.len() && is_html_ws(bytes[j]) {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && is_html_ws(bytes[j]) {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let q = bytes[j];
                    let val_start = j + 1;
                    let mut k = val_start;
                    while k < bytes.len() && bytes[k] != q {
                        k += 1;
                    }
                    if k < bytes.len() && tag[val_start..k].bytes().all(is_html_ws) {
                        // 整个空属性丢弃（连同前导空白）
                        i = k + 1;
                        matched_empty = true;
                    }
                }
            }
        }
        if !matched_empty {
            out.push_str(&tag[ws_start..i]);
        }
    }
    out
}

#[derive(Debug)]
enum Seg {
    Text(String),
    Tag(String),
    Raw(String),
}

/// 在 `from` 之后寻找受保护片段（cloze / LaTeX），返回字节区间 `(start, end_exclusive)`。
fn find_protected(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            b'{' if i + 1 < bytes.len() && bytes[i + 1] == b'{' => {
                if let Some(rel) = text[i + 2..].find("}}") {
                    return Some((i, i + 2 + rel + 2));
                }
                i += 2;
            }
            b'\\' if i + 1 < bytes.len() && (bytes[i + 1] == b'(' || bytes[i + 1] == b'[') => {
                let close = if bytes[i + 1] == b'(' { "\\)" } else { "\\]" };
                if let Some(rel) = text[i + 2..].find(close) {
                    return Some((i, i + 2 + rel + 2));
                }
                i += 2;
            }
            b'$' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'$' {
                    if let Some(rel) = text[i + 2..].find("$$") {
                        return Some((i, i + 2 + rel + 2));
                    }
                    i += 2;
                } else if let Some(rel) = text[i + 1..].find('$') {
                    return Some((i, i + 1 + rel + 1));
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    None
}

fn tokenize(text: &str) -> Vec<Seg> {
    let bytes = text.as_bytes();
    let mut segs: Vec<Seg> = Vec::new();
    let mut buf = String::new();
    let flush_text = |buf: &mut String, segs: &mut Vec<Seg>| {
        if !buf.is_empty() {
            segs.push(Seg::Text(std::mem::take(buf)));
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        let lt = text[i..].find('<').map(|r| i + r);
        let prot = find_protected(text, i);
        // 受保护片段先于下一个 '<' 出现（或没有 '<'）时整段原样保留
        if let Some((ps, pe)) = prot {
            if lt.map(|l| ps < l).unwrap_or(true) {
                if ps > i {
                    buf.push_str(&text[i..ps]);
                }
                flush_text(&mut buf, &mut segs);
                segs.push(Seg::Raw(text[ps..pe].to_string()));
                i = pe;
                continue;
            }
        }
        let Some(lt) = lt else {
            buf.push_str(&text[i..]);
            break;
        };
        if lt > i {
            buf.push_str(&text[i..lt]);
        }
        // 注释
        if text[lt..].starts_with("<!--") {
            if let Some(end_rel) = text[lt + 4..].find("-->") {
                i = lt + 4 + end_rel + 3;
                continue;
            }
            // 未闭合的注释：原样保留剩余内容
            buf.push_str(&text[lt..]);
            break;
        }
        let next = bytes.get(lt + 1).copied();
        let is_tag_start = match next {
            Some(b) if is_ascii_alpha(b) || b == b'/' || b == b'!' || b == b'?' => true,
            _ => false,
        };
        if !is_tag_start {
            buf.push('<');
            i = lt + 1;
            continue;
        }
        let Some(end) = find_tag_end(text, lt + 1) else {
            buf.push_str(&text[lt..]);
            break;
        };
        let tag = &text[lt..=end];
        let is_close = next == Some(b'/');
        // 原始内容块：<pre> / <code> / <textarea> / <script> / <style>
        if !is_close && is_ascii_alpha(next.unwrap()) {
            if let Some((name, _)) = tag_name_after(tag, 1) {
                if let Some(raw_tag) = RAW_TAGS.iter().find(|rt| name.eq_ignore_ascii_case(rt)).copied() {
                    if !tag.trim_end().ends_with("/>") {
                    let close_pat = format!("</{}", raw_tag);
                    let body_from = end + 1;
                    if let Some(c_rel) = find_ci_lower(text, body_from, &close_pat) {
                        let after_name = c_rel + close_pat.len();
                        let boundary = bytes
                            .get(after_name)
                            .map(|b| is_html_ws(*b) || *b == b'>')
                            .unwrap_or(false);
                        if boundary {
                            if let Some(c_end) = text[after_name..].find('>') {
                                let raw_end = after_name + c_end;
                                flush_text(&mut buf, &mut segs);
                                segs.push(Seg::Raw(text[lt..=raw_end].to_string()));
                                i = raw_end + 1;
                                continue;
                            }
                        }
                    }
                    // 没找到闭合标签：保守起见剩余内容全部视为原始块
                    flush_text(&mut buf, &mut segs);
                    segs.push(Seg::Raw(text[lt..].to_string()));
                    break;
                    }
                }
            }
        }
        flush_text(&mut buf, &mut segs);
        if is_close {
            segs.push(Seg::Tag(tag.to_string()));
        } else {
            segs.push(Seg::Tag(clean_tag(tag)));
        }
        i = end + 1;
    }
    flush_text(&mut buf, &mut segs);
    segs
}

fn collapse_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_ws = false;
    for ch in s.chars() {
        if ch.is_ascii() && is_html_ws(ch as u8) {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.push(ch);
        }
    }
    out
}

/// 压缩单个字段的 HTML。返回 `Some(new)` 仅当内容严格变短。
///
/// 文本节点只折叠连续空白、不删除标签间仅有的那个空格：`</b> <i>` 的空格有语义，
/// 只有字段首尾的纯空白才会被去掉。
pub fn minify_field(text: &str) -> Option<String> {
    if !field_may_change(text) {
        return None;
    }
    // 去掉注释后合并相邻文本
    let mut merged: Vec<Seg> = Vec::new();
    for seg in tokenize(text) {
        match seg {
            Seg::Text(t) => {
                if let Some(Seg::Text(prev)) = merged.last_mut() {
                    prev.push_str(&t);
                } else {
                    merged.push(Seg::Text(t));
                }
            }
            other => merged.push(other),
        }
    }
    let n = merged.len();
    let mut out = String::with_capacity(text.len());
    for (idx, seg) in merged.into_iter().enumerate() {
        match seg {
            Seg::Text(t) => {
                let c = collapse_ws(&t);
                let s1 = if idx == 0 { c.trim_start_matches(' ') } else { c.as_str() };
                let s2 = if idx + 1 == n { s1.trim_end_matches(' ') } else { s1 };
                out.push_str(s2);
            }
            Seg::Tag(t) => out.push_str(&t),
            Seg::Raw(r) => out.push_str(&r),
        }
    }
    if out.len() < text.len() {
        Some(out)
    } else {
        None
    }
}

/// 压缩整条 `notes.flds`（保留 `\x1f` 字段分隔符）。
pub fn minify_flds(flds: &str) -> Option<String> {
    // 懒构建输出缓冲：未改动的字段只拷贝切片，不逐字段分配 String / Vec。
    let mut out: Option<String> = None;
    let mut copied_until = 0usize;
    let mut pos = 0usize;
    for field in flds.split('\x1f') {
        let end = pos + field.len();
        if let Some(new_field) = minify_field(field) {
            let buf = out.get_or_insert_with(|| String::with_capacity(flds.len()));
            buf.push_str(&flds[copied_until..pos]);
            buf.push_str(&new_field);
            copied_until = end;
        }
        pos = end + 1; // 跳过 \x1f 分隔符字节
    }
    if let Some(mut out) = out {
        out.push_str(&flds[copied_until..]);
        Some(out)
    } else {
        None
    }
}

fn scan_notes(conn: &Connection) -> Result<(ContentStats, Vec<(i64, String)>), String> {
    let mut stmt = conn
        .prepare("SELECT id, flds FROM notes")
        .map_err(|e| format!("读取笔记失败：{e}"))?;
    let mut stats = ContentStats::default();
    let mut updates: Vec<(i64, String)> = Vec::new();
    let mut rows = stmt.query([]).map_err(|e| format!("查询笔记失败：{e}"))?;
    while let Some(row) = rows.next().map_err(|e| format!("读取笔记行失败：{e}"))? {
        let id: i64 = row.get(0).map_err(|e| format!("读取笔记 id 失败：{e}"))?;
        let flds = row
            .get_ref(1)
            .ok()
            .and_then(|v| v.as_str().ok())
            .unwrap_or("");
        stats.total_notes += 1;
        if let Some(new_flds) = minify_flds(flds) {
            stats.raw_before += flds.len() as u64;
            stats.raw_after += new_flds.len() as u64;
            stats.changed_notes += 1;
            updates.push((id, new_flds));
        }
    }
    stats.saved = stats.raw_before.saturating_sub(stats.raw_after);
    Ok((stats, updates))
}

/// 只读预估笔记内容可压缩空间（不写库）。
pub fn preview_content_in(conn: &Connection) -> Result<ContentStats, String> {
    let (stats, _updates) = scan_notes(conn)?;
    Ok(stats)
}

/// 压缩集合里所有笔记字段：单事务分批更新，`mod=now`、`usn=-1`。
pub fn compress_notes_in(conn: &Connection, now_secs: i64) -> Result<ContentStats, String> {
    let (stats, updates) = scan_notes(conn)?;
    if updates.is_empty() {
        return Ok(stats);
    }
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("开启笔记内容事务失败：{e}"))?;
    {
        let mut upd = tx
            .prepare("UPDATE notes SET flds = ?1, mod = ?2, usn = -1 WHERE id = ?3")
            .map_err(|e| format!("准备笔记更新失败：{e}"))?;
        for chunk in updates.chunks(500) {
            for (id, flds) in chunk {
                upd.execute(params![flds, now_secs, id])
                    .map_err(|e| format!("更新笔记内容失败：{e}"))?;
            }
        }
    }
    tx.commit().map_err(|e| format!("提交笔记内容事务失败：{e}"))?;
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eq_min(input: &str, expect: &str) {
        assert_eq!(minify_field(input).as_deref(), Some(expect), "input: {input:?}");
    }

    #[test]
    fn removes_comments_and_collapses_whitespace() {
        eq_min("<div>\n  hello   world \n</div>\n", "<div> hello world </div>");
        eq_min("a  <!-- note -->  b", "a b");
        eq_min("<!-- multi\nline --><p>x</p>", "<p>x</p>");
        eq_min("  <p> 你好   世界 </p>  ", "<p> 你好 世界 </p>");
        // 行内标签之间的单个空格有语义，必须保留
        eq_min("<b>a</b>\n  <i>b</i>", "<b>a</b> <i>b</i>");
    }

    #[test]
    fn keeps_pre_code_script_style_raw() {
        let pre = "<pre>  a    b\n c  </pre>  <p> d   e </p>";
        let out = minify_field(pre).unwrap();
        assert!(out.starts_with("<pre>  a    b\n c  </pre>"));
        assert!(out.ends_with("<p> d e </p>"));
        let code = "<code>  x   =   1 </code>";
        assert!(minify_field(code).is_none());
        let script = "<script> var  a = 1;  <!-- not html --> </script>";
        assert!(minify_field(script).is_none());
        let style = "<style> .a  {  color: red } </style>";
        assert!(minify_field(style).is_none());
        let area = "<textarea>  keep   spaces </textarea>";
        assert!(minify_field(area).is_none());
    }

    #[test]
    fn strips_only_empty_presentation_attrs() {
        eq_min("<div class=\"\" style=\"   \" id=''>x</div>", "<div>x</div>");
        assert!(minify_field("<span class=\"hi\" style=\"color:red\">x</span>").is_none());
        // 非空值/其他属性不动
        let keep = "<img src=\"a.png\" width=\"100\" class=\"\">";
        eq_min(keep, "<img src=\"a.png\" width=\"100\">");
        let keep2 = "<a href=\"#\" title=\"a > b\">x</a>";
        assert!(minify_field(keep2).is_none());
    }

    #[test]
    fn preserves_cloze_latex_and_entities() {
        let cloze = "<div>\n  {{c1:: 巴黎  }}   是   {{\"c2::x\"}} 的首都\n</div>";
        let out = minify_field(cloze).expect("surrounding whitespace should shrink");
        assert!(out.contains("{{c1:: 巴黎  }}"), "out: {out}");
        assert!(out.contains("{{\"c2::x\"}}"), "out: {out}");
        assert!(!out.contains('\n'));
        let latex = "<div>\n \\( x  =  y \\)   <span> \\( \\frac{1}{2} \\) </span>\n</div>";
        let out2 = minify_field(latex).expect("surrounding whitespace should shrink");
        assert!(out2.contains("\\( x  =  y \\)"), "out: {out2}");
        assert!(out2.contains("\\( \\frac{1}{2} \\)"), "out: {out2}");
        // 已是最简形态时不再变化
        assert!(minify_field("<div>{{c1:: x }} 是 {{c2::y}}</div>").is_none());
        let ent = "<p>&nbsp;&nbsp;x&nbsp;</p>";
        assert!(minify_field(ent).is_none());
    }

    #[test]
    fn idempotent_and_noop_returns_none() {
        let raw = "<div class=\"\">\n  <!-- c -->\n  <p> a   b </p>\n</div>";
        let once = minify_field(raw).unwrap();
        assert!(minify_field(&once).is_none(), "二次压缩不应再变化: {once:?}");
        assert!(minify_field("<p>plain</p>").is_none());
        assert!(minify_field("").is_none());
        assert!(minify_field("a < b and c > d").is_none());
    }

    #[test]
    fn keeps_field_separator_intact() {
        let flds = "<div> a  </div>\x1f<div>  b </div>\x1fplain";
        let out = minify_flds(flds).unwrap();
        let parts: Vec<&str> = out.split('\x1f').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "<div> a </div>");
        assert_eq!(parts[1], "<div> b </div>");
        assert_eq!(parts[2], "plain");
    }

    #[test]
    fn compress_notes_in_updates_changed_rows_only() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id INTEGER PRIMARY KEY, flds TEXT NOT NULL, mod INTEGER NOT NULL, usn INTEGER NOT NULL);
             INSERT INTO notes VALUES (1, '<div>  a   b </div>', 100, 5);
             INSERT INTO notes VALUES (2, '<p>plain</p>', 200, 7);
             INSERT INTO notes VALUES (3, '<div> c </div>\x1f<span class=\"\"> d </span>', 300, 9);",
        )
        .unwrap();
        let st = compress_notes_in(&conn, 999).unwrap();
        assert_eq!(st.total_notes, 3);
        assert_eq!(st.changed_notes, 2);
        assert_eq!(st.raw_before, "<div>  a   b </div>".len() as u64 + "<div> c </div>\x1f<span class=\"\"> d </span>".len() as u64);
        assert!(st.saved > 0);
        let (f1, m1, u1): (String, i64, i64) = conn
            .query_row("SELECT flds, mod, usn FROM notes WHERE id=1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!((f1.as_str(), m1, u1), ("<div> a b </div>", 999, -1));
        let (f2, m2, u2): (String, i64, i64) = conn
            .query_row("SELECT flds, mod, usn FROM notes WHERE id=2", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap();
        assert_eq!((f2.as_str(), m2, u2), ("<p>plain</p>", 200, 7));
        let (f3, u3): (String, i64) = conn
            .query_row("SELECT flds, usn FROM notes WHERE id=3", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(f3, "<div> c </div>\x1f<span> d </span>");
        assert_eq!(u3, -1);
        // 再次压缩无变化
        let st2 = compress_notes_in(&conn, 1000).unwrap();
        assert_eq!(st2.changed_notes, 0);
    }


    #[test]
    fn field_may_change_fast_path_never_skips_shrinkable_input() {
            fn reference_minify(text: &str) -> Option<String> {
                // 不走 field_may_change 快路径的原始完整流程副本，用来验证快路径零漏判
                let mut merged: Vec<Seg> = Vec::new();
                for seg in tokenize(text) {
                    match seg {
                        Seg::Text(t) => {
                            if let Some(Seg::Text(prev)) = merged.last_mut() {
                                prev.push_str(&t);
                            } else {
                                merged.push(Seg::Text(t));
                            }
                        }
                        other => merged.push(other),
                    }
                }
                let n = merged.len();
                let mut out = String::with_capacity(text.len());
                for (idx, seg) in merged.into_iter().enumerate() {
                    match seg {
                        Seg::Text(t) => {
                            let mut c = collapse_ws(&t);
                            if idx == 0 { c = c.trim_start_matches(' ').to_string(); }
                            if idx + 1 == n { c = c.trim_end_matches(' ').to_string(); }
                            if c.is_empty() { continue; }
                            out.push_str(&c);
                        }
                        Seg::Tag(t) => out.push_str(&t),
                        Seg::Raw(r) => out.push_str(&r),
                    }
                }
                if out.len() < text.len() { Some(out) } else { None }
            }
            let mut seed: u64 = 987654321;
            let pieces = [
                "<b>", "</b>", "<div class=\"\">", "<span class=' '>", "<img src='a.png'>",
                "<!-- c -->", "<!-- unclosed", " text ", "  ", "\t", "\n", "\r", "\x0c", "你", " ", "a",
                "<pre>a  b</pre>", "<script>x  = 1</script>", "''", "\"\"", "={{c1::x}}", "\\(a\\)",
            ];
            let mut checked_some = 0usize;
            for _ in 0..10_000 {
                let mut s = String::new();
                for _ in 0..6 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    s.push_str(pieces[((seed >> 33) as usize) % pieces.len()]);
                }
                let expected = reference_minify(&s);
                if expected.is_some() {
                    checked_some += 1;
                    assert!(field_may_change(&s), "fast path missed shrinkable input: {:?}", s);
                }
                assert_eq!(minify_field(&s), expected, "minify mismatch on {:?}", s);
            }
            assert!(checked_some > 3000, "expected diverse shrinkable samples, got {checked_some}");
        }
}
