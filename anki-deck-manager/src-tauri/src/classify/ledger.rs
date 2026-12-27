//! 分类调整：分类台账（SQLite）。
//!
//! 目的：把「已明确分类」的笔记记入台账，下次只读预览默认跳过，提升扫描速度；
//! 用户开启「重新分类历史笔记」后忽略台账，让范围内全部笔记重新参与匹配。
//!
//! 台账记录三种来源（kind）：
//! - baseline   ：用户点击「记录当前分类为手动基线」，把全部有卡笔记的当前牌组写入台账；
//! - rule_moved ：某次执行成功后，由规则迁移到目标牌组的笔记（记录目标牌组与 run_id）；
//! - rule_kept  ：某次执行成功后，命中了规则但明确原位保留的笔记（保留规则 / 已在目标牌组 / 位于目标子树不降级）。
//!
//! 跳过判定：台账里有该 nid，且记录的牌组 == 笔记当前牌组（说明之后没被挪动）→ 默认跳过；
//! 若牌组已变化（例如外部同步或手工移动），则不跳过、重新参与匹配。
//! 回滚某次运行时，删除该 run_id 写入的台账记录（笔记回到原位后下次重新评估）。

use super::*;
use crate::collection;
use rusqlite::{params, Connection};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub(crate) const KIND_BASELINE: &str = "baseline";
pub(crate) const KIND_RULE_MOVED: &str = "rule_moved";
pub(crate) const KIND_RULE_KEPT: &str = "rule_kept";

#[derive(Serialize, Clone, Debug, Default)]
pub struct LedgerStats {
    pub total: usize,
    pub baseline: usize,
    pub rule_moved: usize,
    pub rule_kept: usize,
    /// 最近一次写入时间（空表示台账不存在或为空）
    pub updated_at: String,
    pub path: String,
}

fn ledger_path() -> PathBuf {
    super::rules::classify_dir().join("state.db")
}

fn open() -> Result<Connection, String> {
    let p = ledger_path();
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建台账目录失败：{e}"))?;
    }
    let conn = Connection::open(&p).map_err(|e| format!("打开分类台账失败：{e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE IF NOT EXISTS ledger (
            nid INTEGER PRIMARY KEY,
            deck TEXT NOT NULL,
            kind TEXT NOT NULL,
            run_id TEXT NOT NULL DEFAULT '',
            updated_at TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_ledger_run ON ledger(run_id);",
    )
    .map_err(|e| format!("初始化分类台账失败：{e}"))?;
    Ok(conn)
}

/// 读取 nid → 记录时的牌组（跳过判定的查询表）。台账不存在时返回空表，且不会创建文件。
pub(crate) fn load_map() -> Result<HashMap<i64, String>, String> {
    if !ledger_path().exists() {
        return Ok(HashMap::new());
    }
    let conn = open()?;
    let mut map = HashMap::new();
    let mut stmt = conn
        .prepare("SELECT nid, deck FROM ledger")
        .map_err(|e| format!("读取分类台账失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| format!("读取分类台账失败：{e}"))?;
    for row in rows {
        let (nid, deck) = row.map_err(|e| format!("读取分类台账失败：{e}"))?;
        map.insert(nid, deck);
    }
    Ok(map)
}

pub(crate) fn stats() -> Result<LedgerStats, String> {
    let path = ledger_path();
    let mut st = LedgerStats {
        path: path.display().to_string(),
        ..Default::default()
    };
    if !path.exists() {
        return Ok(st);
    }
    let conn = open()?;
    let mut stmt = conn
        .prepare("SELECT kind, count(*) FROM ledger GROUP BY kind")
        .map_err(|e| format!("读取台账统计失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| format!("读取台账统计失败：{e}"))?;
    for row in rows {
        let (kind, n) = row.map_err(|e| format!("读取台账统计失败：{e}"))?;
        let n = n as usize;
        st.total += n;
        match kind.as_str() {
            KIND_BASELINE => st.baseline += n,
            KIND_RULE_MOVED => st.rule_moved += n,
            KIND_RULE_KEPT => st.rule_kept += n,
            _ => {}
        }
    }
    st.updated_at = conn
        .query_row("SELECT COALESCE(max(updated_at), '') FROM ledger", [], |r| r.get::<_, String>(0))
        .unwrap_or_default();
    Ok(st)
}

/// 执行成功后批量写入台账（同一天同一批操作只提交一次事务）。
pub(crate) fn apply_marks(run_id: &str, marks: &[LedgerMark]) -> Result<usize, String> {
    if marks.is_empty() {
        return Ok(0);
    }
    let mut conn = open()?;
    let now = now_iso();
    let tx = conn
        .transaction()
        .map_err(|e| format!("写入分类台账失败：{e}"))?;
    let mut n = 0usize;
    {
        let mut stmt = tx
            .prepare(
                "INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(nid) DO UPDATE SET deck = excluded.deck, kind = excluded.kind, run_id = excluded.run_id, updated_at = excluded.updated_at",
            )
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
        for m in marks {
            stmt.execute(params![m.nid, m.deck, m.kind, run_id, now])
                .map_err(|e| format!("写入分类台账失败：{e}"))?;
            n += 1;
        }
    }
    tx.commit().map_err(|e| format!("提交分类台账失败：{e}"))?;
    Ok(n)
}

/// 回滚某次运行时清理该 run_id 写入的台账记录；手动基线（run_id 为空）不受影响。
pub(crate) fn delete_run(run_id: &str) -> Result<usize, String> {
    if run_id.trim().is_empty() || !ledger_path().exists() {
        return Ok(0);
    }
    let conn = open()?;
    conn.execute("DELETE FROM ledger WHERE run_id = ?1", params![run_id])
        .map_err(|e| format!("清理分类台账失败：{e}"))
}

/// 把所有有卡笔记的当前牌组记录为手动基线（覆盖整张台账）。
pub(crate) fn snapshot_baseline() -> Result<LedgerStats, String> {
    let snap = collection::snapshot()?;
    let deck_db = collection::deck_map(&snap)?;
    let ui_by_did: HashMap<i64, String> = deck_db
        .iter()
        .map(|(id, n)| (*id, n.replace('\u{1f}', "::")))
        .collect();
    // 与预览口径一致：按 nid、cid 排序，取该笔记第一张卡所在牌组
    let mut stmt = snap
        .conn
        .prepare("SELECT n.id, c.did FROM notes n JOIN cards c ON c.nid = n.id ORDER BY n.id, c.id")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
    let mut pairs: Vec<(i64, String)> = Vec::new();
    let mut last_nid = -1i64;
    while let Some(r) = rows.next().map_err(|e| e.to_string())? {
        let nid: i64 = r.get(0).map_err(|e| e.to_string())?;
        if nid == last_nid {
            continue; // 只看第一张卡
        }
        last_nid = nid;
        let did: i64 = r.get(1).map_err(|e| e.to_string())?;
        let deck = ui_by_did
            .get(&did)
            .cloned()
            .unwrap_or_else(|| "(未知牌组)".into());
        pairs.push((nid, deck));
    }
    drop(rows);
    drop(stmt);

    let mut conn = open()?;
    let now = now_iso();
    let tx = conn
        .transaction()
        .map_err(|e| format!("写入分类台账失败：{e}"))?;
    tx.execute("DELETE FROM ledger", [])
        .map_err(|e| format!("清空旧台账失败：{e}"))?;
    {
        let mut ins = tx
            .prepare("INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (?1, ?2, ?3, '', ?4)")
            .map_err(|e| format!("写入分类台账失败：{e}"))?;
        for (nid, deck) in &pairs {
            ins.execute(params![nid, deck, KIND_BASELINE, now])
                .map_err(|e| format!("写入分类台账失败：{e}"))?;
        }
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
    conn.execute("DELETE FROM ledger", [])
        .map_err(|e| format!("清空分类台账失败：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ankihub-ledger-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 直接对临时库验证台账 SQL 语义（不依赖 Anki 配置目录）。
    fn open_at(dir: &PathBuf) -> Connection {
        let conn = Connection::open(dir.join("state.db")).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS ledger (
                nid INTEGER PRIMARY KEY, deck TEXT NOT NULL, kind TEXT NOT NULL,
                run_id TEXT NOT NULL DEFAULT '', updated_at TEXT NOT NULL);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn upsert_and_delete_run_keep_baseline() {
        let dir = temp_dir("sql");
        let conn = open_at(&dir);
        conn.execute(
            "INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (1, 'A', 'baseline', '', 't0')",
            [],
        )
        .unwrap();
        // 模拟 apply_marks 的 UPSERT
        conn.execute(
            "INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (2, 'B', 'rule_moved', 'run1', 't1')
             ON CONFLICT(nid) DO UPDATE SET deck = excluded.deck, kind = excluded.kind, run_id = excluded.run_id, updated_at = excluded.updated_at",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ledger (nid, deck, kind, run_id, updated_at) VALUES (2, 'C', 'rule_moved', 'run2', 't2')
             ON CONFLICT(nid) DO UPDATE SET deck = excluded.deck, kind = excluded.kind, run_id = excluded.run_id, updated_at = excluded.updated_at",
            [],
        )
        .unwrap();
        let deck: String = conn
            .query_row("SELECT deck FROM ledger WHERE nid = 2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(deck, "C");
        // 回滚 run2 只删 run2 写入的记录，不动基线
        conn.execute("DELETE FROM ledger WHERE run_id = 'run2'", []).unwrap();
        let n: i64 = conn.query_row("SELECT count(*) FROM ledger", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        let _ = fs::remove_dir_all(&dir);
    }
}