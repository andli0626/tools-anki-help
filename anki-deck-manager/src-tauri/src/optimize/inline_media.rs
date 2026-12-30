//! 内联附件外置：把笔记字段里 `src="data:..."` / `src='data:...'` 的内嵌图片、音频等
//! 提取为 `collection.media` 下的附件文件并改写引用，让体积从主库（受 300 MiB 上限约束）
//! 转移到不受该上限约束的附件目录。
//!
//! 安全约束：
//! - 只解码白名单 MIME，校验常见图片魔数，拒绝空内容与 > 256 MiB 的单条数据；
//! - 附件按 SHA-256 内容寻址命名（同内容自动去重），先写 `.<name>.opt.tmp` 再原子重命名；
//! - 先写文件、再单事务分批改写笔记；事务失败/取消会回滚并删除本次新建且未被引用的文件；
//! - 已是最简形态（无 data URI）的笔记不动，二次执行计数为 0。

use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use base64::Engine;
use rusqlite::{params, Connection};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_INLINE_BYTES: usize = 256 * 1024 * 1024;

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InlineSkipStat {
    pub reason: String,
    pub count: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InlinePreview {
    pub notes: u64,
    pub items: u64,
    pub decoded_bytes: u64,
    pub deduped_bytes: u64,
    pub new_files: u64,
    pub new_media_bytes: u64,
    pub db_shrink_estimate: u64,
    pub skipped: Vec<InlineSkipStat>,
    pub css_inline_count: u64,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct InlineResult {
    pub notes_changed: u64,
    pub items: u64,
    pub decoded_bytes: u64,
    pub deduped_bytes: u64,
    pub new_files: u64,
    pub new_media_bytes: u64,
    pub db_shrink_bytes: u64,
    pub skipped: u64,
    pub canceled: bool,
    pub examples: Vec<String>,
}

fn match_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].iter().zip(needle).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn contains_ci(hay: &str, needle: &[u8]) -> bool {
    let b = hay.as_bytes();
    if b.len() < needle.len() {
        return false;
    }
    (0..=b.len() - needle.len()).any(|i| match_ci(&b[i..], needle))
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

fn percent_decode(raw: &str) -> Vec<u8> {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hv = |c: u8| -> Option<u8> {
                match c {
                    b'0'..=b'9' => Some(c - b'0'),
                    b'a'..=b'f' => Some(c - b'a' + 10),
                    b'A'..=b'F' => Some(c - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(h), Some(l)) = (hv(b[i + 1]), hv(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn mime_ext(mime: &str) -> Option<&'static str> {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/webp" => Some("webp"),
        "image/gif" => Some("gif"),
        "image/svg+xml" => Some("svg"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/ogg" => Some("ogg"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "video/mp4" => Some("mp4"),
        _ => None,
    }
}

fn magic_ok(ext: &str, bytes: &[u8]) -> bool {
    match ext {
        "png" => bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        "jpg" => bytes.starts_with(&[0xff, 0xd8]),
        "gif" => bytes.starts_with(b"GIF8"),
        "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        "svg" => {
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_lowercase();
            head.contains("<svg")
        }
        _ => true,
    }
}

#[derive(Debug, Clone)]
struct Span {
    /// `data:` 值在字符串中的字节区间（不含两侧引号）
    start: usize,
    end: usize,
}

/// 在 HTML 文本里找出 `src` / `data-src` 的引号属性值中以 `data:` 开头的位置。
fn data_uri_spans(text: &str) -> Vec<Span> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 3 <= n {
        if b[i].eq_ignore_ascii_case(&b's')
            && match_ci(&b[i..], b"src")
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let mut j = i + 3;
            if j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') {
                i += 1;
                continue;
            }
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
                    let start = j + 1;
                    let mut end = start;
                    while end < n && b[end] != quote {
                        end += 1;
                    }
                    if end < n {
                        let val = &text[start..end];
                        if val.len() >= 5 && val[..5].eq_ignore_ascii_case("data:") {
                            out.push(Span { start, end });
                        }
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out
}

#[derive(Debug, Clone)]
struct Resolved {
    bytes: Vec<u8>,
    ext: &'static str,
    raw_len: usize,
}

fn failure_reason(code: &str) -> &'static str {
    match code {
        "mime" => "不支持的 MIME",
        "base64" => "base64 解码失败",
        "empty" => "解码内容为空",
        "too_large" => "超过 256 MiB 上限",
        "magic" => "图片内容与 MIME 不符",
        _ => "无效数据",
    }
}

/// 解析一个 data URI 的值（不含两侧引号）。
fn decode_data_uri(value: &str) -> Result<Resolved, &'static str> {
    let rest = &value[5..];
    let Some(comma) = rest.find(',') else {
        return Err("invalid");
    };
    let meta = &rest[..comma];
    let payload = &rest[comma + 1..];
    let mut parts = meta.split(';');
    let mime = parts.next().unwrap_or("").trim();
    let Some(ext) = mime_ext(mime) else {
        return Err("mime");
    };
    let is_base64 = parts.any(|p| p.trim().eq_ignore_ascii_case("base64"));
    let bytes = if is_base64 {
        let clean: String = payload.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        if clean.is_empty() {
            return Err("empty");
        }
        // 粗略按 3/4 估算，提前拒绝明显超限的输入
        if clean.len() / 4 * 3 > MAX_INLINE_BYTES + 4 {
            return Err("too_large");
        }
        let mut padded = clean.clone();
        let rem = padded.len() % 4;
        if rem == 1 {
            return Err("base64");
        } else if rem > 0 {
            padded.extend(std::iter::repeat('=').take(4 - rem));
        }
        STANDARD
            .decode(padded.as_bytes())
            .or_else(|_| STANDARD_NO_PAD.decode(clean.trim_end_matches('=').as_bytes()))
            .map_err(|_| "base64")?
    } else if ext == "svg" {
        // 非 base64 的 SVG data URI（utf8 / URL 编码）
        percent_decode(payload)
    } else {
        return Err("base64");
    };
    if bytes.is_empty() {
        return Err("empty");
    }
    if bytes.len() > MAX_INLINE_BYTES {
        return Err("too_large");
    }
    if !magic_ok(ext, &bytes) {
        return Err("magic");
    }
    Ok(Resolved { bytes, ext, raw_len: value.len() })
}

fn base_name(bytes: &[u8], ext: &str) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let digest = h.finalize();
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("inline_{hex}.{ext}")
}

/// 在 media_dir 中为内容找到最终文件名：同名同内容复用，不同内容追加 `_2`、`_3`。
/// 返回 (文件名, 是否已存在相同内容)。
fn resolve_name(media_dir: &Path, base: &str, bytes: &[u8]) -> (String, bool) {
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
    let ext = base.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    for n in 1..=1000u32 {
        let cand = if n == 1 { base.to_string() } else { format!("{stem}_{n}.{ext}") };
        let p = media_dir.join(&cand);
        match fs::metadata(&p) {
            Ok(m) if m.is_file() => {
                if m.len() == bytes.len() as u64 {
                    if let Ok(existing) = fs::read(&p) {
                        if existing == bytes {
                            return (cand, true);
                        }
                    }
                }
            }
            _ => return (cand, false),
        }
    }
    (format!("{stem}_x.{ext}"), false)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or_else(|| "无效附件路径".to_string())?;
    fs::create_dir_all(dir).map_err(|e| format!("创建附件目录失败：{e}"))?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let tmp: PathBuf = dir.join(format!(".{name}.opt.tmp"));
    {
        let mut f = fs::File::create(&tmp).map_err(|e| format!("写入临时附件失败：{e}"))?;
        f.write_all(bytes).map_err(|e| format!("写入临时附件失败：{e}"))?;
        f.sync_all().map_err(|e| format!("刷新临时附件失败：{e}"))?;
    }
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("替换附件失败：{e}")
    })
}

fn add_skip(map: &mut Vec<InlineSkipStat>, reason: &str) {
    if let Some(s) = map.iter_mut().find(|s| s.reason == reason) {
        s.count += 1;
    } else {
        map.push(InlineSkipStat { reason: reason.to_string(), count: 1 });
    }
}

/// 扫描单条笔记的 flds，解析出可替换的 (span, 文件名, 字节, ext, raw_len)，只读。
fn resolve_field(
    text: &str,
    media_dir: &Path,
    skipped: &mut Vec<InlineSkipStat>,
    mut examples: Option<&mut Vec<String>>,
    note_id: i64,
) -> Vec<(Span, Resolved, String)> {
    let mut out = Vec::new();
    for span in data_uri_spans(text) {
        let value = &text[span.start..span.end];
        match decode_data_uri(value) {
            Ok(r) => {
                let base = base_name(&r.bytes, r.ext);
                let (name, _exists) = resolve_name(media_dir, &base, &r.bytes);
                out.push((span, r, name));
            }
            Err(code) => {
                add_skip(skipped, failure_reason(code));
                if let Some(ex) = examples.as_deref_mut() {
                    if ex.len() < 5 {
                        ex.push(format!("笔记 {note_id}：{}", failure_reason(code)));
                    }
                }
            }
        }
    }
    out
}

fn css_inline_count(conn: &Connection) -> u64 {
    let mut n = 0u64;
    if let Ok(mut stmt) = conn.prepare("SELECT config FROM notetypes") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, Vec<u8>>(0)) {
            for blob in rows.flatten() {
                let s = String::from_utf8_lossy(&blob).to_lowercase();
                n += s.matches("data:").count() as u64;
            }
        }
    }
    n
}

/// 只读预估：不写任何文件、不改数据库。
pub fn preview_inline_media(conn: &Connection, media_dir: &Path) -> Result<InlinePreview, String> {
    let mut stmt = conn
        .prepare("SELECT id, flds FROM notes")
        .map_err(|e| format!("读取笔记失败：{e}"))?;
    let mut rows = stmt.query([]).map_err(|e| format!("查询笔记失败：{e}"))?;
    let mut out = InlinePreview::default();
    let mut seen_hashes: HashMap<u64, u64> = HashMap::new(); // hash(stem) -> bytes len
    let mut seen_names: HashSet<String> = HashSet::new();
    let mut new_files_set: HashSet<String> = HashSet::new();
    let mut new_bytes: HashMap<String, u64> = HashMap::new();
    while let Some(row) = rows.next().map_err(|e| format!("读取笔记行失败：{e}"))? {
        let id: i64 = row.get(0).map_err(|e| e.to_string())?;
        let flds: String = row.get::<_, Option<String>>(1).map_err(|e| e.to_string())?.unwrap_or_default();
        if !contains_ci(&flds, b"data:") {
            continue;
        }
        let items = resolve_field(&flds, media_dir, &mut out.skipped, None, id);
        if items.is_empty() {
            continue;
        }
        out.notes += 1;
        for (span, r, name) in items {
            out.items += 1;
            out.decoded_bytes += r.bytes.len() as u64;
            let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name);
            let h = stem.bytes().fold(0u64, |a, b| a.wrapping_mul(131).wrapping_add(b as u64));
            if let Some(prev) = seen_hashes.get(&h) {
                out.deduped_bytes += r.bytes.len() as u64;
                let _ = prev;
            } else {
                seen_hashes.insert(h, r.bytes.len() as u64);
                // 只有真正新增到 media 的文件才算新文件
                let p = media_dir.join(&name);
                let exists_same = fs::metadata(&p)
                    .map(|m| m.len() == r.bytes.len() as u64)
                    .unwrap_or(false);
                if !exists_same {
                    new_files_set.insert(name.clone());
                    new_bytes.insert(name.clone(), r.bytes.len() as u64);
                }
            }
            seen_names.insert(name.clone());
            let raw = span.end - span.start;
            out.db_shrink_estimate = out.db_shrink_estimate.saturating_add(raw.saturating_sub(name.len()) as u64);
        }
    }
    out.new_files = new_files_set.len() as u64;
    out.new_media_bytes = new_bytes.values().sum();
    out.skipped.sort_by(|a, b| b.count.cmp(&a.count));
    out.css_inline_count = css_inline_count(conn);
    Ok(out)
}

fn is_canceled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::SeqCst) || super::stop_if_anki_reopened(cancel, true)
}

/// 执行内联附件外置：先原子写附件，再单事务分批改写笔记；失败/取消回滚并清理本次新建文件。
pub fn extract_inline_media(
    conn: &Connection,
    media_dir: &Path,
    now_secs: i64,
    cancel: &AtomicBool,
) -> Result<InlineResult, String> {
    fs::create_dir_all(media_dir).map_err(|e| format!("创建附件目录失败：{e}"))?;
    let mut result = InlineResult::default();
    let mut updates: Vec<(i64, String)> = Vec::new();
    let mut created_files: Vec<PathBuf> = Vec::new();
    let mut created_names: HashSet<String> = HashSet::new();
    let mut unique_bytes: HashSet<String> = HashSet::new();
    let mut skipped_stats: Vec<InlineSkipStat> = Vec::new();

    {
        let mut stmt = conn
            .prepare("SELECT id, flds FROM notes")
            .map_err(|e| format!("读取笔记失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| format!("查询笔记失败：{e}"))?;
        while let Some(row) = rows.next().map_err(|e| format!("读取笔记行失败：{e}"))? {
            if is_canceled(cancel) {
                result.canceled = true;
                break;
            }
            let id: i64 = row.get(0).map_err(|e| e.to_string())?;
            let flds: String = row.get::<_, Option<String>>(1).map_err(|e| e.to_string())?.unwrap_or_default();
            if !contains_ci(&flds, b"data:") {
                continue;
            }
            let items = resolve_field(&flds, media_dir, &mut skipped_stats, Some(&mut result.examples), id);
            if items.is_empty() {
                continue;
            }
            let mut replaced: Vec<(usize, usize, String)> = Vec::new();
            for (span, r, name) in items {
                let p = media_dir.join(&name);
                let exists_ok = fs::metadata(&p)
                    .map(|m| m.len() == r.bytes.len() as u64)
                    .unwrap_or(false)
                    && fs::read(&p).map(|b| b == r.bytes).unwrap_or(false);
                if !exists_ok {
                    if let Err(e) = write_atomic(&p, &r.bytes) {
                        add_skip(&mut skipped_stats, &format!("写入失败：{e}"));
                        if result.examples.len() < 5 {
                            result.examples.push(format!("笔记 {id}：{e}"));
                        }
                        continue;
                    }
                    if created_names.insert(name.clone()) {
                        created_files.push(p.clone());
                    }
                }
                if unique_bytes.insert(name.clone()) {
                    result.new_media_bytes += r.bytes.len() as u64;
                }
                result.items += 1;
                result.decoded_bytes += r.bytes.len() as u64;
                result.db_shrink_bytes = result
                    .db_shrink_bytes
                    .saturating_add((span.end - span.start).saturating_sub(name.len()) as u64);
                replaced.push((span.start, span.end, name));
            }
            if replaced.is_empty() {
                continue;
            }
            // 从后往前替换，保持前面的字节偏移有效
            let mut new_flds = flds.clone();
            replaced.sort_by_key(|(s, _, _)| *s);
            for (start, end, name) in replaced.into_iter().rev() {
                new_flds.replace_range(start..end, &name);
            }
            if new_flds != flds {
                updates.push((id, new_flds));
            }
        }
    }

    result.skipped = skipped_stats.iter().map(|s| s.count).sum();
    if result.canceled {
        for p in &created_files {
            let _ = fs::remove_file(p);
        }
        result.new_files = 0;
        result.notes_changed = 0;
        return Ok(result);
    }
    result.new_files = created_files.len() as u64;
    result.deduped_bytes = result.decoded_bytes.saturating_sub(result.new_media_bytes);
    // 注意：new_media_bytes 只累计首次出现的文件字节，故上面即去重后附件总字节；
    // deduped_bytes 表示重复内嵌带来的额外体积（仅作信息展示）。

    if updates.is_empty() {
        return Ok(result);
    }

    let cleanup_created = |created: &Vec<PathBuf>| {
        for p in created {
            let _ = fs::remove_file(p);
        }
    };
    let tx = match conn.unchecked_transaction() {
        Ok(t) => t,
        Err(e) => {
            cleanup_created(&created_files);
            return Err(format!("开启内联附件事务失败：{e}"));
        }
    };
    let mut canceled = false;
    {
        let mut upd = match tx.prepare("UPDATE notes SET flds = ?1, mod = ?2, usn = -1 WHERE id = ?3") {
            Ok(s) => s,
            Err(e) => {
                cleanup_created(&created_files);
                return Err(format!("准备笔记更新失败：{e}"));
            }
        };
        for (id, flds) in updates.chunks(500).flat_map(|c| c.iter()) {
            if is_canceled(cancel) {
                canceled = true;
                break;
            }
            if let Err(e) = upd.execute(params![flds, now_secs, id]) {
                drop(upd);
                drop(tx);
                cleanup_created(&created_files);
                return Err(format!("改写内联附件引用失败：{e}"));
            }
            result.notes_changed += 1;
        }
    }
    if canceled {
        drop(tx);
        cleanup_created(&created_files);
        result.canceled = true;
        result.notes_changed = 0;
        result.new_files = 0;
        result.items = 0;
        result.db_shrink_bytes = 0;
        return Ok(result);
    }
    if let Err(e) = tx.commit() {
        cleanup_created(&created_files);
        return Err(format!("提交内联附件事务失败：{e}"));
    }
    Ok(result)
}

/// 供外部（如 mod.rs）读取跳过原因汇总，不参与序列化。
pub fn skip_summary(stats: &[InlineSkipStat]) -> String {
    stats
        .iter()
        .map(|s| format!("{}×{}", s.reason, s.count))
        .collect::<Vec<_>>()
        .join("，")
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;
    use rusqlite::Connection;

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "ankihub-inline-{tag}-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn tiny_png_bytes() -> Vec<u8> {
        // 用 image 生成一张 2x2 PNG
        let img = image::RgbImage::from_pixel(2, 2, image::Rgb([10, 20, 30]));
        let mut buf = Vec::new();
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(img.as_raw(), 2, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        buf
    }

    fn b64(bytes: &[u8]) -> String {
        STANDARD.encode(bytes)
    }

    fn conn_with_notes(notes: &[(i64, &str)]) -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, mod INTEGER, usn INTEGER, tags TEXT, flds TEXT, sfld TEXT, csum INTEGER, flags INTEGER, data TEXT);
             CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER, mod INTEGER, scm INTEGER, ver INTEGER, usn INTEGER, ls INTEGER);",
        )
        .unwrap();
        conn.execute("INSERT INTO col (id) VALUES (1)", []).unwrap();
        for (id, flds) in notes {
            conn.execute(
                "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (?1, 'g', 1, 0, 0, '', ?2, '', 0, 0, '')",
                params![id, flds],
            )
            .unwrap();
        }
        conn
    }

    #[test]
    fn extracts_base64_image_and_rewrites_quotes() {
        let dir = tmp_dir("basic");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let png = tiny_png_bytes();
        let uri = format!("data:image/png;base64,{}", b64(&png));
        let flds = format!("<div><img src=\"{uri}\"> 前</div>\x1f<img src='{uri}'> 后");
        let conn = conn_with_notes(&[(1, &flds)]);
        let pv = preview_inline_media(&conn, &media).unwrap();
        assert_eq!(pv.notes, 1);
        assert_eq!(pv.items, 2);
        assert_eq!(pv.new_files, 1);
        assert!(pv.db_shrink_estimate > 0);
        let r = extract_inline_media(&conn, &media, 1700000000, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.notes_changed, 1);
        assert_eq!(r.items, 2);
        assert_eq!(r.new_files, 1);
        let flds2: String = conn.query_row("SELECT flds FROM notes WHERE id = 1", [], |row| row.get(0)).unwrap();
        assert!(!flds2.contains("data:"));
        let name = flds2.split("src=\"").nth(1).unwrap().split('"').next().unwrap().to_string();
        assert!(name.starts_with("inline_") && name.ends_with(".png"), "name={name}");
        assert!(flds2.contains('\x1f'));
        assert_eq!(fs::read(media.join(&name)).unwrap(), png);
        let usn: i64 = conn.query_row("SELECT usn FROM notes WHERE id = 1", [], |row| row.get(0)).unwrap();
        assert_eq!(usn, -1);
        // 二次执行幂等
        let r2 = extract_inline_media(&conn, &media, 1700000000, &AtomicBool::new(false)).unwrap();
        assert_eq!(r2.notes_changed, 0);
        assert_eq!(r2.items, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dedupes_identical_images_and_handles_svg_text() {
        let dir = tmp_dir("dedupe");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let png = tiny_png_bytes();
        let uri = format!("data:image/png;base64,{}", b64(&png));
        let svg = format!("data:image/svg+xml;utf8,{}", percent_encode("<svg xmlns='http://www.w3.org/2000/svg'><rect/></svg>"));
        let flds = format!("<img src=\"{uri}\"><img src='{svg}'>");
        let conn = conn_with_notes(&[(1, &flds), (2, &format!("<img src=\"{uri}\">"))]);
        let r = extract_inline_media(&conn, &media, 1700000000, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.notes_changed, 2);
        assert_eq!(r.new_files, 2); // 1 png（两处复用）+ 1 svg
        let count = fs::read_dir(&media).unwrap().count();
        assert_eq!(count, 2);
        assert!(fs::read_dir(&media).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".svg")));
        let _ = fs::remove_dir_all(&dir);
    }

    fn percent_encode(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
                _ => out.push_str(&format!("%{:02X}", b)),
            }
        }
        out
    }

    #[test]
    fn leaves_bad_data_untouched_and_counts_skips() {
        let dir = tmp_dir("bad");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let flds = r#"<img src="data:image/png;base64,@@@bad"><img src="data:text/plain;base64,aGVsbG8="><img src="not-data.png">"#;
        let conn = conn_with_notes(&[(1, flds)]);
        let pv = preview_inline_media(&conn, &media).unwrap();
        assert_eq!(pv.items, 0);
        assert!(pv.skipped.iter().any(|s| s.reason == "base64 解码失败"));
        assert!(pv.skipped.iter().any(|s| s.reason == "不支持的 MIME"));
        let r = extract_inline_media(&conn, &media, 1700000000, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.notes_changed, 0);
        let out: String = conn.query_row("SELECT flds FROM notes WHERE id = 1", [], |row| row.get(0)).unwrap();
        assert_eq!(out, flds);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_rolls_back_new_files() {
        let dir = tmp_dir("cancel");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let png = tiny_png_bytes();
        let uri = format!("data:image/png;base64,{}", b64(&png));
        let conn = conn_with_notes(&[(1, &format!("<img src=\"{uri}\">"))]);
        let cancel = AtomicBool::new(true);
        let r = extract_inline_media(&conn, &media, 1700000000, &cancel).unwrap();
        assert!(r.canceled);
        assert_eq!(r.notes_changed, 0);
        assert!(!media.join("inline_").exists());
        assert_eq!(fs::read_dir(&media).unwrap().count(), 0);
        let flds: String = conn.query_row("SELECT flds FROM notes WHERE id = 1", [], |row| row.get(0)).unwrap();
        assert!(flds.contains("data:"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reuses_existing_file_with_same_content() {
        let dir = tmp_dir("reuse");
        let media = dir.join("collection.media");
        fs::create_dir_all(&media).unwrap();
        let png = tiny_png_bytes();
        let base = base_name(&png, "png");
        fs::write(media.join(&base), &png).unwrap();
        let uri = format!("data:image/png;base64,{}", b64(&png));
        let conn = conn_with_notes(&[(1, &format!("<img src=\"{uri}\">"))]);
        let r = extract_inline_media(&conn, &media, 1700000000, &AtomicBool::new(false)).unwrap();
        assert_eq!(r.new_files, 0);
        assert_eq!(r.notes_changed, 1);
        assert_eq!(fs::read_dir(&media).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}