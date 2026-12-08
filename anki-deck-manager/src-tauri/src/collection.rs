use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Serialize, Clone, Default)]
pub struct DeckNode {
    pub id: String,
    pub name: String,
    pub full: String,
    pub new: u32,
    pub learn: u32,
    pub due: u32,
    pub due_today: u32,
    pub susp: u32,
    pub total: u32,
    pub children: Vec<DeckNode>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Filter {
    New,
    Learn,
    Due,
    DueToday,
    All,
}

pub fn collection_path() -> Result<PathBuf, String> {
    let home = dirs::home_dir().ok_or_else(|| "无法定位用户目录".to_string())?;
    let candidates = [
        home.join("Library/Application Support/Anki2"),
        home.join(".local/share/Anki2"),
        home.join("AppData/Roaming/Anki2"),
    ];
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for base in candidates.iter() {
        if !base.exists() {
            continue;
        }
        let entries = fs::read_dir(base).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let db = entry.path().join("collection.anki2");
            if db.exists() {
                let mt = fs::metadata(&db)
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().map(|(t, _)| mt > *t).unwrap_or(true) {
                    best = Some((mt, db));
                }
            }
        }
    }
    best.map(|(_, p)| p)
        .ok_or_else(|| "未找到 Anki 集合（collection.anki2），请先启动一次 Anki".to_string())
}

pub struct Snapshot {
    pub tmp: PathBuf,
    pub conn: Connection,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.tmp);
    }
}

pub fn snapshot() -> Result<Snapshot, String> {
    let src = collection_path()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let tmp = std::env::temp_dir().join(format!("anki-snap-{}", stamp));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    for suffix in ["", "-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{}", src.display(), suffix));
        if from.exists() {
            let to = tmp.join(format!("collection.anki2{}", suffix));
            fs::copy(&from, &to).map_err(|e| format!("复制集合失败：{e}"))?;
        }
    }
    let conn = Connection::open_with_flags(
        tmp.join("collection.anki2"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .map_err(|e| format!("打开集合副本失败：{e}"))?;
    Ok(Snapshot { tmp, conn })
}

pub fn deck_map(snap: &Snapshot) -> Result<HashMap<i64, String>, String> {
    let mut stmt = snap
        .conn
        .prepare("SELECT id, name FROM decks")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;
    let mut map = HashMap::new();
    for row in rows {
        let (id, name) = row.map_err(|e| e.to_string())?;
        map.insert(id, name);
    }
    Ok(map)
}

fn today_number(snap: &Snapshot) -> Result<i64, String> {
    let crt: i64 = snap
        .conn
        .query_row("SELECT crt FROM col", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs() as i64;
    Ok((now - crt) / 86400)
}

fn direct_counts(
    snap: &Snapshot,
) -> Result<HashMap<i64, (u32, u32, u32, u32, u32, u32)>, String> {
    let today = today_number(snap)?;
    let mut stmt = snap
        .conn
        .prepare("SELECT did, queue, count(*), sum(CASE WHEN queue = 2 AND due <= ?1 THEN 1 ELSE 0 END) FROM cards GROUP BY did, queue")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([today], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)? as u32,
                r.get::<_, i64>(3)? as u32,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut per: HashMap<i64, (u32, u32, u32, u32, u32, u32)> = HashMap::new();
    for row in rows {
        let (did, q, c, dt) = row.map_err(|e| e.to_string())?;
        let e = per.entry(did).or_insert((0, 0, 0, 0, 0, 0));
        match q {
            0 => e.0 += c,
            1 | 3 => e.1 += c,
            2 => { e.2 += c; e.5 += dt; }
            -1 => e.3 += c,
            _ => {}
        }
        e.4 += c;
    }
    Ok(per)
}

pub fn build_tree(snap: &Snapshot) -> Result<Vec<DeckNode>, String> {
    let map = deck_map(snap)?;
    let per = direct_counts(snap)?;
    let by_name: HashMap<&str, i64> = map.iter().map(|(id, n)| (n.as_str(), *id)).collect();
    let mut children: HashMap<i64, Vec<i64>> = HashMap::new();
    let mut roots: Vec<i64> = Vec::new();
    for (id, name) in map.iter() {
        if let Some(pos) = name.rfind('\u{1f}') {
            let parent_name = &name[..pos];
            if let Some(pid) = by_name.get(parent_name) {
                children.entry(*pid).or_default().push(*id);
                continue;
            }
        }
        roots.push(*id);
    }

    fn subtree_counts(
        id: i64,
        per: &HashMap<i64, (u32, u32, u32, u32, u32, u32)>,
        children: &HashMap<i64, Vec<i64>>,
    ) -> (u32, u32, u32, u32, u32, u32) {
        let mut acc = *per.get(&id).unwrap_or(&(0, 0, 0, 0, 0, 0));
        if let Some(kids) = children.get(&id) {
            for k in kids {
                let c = subtree_counts(*k, per, children);
                acc.0 += c.0;
                acc.1 += c.1;
                acc.2 += c.2;
                acc.3 += c.3;
                acc.4 += c.4;
                acc.5 += c.5;
            }
        }
        acc
    }

    fn node(
        id: i64,
        map: &HashMap<i64, String>,
        per: &HashMap<i64, (u32, u32, u32, u32, u32, u32)>,
        children: &HashMap<i64, Vec<i64>>,
    ) -> DeckNode {
        let full = map.get(&id).cloned().unwrap_or_default();
        let name = full.rsplit('\u{1f}').next().unwrap_or(&full).to_string();
        let c = subtree_counts(id, per, children);
        let mut kids: Vec<DeckNode> = children
            .get(&id)
            .map(|v| v.iter().map(|k| node(*k, map, per, children)).collect())
            .unwrap_or_default();
        // 与 Anki 桌面端牌组树保持一致：同级按牌组名做字节序（Unicode 码位）排序，
        // 而不是按卡片数量排序；中文按码位、英文数字按 ASCII 顺序，与 Anki 完全一致。
        kids.sort_by(|a, b| a.name.cmp(&b.name));
        DeckNode {
            id: format!("d{id}"),
            name,
            full: full.replace('\u{1f}', "::"),
            new: c.0,
            learn: c.1,
            due: c.2,
            due_today: c.5,
            susp: c.3,
            total: c.4,
            children: kids,
        }
    }

    let mut out: Vec<DeckNode> = roots
        .iter()
        .map(|r| node(*r, &map, &per, &children))
        .filter(|n| !(n.name == "系统默认" && n.total == 0 && n.children.is_empty()))
        .collect();
    // 根牌组同样按完整名称排序，保证顺序稳定且与 Anki 牌组列表一致。
    out.sort_by(|a, b| a.full.cmp(&b.full));
    Ok(out)
}

/// 界面用 `::` 表示牌组层级，集合 `decks.name` 里用 U+001F。
/// 所有来自界面的牌组名都要先过这道归一，否则子分组永远匹配不到。
pub fn db_deck_name(ui: &str) -> String {
    ui.replace("::", "\u{1f}")
}

pub fn subtree_ids(snap: &Snapshot, deck_full: &str) -> Result<Vec<i64>, String> {
    let map = deck_map(snap)?;
    let deck_full = db_deck_name(deck_full);
    let mut ids: Vec<i64> = Vec::new();
    let prefix = format!("{}\u{1f}", deck_full);
    for (id, name) in map.iter() {
        if name == &deck_full || name.starts_with(&prefix) {
            ids.push(*id);
        }
    }
    Ok(ids)
}

pub fn card_ids(decks: &[String], filter: Filter, limit: Option<usize>) -> Result<Vec<i64>, String> {
    let snap = snapshot()?;
    card_ids_in(&snap, decks, filter, limit)
}

/// 与 `card_ids` 相同的取卡逻辑，但使用调用方传入的快照/临时库，便于测试。
pub fn card_ids_in(
    snap: &Snapshot,
    decks: &[String],
    filter: Filter,
    limit: Option<usize>,
) -> Result<Vec<i64>, String> {
    let mut dids: Vec<i64> = Vec::new();
    for d in decks {
        dids.extend(subtree_ids(snap, d)?);
    }
    let today = today_number(snap)?;
    let mut stmt = snap
        .conn
        .prepare("SELECT id, did, queue, due FROM cards")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut ids = Vec::new();
    for row in rows {
        let (cid, did, q, due) = row.map_err(|e| e.to_string())?;
        if !dids.contains(&did) {
            continue;
        }
        let keep = match filter {
            Filter::New => q == 0,
            Filter::Learn => q == 1 || q == 3,
            Filter::Due => q == 2,
            Filter::DueToday => q == 2 && due <= today,
            Filter::All => true,
        };
        if keep {
            ids.push(cid);
            if let Some(l) = limit {
                if ids.len() >= l {
                    break;
                }
            }
        }
    }
    Ok(ids)
}

pub fn exact_card_ids(snap: &Snapshot, deck_full: &str) -> Result<(i64, Vec<i64>), String> {
    let map = deck_map(snap)?;
    let deck_full = db_deck_name(deck_full);
    let did = match map.iter().find(|(_, n)| n.as_str() == deck_full.as_str()) {
        Some((id, _)) => *id,
        None => return Ok((0, vec![])),
    };
    let mut stmt = snap
        .conn
        .prepare("SELECT id FROM cards WHERE did = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([did], |r| r.get::<_, i64>(0))
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(|e| e.to_string())?);
    }
    Ok((did, out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 构造一个与集合同结构的临时库：界面上用 `::`，库里用 U+001F。
    fn temp_snapshot() -> Snapshot {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "anki-name-test-{}-{stamp}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let conn = Connection::open(tmp.join("collection.anki2")).unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER NOT NULL);
             CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, did INTEGER NOT NULL, queue INTEGER NOT NULL, due INTEGER NOT NULL);",
        )
        .unwrap();
        conn.execute("INSERT INTO col (id, crt) VALUES (1, 0)", [])
            .unwrap();

        let decks = [
            (1i64, "A"),
            (2, "A\u{1f}B"),
            (3, "A\u{1f}B\u{1f}C"),
            (4, "A\u{1f}D"),
            (5, "Root"),
        ];
        for (id, name) in decks {
            conn.execute(
                "INSERT INTO decks (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, name],
            )
            .unwrap();
        }
        for did in 1i64..=5 {
            conn.execute(
                "INSERT INTO cards (id, did, queue, due) VALUES (?1, ?2, 0, 0)",
                rusqlite::params![did, did],
            )
            .unwrap();
        }
        Snapshot { tmp, conn }
    }

    fn sorted(mut v: Vec<i64>) -> Vec<i64> {
        v.sort();
        v
    }

    #[test]
    fn subtree_ids_matches_sub_deck_with_ui_separator() {
        let snap = temp_snapshot();
        assert_eq!(sorted(subtree_ids(&snap, "A::B").unwrap()), vec![2, 3]);
        assert_eq!(sorted(subtree_ids(&snap, "A").unwrap()), vec![1, 2, 3, 4]);
        assert_eq!(sorted(subtree_ids(&snap, "Root").unwrap()), vec![5]);
    }

    #[test]
    fn subtree_ids_is_stable_for_internal_names() {
        let snap = temp_snapshot();
        assert_eq!(
            sorted(subtree_ids(&snap, "A\u{1f}B").unwrap()),
            vec![2, 3]
        );
    }

    #[test]
    fn card_ids_only_returns_subtree_cards_for_sub_deck() {
        let snap = temp_snapshot();
        let ids = card_ids_in(&snap, &["A::B".to_string()], Filter::All, None).unwrap();
        assert_eq!(sorted(ids), vec![2, 3]);

        // 根牌组仍按整棵子树统计。
        let ids = card_ids_in(&snap, &["A".to_string()], Filter::All, None).unwrap();
        assert_eq!(sorted(ids), vec![1, 2, 3, 4]);
    }

    #[test]
    fn exact_card_ids_accepts_ui_and_internal_names() {
        let snap = temp_snapshot();
        assert_eq!(exact_card_ids(&snap, "A::B").unwrap().1, vec![2]);
        assert_eq!(exact_card_ids(&snap, "A\u{1f}B").unwrap().1, vec![2]);
    }
}
