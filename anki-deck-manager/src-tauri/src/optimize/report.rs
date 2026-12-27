//! 体检统计：与 `anki_optimize.py` 的 `collect_stats` 对等，只读快照连接。

use super::deck_usage::{self, DeckUsage};
use super::media::{ext_of, list_media_files};
use super::merge::plan_model_merge;
use crate::collection;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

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
fn stripped_counts(s: &str) -> (u64, u64) {
    let b = s.as_bytes();
    let mut i = 0usize;
    let mut chars = 0u64;
    let mut bytes = 0u64;
    while i < b.len() {
        if b[i] == b'<' {
            let mut j = i + 1;
            let mut cnt = 0usize;
            let mut found: Option<usize> = None;
            while j < b.len() && cnt <= 300 {
                if b[j] == b'>' {
                    found = Some(j);
                    break;
                }
                if let Some(ch) = s[j..].chars().next() {
                    j += ch.len_utf8();
                    cnt += 1;
                } else {
                    break;
                }
            }
            if let Some(end) = found {
                i = end + 1;
                continue;
            }
        }
        if let Some(ch) = s[i..].chars().next() {
            chars += 1;
            bytes += ch.len_utf8() as u64;
            i += ch.len_utf8();
        } else {
            break;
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

    // 正文统计
    {
        let mut stmt = conn.prepare("SELECT flds FROM notes").map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        let mut raw_bytes = 0u64;
        let mut plain_chars = 0u64;
        let mut plain_bytes = 0u64;
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let flds: String = row.get::<_, Option<String>>(0).map_err(|e| e.to_string())?.unwrap_or_default();
            raw_bytes += flds.len() as u64;
            let (c, b) = stripped_counts(&flds);
            plain_chars += c;
            plain_bytes += b;
        }
        st.text_raw_bytes = raw_bytes;
        st.text_plain_chars = plain_chars;
        st.text_plain_bytes = plain_bytes;
        st.text_html_bytes = raw_bytes.saturating_sub(plain_bytes);
    }

    // 牌组 Top 10
    {
        let mut stmt = conn
            .prepare(
                "SELECT d.name, count(c.id) FROM cards c JOIN decks d ON d.id = c.did \
                 GROUP BY d.id ORDER BY 2 DESC LIMIT 10",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (name, count) = row.map_err(|e| e.to_string())?;
            st.top_decks.push(DeckStat {
                name: name.replace('\u{1f}', "::"),
                count,
                ..Default::default()
            });
        }
    }

    // 表占用 Top 6（dbstat 不可用时忽略）
    {
        if let Ok(mut stmt) = conn.prepare("SELECT name, sum(pgsize) FROM dbstat GROUP BY name ORDER BY sum(pgsize) DESC")
        {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
                for row in rows.flatten().take(6) {
                    st.tables.push(TableStat {
                        name: row.0,
                        bytes: row.1.max(0) as u64,
                    });
                }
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

    // 附件目录扫描
    let files = list_media_files(media_dir);
    st.media_files = files.len() as u64;
    st.media_bytes = files.values().sum();

    // 牌组占用估算（主库表页 + 引用附件分摊，向上汇总子牌组）
    let usage = deck_usage::compute(conn, &files);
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

    let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    let backups_dir = parent.join("backups");
    st.backup_bytes = dir_size_recursive(&backups_dir);
    st.backup_count = fs::read_dir(&backups_dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    e.path().is_file() && (n.ends_with(".colpkg") || n.ends_with(".col_bak"))
                })
                .count()
        })
        .unwrap_or(0);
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

/// 体检入口：复制主库 + WAL 到临时目录再读，不碰正在用的库。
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
}