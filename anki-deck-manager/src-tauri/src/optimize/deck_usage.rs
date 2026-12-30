//! 牌组占用估算：Anki 库不按牌组记录磁盘占用，这里把主库表页与附件文件
//! 按「笔记 → 卡片 → 牌组」的权重均摊到每个牌组，并向上汇总子牌组。
//!
//! 口径：
//! 1) 主库优先用 dbstat 取 notes / cards / revlog 三张表（含索引）的实际页大小；
//!    dbstat 不可用时退化为按行字节权重估算。
//! 2) 笔记正文按 flds + tags + 固定行开销加权分摊；一条笔记跨多个牌组时按卡片数均摊。
//! 3) 附件按引用笔记数均摊，再按该笔记的卡片/牌组分布均摊，保证同一文件不重复计入。
//! 4) 公共表、孤立对象、未引用附件和除法余数归入 `unattributed_bytes`。

use super::media::parse_media_names;
use rusqlite::Connection;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const NOTE_ROW_OVERHEAD: u64 = 64;
const CARD_ROW_ESTIMATE: u64 = 80;
const REVLOG_ROW_ESTIMATE: u64 = 48;

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeckUsage {
    pub name: String,
    pub depth: usize,
    /// 直属当前牌组的卡片数（不含子牌组）
    pub cards: i64,
    /// 含子牌组的卡片数
    pub total_cards: i64,
    pub db_bytes: u64,
    pub media_bytes: u64,
    pub total_bytes: u64,
    pub tree_db_bytes: u64,
    pub tree_media_bytes: u64,
    pub tree_total_bytes: u64,
}

#[derive(Default)]
pub struct DeckUsageResult {
    pub decks: Vec<DeckUsage>,
    pub unattributed_bytes: u64,
}

pub(crate) fn db_table_bytes(conn: &Connection) -> Option<HashMap<String, u64>> {
    let mut stmt = conn
        .prepare(
            "SELECT m.tbl_name, sum(d.pgsize) FROM dbstat d \
             JOIN sqlite_master m ON m.name = d.name \
             WHERE m.type IN ('table', 'index') GROUP BY m.tbl_name",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .ok()?;
    let mut map = HashMap::new();
    let mut any = false;
    for row in rows.flatten() {
        any = true;
        map.insert(row.0, row.1.max(0) as u64);
    }
    if any {
        Some(map)
    } else {
        None
    }
}

fn add_ancestors(path: &str, set: &mut BTreeSet<String>) {
    let segs: Vec<&str> = path.split('\u{1f}').collect();
    if segs.iter().any(|s| s.is_empty()) {
        set.insert(path.to_string());
        return;
    }
    let mut acc = String::new();
    for seg in segs {
        if !acc.is_empty() {
            acc.push('\u{1f}');
        }
        acc.push_str(seg);
        set.insert(acc.clone());
    }
}

fn parent_path(path: &str) -> Option<String> {
    path.rfind('\u{1f}').map(|pos| path[..pos].to_string())
}

/// 单次 `notes` 全表扫描结果：正文纯文本统计 + 笔记权重 + 附件引用关系共用，避免两遍 177MB 正文读取与分配。
pub(crate) struct NoteUsageScan {
    pub raw_bytes: u64,
    pub plain_chars: u64,
    pub plain_bytes: u64,
    pub notes_weight_total: u64,
    pub note_weights: Vec<(i64, u64)>,
    pub file_ref_notes: HashMap<String, Vec<i64>>,
}

pub(crate) fn scan_notes_for_usage(conn: &Connection, files: &BTreeMap<String, u64>) -> NoteUsageScan {
    let mut scan = NoteUsageScan {
        raw_bytes: 0,
        plain_chars: 0,
        plain_bytes: 0,
        notes_weight_total: 0,
        note_weights: Vec::new(),
        file_ref_notes: HashMap::new(),
    };
    if let Ok(mut stmt) = conn.prepare("SELECT id, flds, tags FROM notes") {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(row)) = rows.next() {
                let Ok(id) = row.get::<_, i64>(0) else { continue };
                let flds = row.get_ref(1).ok().and_then(|v| v.as_str().ok()).unwrap_or("");
                let tags = row.get_ref(2).ok().and_then(|v| v.as_str().ok()).unwrap_or("");
                let raw_len = flds.len() as u64;
                scan.raw_bytes += raw_len;
                let (pc, pb) = super::report::stripped_counts(flds);
                scan.plain_chars += pc;
                scan.plain_bytes += pb;
                let weight = raw_len + tags.len() as u64 + NOTE_ROW_OVERHEAD;
                scan.notes_weight_total += weight;
                scan.note_weights.push((id, weight));
                if !files.is_empty() {
                    let mut seen: HashSet<String> = HashSet::new();
                    for name in parse_media_names(flds) {
                        if files.contains_key(&name) && seen.insert(name.clone()) {
                            scan.file_ref_notes.entry(name).or_default().push(id);
                        }
                    }
                }
            }
        }
    }
    scan
}

fn note_did_range(sorted_pairs: &[(i64, i64)], nid: i64) -> &[(i64, i64)] {
    let start = sorted_pairs.partition_point(|&(n, _)| n < nid);
    let end = sorted_pairs.partition_point(|&(n, _)| n <= nid);
    &sorted_pairs[start..end]
}

/// 独立入口（单测 / 其他调用方）：自行完成扫描与表页查询。
pub fn compute(conn: &Connection, files: &BTreeMap<String, u64>) -> DeckUsageResult {
    let scan = scan_notes_for_usage(conn, files);
    let table_bytes = db_table_bytes(conn);
    compute_with_parts(conn, files, &scan, table_bytes, None)
}

/// 计算所有牌组的直属与子树占用估算。口径与原实现逐项一致：
/// - 笔记正文按卡片均摊（分母包含无对应牌组的卡片数）；
/// - 复习记录按行数归属卡片所在牌组，分母为全部 revlog 行数（含孤立 revlog）；
/// - 附件先按引用笔记数均摊、再按笔记卡片数均摊。
pub(crate) fn compute_with_parts(
    conn: &Connection,
    files: &BTreeMap<String, u64>,
    scan: &NoteUsageScan,
    table_bytes: Option<HashMap<String, u64>>,
    revlog_rows: Option<u64>,
) -> DeckUsageResult {
    let mut deck_paths: HashMap<i64, String> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT id, name FROM decks") {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        }) {
            for (id, name) in rows.flatten() {
                deck_paths.insert(id, name);
            }
        }
    }

    // 收集所有真实牌组路径及缺失的祖先路径（BTreeSet 自动去重并按路径排序）
    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    for path in deck_paths.values() {
        add_ancestors(path, &mut all_paths);
    }
    let node_paths: Vec<String> = all_paths.into_iter().collect();
    let n_nodes = node_paths.len();
    let path_to_node: HashMap<&str, usize> = node_paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i))
        .collect();
    let did_to_node: HashMap<i64, usize> = deck_paths
        .iter()
        .filter_map(|(&did, path)| path_to_node.get(path.as_str()).map(|&ni| (did, ni)))
        .collect();

    // 卡片 (nid, did) 紧凑数组，按 nid 排序后可用二分直接取某笔记的全部 did 切片（无 27 万个 Vec 分配）
    let mut note_dids: Vec<(i64, i64)> = Vec::new();
    let mut total_card_rows = 0u64;
    let mut deck_cards = vec![0i64; n_nodes];
    if let Ok(mut stmt) = conn.prepare("SELECT nid, did FROM cards") {
        if let Ok(mut rows) = stmt.query([]) {
            while let Ok(Some(row)) = rows.next() {
                let (Ok(nid), Ok(did)) = (row.get::<_, i64>(0), row.get::<_, i64>(1)) else { continue };
                total_card_rows += 1;
                note_dids.push((nid, did));
                if let Some(&ni) = did_to_node.get(&did) {
                    deck_cards[ni] += 1;
                }
            }
        }
    }
    note_dids.sort_unstable();

    // 复习记录按卡片所属 did 聚合（直接聚合到牌组 did 行，行数最多等于牌组数，不再产出 27 万个 cid 行）
    let total_revlog_rows = revlog_rows.unwrap_or_else(|| {
        conn.query_row("SELECT count(*) FROM revlog", [], |r| r.get::<_, i64>(0))
            .map(|v| v.max(0) as u64)
            .unwrap_or(0)
    });
    let mut revlog_by_node = vec![0u64; n_nodes];
    let mut rev_queried = false;
    if let Ok(mut stmt) = conn.prepare(
        "SELECT c.did, count(*) FROM revlog r JOIN cards c ON c.id = r.cid GROUP BY c.did",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        }) {
            rev_queried = true;
            for (did, n) in rows.flatten() {
                if let Some(&ni) = did_to_node.get(&did) {
                    revlog_by_node[ni] += n.max(0) as u64;
                }
            }
        }
    }
    if !rev_queried {
        // 兜底：旧 schema / 测试表结构不支持 JOIN 时退回逐卡归组
        let mut card_deck: HashMap<i64, i64> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT id, did FROM cards") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) {
                for (cid, did) in rows.flatten() {
                    card_deck.insert(cid, did);
                }
            }
        }
        if let Ok(mut stmt) = conn.prepare("SELECT cid, count(*) FROM revlog GROUP BY cid") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))) {
                for (cid, n) in rows.flatten() {
                    if let Some(did) = card_deck.get(&cid) {
                        if let Some(&ni) = did_to_node.get(did) {
                            revlog_by_node[ni] += n.max(0) as u64;
                        }
                    }
                }
            }
        }
    }

    let (notes_total, cards_total, revlog_total, db_total) = match &table_bytes {
        Some(m) => {
            let notes = m.get("notes").copied().unwrap_or(0);
            let cards = m.get("cards").copied().unwrap_or(0);
            let revlog = m.get("revlog").copied().unwrap_or(0);
            let total = m.values().sum::<u64>();
            (notes, cards, revlog, total)
        }
        None => {
            let notes = scan.notes_weight_total;
            let cards = total_card_rows * CARD_ROW_ESTIMATE;
            let revlog = total_revlog_rows * REVLOG_ROW_ESTIMATE;
            (notes, cards, revlog, notes + cards + revlog)
        }
    };

    let mut direct_db = vec![0u64; n_nodes];
    let mut direct_media = vec![0u64; n_nodes];
    let mut attributed_db = 0u64;
    let mut attributed_media = 0u64;

    // 1) notes 表（含索引）按笔记权重分摊，再按卡片均摊到牌组
    if notes_total > 0 && scan.notes_weight_total > 0 {
        for &(nid, weight) in &scan.note_weights {
            let share =
                ((notes_total as u128 * weight as u128) / scan.notes_weight_total as u128) as u64;
            if share == 0 {
                continue;
            }
            let slice = note_did_range(&note_dids, nid);
            let n = slice.len() as u64;
            if n == 0 {
                continue;
            }
            let per = share / n;
            if per == 0 {
                continue;
            }
            for &(_, did) in slice {
                if let Some(&ni) = did_to_node.get(&did) {
                    direct_db[ni] += per;
                    attributed_db += per;
                }
            }
        }
    }

    // 2) cards 表（含索引）按卡片数均摊到所属牌组
    if cards_total > 0 && total_card_rows > 0 {
        let per = cards_total / total_card_rows;
        if per > 0 {
            for &(_, did) in &note_dids {
                if let Some(&ni) = did_to_node.get(&did) {
                    direct_db[ni] += per;
                    attributed_db += per;
                }
            }
        }
    }

    // 3) revlog 表（含索引）按行数归到对应卡片所属牌组
    if revlog_total > 0 && total_revlog_rows > 0 {
        let per = revlog_total / total_revlog_rows;
        if per > 0 {
            for ni in 0..n_nodes {
                let add = per * revlog_by_node[ni];
                if add > 0 {
                    direct_db[ni] += add;
                    attributed_db += add;
                }
            }
        }
    }

    // 4) 附件：文件大小先按引用笔记数均摊，再按笔记的卡片/牌组分布均摊
    for (name, size) in files.iter() {
        if *size == 0 {
            continue;
        }
        let Some(nids) = scan.file_ref_notes.get(name) else {
            continue;
        };
        if nids.is_empty() {
            continue;
        }
        let note_share = *size / nids.len() as u64;
        if note_share == 0 {
            continue;
        }
        for nid in nids {
            let slice = note_did_range(&note_dids, *nid);
            if slice.is_empty() {
                continue;
            }
            let per = note_share / slice.len() as u64;
            if per == 0 {
                continue;
            }
            for &(_, did) in slice {
                if let Some(&ni) = did_to_node.get(&did) {
                    direct_media[ni] += per;
                    attributed_media += per;
                }
            }
        }
    }

    let mut depths: Vec<usize> = Vec::with_capacity(n_nodes);
    let mut nodes: Vec<DeckUsage> = Vec::with_capacity(n_nodes);
    let mut parent_idx: Vec<Option<usize>> = Vec::with_capacity(n_nodes);
    for (ni, path) in node_paths.iter().enumerate() {
        let depth = path.matches('\u{1f}').count();
        depths.push(depth);
        let cards = deck_cards[ni];
        let db_bytes = direct_db[ni];
        let media_bytes = direct_media[ni];
        nodes.push(DeckUsage {
            name: path.replace('\u{1f}', "::"),
            depth,
            cards,
            total_cards: cards,
            db_bytes,
            media_bytes,
            total_bytes: db_bytes + media_bytes,
            tree_db_bytes: db_bytes,
            tree_media_bytes: media_bytes,
            tree_total_bytes: db_bytes + media_bytes,
        });
        parent_idx.push(parent_path(path).and_then(|p| path_to_node.get(p.as_str()).copied()));
    }

    // 自底向上汇总子树（按路径深度降序，同深度顺序不影响父节点累加结果）
    let mut order: Vec<usize> = (0..n_nodes).collect();
    order.sort_by(|&a, &b| depths[b].cmp(&depths[a]).then_with(|| node_paths[b].cmp(&node_paths[a])));
    for ni in order {
        let Some(pi) = parent_idx[ni] else { continue };
        let (tc, td, tm, tt) = (
            nodes[ni].total_cards,
            nodes[ni].tree_db_bytes,
            nodes[ni].tree_media_bytes,
            nodes[ni].tree_total_bytes,
        );
        let p = &mut nodes[pi];
        p.total_cards += tc;
        p.tree_db_bytes += td;
        p.tree_media_bytes += tm;
        p.tree_total_bytes += tt;
    }

    nodes.sort_by(|a, b| {
        b.tree_total_bytes
            .cmp(&a.tree_total_bytes)
            .then(b.total_cards.cmp(&a.total_cards))
            .then(a.name.cmp(&b.name))
    });

    let media_total: u64 = files.values().sum();
    let unattributed_bytes = db_total.saturating_sub(attributed_db)
        + media_total.saturating_sub(attributed_media);

    DeckUsageResult {
        decks: nodes,
        unattributed_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE notes (id INTEGER PRIMARY KEY, flds TEXT, tags TEXT);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER);
             CREATE TABLE revlog (id INTEGER PRIMARY KEY, cid INTEGER);
             CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn shared_note_and_media_are_not_double_counted() {
        let conn = setup_db();
        conn.execute("INSERT INTO decks (id, name) VALUES (1, '甲'), (2, '乙')", [])
            .unwrap();
        // 笔记 1 引用 shared.png，且同时有卡片在甲、乙两个牌组；笔记 2 也引用 shared.png
        conn.execute(
            "INSERT INTO notes (id, flds, tags) VALUES (1, '<img src=\"shared.png\">', ''), (2, '<img src=\"shared.png\">', '')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cards (id, nid, did) VALUES (1, 1, 1), (2, 1, 2), (3, 2, 2)",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO revlog (id, cid) VALUES (1, 1), (2, 3)", [])
            .unwrap();

        let mut files = BTreeMap::new();
        files.insert("shared.png".to_string(), 400u64);
        let res = compute(&conn, &files);
        let a = res.decks.iter().find(|d| d.name == "甲").unwrap();
        let b = res.decks.iter().find(|d| d.name == "乙").unwrap();
        // 附件 400：两条笔记各 200；笔记 1 再按 2 张卡片均摊 => 甲 100、乙 100；
        // 笔记 2 在乙 => 乙 +200；乙合计 300，甲乙之和 400，不重复。
        assert_eq!(a.media_bytes, 100);
        assert_eq!(b.media_bytes, 300);
        assert_eq!(a.media_bytes + b.media_bytes, 400);
    }

    #[test]
    fn subtree_rollup_and_virtual_parent() {
        let conn = setup_db();
        conn.execute(
            "INSERT INTO decks (id, name) VALUES (1, '父\u{1f}子'), (2, '其他')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO notes (id, flds, tags) VALUES (1, '内容甲', ''), (2, '内容乙', '')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO cards (id, nid, did) VALUES (1, 1, 1), (2, 2, 2)",
            [],
        )
        .unwrap();
        let files = BTreeMap::new();
        let res = compute(&conn, &files);
        let child = res.decks.iter().find(|d| d.name == "父::子").unwrap();
        let parent = res.decks.iter().find(|d| d.name == "父").unwrap();
        assert_eq!(parent.depth, 0);
        assert_eq!(child.depth, 1);
        assert_eq!(parent.cards, 0);
        assert_eq!(parent.total_cards, 1);
        assert_eq!(parent.tree_db_bytes, child.tree_db_bytes);
        assert_eq!(parent.tree_media_bytes, 0);
        assert!(child.db_bytes > 0);
    }

    #[test]
    fn unattributed_media_and_empty_notes_do_not_panic() {
        let conn = setup_db();
        conn.execute("INSERT INTO decks (id, name) VALUES (1, '甲')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO notes (id, flds, tags) VALUES (1, '<img src=\"missing.png\">', '')",
            [],
        )
        .unwrap();
        conn.execute("INSERT INTO cards (id, nid, did) VALUES (1, 1, 1)", [])
            .unwrap();
        let mut files = BTreeMap::new();
        files.insert("unused.png".to_string(), 123u64);
        let res = compute(&conn, &files);
        let a = res.decks.iter().find(|d| d.name == "甲").unwrap();
        assert_eq!(a.media_bytes, 0);
        assert!(res.unattributed_bytes >= 123);
    }
}