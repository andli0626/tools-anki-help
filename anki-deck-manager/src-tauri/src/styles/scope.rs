//! 替换范围（全库 / 指定牌组）解析与快照统计。
//!
//! 范围口径（方案 §3.2）：在快照中读取牌组树（名称用 `::` 展示，库里是 U+001F），
//! 选中的牌组自动包含其子牌组；笔记类型不按牌组归属选择，而是“在范围内有卡片的
//! 笔记所属类型”即被纳入替换；若某个类型的笔记同时出现在范围外的牌组，则该类型
//! 按整型替换（跨牌组生效），这里单独统计出来供确认前提示。

use crate::optimize::pb;
use crate::styles::detect::{self, TypeInfo};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const US: char = '\u{1f}';

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeReq {
    /// "all" | "decks"；为空时按是否传入牌组自动判断
    #[serde(default)]
    pub mode: Option<String>,
    /// 真实牌组 id（来自 deck_tree 的 "d<id>"）
    #[serde(default)]
    pub deck_ids: Vec<i64>,
    /// 牌组全名（`::` 分层，来自 deck_tree 的 "v:<path>" 虚拟父分组）
    #[serde(default)]
    pub deck_names: Vec<String>,
    /// 全库范围下是否一并纳入「无笔记的历史类型」（默认 true：让所有笔记类型都统一 CSS，含空类型）
    #[serde(default = "default_true")]
    pub include_empty_types: bool,
}

fn default_true() -> bool {
    true
}

impl ScopeReq {
    pub fn all() -> Self {
        ScopeReq {
            mode: Some("all".into()),
            deck_ids: Vec::new(),
            deck_names: Vec::new(),
            include_empty_types: true,
        }
    }
    pub fn is_all(&self) -> bool {
        let m = self.mode.as_deref().unwrap_or("").trim();
        if m.eq_ignore_ascii_case("all") {
            return true;
        }
        if m.eq_ignore_ascii_case("decks") {
            return false;
        }
        self.deck_ids.is_empty() && self.deck_names.is_empty()
    }
}

#[derive(Clone, Debug)]
pub struct DeckRow {
    pub id: i64,
    pub name: String, // 库里原名（U+001F 分层）
    pub full: String, // :: 分层展示名
}

pub fn load_decks(conn: &Connection) -> Result<Vec<DeckRow>, String> {
    let mut stmt = conn
        .prepare("SELECT id, name FROM decks")
        .map_err(|e| format!("读取牌组表失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let name: String = r.get(1)?;
            Ok((id, name))
        })
        .map_err(|e| format!("读取牌组失败：{e}"))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name) = row.map_err(|e| e.to_string())?;
        out.push(DeckRow {
            full: name.replace(US, "::"),
            id,
            name,
        });
    }
    Ok(out)
}

/// 读取笔记类型 + CSS + 模板兼容性。
/// 注意：CSS 只取 `notetypes.config` 的字段 3（`pb::css_of` 会拼接 latex 字段 5/6，
/// 不能用于逐字节比较，这里单独取字段 3）。
pub fn nt_css(cfg: &[u8]) -> String {
    let mut raw: Option<&[u8]> = None;
    for (f, v) in pb::fields(cfg) {
        if f == 3 {
            raw = Some(v);
            break;
        }
    }
    match raw {
        Some(b) => String::from_utf8(b.to_vec()).unwrap_or_else(|_| String::from_utf8_lossy(b).into_owned()),
        None => String::new(),
    }
}

pub fn load_type_infos(conn: &Connection) -> Result<Vec<TypeInfo>, String> {
    // 模板：ntid -> (题面是否含 sheet, 答案是否含 sheet, [(ord, name, qfmt, afmt)])
    let mut tmpl_sides: HashMap<i64, (bool, bool)> = HashMap::new();
    let mut tmpl_list: HashMap<i64, Vec<(i64, String, String, String)>> = HashMap::new();
    if let Ok(mut st) = conn.prepare("SELECT ntid, ord, name, config FROM templates") {
        if let Ok(rows) = st.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        }) {
            for row in rows.flatten() {
                let (ntid, ord, name, cfg) = row;
                // 一次解析 protobuf 同时得到模板格式与 sheet 判定（旧实现解析了两遍 config）。
                let (qfmt, afmt, q_sheet, a_sheet) = detect::parse_template_full(&cfg);
                let e = tmpl_sides.entry(ntid).or_insert((false, false));
                e.0 = e.0 || q_sheet;
                e.1 = e.1 || a_sheet;
                tmpl_list.entry(ntid).or_default().push((ord, name, qfmt, afmt));
            }
        }
    }
    // 字段：ntid -> [name]（按 ord 排序）
    let mut fields_map: HashMap<i64, Vec<(i64, String)>> = HashMap::new();
    if let Ok(mut st) = conn.prepare("SELECT ntid, ord, name FROM fields") {
        if let Ok(rows) = st.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
        }) {
            for row in rows.flatten() {
                let (ntid, ord, name) = row;
                fields_map.entry(ntid).or_default().push((ord, name));
            }
        }
    }
    let mut stmt = conn
        .prepare("SELECT id, name, config FROM notetypes")
        .map_err(|e| format!("读取笔记类型失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| {
            let id: i64 = r.get(0)?;
            let name: String = r.get(1)?;
            let cfg: Vec<u8> = r.get(2)?;
            Ok((id, name, cfg))
        })
        .map_err(|e| format!("读取笔记类型失败：{e}"))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, name, cfg) = row.map_err(|e| e.to_string())?;
        let css = nt_css(&cfg);
        let (q_sheet, a_sheet) = *tmpl_sides.get(&id).unwrap_or(&(false, false));
        let mut fields = fields_map.remove(&id).unwrap_or_default();
        fields.sort_by_key(|(ord, _)| *ord);
        let fields: Vec<String> = fields.into_iter().map(|(_, n)| n).collect();
        let mut templates = tmpl_list.remove(&id).unwrap_or_default();
        templates.sort_by_key(|(ord, _, _, _)| *ord);
        out.push(TypeInfo {
            id,
            name,
            css,
            has_sheet_template: q_sheet || a_sheet,
            q_sheet,
            a_sheet,
            fields,
            templates,
        });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(out)
}

/// 某个范围下与替换统计相关的全部数据。
#[derive(Clone, Debug, Default)]
pub struct ScopeData {
    pub is_all: bool,
    /// 用户选中的牌组展示名（最上层）
    pub top_names: Vec<String>,
    pub matched_deck_ids: HashSet<i64>,
    /// 展开后命中的牌组数（含子牌组）
    pub matched_deck_count: usize,
    pub totals_by_mid: HashMap<i64, i64>,
    pub in_scope_by_mid: HashMap<i64, i64>,
    pub outside_notes_by_mid: HashMap<i64, i64>,
    pub outside_cards_by_mid: HashMap<i64, i64>,
    /// 范围内全部笔记数（不限类型）
    pub scope_notes_total: i64,
}

/// 解析并统计指定范围。全库时 is_all=true 且 matched_deck_ids 为空。
pub fn compute_scope(conn: &Connection, scope: &ScopeReq) -> Result<ScopeData, String> {
    let mut data = ScopeData::default();
    let is_all = scope.is_all();
    data.is_all = is_all;

    // 1) 所有牌组
    let decks = load_decks(conn)?;
    // 2) 全库各类型笔记数直接 SQL GROUP BY（旧实现把 26.7 万条 notes 读成 HashMap 再逐行计数）。
    {
        let mut stmt = conn
            .prepare("SELECT mid, COUNT(*) FROM notes GROUP BY mid")
            .map_err(|e| format!("读取笔记失败：{e}"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| format!("读取笔记失败：{e}"))?;
        for row in rows {
            let (mid, cnt) = row.map_err(|e| e.to_string())?;
            data.totals_by_mid.insert(mid, cnt);
        }
    }
    let total_notes: i64 = data.totals_by_mid.values().sum();
    data.scope_notes_total = total_notes;

    if is_all {
        data.in_scope_by_mid = data.totals_by_mid.clone();
        return Ok(data);
    }

    // 3) 选定牌组（id + 名称），展开子牌组
    let mut selected_paths: Vec<String> = Vec::new();
    let mut selected_note: Vec<String> = Vec::new(); // 用于错误提示的未知名称
    let mut top_names: Vec<String> = Vec::new();
    for id in &scope.deck_ids {
        if let Some(d) = decks.iter().find(|d| d.id == *id) {
            selected_paths.push(d.name.clone());
            top_names.push(d.full.clone());
        }
    }
    for raw in &scope.deck_names {
        let path = raw.trim().replace("::", &US.to_string());
        if path.is_empty() {
            continue;
        }
        if decks.iter().any(|d| d.name == path) {
            selected_paths.push(path.clone());
            top_names.push(path.replace(US, "::"));
        } else {
            selected_note.push(raw.clone());
        }
    }
    if !selected_note.is_empty() {
        return Err(format!("找不到所选牌组：{}", selected_note.join("、")));
    }
    if selected_paths.is_empty() {
        return Err("请至少选择一个牌组（或改用全库范围）".into());
    }
    top_names.sort();
    top_names.dedup();
    data.top_names = top_names;

    for d in &decks {
        let hit = selected_paths.iter().any(|p| {
            d.name == *p || (d.name.starts_with(p.as_str()) && d.name[p.len()..].starts_with(US))
        });
        if hit {
            data.matched_deck_ids.insert(d.id);
        }
    }
    data.matched_deck_count = data.matched_deck_ids.len();
    if data.matched_deck_count == 0 {
        return Err("所选牌组没有匹配到任何牌组".into());
    }

    // 4) 范围内/外统计下推到 SQLite（利用 cards(nid) / cards(did) 索引 + JOIN notes 排除孤儿卡），
    //    与原 Rust 逐行 HashSet 口径完全一致：
    //    - in_scope_by_mid：至少有一张卡落在范围内的笔记，按 mid 分组计数（distinct nid）
    //    - scope_notes_total：范围内全部 distinct 笔记数（一条笔记只有一个 mid，各 mid 计数之和即全局去重数）
    //    - outside_cards_by_mid：范围内 mid 笔记落在范围外牌组的卡片张数（JOIN notes 排除孤儿卡）
    //    - outside_notes_by_mid：至少有一张卡落在范围外的笔记，按 mid 分组计数（distinct nid）
    let mut dids: Vec<i64> = data.matched_deck_ids.iter().copied().collect();
    dids.sort_unstable();

    let run_group_count = |sql_op: &str| -> Result<HashMap<i64, i64>, String> {
        let mut map: HashMap<i64, i64> = HashMap::new();
        for chunk in dids.chunks(8000) {
            let ph = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
            let sql = match sql_op {
                "in_notes" => format!(
                    "SELECT n.mid, COUNT(DISTINCT n.id) FROM notes n WHERE EXISTS (SELECT 1 FROM cards c WHERE c.nid = n.id AND c.did IN ({ph})) GROUP BY n.mid"
                ),
                "out_notes" => format!(
                    "SELECT n.mid, COUNT(DISTINCT n.id) FROM notes n WHERE EXISTS (SELECT 1 FROM cards c WHERE c.nid = n.id AND c.did NOT IN ({ph})) GROUP BY n.mid"
                ),
                _ => format!(
                    "SELECT n.mid, COUNT(c.id) FROM cards c JOIN notes n ON n.id = c.nid WHERE c.did NOT IN ({ph}) GROUP BY n.mid"
                ),
            };
            let mut stmt = conn.prepare(&sql).map_err(|e| format!("读取卡片失败：{e}"))?;
            let params: Vec<&dyn rusqlite::types::ToSql> = chunk
                .iter()
                .map(|d| d as &dyn rusqlite::types::ToSql)
                .collect();
            let rows = stmt
                .query_map(params.as_slice(), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .map_err(|e| format!("读取卡片失败：{e}"))?;
            for row in rows {
                let (mid, cnt) = row.map_err(|e| e.to_string())?;
                *map.entry(mid).or_insert(0) += cnt;
            }
        }
        Ok(map)
    };

    if dids.len() <= 8000 {
        data.in_scope_by_mid = run_group_count("in_notes")?;
        data.outside_notes_by_mid = run_group_count("out_notes")?;
        data.outside_cards_by_mid = run_group_count("out_cards")?;
        data.scope_notes_total = data.in_scope_by_mid.values().sum();
    } else {
        // 超大选择集（>8000 个牌组 id，实际几乎不可能）：退回流式扫描并在 Rust 按 (mid, nid) 去重，保证口径不变。
        let mut in_pairs: HashSet<(i64, i64)> = HashSet::new();
        let mut out_pairs: HashSet<(i64, i64)> = HashSet::new();
        let mut stmt = conn
            .prepare("SELECT n.mid, n.id, c.did FROM notes n JOIN cards c ON c.nid = n.id")
            .map_err(|e| format!("读取卡片失败：{e}"))?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))
            .map_err(|e| format!("读取卡片失败：{e}"))?;
        for row in rows {
            let (mid, nid, did) = row.map_err(|e| e.to_string())?;
            if data.matched_deck_ids.contains(&did) {
                in_pairs.insert((mid, nid));
            } else {
                out_pairs.insert((mid, nid));
                *data.outside_cards_by_mid.entry(mid).or_insert(0) += 1;
            }
        }
        for (mid, _) in in_pairs {
            *data.in_scope_by_mid.entry(mid).or_insert(0) += 1;
        }
        for (mid, _) in out_pairs {
            *data.outside_notes_by_mid.entry(mid).or_insert(0) += 1;
        }
        data.scope_notes_total = data.in_scope_by_mid.values().sum();
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::collection::register_collations(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER NOT NULL);
             CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE notes (id INTEGER PRIMARY KEY, mid INTEGER NOT NULL);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER NOT NULL, did INTEGER NOT NULL);
             INSERT INTO col (id, crt) VALUES (1, 1700000000);
             INSERT INTO decks (id, name) VALUES (1, 'A'), (2, 'A\u{1f}B'), (3, 'C');
             INSERT INTO notes (id, mid) VALUES (10, 100), (11, 100), (12, 100), (13, 101);
             INSERT INTO cards (id, nid, did) VALUES (1, 10, 2), (2, 11, 2), (3, 11, 3), (4, 12, 3), (5, 999, 3), (6, 13, 3);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn compute_scope_sql_matches_subtree_and_cross_deck_semantics() {
        let conn = test_conn();
        let sc = compute_scope(&conn, &ScopeReq { mode: Some("decks".into()), deck_ids: vec![1], deck_names: vec![], include_empty_types: true }).unwrap();
        assert!(!sc.is_all);
        assert_eq!(sc.matched_deck_count, 2);
        assert_eq!(sc.scope_notes_total, 2, "范围内只有 nid=10 和 nid=11 两张笔记");
        assert_eq!(sc.in_scope_by_mid.get(&100).copied(), Some(2));
        assert!(!sc.in_scope_by_mid.contains_key(&101));
        // nid=11 与 nid=12 都有范围外卡片；孤儿卡 nid=999 不计入卡片数，nid=13 贡献 1 张
        assert_eq!(sc.outside_cards_by_mid.get(&100).copied(), Some(2));
        assert_eq!(sc.outside_cards_by_mid.get(&101).copied(), Some(1));
        assert_eq!(sc.outside_notes_by_mid.get(&100).copied(), Some(2));
        assert_eq!(sc.outside_notes_by_mid.get(&101).copied(), Some(1));

        let all = compute_scope(&conn, &ScopeReq::all()).unwrap();
        assert!(all.is_all);
        assert_eq!(all.scope_notes_total, 4);
        assert_eq!(all.totals_by_mid.get(&100).copied(), Some(3));
    }
}
