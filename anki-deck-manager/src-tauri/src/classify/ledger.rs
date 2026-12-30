//! 分类调整：分类台账 v2（SQLite）。
//!
//! 两张表：
//! - `placement_ledger`：笔记级去向台账。除记录牌组/来源外，还记录**卡片映射摘要**
//!   （按 cid 排序的 `cid:did` 列表 sha256）。之后卡片被手动/外部移动到别的牌组时摘要不匹配，
//!   预览会识别为「外部移动」并默认锁定跳过（不再交给规则搬回去），可在界面审阅/解锁。
//! - `scan_cache`：未命中缓存。内容 fingerprint（mid+tags+flds）、规则包摘要、解析器版本均未变时，
//!   上次 `unmatched` 的笔记直接走缓存跳过（只计数，不冒充已明确分类）。
//!
//! 兼容迁移：旧 `state.db` 的 `ledger` 表在首次打开时自动迁移（迁移前备份 state.db.v1.bak）：
//! - baseline   → manual_confirmed（locked=1，可审阅/解锁，不冒充逐条确认）
//! - rule_moved → rule_moved；rule_kept → rule_kept
//! 同时保留旧 `ledger` 表作为兼容镜像（离线评测脚本仍可读）。

use super::*;
use crate::collection;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub(crate) const KIND_MANUAL_CONFIRMED: &str = "manual_confirmed";
pub(crate) const KIND_MANUAL_EXTERNAL: &str = "manual_external";
pub(crate) const KIND_RULE_MOVED: &str = "rule_moved";
pub(crate) const KIND_RULE_KEPT: &str = "rule_kept";

/// 旧版本 kind（仅迁移/兼容读取时使用）
pub(crate) const LEGACY_KIND_BASELINE: &str = "baseline";

pub(crate) const CACHE_DECISION_UNMATCHED: &str = "unmatched";
pub(crate) const CACHE_DECISION_KEEP: &str = "keep";

fn ledger_path() -> PathBuf {
    super::rules::classify_dir().join("state.db")
}

fn sha_hex_prefix24(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(24);
    for b in &digest[..12] {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

pub(crate) fn card_sig(cards: &[(i64, i64)]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let sorted_inline = cards.windows(2).all(|w| w[0] <= w[1]);
    let mut owned: Vec<(i64, i64)> = Vec::new();
    let slice: &[(i64, i64)] = if sorted_inline {
        cards
    } else {
        owned.extend_from_slice(cards);
        owned.sort_unstable();
        &owned
    };
    let mut h = Sha256::new();
    let mut buf = String::with_capacity(40);
    for (cid, did) in slice {
        buf.clear();
        let _ = write!(buf, "{}:{},", cid, did);
        h.update(buf.as_bytes());
    }
    sha_hex_prefix24(&h.finalize())
}

pub(crate) fn content_hash(mid: i64, tags: &str, flds: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    let mut h = Sha256::new();
    let mut buf = String::with_capacity(24);
    let _ = write!(buf, "{}\u{1f}", mid);
    h.update(buf.as_bytes());
    h.update(tags.as_bytes());
    h.update(b"\x1f");
    h.update(flds.as_bytes());
    sha_hex_prefix24(&h.finalize())
}

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS placement_ledger (
    nid INTEGER PRIMARY KEY,
    card_sig TEXT NOT NULL DEFAULT '',
    deck TEXT NOT NULL DEFAULT '',
    kind TEXT NOT NULL,
    locked INTEGER NOT NULL DEFAULT 0,
    rule_id TEXT NOT NULL DEFAULT '',
    rule_set_version TEXT NOT NULL DEFAULT '',
    run_id TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_placement_run ON placement_ledger(run_id);
CREATE TABLE IF NOT EXISTS scan_cache (
    nid INTEGER PRIMARY KEY,
    content_hash TEXT NOT NULL,
    rule_pack_hash TEXT NOT NULL,
    parser_version TEXT NOT NULL,
    last_decision TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_scan_cache_rule ON scan_cache(rule_pack_hash, parser_version, last_decision);
CREATE TABLE IF NOT EXISTS ledger_meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
-- 兼容镜像表（旧脚本/旧版本仍可读）
CREATE TABLE IF NOT EXISTS ledger (
    nid INTEGER PRIMARY KEY,
    deck TEXT NOT NULL,
    kind TEXT NOT NULL,
    run_id TEXT NOT NULL DEFAULT '',
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_ledger_run ON ledger(run_id);
";

/// 建表 + 旧台账迁移（幂等，可单测）。
pub(crate) fn init_schema_and_migrate(conn: &Connection) -> Result<usize, String> {
    let has_old: bool = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='ledger'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map(|n| n > 0)
        .unwrap_or(false);
    conn.execute_batch(SCHEMA_SQL)
        .map_err(|e| format!("初始化分类台账失败：{e}"))?;
    let migrated_marker: Option<String> = conn
        .query_row("SELECT v FROM ledger_meta WHERE k='schema'", [], |r| r.get(0))
        .ok();
    if migrated_marker.as_deref() == Some("2") || !has_old {
        let _ = conn.execute(
            "INSERT INTO ledger_meta (k, v) VALUES ('schema', '2') ON CONFLICT(k) DO UPDATE SET v='2'",
            [],
        );
        return Ok(0);
    }
    let mut n = 0usize;
    {
        let tx = conn.unchecked_transaction().map_err(|e| format!("迁移分类台账失败：{e}"))?;
        let mut old_stmt = tx
            .prepare("SELECT nid, deck, kind, run_id, updated_at FROM ledger")
            .map_err(|e| format!("迁移分类台账失败：{e}"))?;
        let rows: Vec<(i64, String, String, String, String)> = old_stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(|e| format!("迁移分类台账失败：{e}"))?
            .flatten()
            .collect();
        drop(old_stmt);
        for (nid, deck, kind, run_id, updated_at) in rows {
            let (new_kind, locked): (&str, bool) = match kind.as_str() {
                LEGACY_KIND_BASELINE | KIND_MANUAL_CONFIRMED => (KIND_MANUAL_CONFIRMED, true),
                KIND_MANUAL_EXTERNAL => (KIND_MANUAL_EXTERNAL, true),
                KIND_RULE_MOVED => (KIND_RULE_MOVED, false),
                KIND_RULE_KEPT => (KIND_RULE_KEPT, false),
                other => (other, false),
            };
            tx.execute(
                "INSERT INTO placement_ledger (nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at)
                 VALUES (?1, '', ?2, ?3, ?4, '', '', ?5, ?6)
                 ON CONFLICT(nid) DO NOTHING",
                params![nid, deck, new_kind, if locked { 1i64 } else { 0i64 }, run_id, updated_at],
            )
            .map_err(|e| format!("迁移分类台账失败：{e}"))?;
            n += 1;
        }
        tx.execute(
            "INSERT INTO ledger_meta (k, v) VALUES ('schema', '2') ON CONFLICT(k) DO UPDATE SET v='2'",
            [],
        )
        .map_err(|e| format!("迁移分类台账失败：{e}"))?;
        tx.commit().map_err(|e| format!("提交分类台账迁移失败：{e}"))?;
    }
    Ok(n)
}

fn open() -> Result<Connection, String> {
    let p = ledger_path();
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建台账目录失败：{e}"))?;
    }
    // 旧版 state.db（只有 ledger 表、没有 placement_ledger）第一次打开前先备份一份原始文件
    if p.exists() {
        let need_backup = Connection::open(&p)
            .ok()
            .and_then(|c| {
                let has_new: i64 = c
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='placement_ledger'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                let has_old: i64 = c
                    .query_row(
                        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='ledger'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                Some(has_new == 0 && has_old > 0)
            })
            .unwrap_or(false);
        if need_backup {
            let bak = p.with_extension("db.v1.bak");
            if !bak.exists() {
                let _ = fs::copy(&p, &bak);
            }
        }
    }
    let conn = Connection::open(&p).map_err(|e| format!("打开分类台账失败：{e}"))?;
    let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
    init_schema_and_migrate(&conn)?;
    Ok(conn)
}

/// 牌组改名/挂载/合并后同步台账里记录的牌组名（仅影响展示与旧版空摘要回退比较，
/// 不改卡片摘要、锁定状态与来源字段）。
pub(crate) fn remap_deck_names(old: &str, new: &str) -> Result<usize, String> {
    if !ledger_path().exists() {
        return Ok(0);
    }
    let conn = open()?;
    let mut targets: Vec<(i64, String)> = Vec::new();
    {
        let mut stmt = conn
            .prepare("SELECT nid, deck FROM placement_ledger")
            .map_err(|e| format!("读取分类台账失败：{e}"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("读取分类台账失败：{e}"))?;
        for row in rows {
            let (nid, deck) = row.map_err(|e| format!("读取分类台账失败：{e}"))?;
            if let Some(nm) = super::rules::remap_deck_prefix(&deck, old, new) {
                if nm != deck {
                    targets.push((nid, nm));
                }
            }
        }
    }
    if targets.is_empty() {
        return Ok(0);
    }
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for (nid, nm) in &targets {
        tx.execute("UPDATE placement_ledger SET deck = ?1 WHERE nid = ?2", params![nm, nid])
            .map_err(|e| format!("更新分类台账牌组名失败：{e}"))?;
        tx.execute("UPDATE ledger SET deck = ?1 WHERE nid = ?2", params![nm, nid])
            .map_err(|e| format!("更新分类台账牌组名失败：{e}"))?;
    }
    tx.commit().map_err(|e| format!("提交分类台账牌组名更新失败：{e}"))?;
    Ok(targets.len())
}

/// 兼容旧接口：nid → 记录牌组（不包含未锁定的手动确认行）。
pub(crate) fn load_map() -> Result<HashMap<i64, String>, String> {
    let map = load_placements()?;
    Ok(map.into_iter().map(|(k, v)| (k, v.deck)).collect())
}

/// 读取台账 v2：nid → placement 行。台账不存在时返回空表且不创建文件。
pub(crate) fn load_placements() -> Result<HashMap<i64, LedgerPlacementRow>, String> {
    if !ledger_path().exists() {
        return Ok(HashMap::new());
    }
    let conn = open()?;
    let mut map = HashMap::new();
    let mut stmt = conn
        .prepare("SELECT nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at FROM placement_ledger")
        .map_err(|e| format!("读取分类台账失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(LedgerPlacementRow {
                nid: r.get(0)?,
                card_sig: r.get(1)?,
                deck: r.get(2)?,
                kind: r.get(3)?,
                locked: r.get::<_, i64>(4)? != 0,
                rule_id: r.get(5)?,
                rule_set_version: r.get(6)?,
                run_id: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })
        .map_err(|e| format!("读取分类台账失败：{e}"))?;
    for row in rows {
        let row = row.map_err(|e| format!("读取分类台账失败：{e}"))?;
        map.insert(row.nid, row);
    }
    Ok(map)
}

/// 读取与当前规则包/解析器版本匹配的未命中缓存：nid → content_hash。
pub(crate) fn load_cache_map(rule_pack_hash: &str, parser_version: &str) -> Result<HashMap<i64, String>, String> {
    if !ledger_path().exists() {
        return Ok(HashMap::new());
    }
    let conn = open()?;
    let mut stmt = conn
        .prepare("SELECT nid, content_hash FROM scan_cache WHERE rule_pack_hash=?1 AND parser_version=?2 AND last_decision=?3")
        .map_err(|e| format!("读取扫描缓存失败：{e}"))?;
    let rows = stmt
        .query_map(params![rule_pack_hash, parser_version, CACHE_DECISION_UNMATCHED], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(|e| format!("读取扫描缓存失败：{e}"))?;
    let mut map = HashMap::new();
    for row in rows {
        let (nid, h) = row.map_err(|e| format!("读取扫描缓存失败：{e}"))?;
        map.insert(nid, h);
    }
    Ok(map)
}

pub(crate) fn stats() -> Result<super::LedgerStats, String> {
    let path = ledger_path();
    let mut st = super::LedgerStats {
        path: path.display().to_string(),
        ..Default::default()
    };
    if !path.exists() {
        return Ok(st);
    }
    let conn = open()?;
    let mut stmt = conn
        .prepare("SELECT kind, locked, count(*) FROM placement_ledger GROUP BY kind, locked")
        .map_err(|e| format!("读取台账统计失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
        .map_err(|e| format!("读取台账统计失败：{e}"))?;
    for row in rows {
        let (kind, locked, n) = row.map_err(|e| format!("读取台账统计失败：{e}"))?;
        let n = n as usize;
        st.total += n;
        if locked != 0 {
            st.locked += n;
        }
        match kind.as_str() {
            LEGACY_KIND_BASELINE | KIND_MANUAL_CONFIRMED => {
                st.manual_confirmed += n;
                st.baseline += n;
            }
            KIND_MANUAL_EXTERNAL => st.manual_external += n,
            KIND_RULE_MOVED => st.rule_moved += n,
            KIND_RULE_KEPT => st.rule_kept += n,
            _ => {}
        }
    }
    st.cache_unmatched = conn
        .query_row("SELECT count(*) FROM scan_cache WHERE last_decision='unmatched'", [], |r| r.get::<_, i64>(0))
        .unwrap_or(0) as usize;
    st.updated_at = conn
        .query_row("SELECT COALESCE(max(updated_at), '') FROM placement_ledger", [], |r| r.get::<_, String>(0))
        .unwrap_or_default();
    Ok(st)
}

fn apply_marks_in(conn: &mut Connection, run_id: &str, marks: &[LedgerMark]) -> Result<usize, String> {
    if marks.is_empty() {
        return Ok(0);
    }
    let now = now_iso();
    let tx = conn.transaction().map_err(|e| format!("写入分类台账失败：{e}"))?;
    let mut n = 0usize;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO placement_ledger (nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(nid) DO UPDATE SET card_sig=excluded.card_sig, deck=excluded.deck, kind=excluded.kind,
                    locked=excluded.locked, rule_id=excluded.rule_id, rule_set_version=excluded.rule_set_version,
                    run_id=excluded.run_id, updated_at=excluded.updated_at",
            )
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
        let mut legacy = tx
            .prepare(
                "INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(nid) DO UPDATE SET deck=excluded.deck, kind=excluded.kind, run_id=excluded.run_id, updated_at=excluded.updated_at",
            )
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
        for m in marks {
            stmt.execute(params![
                m.nid,
                m.card_sig,
                m.deck,
                m.kind,
                if m.locked { 1i64 } else { 0i64 },
                m.rule_id,
                m.rule_set_version,
                run_id,
                now
            ])
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
            let legacy_kind = if m.kind == KIND_MANUAL_CONFIRMED { LEGACY_KIND_BASELINE } else { m.kind };
            legacy.execute(params![m.nid, m.deck, legacy_kind, run_id, now])
                .map_err(|e| format!("写入分类台账失败：{e}"))?;
            n += 1;
        }
    }
    tx.commit().map_err(|e| format!("提交分类台账失败：{e}"))?;
    Ok(n)
}

/// 执行成功后批量写入台账（placement + 兼容镜像）。
pub(crate) fn apply_marks(run_id: &str, marks: &[LedgerMark]) -> Result<usize, String> {
    if marks.is_empty() {
        return Ok(0);
    }
    let mut conn = open()?;
    apply_marks_in(&mut conn, run_id, marks)
}

/// 预览发现台账记录之后卡片映射已变（手动/外部移动）→ 自动标成 manual_external 并锁定。
pub(crate) fn mark_external_batch(updates: &[(i64, String, String)]) -> Result<usize, String> {
    if updates.is_empty() || !ledger_path().exists() {
        return Ok(0);
    }
    let mut conn = open()?;
    let now = now_iso();
    let tx = conn.transaction().map_err(|e| format!("写入分类台账失败：{e}"))?;
    let mut n = 0usize;
    {
        let mut stmt = tx
            .prepare(
                "UPDATE placement_ledger SET kind=?2, locked=1, card_sig=?3, deck=?4, updated_at=?5 WHERE nid=?1",
            )
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
        for (nid, sig, deck) in updates {
            n += stmt
                .execute(params![nid, KIND_MANUAL_EXTERNAL, sig, deck, now])
                .map_err(|e| format!("写入分类台账失败：{e}"))?;
        }
    }
    tx.commit().map_err(|e| format!("提交分类台账失败：{e}"))?;
    Ok(n)
}

/// 批量写入未命中缓存（只缓存 unmatched；rule_kept 由 placement_ledger 负责）。
pub(crate) fn save_cache_batch(
    rule_pack_hash: &str,
    parser_version: &str,
    updates: &[(i64, String)],
) -> Result<usize, String> {
    if updates.is_empty() {
        return Ok(0);
    }
    let mut conn = open()?;
    let now = now_iso();
    let tx = conn.transaction().map_err(|e| format!("写入扫描缓存失败：{e}"))?;
    let mut n = 0usize;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO scan_cache (nid, content_hash, rule_pack_hash, parser_version, last_decision, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(nid) DO UPDATE SET content_hash=excluded.content_hash, rule_pack_hash=excluded.rule_pack_hash,
                    parser_version=excluded.parser_version, last_decision=excluded.last_decision, updated_at=excluded.updated_at",
            )
            .map_err(|e| format!("写入扫描缓存失败：{e}"))?;
        for (nid, hash) in updates {
            n += stmt
                .execute(params![nid, hash, rule_pack_hash, parser_version, CACHE_DECISION_UNMATCHED, now])
                .map_err(|e| format!("写入扫描缓存失败：{e}"))?;
        }
    }
    tx.commit().map_err(|e| format!("提交扫描缓存失败：{e}"))?;
    Ok(n)
}

/// 执行前保存将受影响笔记的旧台账行（placement + scan_cache + 兼容行）到 run 目录。
#[derive(Serialize, Deserialize, Clone, Debug)]
struct LedgerBeforeLine {
    nid: i64,
    placement: Option<LedgerPlacementRow>,
    cache: Option<ScanCacheRow>,
    compat: Option<(String, String, String, String)>,
}

pub(crate) fn snapshot_before(run_dir: &std::path::Path, nids: &[i64]) -> Result<usize, String> {
    let mut lines: Vec<String> = Vec::new();
    if !ledger_path().exists() {
        fs::write(run_dir.join("ledger_before.jsonl"), "").map_err(|e| format!("写入台账备份失败：{e}"))?;
        return Ok(0);
    }
    let conn = open()?;
    let mut seen = std::collections::HashSet::new();
    for nid in nids {
        if !seen.insert(*nid) {
            continue;
        }
        let placement = conn
            .query_row(
                "SELECT nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at FROM placement_ledger WHERE nid=?1",
                params![nid],
                |r| {
                    Ok(LedgerPlacementRow {
                        nid: r.get(0)?,
                        card_sig: r.get(1)?,
                        deck: r.get(2)?,
                        kind: r.get(3)?,
                        locked: r.get::<_, i64>(4)? != 0,
                        rule_id: r.get(5)?,
                        rule_set_version: r.get(6)?,
                        run_id: r.get(7)?,
                        updated_at: r.get(8)?,
                    })
                },
            )
            .ok();
        let cache = conn
            .query_row(
                "SELECT nid, content_hash, rule_pack_hash, parser_version, last_decision, updated_at FROM scan_cache WHERE nid=?1",
                params![nid],
                |r| {
                    Ok(ScanCacheRow {
                        nid: r.get(0)?,
                        content_hash: r.get(1)?,
                        rule_pack_hash: r.get(2)?,
                        parser_version: r.get(3)?,
                        last_decision: r.get(4)?,
                        updated_at: r.get(5)?,
                    })
                },
            )
            .ok();
        let compat = conn
            .query_row(
                "SELECT deck, kind, run_id, updated_at FROM ledger WHERE nid=?1",
                params![nid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
            )
            .ok();
        let line = LedgerBeforeLine { nid: *nid, placement, cache, compat };
        lines.push(serde_json::to_string(&line).map_err(|e| e.to_string())?);
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    fs::write(run_dir.join("ledger_before.jsonl"), out).map_err(|e| format!("写入台账备份失败：{e}"))?;
    Ok(lines.len())
}

/// 回滚成功：删除本轮台账行，并恢复执行前的旧行（而不是只 DELETE run_id）。
pub(crate) fn restore_run(run_dir: &std::path::Path, run_id: &str) -> Result<usize, String> {
    if !ledger_path().exists() {
        return Ok(0);
    }
    let mut conn = open()?;
    let now = now_iso();
    let tx = conn.transaction().map_err(|e| format!("恢复分类台账失败：{e}"))?;
    tx.execute("DELETE FROM placement_ledger WHERE run_id=?1", params![run_id])
        .map_err(|e| format!("恢复分类台账失败：{e}"))?;
    tx.execute("DELETE FROM ledger WHERE run_id=?1", params![run_id])
        .map_err(|e| format!("恢复分类台账失败：{e}"))?;
    let mut restored = 0usize;
    let path = run_dir.join("ledger_before.jsonl");
    if let Ok(raw) = fs::read_to_string(&path) {
        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let l: LedgerBeforeLine = match serde_json::from_str(t) {
                Ok(x) => x,
                Err(_) => continue,
            };
            tx.execute("DELETE FROM scan_cache WHERE nid=?1", params![l.nid])
                .map_err(|e| format!("恢复扫描缓存失败：{e}"))?;
            if let Some(c) = &l.cache {
                tx.execute(
                    "INSERT INTO scan_cache (nid, content_hash, rule_pack_hash, parser_version, last_decision, updated_at)
                     VALUES (?1,?2,?3,?4,?5,?6)",
                    params![c.nid, c.content_hash, c.rule_pack_hash, c.parser_version, c.last_decision, c.updated_at],
                )
                .map_err(|e| format!("恢复扫描缓存失败：{e}"))?;
            }
            if let Some(p) = &l.placement {
                tx.execute(
                    "INSERT INTO placement_ledger (nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
                     ON CONFLICT(nid) DO UPDATE SET card_sig=excluded.card_sig, deck=excluded.deck, kind=excluded.kind,
                       locked=excluded.locked, rule_id=excluded.rule_id, rule_set_version=excluded.rule_set_version,
                       run_id=excluded.run_id, updated_at=excluded.updated_at",
                    params![
                        p.nid,
                        p.card_sig,
                        p.deck,
                        p.kind,
                        if p.locked { 1i64 } else { 0i64 },
                        p.rule_id,
                        p.rule_set_version,
                        p.run_id,
                        p.updated_at
                    ],
                )
                .map_err(|e| format!("恢复分类台账失败：{e}"))?;
                restored += 1;
            }
            tx.execute("DELETE FROM ledger WHERE nid=?1", params![l.nid])
                .map_err(|e| format!("恢复兼容台账失败：{e}"))?;
            if let Some((deck, kind, old_run, ua)) = &l.compat {
                tx.execute(
                    "INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (?1,?2,?3,?4,?5)",
                    params![l.nid, deck, kind, old_run, ua],
                )
                .map_err(|e| format!("恢复兼容台账失败：{e}"))?;
            }
        }
    }
    let _ = now;
    tx.commit().map_err(|e| format!("提交分类台账恢复失败：{e}"))?;
    Ok(restored)
}

/// 兼容旧接口：只清理 run_id 写入的行（不做旧行恢复）。
pub(crate) fn delete_run(run_id: &str) -> Result<usize, String> {
    if run_id.trim().is_empty() || !ledger_path().exists() {
        return Ok(0);
    }
    let conn = open()?;
    let n1 = conn
        .execute("DELETE FROM placement_ledger WHERE run_id=?1", params![run_id])
        .map_err(|e| format!("清理分类台账失败：{e}"))?;
    let n2 = conn
        .execute("DELETE FROM ledger WHERE run_id=?1", params![run_id])
        .map_err(|e| format!("清理分类台账失败：{e}"))?;
    Ok(n1.max(n2))
}

fn write_baseline_note(
    ins: &mut rusqlite::Statement<'_>,
    legacy: &mut rusqlite::Statement<'_>,
    nid: i64,
    cards: &[(i64, i64)],
    ui_by_did: &HashMap<i64, String>,
    now: &str,
) -> Result<(), String> {
    if nid < 0 || cards.is_empty() {
        return Ok(());
    }
    // 与预览口径一致：首卡（最小 cid）决定当前牌组
    let first_did = cards.iter().min_by_key(|x| x.0).map(|x| x.1).unwrap_or(0);
    let deck = ui_by_did.get(&first_did).cloned().unwrap_or_else(|| "(未知牌组)".into());
    let sig = card_sig(cards);
    ins.execute(params![nid, sig, deck, KIND_MANUAL_CONFIRMED, now])
        .map_err(|e| format!("写入分类台账失败：{e}"))?;
    legacy
        .execute(params![nid, deck, LEGACY_KIND_BASELINE, now])
        .map_err(|e| format!("写入分类台账失败：{e}"))?;
    Ok(())
}

/// 把所有有卡笔记的当前位置 / 卡片映射摘要写入台账，并全部锁定为「人工确认」（覆盖整张台账）。
/// 边流式扫描快照边在单个事务内写入，不再把 26 万条 `(nid, deck, sig)` 全部攒进内存 Vec 后再统一插入。
pub(crate) fn snapshot_baseline() -> Result<super::LedgerStats, String> {
    let mut conn = open()?;
    let now = now_iso();
    // 覆盖前留一份上一版台账备份（best-effort，不阻塞）
    if ledger_path().exists() {
        let _ = fs::copy(ledger_path(), ledger_path().with_extension(format!("db.bak-{}", super::now_stamp())));
    }
    let snap = collection::snapshot()?;
    let deck_db = collection::deck_map(&snap)?;
    let ui_by_did: HashMap<i64, String> = deck_db
        .iter()
        .map(|(id, n)| (*id, n.replace('\u{1f}', "::")))
        .collect();
    let mut stmt = snap
        .conn
        .prepare("SELECT n.id, c.id, c.did FROM notes n JOIN cards c ON c.nid = n.id ORDER BY n.id, c.id")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;

    let tx = conn.transaction().map_err(|e| format!("写入分类台账失败：{e}"))?;
    tx.execute("DELETE FROM placement_ledger", []).map_err(|e| format!("清空旧台账失败：{e}"))?;
    tx.execute("DELETE FROM ledger", []).map_err(|e| format!("清空旧台账失败：{e}"))?;
    {
        let mut ins = tx
            .prepare(
                "INSERT INTO placement_ledger (nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 1, '', '', '', ?5)",
            )
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
        let mut legacy = tx
            .prepare("INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (?1, ?2, ?3, '', ?4)")
            .map_err(|e| format!("写入分类台账失败：{e}"))?;

        let mut cur_nid = -1i64;
        let mut cards: Vec<(i64, i64)> = Vec::with_capacity(8);
        while let Some(r) = rows.next().map_err(|e| e.to_string())? {
            let nid: i64 = r.get(0).map_err(|e| e.to_string())?;
            let cid: i64 = r.get(1).map_err(|e| e.to_string())?;
            let did: i64 = r.get(2).map_err(|e| e.to_string())?;
            if nid != cur_nid {
                write_baseline_note(&mut ins, &mut legacy, cur_nid, &cards, &ui_by_did, &now)?;
                cards.clear();
                cur_nid = nid;
            }
            cards.push((cid, did));
        }
        write_baseline_note(&mut ins, &mut legacy, cur_nid, &cards, &ui_by_did, &now)?;
    }
    tx.commit().map_err(|e| format!("提交分类台账失败：{e}"))?;
    drop(conn);
    let mut st = stats()?;
    st.updated_at = now;
    Ok(st)
}

pub(crate) fn clear() -> Result<(), String> {
    if !ledger_path().exists() {
        return Ok(());
    }
    let conn = open()?;
    conn.execute("DELETE FROM placement_ledger", [])
        .map_err(|e| format!("清空分类台账失败：{e}"))?;
    conn.execute("DELETE FROM scan_cache", [])
        .map_err(|e| format!("清空扫描缓存失败：{e}"))?;
    conn.execute("DELETE FROM ledger", [])
        .map_err(|e| format!("清空分类台账失败：{e}"))?;
    Ok(())
}

pub(crate) fn list(filter: super::LedgerFilter) -> Result<super::LedgerPage, String> {
    let page_size = filter.page_size.unwrap_or(50).clamp(10, 500);
    let page = filter.page.unwrap_or(1).max(1);
    if !ledger_path().exists() {
        return Ok(super::LedgerPage { total: 0, page, page_size, rows: Vec::new() });
    }
    let conn = open()?;
    let kind = filter.kind.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let kw = filter.keyword.as_deref().map(|s| format!("%{}%", s.trim().to_lowercase())).filter(|s| s.len() > 2);
    let mut where_parts: Vec<String> = Vec::new();
    if kind.is_some() {
        where_parts.push("kind = ?".into());
    }
    if filter.locked.is_some() {
        where_parts.push("locked = ?".into());
    }
    if kw.is_some() {
        where_parts.push("(lower(deck) LIKE ? OR lower(rule_id) LIKE ? OR CAST(nid AS TEXT) LIKE ?)".into());
    }
    let where_sql = if where_parts.is_empty() { String::new() } else { format!(" WHERE {}", where_parts.join(" AND ")) };
    let mut params_vec: Vec<rusqlite::types::Value> = Vec::new();
    if let Some(k) = kind {
        params_vec.push(k.to_string().into());
    }
    if let Some(l) = filter.locked {
        params_vec.push((if l { 1i64 } else { 0i64 }).into());
    }
    if let Some(k) = &kw {
        params_vec.push(k.clone().into());
        params_vec.push(k.clone().into());
        params_vec.push(k.clone().into());
    }
    let total: i64 = conn
        .query_row(&format!("SELECT count(*) FROM placement_ledger{}", where_sql), rusqlite::params_from_iter(params_vec.iter()), |r| r.get(0))
        .unwrap_or(0);
    let mut sql = format!(
        "SELECT nid, card_sig, deck, kind, locked, rule_id, rule_set_version, run_id, updated_at FROM placement_ledger{} ORDER BY updated_at DESC, nid LIMIT ? OFFSET ?",
        where_sql
    );
    let mut p2 = params_vec.clone();
    p2.push((page_size as i64).into());
    p2.push((((page - 1) * page_size) as i64).into());
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("读取分类台账失败：{e}"))?;
    let rows: Vec<LedgerPlacementRow> = stmt
        .query_map(rusqlite::params_from_iter(p2.iter()), |r| {
            Ok(LedgerPlacementRow {
                nid: r.get(0)?,
                card_sig: r.get(1)?,
                deck: r.get(2)?,
                kind: r.get(3)?,
                locked: r.get::<_, i64>(4)? != 0,
                rule_id: r.get(5)?,
                rule_set_version: r.get(6)?,
                run_id: r.get(7)?,
                updated_at: r.get(8)?,
            })
        })
        .map_err(|e| format!("读取分类台账失败：{e}"))?
        .flatten()
        .collect();
    sql.clear();
    Ok(super::LedgerPage { total: total as usize, page, page_size, rows })
}

pub(crate) fn unlock(req: super::LedgerUnlockRequest) -> Result<super::LedgerMutationResult, String> {
    if !ledger_path().exists() {
        return Ok(super::LedgerMutationResult { affected: 0, stats: stats()? });
    }
    let mut conn = open()?;
    let tx = conn.transaction().map_err(|e| format!("解锁台账失败：{e}"))?;
    let mut affected = 0usize;
    {
        if req.unlock_all {
            affected += tx
                .execute("DELETE FROM placement_ledger WHERE locked=1", [])
                .map_err(|e| format!("解锁台账失败：{e}"))?;
            affected += tx
                .execute("DELETE FROM ledger WHERE nid NOT IN (SELECT nid FROM placement_ledger)", [])
                .map_err(|e| format!("解锁兼容台账失败：{e}"))?;
        } else {
            let mut del_p = tx
                .prepare("DELETE FROM placement_ledger WHERE nid=?1 AND locked=1")
                .map_err(|e| format!("解锁台账失败：{e}"))?;
            let mut del_l = tx
                .prepare("DELETE FROM ledger WHERE nid=?1")
                .map_err(|e| format!("解锁兼容台账失败：{e}"))?;
            for nid in &req.nids {
                let n = del_p.execute(params![nid]).map_err(|e| format!("解锁台账失败：{e}"))?;
                if n > 0 {
                    affected += n;
                    let _ = del_l.execute(params![nid]);
                }
            }
        }
    }
    tx.commit().map_err(|e| format!("提交台账解锁失败：{e}"))?;
    // 解锁后的笔记下次预览会重新评估（不再被旧台账行跳过）
    Ok(super::LedgerMutationResult { affected, stats: stats()? })
}

/// 比对当前位置与台账摘要，找出「已经手动/外部移动过」的台账行并锁定为 manual_external。
pub(crate) fn lock_external_moves() -> Result<super::LedgerMutationResult, String> {
    let placements = load_placements()?;
    if placements.is_empty() {
        return Ok(super::LedgerMutationResult { affected: 0, stats: stats()? });
    }
    let snap = collection::snapshot()?;
    let deck_db = collection::deck_map(&snap)?;
    let ui_by_did: HashMap<i64, String> = deck_db
        .iter()
        .map(|(id, n)| (*id, n.replace('\u{1f}', "::")))
        .collect();
    let mut stmt = snap
        .conn
        .prepare("SELECT c.nid, c.id, c.did FROM cards c ORDER BY c.nid, c.id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
        .map_err(|e| e.to_string())?;
    let mut cards_by_nid: HashMap<i64, Vec<(i64, i64)>> = HashMap::new();
    for row in rows {
        let (nid, cid, did) = row.map_err(|e| e.to_string())?;
        // 只为台账中记录的笔记建卡列表，避免给全库 26.8 万张卡逐笔记分配 Vec。
        if placements.contains_key(&nid) {
            cards_by_nid.entry(nid).or_default().push((cid, did));
        }
    }
    let mut updates: Vec<(i64, String, String)> = Vec::new();
    for (nid, p) in &placements {
        if let Some(cards) = cards_by_nid.get(nid) {
            let sig = card_sig(cards);
            let first_did = cards.iter().min_by_key(|x| x.0).map(|x| x.1).unwrap_or(0);
            let cur_deck = ui_by_did.get(&first_did).cloned().unwrap_or_else(|| "(未知牌组)".into());
            let changed = if p.card_sig.is_empty() { p.deck != cur_deck } else { p.card_sig != sig };
            if changed {
                updates.push((*nid, sig, cur_deck));
            }
        }
    }
    let affected = mark_external_batch(&updates)?;
    Ok(super::LedgerMutationResult { affected, stats: stats()? })
}

pub(crate) fn export_locked_csv() -> Result<String, String> {
    let placements = load_placements()?;
    let dir = super::rules::classify_dir().join("exports");
    fs::create_dir_all(&dir).map_err(|e| format!("创建导出目录失败：{e}"))?;
    let path = dir.join(format!("分类台账锁定清单_{}.csv", super::now_stamp()));
    let mut out = String::from("\u{feff}nid,deck,kind,locked,rule_id,rule_set_version,run_id,card_sig,updated_at\n");
    let mut rows: Vec<&LedgerPlacementRow> = placements.values().filter(|p| p.locked).collect();
    rows.sort_by_key(|p| p.nid);
    for p in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}\n",
            p.nid,
            csv_escape(&p.deck),
            p.kind,
            if p.locked { 1 } else { 0 },
            csv_escape(&p.rule_id),
            csv_escape(&p.rule_set_version),
            csv_escape(&p.run_id),
            csv_escape(&p.card_sig),
            csv_escape(&p.updated_at)
        ));
    }
    fs::write(&path, out).map_err(|e| format!("写入锁定清单失败：{e}"))?;
    Ok(path.display().to_string())
}

fn csv_escape(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_ledger_to_placement_locked_and_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE ledger (nid INTEGER PRIMARY KEY, deck TEXT NOT NULL, kind TEXT NOT NULL, run_id TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL);
             INSERT INTO ledger VALUES (1, '源', 'baseline', '', 't0');
             INSERT INTO ledger VALUES (2, '目标', 'rule_moved', 'run1', 't1');
             INSERT INTO ledger VALUES (3, '源', 'rule_kept', 'run1', 't2');",
        )
        .unwrap();
        let n = init_schema_and_migrate(&conn).unwrap();
        assert_eq!(n, 3);
        let kind: String = conn.query_row("SELECT kind FROM placement_ledger WHERE nid=1", [], |r| r.get(0)).unwrap();
        let locked: i64 = conn.query_row("SELECT locked FROM placement_ledger WHERE nid=1", [], |r| r.get(0)).unwrap();
        assert_eq!((kind.as_str(), locked), (KIND_MANUAL_CONFIRMED, 1));
        let (k2, l2): (String, i64) = conn.query_row("SELECT kind, locked FROM placement_ledger WHERE nid=2", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!((k2.as_str(), l2), (KIND_RULE_MOVED, 0));
        // 幂等：第二次不重复迁移
        assert_eq!(init_schema_and_migrate(&conn).unwrap(), 0);
        assert_eq!(conn.query_row("SELECT count(*) FROM placement_ledger", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    }

    #[test]
    fn card_sig_changes_when_any_card_or_deck_changes() {
        let a = card_sig(&[(2, 10), (1, 10)]);
        let b = card_sig(&[(1, 10), (2, 10)]);
        assert_eq!(a, b);
        assert_ne!(a, card_sig(&[(1, 10), (2, 11)]));
        assert_ne!(card_sig(&[(1, 10)]), card_sig(&[(1, 10), (2, 10)]));
    }

    #[test]
    fn hash_hex_encoding_matches_format_hex_prefix() {
        use sha2::{Digest, Sha256};
        let h: [u8; 32] = Sha256::digest(b"anki-hub").into();
        let expected: String = h.iter().map(|b| format!("{:02x}", b)).collect();
        assert_eq!(sha_hex_prefix24(&h), &expected[..24]);
        assert_eq!(card_sig(&[(10, 20), (30, 40)]).len(), 24);
        assert_eq!(content_hash(123, " a b ", "问题\u{1f}答案").len(), 24);
    }

    fn with_temp_settings<T>(tag: &str, f: impl FnOnce(&std::path::Path) -> T) -> T {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let _g = crate::classify::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANKIHUB_SETTINGS_DIR").ok();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "ankihub-ledger-test-{tag}-{}-{}-{}",
            std::process::id(),
            stamp,
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("ANKIHUB_SETTINGS_DIR", &dir);
        let out = f(&dir);
        match prev {
            Some(v) => std::env::set_var("ANKIHUB_SETTINGS_DIR", v),
            None => std::env::remove_var("ANKIHUB_SETTINGS_DIR"),
        }
        let _ = fs::remove_dir_all(&dir);
        out
    }

    #[test]
    fn cache_scan_is_filtered_by_rule_pack_and_parser_version() {
        with_temp_settings("cache-filter", |_dir| {
            save_cache_batch("pack-A", "parser-A", &[(10, "h10".into()), (11, "h11".into())]).unwrap();
            let hit = load_cache_map("pack-A", "parser-A").unwrap();
            assert_eq!(hit.get(&10).map(String::as_str), Some("h10"));
            assert_eq!(hit.get(&11).map(String::as_str), Some("h11"));
            assert!(load_cache_map("pack-B", "parser-A").unwrap().is_empty(), "规则包哈希变化后缓存必须失效");
            assert!(load_cache_map("pack-A", "parser-B").unwrap().is_empty(), "解析器版本变化后缓存必须失效");
        });
    }

    #[test]
    fn snapshot_before_and_restore_run_restores_placement_cache_and_compat_rows() {
        with_temp_settings("restore", |dir| {
            apply_marks(
                "run0",
                &[
                    LedgerMark { nid: 1, deck: "旧目标".into(), kind: KIND_RULE_MOVED, card_sig: "sig1".into(), rule_id: "r1".into(), rule_set_version: "v1".into(), locked: false },
                    LedgerMark { nid: 2, deck: "人工卡".into(), kind: KIND_MANUAL_CONFIRMED, card_sig: "sig2".into(), rule_id: "".into(), rule_set_version: "".into(), locked: true },
                    LedgerMark { nid: 3, deck: "保留位".into(), kind: KIND_RULE_KEPT, card_sig: "sig3".into(), rule_id: "r3".into(), rule_set_version: "v1".into(), locked: false },
                ],
            )
            .unwrap();
            save_cache_batch("pack-A", "parser-A", &[(10, "old-h10".into())]).unwrap();
            let run_dir = dir.join("run1_backup");
            fs::create_dir_all(&run_dir).unwrap();
            assert_eq!(snapshot_before(&run_dir, &[1, 2, 3, 10]).unwrap(), 4);
            // 模拟本轮执行改写台账与缓存
            apply_marks(
                "run1",
                &[LedgerMark { nid: 1, deck: "新目标".into(), kind: KIND_RULE_MOVED, card_sig: "sig1b".into(), rule_id: "r1".into(), rule_set_version: "v2".into(), locked: false }],
            )
            .unwrap();
            save_cache_batch("pack-A", "parser-A", &[(10, "new-h10".into())]).unwrap();
            assert_eq!(load_placements().unwrap().get(&1).unwrap().deck, "新目标");
            // 回滚必须恢复旧 placement、旧 scan_cache 与兼容 ledger 行
            let restored = restore_run(&run_dir, "run1").unwrap();
            assert_eq!(restored, 3, "ledger_before 里 3 条 placement 都应恢复");
            let pl = load_placements().unwrap();
            assert_eq!(pl.get(&1).unwrap().deck, "旧目标");
            assert_eq!(pl.get(&1).unwrap().run_id, "run0");
            assert_eq!(pl.get(&2).unwrap().deck, "人工卡");
            assert!(pl.get(&2).unwrap().locked);
            assert_eq!(load_cache_map("pack-A", "parser-A").unwrap().get(&10).map(String::as_str), Some("old-h10"));
            let compat_deck: String = open()
                .unwrap()
                .query_row("SELECT deck FROM ledger WHERE nid=1", [], |r| r.get(0))
                .unwrap();
            assert_eq!(compat_deck, "旧目标");
            // run1 新写入的兼容行应被清掉
            let run1_compat: i64 = open()
                .unwrap()
                .query_row("SELECT count(*) FROM ledger WHERE run_id='run1'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(run1_compat, 0);
        });
    }

    #[test]
    fn unlock_removes_only_locked_rows_and_export_lists_locked() {
        with_temp_settings("unlock", |_dir| {
            apply_marks(
                "run0",
                &[
                    LedgerMark { nid: 21, deck: "人工确认".into(), kind: KIND_MANUAL_CONFIRMED, card_sig: "s21".into(), rule_id: "".into(), rule_set_version: "".into(), locked: true },
                    LedgerMark { nid: 22, deck: "外部移动".into(), kind: KIND_MANUAL_EXTERNAL, card_sig: "s22".into(), rule_id: "".into(), rule_set_version: "".into(), locked: true },
                    LedgerMark { nid: 23, deck: "规则迁移".into(), kind: KIND_RULE_MOVED, card_sig: "s23".into(), rule_id: "r".into(), rule_set_version: "v".into(), locked: false },
                ],
            )
            .unwrap();
            let res = unlock(super::super::LedgerUnlockRequest { nids: vec![21, 23], unlock_all: false }).unwrap();
            assert_eq!(res.affected, 1, "未锁定的 rule_moved 行不应被解锁删除");
            let pl = load_placements().unwrap();
            assert!(!pl.contains_key(&21));
            assert!(pl.contains_key(&22), "其他锁定行不受影响");
            assert!(pl.contains_key(&23));
            let path = export_locked_csv().unwrap();
            let body = fs::read_to_string(&path).unwrap();
            assert!(body.starts_with('\u{feff}') || body.contains("nid,deck,kind,locked"), "导出应带 CSV 表头: {body}");
            assert!(body.contains("22,外部移动,manual_external,1"), "锁定清单应包含外部移动行: {body}");
            assert!(!body.contains("\n21,"), "已解锁行不应出现在锁定清单");
            assert!(!body.contains("\n23,"), "未锁定行不应出现在锁定清单");
            let _ = fs::remove_file(path);
        });
    }
}
