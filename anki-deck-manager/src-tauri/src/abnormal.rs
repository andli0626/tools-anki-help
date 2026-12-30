//! 图片异常笔记扫描与清理：扫描「引用缺失 / 图片损坏 / 非法引用」的笔记卡片，
//! 可修复的先自动修复（改指向已存在的同源文件 / 回填备份或媒体源原图 / 清除坏标签），
//! 不可修复的经用户确认后删除。
//!
//! - 扫描只读集合快照（`collection::snapshot()`），不影响正在运行的 Anki；
//! - 修复与删除通过 AnkiConnect 在线执行，执行前自动整库备份并写操作日志。

use crate::anki::{ac, backup_dir, backup_root, write_log};
use crate::collection;
use crate::optimize::media::{list_media_files, media_name};
use regex::Regex;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use tauri::{AppHandle, Emitter};

/// 明细最多返回条数（全量计数不受限制）。
pub const MAX_ITEMS: usize = 500;
/// 仅把图片类后缀视为「图片引用」，避免把代码里的 url / file / 模板占位符误判成缺图。
const IMAGE_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".avif", ".ico",
];
/// 媒体源目录递归深度上限（防止误挂载超大目录时过慢）。
const SOURCE_WALK_MAX_DEPTH: usize = 10;

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AbnormalIssue {
    /// missing | corrupt | bad_src
    pub kind: String,
    /// 引用名（媒体文件名；bad_src 为原始引用值，可能为空串）
    pub name: String,
    pub detail: String,
    /// missing: webp | webp_alt | case | backup | source | none
    /// corrupt: zero_bytes | not_image
    /// bad_src: empty | local_path
    pub reason: String,
    pub fixable: bool,
    /// rename_ref_webp | fix_case | restore_backup | restore_source | strip_bad_img
    pub fix_kind: Option<String>,
    pub replacement: Option<String>,
    pub source_path: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct AbnormalNoteItem {
    pub note_id: i64,
    pub deck_names: Vec<String>,
    pub cards: usize,
    pub note_type: String,
    pub tags: Vec<String>,
    pub preview: String,
    pub fixable: bool,
    pub issues: Vec<AbnormalIssue>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AbnormalDeckSummary {
    pub deck: String,
    pub notes: usize,
    pub cards: usize,
    pub fixable: usize,
    pub unfixable: usize,
    pub missing: usize,
    pub corrupt: usize,
    pub bad_src: usize,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct AbnormalReport {
    pub scanned_at: String,
    pub requested_decks: Vec<String>,
    pub scope_decks: Vec<String>,
    pub total_notes: usize,
    pub total_cards: usize,
    pub scanned_notes: usize,
    pub scanned_cards: usize,
    pub notes_with_issue: usize,
    pub cards_with_issue: usize,
    pub fixable_notes: usize,
    pub unfixable_notes: usize,
    /// 问题处数按类型：missing / corrupt / bad_src
    pub by_kind: BTreeMap<String, usize>,
    /// 问题处数按修复方式：rename_ref_webp / fix_case / restore_backup / restore_source / strip_bad_img / unfixable
    pub by_fix: BTreeMap<String, usize>,
    /// 问题处数按原因细分
    pub by_reason: BTreeMap<String, usize>,
    /// 扩展名与内容格式不符但仍是有效图片的文件数（浏览器可正常渲染，不计入异常）
    pub format_mismatch_files: usize,
    pub deck_summary: Vec<AbnormalDeckSummary>,
    pub items: Vec<AbnormalNoteItem>,
    pub item_total: usize,
    pub truncated: bool,
    pub sources: Vec<String>,
    pub backup_sources: Vec<String>,
    pub media_files: usize,
    pub elapsed_ms: u64,
    /// 全部可修复笔记 ID（不下发前端，仅供「一键修复全部可修复项」使用）
    #[serde(skip)]
    pub fixable_ids: Vec<i64>,
    /// 全部异常笔记 ID（不下发前端，仅供「一键删除全部异常笔记」使用）
    #[serde(skip)]
    pub issue_ids: Vec<i64>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FixSummary {
    pub requested: usize,
    pub notes_fixed: usize,
    pub already_ok: usize,
    pub failed: usize,
    pub files_restored: usize,
    pub refs_fixed: usize,
    pub backup: String,
    pub failed_examples: Vec<String>,
}

#[derive(Serialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSummary {
    pub requested: usize,
    pub deleted: usize,
    pub failed: usize,
    pub backup: String,
    pub failed_examples: Vec<String>,
}

// —— 内部类型 ——

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Probe {
    Ok,
    /// 内容是有效图片，但与扩展名不符（浏览器通常仍可渲染）
    Mismatch(&'static str),
    /// 内容不是任何已知图片格式（文本 / JSON / HTML / 随机字节）
    NotImage,
    Zero,
}

#[derive(Debug, Default)]
struct NoteDiag {
    issues: Vec<AbnormalIssue>,
}

/// 扫描上下文：媒体库现状 + 可回填的备份/媒体源索引 + 探测缓存。
pub struct MediaEnv {
    pub media_dir: PathBuf,
    pub files: BTreeMap<String, u64>,
    lower: HashMap<String, String>,
    backup_index: HashMap<String, PathBuf>,
    source_index: HashMap<String, PathBuf>,
    pub backup_sources: Vec<PathBuf>,
    pub media_sources: Vec<PathBuf>,
    probe_cache: HashMap<String, Probe>,
    pub mismatch_files: HashSet<String>,
}

impl MediaEnv {
    pub fn build(media_dir: &Path) -> MediaEnv {
        let backup_sources = default_backup_sources();
        let media_sources = default_source_roots();
        MediaEnv::build_with(media_dir, &backup_sources, &media_sources)
    }

    pub fn build_with(
        media_dir: &Path,
        backup_sources: &[PathBuf],
        media_sources: &[PathBuf],
    ) -> MediaEnv {
        let files = list_media_files(media_dir);
        let mut lower: HashMap<String, String> = HashMap::new();
        for name in files.keys() {
            lower.entry(name.to_lowercase()).or_insert_with(|| name.clone());
        }
        let backup_index = index_backup_sources(backup_sources);
        let source_index = index_media_sources(media_sources);
        MediaEnv {
            media_dir: media_dir.to_path_buf(),
            files,
            lower,
            backup_index,
            source_index,
            backup_sources: backup_sources.to_vec(),
            media_sources: media_sources.to_vec(),
            probe_cache: HashMap::new(),
            mismatch_files: HashSet::new(),
        }
    }

    fn probe(&mut self, name: &str) -> Probe {
        if let Some(p) = self.probe_cache.get(name) {
            return *p;
        }
        let size = self.files.get(name).copied().unwrap_or(0);
        let p = probe_path(&self.media_dir.join(name), name, size);
        self.probe_cache.insert(name.to_string(), p);
        p
    }

    fn backup_valid(&self, name: &str) -> Option<PathBuf> {
        let p = self.backup_index.get(name)?;
        if valid_source_file(p, name) {
            Some(p.clone())
        } else {
            None
        }
    }

    fn source_valid(&self, name: &str) -> Option<PathBuf> {
        let p = self.source_index.get(name)?;
        if valid_source_file(p, name) {
            Some(p.clone())
        } else {
            None
        }
    }
}

/// optimize 备份目录（时间倒序）：`<备份根>/optimize/<时间戳>/media_removed`、`.../media`。
pub fn default_backup_sources() -> Vec<PathBuf> {
    let opt = backup_root().join("optimize");
    let Ok(rd) = fs::read_dir(&opt) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs.reverse();
    let mut out = Vec::new();
    for d in dirs {
        for sub in ["media_removed", "media"] {
            let p = d.join(sub);
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out
}

/// 额外媒体源目录：环境变量 `ANKIHUB_MEDIA_SOURCES`（`: `或 `;` 分隔）+ 常见媒体源仓库目录。
pub fn default_source_roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Ok(v) = std::env::var("ANKIHUB_MEDIA_SOURCES") {
        let sep = if cfg!(windows) { ';' } else { ':' };
        for raw in v.split(sep) {
            let s = raw.trim();
            if s.is_empty() {
                continue;
            }
            let p = PathBuf::from(s);
            if p.is_dir() && !out.contains(&p) {
                out.push(p);
            }
        }
    }
    let candidates = [
        PathBuf::from("/Volumes/SanDis1TB/anki笔记"),
        dirs::home_dir().map(|h| h.join("anki笔记")).unwrap_or_default(),
        dirs::home_dir().map(|h| h.join("AnkiMediaSource")).unwrap_or_default(),
    ];
    for p in candidates {
        if !p.as_os_str().is_empty() && p.is_dir() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn index_backup_sources(dirs: &[PathBuf]) -> HashMap<String, PathBuf> {
    let mut map: HashMap<String, PathBuf> = HashMap::new();
    for dir in dirs {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            map.entry(name).or_insert_with(|| e.path());
        }
    }
    map
}

fn walk_collect(dir: &Path, depth: usize, out: &mut HashMap<String, PathBuf>) {
    if depth > SOURCE_WALK_MAX_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            // snyc 是 Anki 媒体库的历史同步镜像，不是制卡源目录，跳过可省掉大量重复文件。
            if matches!(name.as_str(), "snyc" | "node_modules" | "target") {
                continue;
            }
            walk_collect(&e.path(), depth + 1, out);
        } else if ft.is_file() || ft.is_symlink() {
            out.entry(name).or_insert_with(|| e.path());
        }
    }
}

fn index_media_sources(roots: &[PathBuf]) -> HashMap<String, PathBuf> {
    let mut map: HashMap<String, PathBuf> = HashMap::new();
    for root in roots {
        walk_collect(root, 0, &mut map);
    }
    map
}

// —— 图片探测 ——

fn ext_lower(name: &str) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => name[i..].to_lowercase(),
        _ => String::new(),
    }
}

fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTS.contains(&ext)
}

fn expected_kind(ext: &str) -> Option<&'static str> {
    match ext {
        ".png" => Some("PNG"),
        ".jpg" | ".jpeg" => Some("JPEG"),
        ".gif" => Some("GIF"),
        ".webp" => Some("WEBP"),
        ".bmp" => Some("BMP"),
        ".svg" => Some("SVG"),
        _ => None,
    }
}

fn sniff_image(head: &[u8]) -> Option<&'static str> {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("PNG");
    }
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("JPEG");
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some("GIF");
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some("WEBP");
    }
    if head.starts_with(b"BM") {
        return Some("BMP");
    }
    let small = &head[..head.len().min(2048)];
    let txt = String::from_utf8_lossy(small).to_ascii_lowercase();
    let t = txt.trim_start();
    if t.starts_with("<svg") || (t.starts_with("<?xml") && txt.contains("<svg")) {
        return Some("SVG");
    }
    None
}

fn probe_path(path: &Path, name: &str, size: u64) -> Probe {
    if size == 0 {
        return Probe::Zero;
    }
    let ext = ext_lower(name);
    let expected = expected_kind(&ext);
    let Ok(mut f) = fs::File::open(path) else {
        return Probe::NotImage;
    };
    let mut head = vec![0u8; 4096];
    let n = f.read(&mut head).unwrap_or(0);
    head.truncate(n);
    let Some(kind) = sniff_image(&head) else {
        return Probe::NotImage;
    };
    match expected {
        Some(exp) if exp != kind => Probe::Mismatch(kind),
        _ => Probe::Ok,
    }
}

fn valid_source_file(path: &Path, name: &str) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    !matches!(probe_path(path, name, meta.len()), Probe::Zero | Probe::NotImage)
}

// —— 引用解析 ———

fn re_img_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<img\b[^>]*>").expect("img tag regex"))
}

fn re_attr_src() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:^|\s)(?:data-)?src\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>"'`]+))"#)
            .expect("src attr regex")
    })
}

fn re_attr_srcset() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:^|\s)srcset\s*=\s*(?:"([^"]*)"|'([^']*)')"#).expect("srcset regex")
    })
}

fn re_md_img() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"!\[[^\]]*\]\(([^)\s]+)(?:\s+"[^"]*")?\)"#).expect("markdown image regex")
    })
}

fn cap_first(caps: &regex::Captures) -> String {
    for i in 1..caps.len() {
        if let Some(m) = caps.get(i) {
            return m.as_str().to_string();
        }
    }
    String::new()
}

/// HTML 实体最基础解码（只处理会出现在属性/文件名里的引号与 &）。
fn decode_entities(raw: &str) -> String {
    let mut s = raw.replace("&quot;", "\"").replace("&#34;", "\"");
    s = s.replace("&#39;", "'").replace("&#x27;", "'").replace("&#039;", "'");
    s = s.replace("&lt;", "<").replace("&gt;", ">");
    s
}

fn normalize_text(text: &str) -> String {
    let mut s = text.replace("&quot;", "\"").replace("&#34;", "\"");
    s = s.replace("&#39;", "'").replace("&#x27;", "'").replace("&#039;", "'");
    s
}

/// 提取笔记字段里「真实会渲染」的图片引用：
/// 只认未转义的 `<img …>` 标签（含 `src` / `data-src` / `srcset`）与 Markdown `![](…)`；
/// `&lt;img src="a.png"&gt;` 这类代码示例文本不会命中。
pub fn extract_img_refs(text: &str) -> Vec<String> {
    let norm = normalize_text(text);
    let mut out: Vec<String> = Vec::new();
    for m in re_img_tag().find_iter(&norm) {
        let tag = m.as_str();
        if let Some(c) = re_attr_src().captures(tag) {
            out.push(cap_first(&c));
        }
        if let Some(c) = re_attr_srcset().captures(tag) {
            let v = cap_first(&c);
            for part in v.split(',') {
                let u = part.trim().split_whitespace().next().unwrap_or("");
                if !u.is_empty() {
                    out.push(u.to_string());
                }
            }
        }
    }
    for c in re_md_img().captures_iter(&norm) {
        if let Some(m) = c.get(1) {
            out.push(m.as_str().to_string());
        }
    }
    out
}

fn is_external(raw_lower: &str) -> bool {
    raw_lower.starts_with("http://")
        || raw_lower.starts_with("https://")
        || raw_lower.starts_with("data:")
        || raw_lower.starts_with("mailto:")
        || raw_lower.starts_with("#")
        || raw_lower.starts_with("//")
        || raw_lower.starts_with("blob:")
        || raw_lower.starts_with("javascript:")
        || raw_lower.starts_with("ftp:")
        || raw_lower.starts_with("tel:")
}

fn is_local_path(trimmed: &str, lower: &str) -> bool {
    if lower.starts_with("file:") || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return true;
    }
    let b = trimmed.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

fn issue_bad_src(raw_trimmed: &str, reason: &str) -> AbnormalIssue {
    AbnormalIssue {
        kind: "bad_src".into(),
        name: raw_trimmed.to_string(),
        detail: if reason == "empty" {
            "非法图片引用：src 为空".into()
        } else {
            "非法图片引用：指向本地绝对路径".into()
        },
        reason: reason.to_string(),
        fixable: true,
        fix_kind: Some("strip_bad_img".into()),
        replacement: None,
        source_path: None,
    }
}

/// 诊断单条笔记（字段以 `\x1f` 拼接）的图片异常。
fn diagnose_note(env: &mut MediaEnv, joined: &str) -> NoteDiag {
    let mut issues: Vec<AbnormalIssue> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw in extract_img_refs(joined) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            if seen.insert("\u{0}empty".to_string()) {
                issues.push(issue_bad_src("", "empty"));
            }
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_external(&lower) {
            continue;
        }
        if is_local_path(trimmed, &lower) {
            if seen.insert(trimmed.to_string()) {
                issues.push(issue_bad_src(trimmed, "local_path"));
            }
            continue;
        }
        let decoded = decode_entities(raw.trim());
        let name = media_name(&decoded);
        if name.is_empty() || name.contains('{') || name.contains('}') {
            continue;
        }
        let ext = ext_lower(&name);
        if !is_image_ext(&ext) {
            continue;
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        if env.files.contains_key(&name) {
            match env.probe(&name) {
                Probe::Ok => {}
                Probe::Mismatch(_) => {
                    env.mismatch_files.insert(name);
                }
                Probe::NotImage => {
                    let (fixable, fix_kind, source_path) = restore_of(env, &name);
                    issues.push(AbnormalIssue {
                        kind: "corrupt".into(),
                        name,
                        detail: "图片损坏：文件内容不是有效图片（可能是文本/JSON/HTML 或下载失败页）".into(),
                        reason: "not_image".into(),
                        fixable,
                        fix_kind,
                        replacement: None,
                        source_path,
                    });
                }
                Probe::Zero => {
                    let (fixable, fix_kind, source_path) = restore_of(env, &name);
                    issues.push(AbnormalIssue {
                        kind: "corrupt".into(),
                        name,
                        detail: "图片损坏：文件为 0 字节".into(),
                        reason: "zero_bytes".into(),
                        fixable,
                        fix_kind,
                        replacement: None,
                        source_path,
                    });
                }
            }
            continue;
        }
        // 引用缺失：优先改指向已存在的同源文件，其次大小写纠正，最后从备份/媒体源回填。
        let stem = match name.rfind('.') {
            Some(i) if i > 0 => &name[..i],
            _ => &name[..],
        };
        if ext == ".png" && env.files.contains_key(&format!("{stem}.webp")) {
            let rep = format!("{stem}.webp");
            issues.push(AbnormalIssue {
                kind: "missing".into(),
                name,
                detail: format!("引用缺失：原图已转为 WebP，可自动改指向 {rep}"),
                reason: "webp".into(),
                fixable: true,
                fix_kind: Some("rename_ref_webp".into()),
                replacement: Some(rep),
                source_path: None,
            });
            continue;
        }
        if ext == ".webp" {
            let mut alt: Option<String> = None;
            for ae in [".png", ".jpg", ".jpeg", ".gif", ".bmp"] {
                let cand = format!("{stem}{ae}");
                if env.files.contains_key(&cand) {
                    alt = Some(cand);
                    break;
                }
            }
            if let Some(rep) = alt {
                issues.push(AbnormalIssue {
                    kind: "missing".into(),
                    name,
                    detail: format!("引用缺失：实际文件为 {rep}，可自动改引用"),
                    reason: "webp_alt".into(),
                    fixable: true,
                    fix_kind: Some("rename_ref_webp".into()),
                    replacement: Some(rep),
                    source_path: None,
                });
                continue;
            }
        }
        if let Some(real) = env.lower.get(&name.to_lowercase()).cloned() {
            if real != name {
                issues.push(AbnormalIssue {
                    kind: "missing".into(),
                    name,
                    detail: format!("引用缺失：仅大小写不一致，实际文件为 {real}"),
                    reason: "case".into(),
                    fixable: true,
                    fix_kind: Some("fix_case".into()),
                    replacement: Some(real),
                    source_path: None,
                });
                continue;
            }
        }
        let (fixable, fix_kind, source_path) = restore_of(env, &name);
        if fixable {
            let from = source_path.clone().unwrap_or_default();
            issues.push(AbnormalIssue {
                kind: "missing".into(),
                name,
                detail: format!("引用缺失：可从媒体源回填原图（{from}）"),
                reason: if fix_kind.as_deref() == Some("restore_backup") { "backup".into() } else { "source".into() },
                fixable: true,
                fix_kind,
                replacement: None,
                source_path,
            });
        } else {
            issues.push(AbnormalIssue {
                kind: "missing".into(),
                name,
                detail: "引用缺失：媒体库、优化备份与媒体源目录中均找不到该文件".into(),
                reason: "none".into(),
                fixable: false,
                fix_kind: None,
                replacement: None,
                source_path: None,
            });
        }
    }
    NoteDiag { issues }
}

fn restore_of(env: &MediaEnv, name: &str) -> (bool, Option<String>, Option<String>) {
    if let Some(p) = env.backup_valid(name) {
        return (true, Some("restore_backup".into()), Some(p.display().to_string()));
    }
    if let Some(p) = env.source_valid(name) {
        return (true, Some("restore_source".into()), Some(p.display().to_string()));
    }
    (false, None, None)
}

// —— 字段改写 ———

fn is_boundary_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.' || c == '-'
}

/// 与 `optimize::media::replace_bounded` 等价，但返回替换次数。
fn replace_bounded_count(text: &str, old: &str, new: &str) -> (String, usize) {
    if old.is_empty() || old == new {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut count = 0usize;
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
            count += 1;
        }
    }
    if count == 0 {
        return (text.to_string(), 0);
    }
    out.push_str(&text[last..]);
    (out, count)
}

/// 移除 src 等于 target 的 `<img …>` 标签（保留周围文字）。
fn strip_img_tags_with_src(text: &str, target: &str) -> (String, usize) {
    let mut out = String::with_capacity(text.len());
    let mut last = 0usize;
    let mut removed = 0usize;
    for m in re_img_tag().find_iter(text) {
        let tag = m.as_str();
        let hit = re_attr_src()
            .captures(tag)
            .map(|c| cap_first(&c).trim() == target.trim())
            .unwrap_or(false);
        if hit {
            out.push_str(&text[last..m.start()]);
            last = m.end();
            removed += 1;
        }
    }
    if removed == 0 {
        return (text.to_string(), 0);
    }
    out.push_str(&text[last..]);
    (out, removed)
}

/// 按诊断结果改写字段文本：只执行可修复项（改引用 / 清坏标签），返回 (新文本, 改写处数)。
pub fn apply_fixes_to_text(text: &str, issues: &[AbnormalIssue]) -> (String, usize) {
    let mut s = text.to_string();
    let mut changed = 0usize;
    for it in issues {
        if !it.fixable {
            continue;
        }
        match it.fix_kind.as_deref() {
            Some("rename_ref_webp") | Some("fix_case") => {
                if let Some(rep) = &it.replacement {
                    let (ns, n) = replace_bounded_count(&s, &it.name, rep);
                    if n > 0 {
                        s = ns;
                        changed += n;
                    }
                }
            }
            Some("strip_bad_img") => {
                let (ns, n) = strip_img_tags_with_src(&s, &it.name);
                if n > 0 {
                    s = ns;
                    changed += n;
                }
            }
            _ => {}
        }
    }
    (s, changed)
}

fn make_preview(flds: &str) -> String {
    let first = flds.split('\x1f').next().unwrap_or("");
    let mut out = String::new();
    let mut in_tag = false;
    for ch in first.chars() {
        if ch == '<' {
            in_tag = true;
            continue;
        }
        if ch == '>' {
            in_tag = false;
            out.push(' ');
            continue;
        }
        if !in_tag {
            out.push(ch);
        }
    }
    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(90).collect()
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

/// 只读扫描：在给定快照连接上遍历笔记与卡片，返回异常报告。
/// `scope` 为已解析的真实牌组全名（UI `::` 分隔），为空表示全库。
pub fn scan_with_env(
    conn: &Connection,
    env: &mut MediaEnv,
    scope: &[String],
    requested: &[String],
) -> Result<AbnormalReport, String> {
    let t0 = Instant::now();
    let mut report = AbnormalReport {
        requested_decks: requested.to_vec(),
        scope_decks: scope.to_vec(),
        media_files: env.files.len(),
        ..Default::default()
    };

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
    // 笔记类型名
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
    // 卡片：笔记 → 范围内卡片所在牌组
    let mut cards_by_note: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id, nid, did FROM cards")
            .map_err(|e| format!("读取卡片失败：{e}"))?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let cid: i64 = r.get(0).map_err(|e| e.to_string())?;
            let nid: i64 = r.get(1).map_err(|e| e.to_string())?;
            let did: i64 = r.get(2).map_err(|e| e.to_string())?;
            let deck = deck_names.get(&did).cloned().unwrap_or_default();
            if !deck_in_scope(&deck, scope) {
                continue;
            }
            cards_by_note.entry(nid).or_default().push((cid, deck));
        }
    }

    let mut deck_summary: BTreeMap<String, AbnormalDeckSummary> = BTreeMap::new();
    let mut items: Vec<AbnormalNoteItem> = Vec::new();
    let mut by_kind: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_fix: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();

    let mut stmt = conn
        .prepare("SELECT id, mid, tags, flds FROM notes")
        .map_err(|e| format!("读取笔记失败：{e}"))?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let nid: i64 = r.get(0).map_err(|e| e.to_string())?;
        let mid: i64 = r.get(1).map_err(|e| e.to_string())?;
        let tags_raw: String = r.get::<_, Option<String>>(2).map_err(|e| e.to_string())?.unwrap_or_default();
        let flds: String = r.get::<_, Option<String>>(3).map_err(|e| e.to_string())?.unwrap_or_default();
        let Some(cards) = cards_by_note.get(&nid) else { continue };
        report.scanned_notes += 1;
        report.scanned_cards += cards.len();
        if flds.is_empty() {
            continue;
        }
        let diag = diagnose_note(env, &flds);
        if diag.issues.is_empty() {
            continue;
        }
        let note_fixable = diag.issues.iter().all(|i| i.fixable);
        // 每张牌组的分布
        let mut per_deck: BTreeMap<String, usize> = BTreeMap::new();
        for (_, deck) in cards {
            *per_deck.entry(deck.clone()).or_insert(0) += 1;
        }
        let mut deck_names_vec: Vec<String> = per_deck.keys().cloned().collect();
        deck_names_vec.sort();
        for it in &diag.issues {
            *by_kind.entry(it.kind.clone()).or_insert(0) += 1;
            *by_reason.entry(it.reason.clone()).or_insert(0) += 1;
            let fix_key = if it.fixable {
                it.fix_kind.clone().unwrap_or_else(|| "unknown".into())
            } else {
                "unfixable".into()
            };
            *by_fix.entry(fix_key).or_insert(0) += 1;
        }
        for (deck, cnt) in per_deck.iter() {
            let e = deck_summary.entry(deck.clone()).or_default();
            e.deck = deck.clone();
            e.notes += 1;
            e.cards += cnt;
            if note_fixable {
                e.fixable += 1;
            } else {
                e.unfixable += 1;
            }
            for it in &diag.issues {
                match it.kind.as_str() {
                    "missing" => e.missing += 1,
                    "corrupt" => e.corrupt += 1,
                    "bad_src" => e.bad_src += 1,
                    _ => {}
                }
            }
        }
        report.notes_with_issue += 1;
        report.cards_with_issue += cards.len();
        if note_fixable {
            report.fixable_notes += 1;
        } else {
            report.unfixable_notes += 1;
        }
        items.push(AbnormalNoteItem {
            note_id: nid,
            deck_names: deck_names_vec,
            cards: cards.len(),
            note_type: type_names.get(&mid).cloned().unwrap_or_default(),
            tags: tags_raw.split_whitespace().map(String::from).collect(),
            preview: make_preview(&flds),
            fixable: note_fixable,
            issues: diag.issues,
        });
    }

    report.total_notes = report.scanned_notes;
    report.total_cards = report.scanned_cards;
    report.by_kind = by_kind;
    report.by_fix = by_fix;
    report.by_reason = by_reason;
    report.format_mismatch_files = env.mismatch_files.len();
    report.sources = env.media_sources.iter().map(|p| p.display().to_string()).collect();
    report.backup_sources = env.backup_sources.iter().map(|p| p.display().to_string()).collect();

    // 明细排序：可修复在前（先处理能修的），再按牌组、笔记 ID；最多返回 MAX_ITEMS 条。
    items.sort_by(|a, b| {
        b.fixable
            .cmp(&a.fixable)
            .then_with(|| a.deck_names.first().cmp(&b.deck_names.first()))
            .then_with(|| a.note_id.cmp(&b.note_id))
    });
    report.item_total = items.len();
    report.truncated = items.len() > MAX_ITEMS;
    report.fixable_ids = items.iter().filter(|i| i.fixable).map(|i| i.note_id).collect();
    report.issue_ids = items.iter().map(|i| i.note_id).collect();
    items.truncate(MAX_ITEMS);
    report.items = items;

    let mut ds: Vec<AbnormalDeckSummary> = deck_summary.into_values().collect();
    ds.sort_by(|a, b| b.notes.cmp(&a.notes).then_with(|| a.deck.cmp(&b.deck)));
    report.deck_summary = ds;
    report.elapsed_ms = t0.elapsed().as_millis() as u64;
    Ok(report)
}

fn media_dir_of_collection() -> Result<PathBuf, String> {
    let coll = collection::collection_path()?;
    coll.parent()
        .map(|p| p.join("collection.media"))
        .ok_or_else(|| "无法定位 Anki 附件目录".to_string())
}

// —— Tauri 命令：扫描 ——

fn clean_decks(decks: Option<Vec<String>>) -> Vec<String> {
    decks
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().trim_end_matches("::").to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// 把界面传入的牌组路径解析为集合中真实存在的顶层牌组全名（支持虚拟父分组）。
fn resolve_scope(snap: &collection::Snapshot, requested: &[String]) -> Result<Vec<String>, String> {
    let mut scope: Vec<String> = Vec::new();
    if !requested.is_empty() {
        for ui in requested {
            for real in collection::real_top_decks(snap, ui)? {
                if !scope.contains(&real) {
                    scope.push(real);
                }
            }
        }
        if scope.is_empty() {
            return Err("未在 Anki 集合中找到所选牌组对应的真实牌组".into());
        }
    }
    Ok(scope)
}

/// 在快照上按范围重新扫描，返回 (全部可修复笔记 ID, 全部异常笔记 ID)。
fn scan_ids_in_scope(requested: &[String]) -> Result<(Vec<i64>, Vec<i64>), String> {
    let snap = collection::snapshot()?;
    let scope = resolve_scope(&snap, requested)?;
    let media_dir = media_dir_of_collection()?;
    let mut env = MediaEnv::build(&media_dir);
    let rep = scan_with_env(&snap.conn, &mut env, &scope, requested)?;
    Ok((rep.fixable_ids, rep.issue_ids))
}

#[tauri::command]
pub async fn abnormal_notes_scan(decks: Option<Vec<String>>) -> Result<AbnormalReport, String> {
    let requested = clean_decks(decks);
    tauri::async_runtime::spawn_blocking(move || -> Result<AbnormalReport, String> {
        let snap = collection::snapshot()?;
        let media_dir = media_dir_of_collection()?;
        let scope = resolve_scope(&snap, &requested)?;
        let mut env = MediaEnv::build(&media_dir);
        let mut report = scan_with_env(&snap.conn, &mut env, &scope, &requested)?;
        report.scanned_at = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
        report.media_files = env.files.len();
        report.format_mismatch_files = env.mismatch_files.len();
        Ok(report)
    })
    .await
    .map_err(|e| e.to_string())?
}

// —— AnkiConnect 笔记读取 ——

struct NoteInfo {
    note_id: i64,
    model_name: String,
    tags: Vec<String>,
    fields: Vec<(String, String)>,
}

async fn fetch_notes_info(ids: &[i64]) -> Result<Vec<NoteInfo>, String> {
    let mut out: Vec<NoteInfo> = Vec::new();
    for chunk in ids.chunks(100) {
        let v = ac("notesInfo", json!({ "notes": chunk })).await?;
        let Some(arr) = v.as_array() else { continue };
        for n in arr {
            if n.is_null() {
                continue;
            }
            let note_id = n["noteId"].as_i64().unwrap_or(0);
            if note_id == 0 {
                continue;
            }
            let model_name = n["modelName"].as_str().unwrap_or("").to_string();
            let tags: Vec<String> = n["tags"]
                .as_array()
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let mut ordered: Vec<(i64, String, String)> = n["fields"]
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(k, fv)| {
                            let order = fv["order"].as_i64().unwrap_or(0);
                            let value = fv["value"].as_str().unwrap_or("").to_string();
                            (order, k.clone(), value)
                        })
                        .collect()
                })
                .unwrap_or_default();
            ordered.sort_by_key(|(o, _, _)| *o);
            let fields = ordered.into_iter().map(|(_, k, v)| (k, v)).collect();
            out.push(NoteInfo { note_id, model_name, tags, fields });
        }
    }
    Ok(out)
}

// —— Tauri 命令：修复 ——

#[tauri::command]
pub async fn abnormal_notes_fix(
    app: AppHandle,
    note_ids: Option<Vec<i64>>,
    all_fixable: Option<bool>,
    decks: Option<Vec<String>>,
) -> Result<FixSummary, String> {
    let mut ids: Vec<i64> = if all_fixable.unwrap_or(false) {
        let requested = clean_decks(decks);
        let (fixable_ids, _) = tauri::async_runtime::spawn_blocking(move || scan_ids_in_scope(&requested))
            .await
            .map_err(|e| e.to_string())??;
        fixable_ids
    } else {
        note_ids.unwrap_or_default()
    };
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err("没有可修复的异常笔记".into());
    }
    let total = ids.len();
    // 先探测 AnkiConnect 是否可用，避免备份完才发现连不上 Anki
    ac("version", json!({}))
        .await
        .map_err(|e| format!("AnkiConnect 未连接，请先打开 Anki：{e}"))?;
    let backup = tauri::async_runtime::spawn_blocking(backup_dir)
        .await
        .map_err(|e| e.to_string())??;
    let media_dir = media_dir_of_collection()?;
    let mut env = tauri::async_runtime::spawn_blocking(move || MediaEnv::build(&media_dir))
        .await
        .map_err(|e| e.to_string())?;

    let mut summary = FixSummary {
        requested: total,
        backup: backup.display().to_string(),
        ..Default::default()
    };
    let mut done = 0usize;
    let _ = app.emit(
        "abnormal-progress",
        json!({"phase":"fix","done":0,"total":total,"failed":0}),
    );

    for chunk in ids.chunks(100) {
        let infos = fetch_notes_info(chunk).await?;
        for info in infos {
            done += 1;
            let joined = info
                .fields
                .iter()
                .map(|(_, v)| v.as_str())
                .collect::<Vec<_>>()
                .join("\x1f");
            let diag = diagnose_note(&mut env, &joined);
            if diag.issues.is_empty() {
                summary.already_ok += 1;
                continue;
            }
            if diag.issues.iter().any(|i| !i.fixable) {
                summary.failed += 1;
                if summary.failed_examples.len() < 12 {
                    let names: Vec<String> = diag
                        .issues
                        .iter()
                        .filter(|i| !i.fixable)
                        .map(|i| i.name.clone())
                        .collect();
                    summary
                        .failed_examples
                        .push(format!("笔记 {}：存在不可修复的异常（{}）", info.note_id, names.join("、")));
                }
                continue;
            }
            let mut note_failed: Option<String> = None;
            // 1) 回填备份 / 媒体源中的原图
            let mut restores: Vec<(String, String)> = Vec::new();
            for it in &diag.issues {
                if matches!(
                    it.fix_kind.as_deref(),
                    Some("restore_backup") | Some("restore_source")
                ) {
                    if let Some(src) = &it.source_path {
                        restores.push((it.name.clone(), src.clone()));
                    }
                }
            }
            restores.sort();
            restores.dedup();
            for (name, src) in restores {
                if env.files.contains_key(&name) {
                    continue;
                }
                match ac(
                    "storeMediaFile",
                    json!({"filename": name, "path": src, "deleteExisting": false}),
                )
                .await
                {
                    Ok(_) => {
                        let size = fs::metadata(env.media_dir.join(&name))
                            .map(|m| m.len())
                            .unwrap_or(0);
                        env.files.insert(name.clone(), size);
                        env.probe_cache.remove(&name);
                        summary.files_restored += 1;
                    }
                    Err(e) => {
                        note_failed = Some(format!("回填文件 {name} 失败：{e}"));
                        break;
                    }
                }
            }
            // 2) 字段改写（改指向 / 清坏标签）
            if note_failed.is_none() {
                let (new_joined, refs_changed) = apply_fixes_to_text(&joined, &diag.issues);
                if refs_changed > 0 && new_joined != joined {
                    let new_fields: Vec<&str> = new_joined.split('\x1f').collect();
                    if new_fields.len() == info.fields.len() {
                        let mut changed = serde_json::Map::new();
                        for ((fname, oldv), newv) in info.fields.iter().zip(new_fields.iter()) {
                            if oldv != newv {
                                changed.insert(fname.clone(), Value::String((*newv).to_string()));
                            }
                        }
                        if !changed.is_empty() {
                            match ac(
                                "updateNoteFields",
                                json!({"note": {"id": info.note_id, "fields": Value::Object(changed)}}),
                            )
                            .await
                            {
                                Ok(_) => {
                                    summary.refs_fixed += refs_changed;
                                }
                                Err(e) => {
                                    note_failed =
                                        Some(format!("更新笔记 {} 字段失败：{e}", info.note_id));
                                }
                            }
                        }
                    } else {
                        note_failed = Some(format!("笔记 {} 字段分隔异常，未改写", info.note_id));
                    }
                }
            }
            match note_failed {
                Some(msg) => {
                    summary.failed += 1;
                    if summary.failed_examples.len() < 12 {
                        summary.failed_examples.push(msg);
                    }
                }
                None => summary.notes_fixed += 1,
            }
            let _ = app.emit(
                "abnormal-progress",
                json!({"phase":"fix","done":done,"total":total,"failed":summary.failed}),
            );
        }
    }

    collection::invalidate_snapshot_cache();
    let _ = app.emit("deck-refresh", json!({}));
    let _ = app.emit(
        "abnormal-progress",
        json!({"phase":"fix","done":total,"total":total,"failed":summary.failed,"finished":true}),
    );
    write_log(
        "异常笔记修复",
        &format!("选中 {} 条", total),
        summary.notes_fixed as i64,
        &format!(
            "已修复 {} 条 / 共用恢复 {} 条 / 失败 {} 条 · 回填文件 {} 个 · 改写引用 {} 处 · 备份 {}",
            summary.notes_fixed,
            summary.already_ok,
            summary.failed,
            summary.files_restored,
            summary.refs_fixed,
            backup.display()
        ),
    );
    Ok(summary)
}

// —— Tauri 命令：删除 ——

#[tauri::command]
pub async fn abnormal_notes_delete(
    app: AppHandle,
    note_ids: Option<Vec<i64>>,
    all_abnormal: Option<bool>,
    decks: Option<Vec<String>>,
) -> Result<DeleteSummary, String> {
    let mut ids: Vec<i64> = if all_abnormal.unwrap_or(false) {
        let requested = clean_decks(decks);
        let (_, issue_ids) = tauri::async_runtime::spawn_blocking(move || scan_ids_in_scope(&requested))
            .await
            .map_err(|e| e.to_string())??;
        issue_ids
    } else {
        note_ids.unwrap_or_default()
    };
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err("没有可删除的异常笔记".into());
    }
    let total = ids.len();
    ac("version", json!({}))
        .await
        .map_err(|e| format!("AnkiConnect 未连接，请先打开 Anki：{e}"))?;
    let backup = tauri::async_runtime::spawn_blocking(backup_dir)
        .await
        .map_err(|e| e.to_string())??;
    // 整库备份不含笔记明文，额外把待删笔记的字段快照存进本次备份目录，便于事后核对/补救。
    if let Ok(infos) = fetch_notes_info(&ids).await {
        let arr: Vec<Value> = infos
            .iter()
            .map(|i| {
                let mut fields = serde_json::Map::new();
                for (k, v) in &i.fields {
                    fields.insert(k.clone(), Value::String(v.clone()));
                }
                json!({
                    "noteId": i.note_id,
                    "modelName": i.model_name,
                    "tags": i.tags,
                    "fields": Value::Object(fields),
                })
            })
            .collect();
        let _ = fs::write(
            backup.join("abnormal_deleted_notes.json"),
            serde_json::to_string_pretty(&arr).unwrap_or_default(),
        );
    }

    let mut summary = DeleteSummary {
        requested: total,
        backup: backup.display().to_string(),
        ..Default::default()
    };
    let mut done = 0usize;
    let _ = app.emit(
        "abnormal-progress",
        json!({"phase":"delete","done":0,"total":total,"failed":0}),
    );
    for chunk in ids.chunks(300) {
        match ac("deleteNotes", json!({ "notes": chunk })).await {
            Ok(_) => {
                summary.deleted += chunk.len();
                done += chunk.len();
            }
            Err(e) => {
                summary.failed += chunk.len();
                done += chunk.len();
                if summary.failed_examples.len() < 12 {
                    summary.failed_examples.push(format!("删除 {} 条失败：{e}", chunk.len()));
                }
            }
        }
        let _ = app.emit(
            "abnormal-progress",
            json!({"phase":"delete","done":done,"total":total,"failed":summary.failed}),
        );
    }
    collection::invalidate_snapshot_cache();
    let _ = app.emit("deck-refresh", json!({}));
    let _ = app.emit(
        "abnormal-progress",
        json!({"phase":"delete","done":total,"total":total,"failed":summary.failed,"finished":true}),
    );
    write_log(
        "异常笔记删除",
        &format!("选中 {} 条", total),
        summary.deleted as i64,
        &format!(
            "已删除 {} 条 / 失败 {} 条 · 备份 {}（含待删笔记快照 abnormal_deleted_notes.json）",
            summary.deleted,
            summary.failed,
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
        dir: PathBuf,
        media: PathBuf,
        backup: PathBuf,
        source: PathBuf,
        env: MediaEnv,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn write(path: &Path, bytes: &[u8]) {
        if let Some(p) = path.parent() {
            let _ = fs::create_dir_all(p);
        }
        fs::write(path, bytes).unwrap();
    }

    const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    const JPG_BYTES: &[u8] = &[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10];

    fn build_fixture() -> Fixture {
        let base = std::env::temp_dir().join(format!(
            "ankihub_abnormal_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let media = base.join("media");
        let backup = base.join("backup");
        let source = base.join("source");
        fs::create_dir_all(&media).unwrap();
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir_all(&source).unwrap();

        // 正常图片
        write(&media.join("ok.png"), PNG_BYTES);
        // 已转 WebP 的原图引用
        write(&media.join("converted.webp"), b"RIFF\x00\x00\x00\x00WEBPVP8 ");
        // 大小写不一致
        write(&media.join("CaseFile.PNG"), PNG_BYTES);
        // 备份可恢复
        write(&backup.join("from_backup.png"), PNG_BYTES);
        // 媒体源可恢复
        write(&source.join("sub").join("from_source.png"), PNG_BYTES);
        // 坏图：内容是 JSON
        write(&media.join("broken.png"), br#"{"controls":[]}"#);
        // 扩展名不符但本身是有效图片（JPEG 存成 .png）
        write(&media.join("mismatch.png"), JPG_BYTES);
        // 0 字节
        write(&media.join("empty.png"), b"");

        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE notetypes (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, mod INTEGER, usn INTEGER, tags TEXT, flds TEXT, sfld TEXT, csum INTEGER, flags INTEGER, data TEXT);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER, mod INTEGER, usn INTEGER, type INTEGER, queue INTEGER, due INTEGER, ivl INTEGER, factor INTEGER, reps INTEGER, lapses INTEGER, left INTEGER, odue INTEGER, odid INTEGER, flags INTEGER, data TEXT);",
        )
        .unwrap();
        conn.execute("INSERT INTO decks VALUES (1, 'DeckA'), (2, 'DeckA::Sub'), (3, 'DeckB')", [])
            .unwrap();
        conn.execute("INSERT INTO notetypes VALUES (9, '问答')", []).unwrap();

        let env = MediaEnv::build_with(
            &media,
            &[backup.clone()],
            &[source.clone()],
        );
        Fixture { conn, dir: base, media, backup, source, env }
    }

    fn add_note(f: &Fixture, nid: i64, did: i64, flds: &str) {
        f.conn
            .execute(
                "INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (?1, 'g', 9, 0, 0, ' tag1 tag2 ', ?2, '', 0, 0, '')",
                rusqlite::params![nid, flds],
            )
            .unwrap();
        f.conn
            .execute(
                "INSERT INTO cards (id, nid, did, ord, mod, usn, type, queue, due, ivl, factor, reps, lapses, left, odue, odid, flags, data) VALUES (?1, ?2, ?3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, '')",
                rusqlite::params![nid * 10, nid, did],
            )
            .unwrap();
    }

    #[test]
    fn extracts_real_img_refs_and_ignores_escaped_code() {
        let refs = extract_img_refs(
            r#"<div class="q">图</div><img src="ok.png"><img data-src='a.png' srcset="b.png 1x, c.png 2x">
               <p>示例：&lt;img src="code.png"&gt; 与 ![md](md.png)</p>"#,
        );
        assert!(refs.contains(&"ok.png".to_string()));
        assert!(refs.contains(&"a.png".to_string()));
        assert!(refs.contains(&"b.png".to_string()));
        assert!(refs.contains(&"c.png".to_string()));
        assert!(refs.contains(&"md.png".to_string()));
        assert!(!refs.contains(&"code.png".to_string()));
    }

    #[test]
    fn diagnoses_each_kind_and_fixability() {
        let mut f = build_fixture();
        // 1) 健康 + 外链 + 转义代码：无异常
        let d = diagnose_note(
            &mut f.env,
            r#"<img src="ok.png"><img src="https://x.com/a.png">&lt;img src="a.png"&gt;"#,
        );
        assert!(d.issues.is_empty(), "healthy note should have no issues: {:?}", d.issues);

        // 2) png 引用但同源 webp 存在 → rename_ref_webp
        let d = diagnose_note(&mut f.env, r#"<img src='converted.png'>"#);
        assert_eq!(d.issues.len(), 1);
        let it = &d.issues[0];
        assert_eq!(it.kind, "missing");
        assert_eq!(it.reason, "webp");
        assert!(it.fixable);
        assert_eq!(it.fix_kind.as_deref(), Some("rename_ref_webp"));
        assert_eq!(it.replacement.as_deref(), Some("converted.webp"));
        let (new_text, n) = apply_fixes_to_text(r#"<img src='converted.png'>"#, &d.issues);
        assert_eq!(n, 1);
        assert!(new_text.contains("converted.webp"));

        // 3) 大小写不一致 → fix_case
        let d = diagnose_note(&mut f.env, r#"<img src="casefile.png">"#);
        assert_eq!(d.issues[0].reason, "case");
        assert_eq!(d.issues[0].replacement.as_deref(), Some("CaseFile.PNG"));

        // 4) 备份可恢复 → restore_backup
        let d = diagnose_note(&mut f.env, r#"<img src="from_backup.png">"#);
        assert_eq!(d.issues[0].reason, "backup");
        assert_eq!(d.issues[0].fix_kind.as_deref(), Some("restore_backup"));
        assert!(d.issues[0]
            .source_path
            .as_deref()
            .unwrap()
            .ends_with("from_backup.png"));

        // 5) 媒体源可恢复 → restore_source
        let d = diagnose_note(&mut f.env, r#"<img src="from_source.png">"#);
        assert_eq!(d.issues[0].reason, "source");
        assert_eq!(d.issues[0].fix_kind.as_deref(), Some("restore_source"));

        // 6) 彻底缺失 → 不可修复
        let d = diagnose_note(&mut f.env, r#"<img src="nowhere.png">"#);
        assert_eq!(d.issues[0].reason, "none");
        assert!(!d.issues[0].fixable);

        // 7) 坏图（JSON 冒充 png）→ corrupt 不可修复
        let d = diagnose_note(&mut f.env, r#"<img src="broken.png">"#);
        assert_eq!(d.issues[0].kind, "corrupt");
        assert_eq!(d.issues[0].reason, "not_image");
        assert!(!d.issues[0].fixable);

        // 8) 0 字节 → corrupt zero_bytes
        let d = diagnose_note(&mut f.env, r#"<img src="empty.png">"#);
        assert_eq!(d.issues[0].kind, "corrupt");
        assert_eq!(d.issues[0].reason, "zero_bytes");

        // 9) 扩展名不符但为有效图片 → 不计异常，仅计入 format_mismatch
        let d = diagnose_note(&mut f.env, r#"<img src="mismatch.png">"#);
        assert!(d.issues.is_empty());
        assert!(f.env.mismatch_files.contains("mismatch.png"));

        // 10) 空 src / 本地绝对路径 → bad_src，可清除标签
        let text = r#"前<img src="">中<img src="/Users/x/a.png">后<img src="https://ok/a.png">"#;
        let d = diagnose_note(&mut f.env, text);
        assert_eq!(d.issues.len(), 2);
        assert!(d.issues.iter().all(|i| i.kind == "bad_src" && i.fixable));
        let (new_text, n) = apply_fixes_to_text(text, &d.issues);
        assert_eq!(n, 2);
        assert_eq!(new_text, "前中后<img src=\"https://ok/a.png\">");
    }

    #[test]
    fn scan_aggregates_and_filters_by_deck_scope() {
        let mut f = build_fixture();
        add_note(
            &f,
            101,
            1,
            r#"<div class="q">可修复笔记</div><img src="converted.png"><img src="from_backup.png">"#,
        );
        add_note(&f, 102, 2, r#"<div class="q">不可修复笔记</div><img src="nowhere.png">"#);
        add_note(&f, 103, 3, r#"<div class="q">健康笔记</div><img src="ok.png">"#);

        // 全库
        let rep = scan_with_env(&f.conn, &mut f.env, &[], &[]).unwrap();
        assert_eq!(rep.scanned_notes, 3);
        assert_eq!(rep.scanned_cards, 3);
        assert_eq!(rep.notes_with_issue, 2);
        assert_eq!(rep.fixable_notes, 1);
        assert_eq!(rep.unfixable_notes, 1);
        assert_eq!(rep.by_kind.get("missing"), Some(&3));
        assert_eq!(rep.by_fix.get("rename_ref_webp"), Some(&1));
        assert_eq!(rep.by_fix.get("restore_backup"), Some(&1));
        assert_eq!(rep.by_fix.get("unfixable"), Some(&1));
        // 可修复排前
        assert_eq!(rep.items[0].note_id, 101);
        assert!(rep.items[0].fixable);
        assert_eq!(rep.items[0].tags, vec!["tag1".to_string(), "tag2".to_string()]);
        assert_eq!(rep.items[0].deck_names, vec!["DeckA".to_string()]);
        assert_eq!(rep.items[0].note_type, "问答");
        assert!(rep.items[0].preview.contains("可修复笔记"));
        assert_eq!(rep.deck_summary.len(), 2);

        // 仅 DeckA 子树
        let mut env2 = MediaEnv::build_with(&f.media, &[f.backup.clone()], &[f.source.clone()]);
        let scope = vec!["DeckA".to_string()];
        let rep2 = scan_with_env(&f.conn, &mut env2, &scope, &["DeckA".to_string()]).unwrap();
        assert_eq!(rep2.scanned_notes, 2);
        assert_eq!(rep2.notes_with_issue, 2);
        assert_eq!(rep2.deck_summary.len(), 2);
    }

    #[test]
    fn preview_strips_html_and_cloak_entities() {
        let p = make_preview(r#"<div class="q">Vue 的 <code>ref</code> 是什么？</div>&nbsp;<img src="x.png">"#);
        assert!(p.starts_with("Vue 的 ref 是什么？"));
        assert!(!p.contains('<'));
    }
}