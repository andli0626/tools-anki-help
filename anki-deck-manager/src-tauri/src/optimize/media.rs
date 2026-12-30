//! 附件（collection.media）体检与无损去重。
//! 与 `anki_optimize.py` 的媒体部分对等：只报告不删文件；去重只把重复文件的引用改指向同一份。

use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::Path;

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DupGroup {
    pub size: u64,
    pub names: Vec<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MediaReport {
    pub dir: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub unused_count: usize,
    pub unused_bytes: u64,
    pub unused_sample: Vec<String>,
    pub missing_count: usize,
    pub missing_sample: Vec<String>,
    pub dup_group_count: usize,
    pub dup_files: usize,
    pub dup_bytes: u64,
    pub dup_examples: Vec<DupGroup>,
}

pub struct MediaAnalysis {
    pub dir: String,
    pub files: BTreeMap<String, u64>,
    pub total_bytes: u64,
    #[allow(dead_code)]
    pub refs: HashSet<String>,
    #[allow(dead_code)]
    pub template_text: String,
    /// 模板/CSS 文本中出现过子串匹配的文件名集合（与 `template_text.contains(name)` 等价）。
    pub template_refs: HashSet<String>,
    pub unused: Vec<String>,
    pub unused_bytes: u64,
    pub missing: Vec<String>,
    pub dup_groups: Vec<(u64, Vec<String>)>,
    pub dup_files: usize,
    pub dup_bytes: u64,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaDedupeResult {
    pub files: usize,
    pub notes: usize,
}

pub fn ext_of(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i..].to_lowercase(),
        _ => "(无后缀)".to_string(),
    }
}

pub fn list_media_files(dir: &Path) -> BTreeMap<String, u64> {
    let Ok(entries) = fs::read_dir(dir) else {
        return BTreeMap::new();
    };
    let entries: Vec<_> = entries
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .collect();
    // 6.6 万个文件逐个 stat 在单线程下需数百毫秒；用有界 I/O 池并行取元数据。
    super::io_pool().install(|| {
        entries
            .into_par_iter()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().into_owned();
                let meta = entry.metadata().ok()?;
                if meta.is_file() { Some((name, meta.len())) } else { None }
            })
            .collect()
    })
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(raw: &str) -> String {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 对应脚本 `_media_name`：去 query/fragment、URL 解码、取 basename。
pub fn media_name(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some(pos) = s.find(|c| c == '?' || c == '#') {
        s = &s[..pos];
    }
    let decoded = percent_decode(s);
    let base = decoded
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or("")
        .to_string();
    base
}

fn match_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len()
        && hay[..needle.len()]
            .iter()
            .zip(needle.iter())
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

/// 等价于脚本两条正则：`(?:src|data-src)\s*=\s*["']([^"']+)["']` 与 `\[sound:([^\]]+)\]`。
pub fn parse_media_names(text: &str) -> Vec<String> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < n {
        // src= / data-src=（data-src 内含 src，命 src 即可覆盖两者）
        if b[i].eq_ignore_ascii_case(&b's')
            && i + 3 <= n
            && match_ci(&b[i..], b"src")
        {
            let mut j = i + 3;
            while j < n && is_ws(b[j]) {
                j += 1;
            }
            if j < n && b[j] == b'=' {
                j += 1;
                while j < n && is_ws(b[j]) {
                    j += 1;
                }
                if j < n && (b[j] == b'"' || b[j] == b'\'') {
                    let quote = b[j];
                    j += 1;
                    let start = j;
                    while j < n && b[j] != quote {
                        j += 1;
                    }
                    if j < n {
                        let name = media_name(&text[start..j]);
                        if !name.is_empty() {
                            out.push(name);
                        }
                        i = j + 1;
                        continue;
                    }
                }
            }
        }
        if b[i] == b'[' && i + 7 <= n && match_ci(&b[i..], b"[sound:") {
            let start = i + 7;
            let mut j = start;
            while j < n && b[j] != b']' {
                j += 1;
            }
            if j < n {
                let name = media_name(&text[start..j]);
                if !name.is_empty() {
                    out.push(name);
                }
                i = j + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn note_media_refs(conn: &Connection) -> Result<HashSet<String>, String> {
    let mut refs = HashSet::new();
    let mut stmt = conn.prepare("SELECT flds FROM notes").map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let flds = row
            .get_ref(0)
            .ok()
            .and_then(|v| v.as_str().ok())
            .unwrap_or("");
        for name in parse_media_names(flds) {
            refs.insert(name);
        }
    }
    Ok(refs)
}

fn template_media_text(conn: &Connection) -> Result<String, String> {
    use super::pb;
    let mut chunks: Vec<String> = Vec::new();
    if let Ok(mut stmt) = conn.prepare("SELECT config FROM templates") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) {
            for row in rows {
                let blob = row.map_err(|e| e.to_string())?;
                for (_f, v) in pb::fields(&blob) {
                    chunks.push(String::from_utf8_lossy(v).into_owned());
                }
            }
        }
    }
    // 笔记类型 CSS（notetypes.config）里也可能引用背景图等附件，同样视为已引用
    if let Ok(mut stmt) = conn.prepare("SELECT config FROM notetypes") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) {
            for row in rows {
                let blob = row.map_err(|e| e.to_string())?;
                for (_f, v) in pb::fields(&blob) {
                    chunks.push(String::from_utf8_lossy(v).into_owned());
                }
            }
        }
    }
    Ok(chunks.join("\0"))
}

/// 用 Aho-Corasick 重叠匹配一次扫描模板文本，找出所有作为子串出现的文件名；
/// 语义与对每个文件名执行 `template_text.contains(name)` 完全等价。
fn find_template_referenced_names<'a>(
    template_text: &str,
    names: impl Iterator<Item = &'a str>,
) -> Option<HashSet<String>> {
    let patterns: Vec<&str> = names.filter(|n| !n.is_empty()).collect();
    if patterns.is_empty() {
        return Some(HashSet::new());
    }
    let ac = aho_corasick::AhoCorasick::new(&patterns).ok()?;
    let mut matched: HashSet<String> = HashSet::new();
    for m in ac.find_overlapping_iter(template_text.as_bytes()) {
        matched.insert(patterns[m.pattern().as_usize()].to_string());
    }
    Some(matched)
}

fn files_equal(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (fs::File::open(a), fs::File::open(b)) else {
        return false;
    };
    let mut ba = vec![0u8; 1 << 20];
    let mut bb = vec![0u8; 1 << 20];
    loop {
        let Ok(na) = fa.read(&mut ba) else { return false };
        let Ok(nb) = fb.read(&mut bb) else { return false };
        if na != nb {
            return false;
        }
        if na == 0 {
            return true;
        }
        if ba[..na] != bb[..nb] {
            return false;
        }
    }
}

/// 精确重复文件分组：先按大小筛（≥1 KiB 且同尺寸至少 2 个），再逐字节比较内容。
/// 读取文件用于快速预哈希：小文件一次读全量，超大文件读首/尾各 4 MiB（仍由 `files_equal` 最终精确确认）。
fn quick_file_hash(path: &Path, size: u64) -> u64 {
    use std::hash::Hasher;
    use std::io::{Read, Seek, SeekFrom};
    // 只读取首 16 KiB + 尾 8 KiB + 文件大小做分桶哈希（磁盘 I/O 比全量读取减少一个数量级）；
    // 所有哈希分桶最终仍调用 files_equal 做逐字节精确确认，绝不因哈希碰撞误判为重复。
    let mut h = std::hash::DefaultHasher::new();
    h.write_u64(size);
    if let Ok(mut f) = fs::File::open(path) {
        let mut head = [0u8; 16 * 1024];
        if let Ok(n) = f.read(&mut head) {
            h.write(&head[..n]);
        }
        if size > 24 * 1024 {
            if f.seek(SeekFrom::End(-(8 * 1024))).is_ok() {
                let mut tail = [0u8; 8 * 1024];
                if let Ok(n) = f.read(&mut tail) {
                    h.write(&tail[..n]);
                }
            }
        }
    }
    h.finish()
}

pub fn find_duplicate_files(files: &BTreeMap<String, u64>, media_dir: &Path) -> Vec<(u64, Vec<String>)> {
    let mut by_size: BTreeMap<u64, Vec<&String>> = BTreeMap::new();
    for (name, size) in files.iter() {
        by_size.entry(*size).or_default().push(name);
    }
    let cands: Vec<&str> = by_size
        .iter()
        .filter(|(size, names)| **size >= 1024 && names.len() >= 2)
        .flat_map(|(_size, names)| names.iter().map(|n| n.as_str()))
        .collect();
    let hashes: Vec<u64> = super::io_pool().install(|| {
        cands
            .par_iter()
            .map(|name| quick_file_hash(&media_dir.join(name), *files.get(*name).unwrap_or(&0)))
            .collect()
    });
    let mut hash_cursor = 0usize;

    let mut groups: Vec<(u64, Vec<String>)> = Vec::new();
    for (size, names) in by_size.iter() {
        if *size < 1024 || names.len() < 2 {
            continue;
        }
        let mut buckets: Vec<(String, Vec<String>)> = Vec::new(); // (规范文件, 同内容文件)
        let mut buckets_by_hash: HashMap<u64, Vec<usize>> = HashMap::new();
        for name in names.iter() {
            let path = media_dir.join(name.as_str());
            let h = hashes.get(hash_cursor).copied().unwrap_or(0);
            hash_cursor += 1;
            let mut placed = false;
            if let Some(idxs) = buckets_by_hash.get(&h) {
                for &bi in idxs {
                    let canon = &buckets[bi].0;
                    if files_equal(&media_dir.join(canon.as_str()), &path) {
                        buckets[bi].1.push((*name).clone());
                        placed = true;
                        break;
                    }
                }
            }
            if !placed {
                let bi = buckets.len();
                buckets.push(((**name).clone(), vec![(**name).clone()]));
                buckets_by_hash.entry(h).or_default().push(bi);
            }
        }
        for (_canon, mut members) in buckets {
            if members.len() > 1 {
                members.sort();
                groups.push((*size, members));
            }
        }
    }
    groups
}

pub fn analyze_media(conn: &Connection, media_dir: &Path) -> Result<MediaAnalysis, String> {
    let files = list_media_files(media_dir);
    let total_bytes = files.values().sum();
    let refs = note_media_refs(conn)?;
    let template_text = template_media_text(conn)?;
    let template_refs = match find_template_referenced_names(&template_text, files.keys().map(|k| k.as_str())) {
        Some(s) => s,
        None => files
            .keys()
            .filter(|n| template_text.contains(n.as_str()))
            .cloned()
            .collect(),
    };
    let unused: Vec<String> = files
        .keys()
        .filter(|n| !refs.contains(*n) && !template_refs.contains(*n))
        .cloned()
        .collect();
    let unused_bytes = unused.iter().map(|n| *files.get(n).unwrap_or(&0)).sum();
    let missing: Vec<String> = refs
        .iter()
        .filter(|r| {
            !files.contains_key(*r)
                && r.contains('.')
                && !r.starts_with('#')
                && !r.starts_with("http")
                && !r.starts_with("mailto")
        })
        .cloned()
        .collect();
    let mut missing = missing;
    missing.sort();
    let dup_groups = find_duplicate_files(&files, media_dir);
    let dup_files = dup_groups.iter().map(|(_s, g)| g.len() - 1).sum();
    let dup_bytes = dup_groups
        .iter()
        .map(|(s, g)| s * (g.len() as u64 - 1))
        .sum();
    Ok(MediaAnalysis {
        dir: media_dir.display().to_string(),
        files,
        total_bytes,
        refs,
        template_text,
        template_refs,
        unused,
        unused_bytes,
        missing,
        dup_groups,
        dup_files,
        dup_bytes,
    })
}

pub fn to_report(info: &MediaAnalysis) -> MediaReport {
    let mut groups = info.dup_groups.clone();
    groups.sort_by_key(|(s, g)| std::cmp::Reverse(s * (g.len() as u64 - 1)));
    MediaReport {
        dir: info.dir.clone(),
        file_count: info.files.len(),
        total_bytes: info.total_bytes,
        unused_count: info.unused.len(),
        unused_bytes: info.unused_bytes,
        unused_sample: info.unused.iter().take(10).cloned().collect(),
        missing_count: info.missing.len(),
        missing_sample: info.missing.iter().take(10).cloned().collect(),
        dup_group_count: info.dup_groups.len(),
        dup_files: info.dup_files,
        dup_bytes: info.dup_bytes,
        dup_examples: groups
            .into_iter()
            .take(3)
            .map(|(size, names)| DupGroup { size, names })
            .collect(),
    }
}

fn is_boundary_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.' || c == '-'
}

/// 等价于 `re.sub(r"(?<![\w.\-])" + re.escape(old) + r"(?![\w.\-])", new, text)`。
pub(crate) fn replace_bounded(text: &str, old: &str, new: &str) -> (String, bool) {
    if old.is_empty() {
        return (text.to_string(), false);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut changed = false;
    for (idx, m) in text.match_indices(old) {
        if idx < last {
            continue;
        }
        let end = idx + m.len();
        let prev_ok = text[..idx]
            .chars()
            .next_back()
            .map(|c| !is_boundary_char(c))
            .unwrap_or(true);
        let next_ok = text[end..]
            .chars()
            .next()
            .map(|c| !is_boundary_char(c))
            .unwrap_or(true);
        if prev_ok && next_ok {
            out.push_str(&text[last..idx]);
            out.push_str(new);
            last = end;
            changed = true;
        }
    }
    if !changed {
        return (text.to_string(), false);
    }
    out.push_str(&text[last..]);
    (out, true)
}

/// 合并重复文件引用：内容完全相同的文件指向同一份（规范文件取名字最短者），不删文件。
pub fn dedupe_media(conn: &Connection, info: &MediaAnalysis) -> Result<MediaDedupeResult, String> {
    let mut mapping: HashMap<String, String> = HashMap::new();
    for (_size, names) in info.dup_groups.iter() {
        let mut sorted = names.clone();
        sorted.sort_by_key(|n| (n.len(), n.clone()));
        let Some(canon) = sorted.first().cloned() else {
            continue;
        };
        for name in sorted.iter().skip(1) {
            if info.template_refs.contains(name) {
                continue;
            }
            mapping.insert(name.clone(), canon.clone());
        }
    }
    if mapping.is_empty() {
        return Ok(MediaDedupeResult::default());
    }
    let now = chrono::Local::now().timestamp();
    let mut updates: Vec<(String, i64)> = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT id, flds FROM notes").map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let nid: i64 = row.get(0).map_err(|e| e.to_string())?;
            let flds: String = row.get::<_, Option<String>>(1).map_err(|e| e.to_string())?.unwrap_or_default();
            let mut hits: BTreeSet<String> = BTreeSet::new();
            for name in parse_media_names(&flds) {
                if mapping.contains_key(&name) {
                    hits.insert(name);
                }
            }
            if hits.is_empty() {
                continue;
            }
            let mut new_text = flds.clone();
            for old in hits.iter() {
                let target = &mapping[old];
                let (replaced, changed) = replace_bounded(&new_text, old, target);
                if changed {
                    new_text = replaced;
                }
            }
            if new_text != flds {
                updates.push((new_text, nid));
            }
        }
    }
    for (new_text, nid) in updates.iter() {
        conn.execute(
            "UPDATE notes SET flds = ?1, usn = -1, mod = ?2 WHERE id = ?3",
            params![new_text, now, nid],
        )
        .map_err(|e| format!("改写附件引用失败：{e}"))?;
    }
    Ok(MediaDedupeResult {
        files: mapping.len(),
        notes: updates.len(),
    })
}

fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

pub fn export_media_csv(info: &MediaAnalysis, path: &Path) -> Result<(), String> {
    let mut out = String::from("类型,文件名,字节\n");
    for name in info.unused.iter() {
        let size = info.files.get(name).copied().unwrap_or(0);
        out.push_str(&format!("未引用,{},{}\n", csv_escape(name), size));
    }
    for (size, names) in info.dup_groups.iter() {
        for name in names.iter() {
            out.push_str(&format!("重复,{},{}\n", csv_escape(name), size));
        }
    }
    for name in info.missing.iter() {
        out.push_str(&format!("引用缺失,{},0\n", csv_escape(name)));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?;
    }
    fs::write(path, out).map_err(|e| format!("写入 CSV 失败：{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_name_decodes_and_strips_query() {
        assert_eq!(media_name("https://x/a/%E4%BD%A0%E5%A5%BD.png?v=2"), "你好.png");
        assert_eq!(media_name("images/a%20b.jpg#x"), "a b.jpg");
        assert_eq!(media_name("<img src='x'>"), "<img src='x'>");
    }

    #[test]
    fn parse_media_names_handles_src_and_sound() {
        let text = r#"<img src="a.png"><div data-src='sub/b.jpg'></div>[sound:c.mp3] &lt;img src="d.png"&gt;"#;
        let names = parse_media_names(text);
        assert!(names.contains(&"a.png".to_string()));
        assert!(names.contains(&"b.jpg".to_string()));
        assert!(names.contains(&"c.mp3".to_string()));
        assert!(names.contains(&"d.png".to_string()));
    }

    #[test]
    fn replace_bounded_respects_word_boundaries() {
        let (out, changed) = replace_bounded("x old.png y myold.png old.png.bak old.png", "old.png", "new.png");
        assert!(changed);
        assert_eq!(out, "x new.png y myold.png old.png.bak new.png");
    }

    #[test]
    fn csv_escape_quotes_special_fields() {
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape("a\"b"), "\"a\"\"b\"");
        assert_eq!(csv_escape("plain.png"), "plain.png");
    }


    #[test]
    fn duplicate_prehash_and_template_ac_match_exact_semantics() {
            use std::fs;
            let dir = std::env::temp_dir().join(format!(
                "ankihub-dup-hash-{}-{}",
                std::process::id(),
                chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
            ));
            fs::create_dir_all(&dir).unwrap();
            let mut files = BTreeMap::new();
            let x = vec![b'x'; 2048];
            let mut y = vec![b'x'; 2048];
            y[2040] = b'y'; // 同尺寸但尾部不同内容
            for (name, data) in [("a.png", &x), ("b.png", &y), ("c.png", &x), ("d.png", &x)] {
                fs::write(dir.join(name), data).unwrap();
                files.insert(name.to_string(), data.len() as u64);
            }
            // 同尺寸小文件（<1024）不参与去重
            fs::write(dir.join("s1.png"), [1u8, 2]).unwrap();
            fs::write(dir.join("s2.png"), [1u8, 2]).unwrap();
            files.insert("s1.png".into(), 2);
            files.insert("s2.png".into(), 2);
            // 空文件尺寸组同样跳过
            fs::write(dir.join("z1"), []).unwrap();
            fs::write(dir.join("z2"), []).unwrap();
            files.insert("z1".into(), 0);
            files.insert("z2".into(), 0);
    
            let groups = find_duplicate_files(&files, &dir);
            assert_eq!(groups.len(), 1);
            assert_eq!(groups[0].0, 2048);
            assert_eq!(groups[0].1, vec!["a.png".to_string(), "c.png".to_string(), "d.png".to_string()]);
    
            // 模板引用：重叠子串（a.png 是 ba.png 的子串）也必须命中，与 str::contains 完全一致
            let text = "background: url('ba.png'); /* a+b[1].png */ \"other.png\"";
            let names = ["a.png", "ba.png", "a+b[1].png", "missing.png", "other.png"];
            let got = find_template_referenced_names(text, names.iter().copied()).unwrap();
            for n in names {
                assert_eq!(got.contains(n), text.contains(n), "template ref mismatch for {n}");
            }
            let _ = fs::remove_dir_all(&dir);
        }
}
