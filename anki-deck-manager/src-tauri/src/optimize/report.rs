//! 体检统计：与 `anki_optimize.py` 的 `collect_stats` 对等，只读快照连接。

use super::deck_usage::{self, DeckUsage};
use super::media::{ext_of, list_media_files};
use super::merge::plan_model_merge;
use crate::collection;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

pub const ANKIWEB_LIMIT: u64 = 314_572_800; // 300 MiB

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeckStat {
    pub name: String,
    pub count: i64,
    pub db_bytes: u64,
    pub media_bytes: u64,
    pub total_bytes: u64,
    pub tree_total_bytes: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TableStat {
    pub name: String,
    pub bytes: u64,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DupExample {
    pub names: Vec<String>,
    pub fields: Vec<String>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExtStat {
    pub ext: String,
    pub count: u64,
    pub bytes: u64,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct OptimizeReport {
    pub collection_path: String,
    pub media_dir: String,
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub limit_bytes: u64,
    pub percent: f64,
    pub media_files: u64,
    pub media_bytes: u64,
    pub media_db_bytes: u64,
    pub backup_bytes: u64,
    pub backup_count: usize,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub last_sync: Option<i64>,
    pub usn: i64,
    pub schema_version: i64,
    pub notes: i64,
    pub cards: i64,
    pub notetypes: i64,
    pub decks: i64,
    pub revlog: i64,
    pub rev_first: Option<i64>,
    pub rev_last: Option<i64>,
    pub text_raw_bytes: u64,
    pub text_plain_chars: u64,
    pub text_plain_bytes: u64,
    pub text_html_bytes: u64,
    pub orphan_notes: i64,
    pub orphan_cards: i64,
    pub top_decks: Vec<DeckStat>,
    pub deck_usage: Vec<DeckUsage>,
    pub deck_unattributed_bytes: u64,
    pub tables: Vec<TableStat>,
    pub dup_groups: usize,
    pub dup_types: usize,
    pub dup_examples: Vec<DupExample>,
    pub media_ext: Vec<ExtStat>,
    pub has_notetype_tables: bool,
    pub generated_at: i64,
}

/// 递归统计目录大小（对应脚本 `dir_size`），不跟随符号链接。
pub fn dir_size_recursive(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_dir() {
            total += dir_size_recursive(&entry.path());
        } else if ft.is_file() {
            total += entry.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    total
}

/// 去掉 HTML 标签后的字符数与字节数；等价于 Python `re.sub(r"<[^>]{0,300}>", "", flds)` 后的 len。
pub(crate) fn stripped_counts(s: &str) -> (u64, u64) {
    let b = s.as_bytes();
    if b.is_ascii() {
        // 纯 ASCII 快路径：无需逐字符 UTF-8 解码；字节搜索 `>` 与 `<`。
        let mut i = 0usize;
        let mut plain = 0u64;
        while i < b.len() {
            let Some(rel_lt) = b[i..].iter().position(|&c| c == b'<') else {
                plain += (b.len() - i) as u64;
                break;
            };
            let lt = i + rel_lt;
            plain += (lt - i) as u64;
            if let Some(rel_gt) = b[lt + 1..].iter().position(|&c| c == b'>') {
                let gt = lt + 1 + rel_gt;
                if gt - (lt + 1) <= 300 {
                    i = gt + 1;
                    continue;
                }
            }
            // 非标签 `<`：保留 `<` 这个字符本身，继续扫描其后文本
            plain += 1;
            i = lt + 1;
        }
        return (plain, plain);
    }
    // 含非 ASCII：UTF-8 续字节不以 0x3E ('>') 编码，直接按字节找 `<`/`>`，再按首字节计数 Unicode 字符。
    let utf8_chars = |slice: &[u8]| -> u64 { slice.iter().filter(|&&c| (c & 0xC0) != 0x80).count() as u64 };
    let mut i = 0usize;
    let mut chars = 0u64;
    let mut bytes = 0u64;
    while i < b.len() {
        let Some(rel_lt) = b[i..].iter().position(|&c| c == b'<') else {
            chars += utf8_chars(&b[i..]);
            bytes += (b.len() - i) as u64;
            break;
        };
        let lt = i + rel_lt;
        chars += utf8_chars(&b[i..lt]);
        bytes += (lt - i) as u64;
        let mut matched_end: Option<usize> = None;
        if let Some(rel_gt) = b[lt + 1..].iter().position(|&c| c == b'>') {
            let gt = lt + 1 + rel_gt;
            if utf8_chars(&b[lt + 1..gt]) <= 300 {
                matched_end = Some(gt + 1);
            }
        }
        if let Some(end) = matched_end {
            i = end;
        } else {
            chars += 1; // '<' 本身
            bytes += 1;
            i = lt + 1;
        }
    }
    (chars, bytes)
}

fn is_notetype_table(conn: &Connection) -> bool {
    super::merge::has_notetype_tables(conn)
}

/// 核心统计：传入快照连接（只读副本）与真实集合路径。
pub fn collect_report(
    conn: &Connection,
    db_path: &Path,
    media_dir: &Path,
) -> Result<OptimizeReport, String> {
    let q = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, [], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("体检查询失败（{sql}）：{e}"))
    };
    let mut st = OptimizeReport::default();

    st.notes = q("SELECT count(*) FROM notes")?;
    st.cards = q("SELECT count(*) FROM cards")?;
    st.notetypes = q("SELECT count(*) FROM notetypes").unwrap_or(0);
    st.decks = q("SELECT count(*) FROM decks")?;
    st.revlog = q("SELECT count(*) FROM revlog")?;
    st.rev_first = conn
        .query_row("SELECT id FROM revlog ORDER BY id LIMIT 1", [], |r| r.get::<_, i64>(0))
        .ok();
    st.rev_last = conn
        .query_row("SELECT id FROM revlog ORDER BY id DESC LIMIT 1", [], |r| r.get::<_, i64>(0))
        .ok();
    st.orphan_notes = q("SELECT count(*) FROM notes WHERE mid NOT IN (SELECT id FROM notetypes)").unwrap_or(0);
    st.orphan_cards = q("SELECT count(*) FROM cards WHERE nid NOT IN (SELECT id FROM notes)")?;

    let (ls, usn, ver): (i64, i64, i64) = conn
        .query_row("SELECT ls, usn, ver FROM col", [], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
        })
        .map_err(|e| format!("读取 col 表失败：{e}"))?;
    st.last_sync = if ls == 0 { None } else { Some(ls) };
    st.usn = usn;
    st.schema_version = ver;

    st.db_bytes = fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    st.wal_bytes = fs::metadata(format!("{}-wal", db_path.display()))
        .map(|m| m.len())
        .unwrap_or(0);
    let (freelist, page_size): (i64, i64) = conn
        .query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0))
        .map(|f| (f, 0))
        .unwrap_or((0, 0));
    let page_size = if page_size == 0 {
        conn.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
            .unwrap_or(0)
    } else {
        page_size
    };
    st.free_bytes = (freelist * page_size).max(0) as u64;

    // 附件目录（6.6 万个文件 stat）与备份目录体积扫描放到独立线程，与数据库纯 SQL 查询并行执行；
    // 待 files 就绪后只做一次 notes 合并扫描（同时产出正文纯文本统计与牌组权重/附件引用）。
    let media_dir_bg = media_dir.to_path_buf();
    let parent = db_path
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let parent_bg = parent.to_path_buf();

    let (table_bytes, files, backup_bytes, backup_count, scan) = std::thread::scope(|s| {
        let h_fs = s.spawn(|| {
            let files = list_media_files(&media_dir_bg);
            let bdir = parent_bg.join("backups");
            let bbytes = dir_size_recursive(&bdir);
            let bcount = fs::read_dir(&bdir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| {
                            let n = e.file_name().to_string_lossy().to_string();
                            e.path().is_file() && (n.ends_with(".colpkg") || n.ends_with(".col_bak"))
                        })
                        .count()
                })
                .unwrap_or(0);
            (files, bbytes, bcount)
        });

        // 牌组 Top 10（先用卡片计数填一份；下方用 deck_usage 覆盖补齐占用字节）
        if let Ok(mut stmt) = conn.prepare(
            "SELECT d.name, count(c.id) FROM cards c JOIN decks d ON d.id = c.did \
             GROUP BY d.id ORDER BY 2 DESC LIMIT 10",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            }) {
                for (name, count) in rows.flatten() {
                    st.top_decks.push(DeckStat {
                        name: name.replace('\u{1f}', "::"),
                        count,
                        ..Default::default()
                    });
                }
            }
        }

        // 单次 dbstat 查询同时推导「表/索引名 Top 6」和「按 tbl_name 汇总的表页大小」，
        // 替代原先两遍 dbstat 全库页扫描。dbstat 不可用时 table_bytes 为 None 走权重兜底。
        let mut table_bytes: Option<HashMap<String, u64>> = None;
        {
            struct DbStatRow {
                name: String,
                tbl_name: Option<String>,
                mtype: Option<String>,
                bytes: u64,
            }
            if let Ok(mut stmt) = conn.prepare(
                "SELECT d.name, m.tbl_name, m.type, sum(d.pgsize) FROM dbstat d \
                 LEFT JOIN sqlite_master m ON m.name = d.name \
                 WHERE d.name IS NOT NULL GROUP BY d.name",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok(DbStatRow {
                        name: r.get::<_, String>(0)?,
                        tbl_name: r.get::<_, Option<String>>(1)?,
                        mtype: r.get::<_, Option<String>>(2)?,
                        bytes: r.get::<_, i64>(3)?.max(0) as u64,
                    })
                }) {
                    let mut by_index_name: HashMap<String, u64> = HashMap::new();
                    let mut by_tbl: HashMap<String, u64> = HashMap::new();
                    for r in rows.flatten() {
                        *by_index_name.entry(r.name).or_default() += r.bytes;
                        if let (Some(tn), Some(mt)) = (r.tbl_name, r.mtype) {
                            if mt == "table" || mt == "index" {
                                *by_tbl.entry(tn).or_default() += r.bytes;
                            }
                        }
                    }
                    let mut tables: Vec<(String, u64)> = by_index_name.into_iter().collect();
                    tables.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                    st.tables = tables
                        .into_iter()
                        .take(6)
                        .map(|(name, bytes)| TableStat { name, bytes })
                        .collect();
                    table_bytes = if by_tbl.is_empty() { None } else { Some(by_tbl) };
                }
            }
        }

        // 笔记类型重复检查（新版 schema 才有）
        st.has_notetype_tables = is_notetype_table(conn);
        if st.has_notetype_tables {
            if let Ok((mut plan, _info)) = plan_model_merge(conn, "strict") {
                st.dup_groups = plan.len();
                st.dup_types = plan.iter().map(|p| p.rest.len() + 1).sum();
                // 大组优先作为示例（同脚本 `dups.sort(key=len, reverse=True)`）
                plan.sort_by_key(|p| std::cmp::Reverse(p.rest.len()));
                for it in plan.iter().take(3) {
                    st.dup_examples.push(DupExample {
                        names: it.samples.clone(),
                        fields: it.fields.clone(),
                    });
                }
            }
        }

        let (files, bbytes, bcount) = h_fs.join().unwrap_or_else(|_| (BTreeMap::new(), 0, 0));
        let scan = deck_usage::scan_notes_for_usage(conn, &files);
        (table_bytes, files, bbytes, bcount, scan)
    });

    st.text_raw_bytes = scan.raw_bytes;
    st.text_plain_chars = scan.plain_chars;
    st.text_plain_bytes = scan.plain_bytes;
    st.text_html_bytes = scan.raw_bytes.saturating_sub(scan.plain_bytes);
    st.media_files = files.len() as u64;
    st.media_bytes = files.values().sum();

    // 牌组占用估算（主库表页 + 引用附件分摊，向上汇总子牌组）
    let usage = deck_usage::compute_with_parts(
        conn,
        &files,
        &scan,
        table_bytes,
        Some(st.revlog.max(0) as u64),
    );
    st.deck_unattributed_bytes = usage.unattributed_bytes;
    st.deck_usage = usage.decks;
    for d in st.top_decks.iter_mut() {
        if let Some(u) = st.deck_usage.iter().find(|u| u.name == d.name) {
            d.count = u.cards;
            d.db_bytes = u.db_bytes;
            d.media_bytes = u.media_bytes;
            d.total_bytes = u.total_bytes;
            d.tree_total_bytes = u.tree_total_bytes;
        }
    }
    let mut ext_map: HashMap<String, (u64, u64)> = HashMap::new();
    for (name, size) in files.iter() {
        let e = ext_map.entry(ext_of(name)).or_insert((0, 0));
        e.0 += 1;
        e.1 += *size;
    }
    let mut exts: Vec<ExtStat> = ext_map
        .into_iter()
        .map(|(ext, (count, bytes))| ExtStat { ext, count, bytes })
        .collect();
    exts.sort_by(|a, b| b.count.cmp(&a.count).then(a.ext.cmp(&b.ext)));
    st.media_ext = exts.into_iter().take(5).collect();

    st.backup_bytes = backup_bytes;
    st.backup_count = backup_count;
    st.media_db_bytes = fs::metadata(parent.join("collection.media.db2"))
        .map(|m| m.len())
        .unwrap_or(0);
    st.total_bytes = st.db_bytes + st.wal_bytes + st.media_bytes + st.media_db_bytes + st.backup_bytes;
    st.limit_bytes = ANKIWEB_LIMIT;
    st.percent = ((st.db_bytes as f64) * 100.0 / (ANKIWEB_LIMIT as f64) * 10.0).round() / 10.0;
    st.collection_path = db_path.display().to_string();
    st.media_dir = media_dir.display().to_string();
    st.generated_at = chrono::Local::now().timestamp_millis();
    Ok(st)
}

/// 体检入口（非缓存直扫）：复制主库 + WAL 到临时目录再读，不碰正在用的库。
#[allow(dead_code)]
pub fn build_report() -> Result<OptimizeReport, String> {
    let db_path = collection::collection_path()?;
    build_report_for(&db_path)
}

pub fn build_report_for(db_path: &Path) -> Result<OptimizeReport, String> {
    let parent = db_path
        .parent()
        .ok_or_else(|| "无法定位集合目录".to_string())?;
    let media_dir = parent.join("collection.media");
    let snap = collection::snapshot()?;
    super::register_collations(&snap.conn)?;
    collect_report(&snap.conn, db_path, &media_dir)
}

// ---------------------------------------------------------------- 报告结果缓存（短 TTL + 源指纹 + 单飞）

type ReportSig = (u64, u128, u64, u128, u128, u128);

struct ReportCacheEntry {
    sig: ReportSig,
    born: std::time::Instant,
    report: OptimizeReport,
}

#[derive(Default)]
struct ReportCacheState {
    entry: Option<ReportCacheEntry>,
    building: bool,
}

fn report_cache() -> &'static (std::sync::Mutex<ReportCacheState>, std::sync::Condvar) {
    static CACHE: std::sync::OnceLock<(std::sync::Mutex<ReportCacheState>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| (std::sync::Mutex::new(ReportCacheState::default()), std::sync::Condvar::new()))
}

pub fn invalidate_report_cache() {
    let (lock, cvar) = report_cache();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.entry = None;
    cvar.notify_all();
}

fn path_mtime_ns(p: &Path) -> u128 {
    fs::metadata(p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn path_file_sig(p: &Path) -> (u64, u128) {
    let Ok(m) = fs::metadata(p) else { return (0, 0) };
    let ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (m.len(), ns)
}

fn current_report_sig(db: &Path) -> ReportSig {
    let (main_len, main_ns) = path_file_sig(db);
    let wal = Path::new(&format!("{}-wal", db.display())).to_path_buf();
    let (wal_len, wal_ns) = path_file_sig(&wal);
    let parent = db.parent().unwrap_or_else(|| Path::new("."));
    (
        main_len,
        main_ns,
        wal_len,
        wal_ns,
        path_mtime_ns(&parent.join("collection.media")),
        path_mtime_ns(&parent.join("backups")),
    )
}

/// 带缓存与单飞的体检入口：库文件/WAL/附件目录/备份目录未变且 30 秒内直接复用；
/// `force=true`（手动「重新体检」或写后刷新）跳过缓存读取但仍受单飞保护。
pub fn build_report_cached(force: bool) -> Result<OptimizeReport, String> {
    use std::time::Duration;
    let db_path = collection::collection_path()?;
    let sig = current_report_sig(&db_path);
    let (lock, cvar) = report_cache();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if !force {
            if let Some(entry) = &st.entry {
                if entry.sig == sig && entry.born.elapsed() < Duration::from_secs(30) {
                    return Ok(entry.report.clone());
                }
            }
        }
        if !st.building {
            break;
        }
        // 等待正在执行的体检完成，完成后自动再检查一次缓存（避免并发重复全表扫描）。
        let (next, _timeout) = cvar
            .wait_timeout(st, Duration::from_secs(20))
            .unwrap_or_else(|e| e.into_inner());
        st = next;
        if st.building {
            // 20s 仍未结束（异常大库）：若已有可用旧报告先返回，避免界面长时间空白。
            if !force {
                if let Some(entry) = &st.entry {
                    return Ok(entry.report.clone());
                }
            }
        }
    }
    st.building = true;
    drop(st);

    let result = build_report_for(&db_path);

    let (lock, cvar) = report_cache();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.building = false;
    if let Ok(report) = &result {
        // 构建期间库若又被 Anki 改动，指纹会变，下次自然重算；这里存当前构建时刻读到的指纹。
        st.entry = Some(ReportCacheEntry {
            sig: current_report_sig(&db_path),
            born: std::time::Instant::now(),
            report: report.clone(),
        });
    }
    cvar.notify_all();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stripped_counts_removes_html_tags() {
        let (c, b) = stripped_counts("<b>你好</b> world");
        assert_eq!(c, 8); // "你好 world" => 2 + 1 + 5
        assert_eq!(b, "你好 world".len() as u64);
        // 超过 300 字符的“标签”不按标签处理
        let long = format!("<{}>", "a".repeat(301));
        let (c2, _) = stripped_counts(&long);
        assert_eq!(c2, long.chars().count() as u64);
    }

    #[test]
    fn ext_of_matches_splitext() {
        assert_eq!(ext_of("a.PNG"), ".png");
        assert_eq!(ext_of("a.tar.gz"), ".gz");
        assert_eq!(ext_of("noext"), "(无后缀)");
        assert_eq!(ext_of("weird."), ".");
    }

    #[test]
    #[ignore = "读取本机真实 Anki 集合，仅手动只读性能基准测试"]
    fn real_collection_report_and_preview_bench() {
        use std::time::Instant;
        let db = collection::collection_path().expect("collection path");
        let media_dir = db.parent().unwrap().join("collection.media");
        let t0 = Instant::now();
        let snap = collection::snapshot().expect("snapshot");
        let snap_ms = t0.elapsed().as_millis();
        super::super::register_collations(&snap.conn).unwrap();
        let conn = &snap.conn;

        let t = Instant::now();
        let _ = conn.query_row("SELECT count(*) FROM revlog", [], |r| r.get::<_, i64>(0));
        let revlog_count_ms = t.elapsed().as_millis();

        let t = Instant::now();
        {
            let mut stmt = conn.prepare("SELECT flds FROM notes").unwrap();
            let mut rows = stmt.query([]).unwrap();
            while let Some(row) = rows.next().unwrap() {
                let s: Option<String> = row.get(0).unwrap();
                let _ = stripped_counts(s.as_deref().unwrap_or(""));
            }
        }
        let text_scan_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let mut stmt = conn.prepare("SELECT name, sum(pgsize) FROM dbstat GROUP BY name").unwrap();
        let _ = stmt.query_map([], |r| r.get::<_, i64>(1)).unwrap().count();
        let dbstat1_ms = t.elapsed().as_millis();

        let t = Instant::now();
        if let Ok(mut s) = conn.prepare("SELECT m.tbl_name, sum(d.pgsize) FROM dbstat d JOIN sqlite_master m ON m.name = d.name WHERE m.type IN ('table', 'index') GROUP BY m.tbl_name") {
            let _ = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).unwrap().count();
        }
        let dbstat2_ms = t.elapsed().as_millis();

        let t = Instant::now();
        if st_has_nt(conn) {
            let _ = plan_model_merge(conn, "strict");
        }
        let merge_check_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let files = list_media_files(&media_dir);
        let list_files_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let _ = deck_usage::compute(conn, &files);
        let deck_usage_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let _ = super::super::cleanup::analyze_db(conn, false).unwrap();
        let analyze_db_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let _ = super::super::media::analyze_media(conn, &media_dir).unwrap();
        let analyze_media_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let r1 = collect_report(conn, &db, &media_dir).unwrap();
        let full1_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let r2 = collect_report(conn, &db, &media_dir).unwrap();
        let full2_ms = t.elapsed().as_millis();

        let t = Instant::now();
        let _ = super::super::content::preview_content_in(conn).unwrap();
        let p_content_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let opts = super::super::media_compress::MediaCompressOptions::sanitized(Some(78), Some(1600), None);
        let _ = super::super::media_compress::preview_media(&media_dir, &opts).unwrap();
        let p_media_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let _ = super::super::cleanup::scan_cleanup_preview(conn, &media_dir).unwrap();
        let p_cleanup_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let _ = super::super::inline_media::preview_inline_media(conn, &media_dir).unwrap();
        let p_inline_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let _ = super::super::preview_compress_impl(Some(78), Some(1600)).unwrap();
        let p_parallel_uncached_ms = t.elapsed().as_millis();
        let snap_path = PathBuf::from(conn.path().unwrap());
        let t2 = Instant::now();
        let _ = super::super::preview_compress_parallel(&snap_path, &media_dir, Some(78), Some(1600)).unwrap();
        let p_parallel_direct_ms = t2.elapsed().as_millis();
        let t3 = Instant::now();
        let p2 = super::super::preview_compress_parallel(&snap_path, &media_dir, Some(78), Some(1600)).unwrap();
        let p_parallel_second_ms = t3.elapsed().as_millis();
        assert_eq!(p2.content.changed_notes, super::super::content::preview_content_in(conn).unwrap().changed_notes);
        let serial_inline = super::super::inline_media::preview_inline_media(conn, &media_dir).unwrap();
        assert_eq!(p2.inline_media.items, serial_inline.items);
        assert_eq!(p2.inline_media.notes, serial_inline.notes);
        let t4 = Instant::now();
        let c1 = super::build_report_cached(false).unwrap();
        let cache1_ms = t4.elapsed().as_millis();
        let t5 = Instant::now();
        let _c2 = super::build_report_cached(false).unwrap();
        let cache2_ms = t5.elapsed().as_millis();
        assert_eq!(c1.notes, r1.notes);
        assert_eq!(c1.media_bytes, r1.media_bytes);
        println!("CACHE_BENCH first_ms={} hit_ms={}", cache1_ms, cache2_ms);
        let p_all_ms = p_parallel_uncached_ms;

        println!(
            "REPORT_BENCH snap_ms={} revlog_count_ms={} text_scan_ms={} dbstat1_ms={} dbstat2_ms={} merge_check_ms={} list_files_ms={} deck_usage_ms={} analyze_db_ms={} analyze_media_ms={} full1_ms={} full2_ms={} notes={} media_files={}",
            snap_ms, revlog_count_ms, text_scan_ms, dbstat1_ms, dbstat2_ms, merge_check_ms, list_files_ms, deck_usage_ms, analyze_db_ms, analyze_media_ms, full1_ms, full2_ms, r1.notes, r2.media_files
        );
        println!(
            "PREVIEW_BENCH_OPT content_ms={} media_ms={} cleanup_ms={} inline_ms={} old_serial_sum_ms={} parallel_direct_ms={} parallel_second_ms={} all_parallel_ms={}",
            p_content_ms, p_media_ms, p_cleanup_ms, p_inline_ms, p_content_ms + p_media_ms + p_cleanup_ms + p_inline_ms, p_parallel_direct_ms, p_parallel_second_ms, p_all_ms
        );
    }

    fn st_has_nt(conn: &Connection) -> bool {
        super::is_notetype_table(conn)
    }

    #[test]
    fn stripped_counts_matches_reference_on_tricky_inputs() {
        fn ref_counts(s: &str) -> (u64, u64) {
            let b = s.as_bytes();
            let mut i = 0usize;
            let mut chars = 0u64;
            let mut bytes = 0u64;
            while i < b.len() {
                if b[i] == b'<' {
                    let mut j = i + 1;
                    let mut cnt = 0usize;
                    let mut found = None;
                    while j < b.len() && cnt <= 300 {
                        if b[j] == b'>' { found = Some(j); break; }
                        if let Some(ch) = s[j..].chars().next() {
                            j += ch.len_utf8();
                            cnt += 1;
                        } else { break; }
                    }
                    if let Some(end) = found { i = end + 1; continue; }
                }
                if let Some(ch) = s[i..].chars().next() {
                    chars += 1;
                    bytes += ch.len_utf8() as u64;
                    i += ch.len_utf8();
                } else { break; }
            }
            (chars, bytes)
        }
        let long_cjk_300 = format!("<{}>", "你".repeat(300));
        let long_cjk_301 = format!("<{}>", "你".repeat(301));
        let mut cases = vec![
            "".to_string(),
            "<b>你好</b> world".to_string(),
            "a<b".to_string(),
            "a< b >c".to_string(),
            "<<b>>你好>".to_string(),
            "<a b='>c'>text".to_string(), // 注意：旧口径按第一个 > 结束，不识别引号，参考实现同样验证
            format!("<{}>", "a".repeat(301)),
            long_cjk_300,
            long_cjk_301,
            "前缀<script>x=1<2</script>后缀[ sound:x.mp3]".to_string(),
        ];
        // 伪随机标签/文本混合压力测试
        let mut seed: u64 = 12345;
        let alphabet = ["<", ">", "a", "中", " ", "é", "\n"];
        for _ in 0..500 {
            let mut s = String::new();
            for _ in 0..60 {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                s.push_str(alphabet[(seed >> 32) as usize % alphabet.len()]);
            }
            cases.push(s);
        }
        for s in &cases {
            assert_eq!(stripped_counts(s), ref_counts(s), "mismatch for {:?}", &s[..s.len().min(60)]);
        }
    }
}