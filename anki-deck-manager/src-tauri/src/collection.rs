use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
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
    NewAndDueToday,
    /// 全部复习卡（queue=2，含未来到期，不含学习中/重学中）
    ReviewAll,
    /// 未来到期的复习卡（queue=2 且 due > today，排除今日到期/逾期与学习中）
    ReviewFuture,
    All,
}

pub fn collection_path() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("ANKIHUB_COLLECTION_PATH") {
        let p = p.trim();
        if !p.is_empty() && std::path::Path::new(p).exists() {
            return Ok(PathBuf::from(p));
        }
    }
    let home = dirs::home_dir().ok_or_else(|| "无法定位用户目录".to_string())?;
    let candidates = [
        home.join("Library").join("Application Support").join("Anki2"),
        home.join(".local").join("share").join("Anki2"),
        home.join("AppData").join("Roaming").join("Anki2"),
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
    let mut last_err = String::new();
    // 优先走 SQLite 在线 Backup API：由 SQLite 自己处理 WAL 与并发写锁，得到的是一致性快照；
    // Backup API 失败（例如主库正处于 checkpoint 截断窗口）时退回到「复制主库 + -wal」方案。
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(120 * attempt));
        }
        match try_backup_snapshot(&src) {
            Ok(snap) => return Ok(snap),
            Err(e) => {
                last_err = format!("Backup API：{e}");
                match try_snapshot(&src) {
                    Ok(snap) => return Ok(snap),
                    Err(e2) => last_err = format!("{last_err}；复制回退：{e2}"),
                }
            }
        }
    }
    Err(format!("生成集合快照失败（已重试 6 次）：{last_err}"))
}

/// 用 SQLite Online Backup API 生成只读快照（源库只读打开，绝不写源库 WAL）。
fn try_backup_snapshot(src: &std::path::Path) -> Result<Snapshot, String> {
    use rusqlite::backup::Backup;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let tmp = std::env::temp_dir().join(format!("anki-snap-{}-{}", std::process::id(), stamp));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let fail = |tmp: &std::path::Path, msg: String| {
        let _ = fs::remove_dir_all(tmp);
        msg
    };
    let to = tmp.join("collection.anki2");
    let src_conn = match Connection::open_with_flags(
        src,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(c) => c,
        Err(e) => return Err(fail(&tmp, format!("只读打开源库失败：{e}"))),
    };
    let _ = src_conn.busy_timeout(std::time::Duration::from_millis(300));
    let mut dst = match Connection::open(&to) {
        Ok(c) => c,
        Err(e) => return Err(fail(&tmp, format!("创建快照文件失败：{e}"))),
    };
    {
        use rusqlite::backup::StepResult;
        let backup = match Backup::new(&src_conn, &mut dst) {
            Ok(b) => b,
            Err(e) => return Err(fail(&tmp, format!("初始化备份失败：{e}"))),
        };
        // 源库被 Anki 独占加锁时 sqlite3_backup_step 会一直返回 BUSY/LOCKED；
        // 原 run_to_completion 会无限重试把整个快照卡死，这里限时等待，超时交给「复制主库 + WAL」回退路径。
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        loop {
            match backup.step(256) {
                Ok(StepResult::Done) => break,
                Ok(StepResult::More) => {}
                Ok(StepResult::Busy) | Ok(StepResult::Locked) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(fail(&tmp, "源库被占用（等待数据库锁超时）".into()));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
                Ok(_) => {}
                Err(e) => return Err(fail(&tmp, format!("备份中断：{e}"))),
            }
        }
    }
    drop(src_conn);
    // 快照必须是完整的：quick_check 不是 ok 就重试，避免把半截库当成快照。
    let qc: String = match dst.query_row("PRAGMA quick_check", [], |r| r.get(0)) {
        Ok(s) => s,
        Err(e) => return Err(fail(&tmp, format!("quick_check 失败：{e}"))),
    };
    if qc.to_lowercase() != "ok" {
        return Err(fail(&tmp, format!("quick_check 未通过：{qc}")));
    }
    let tables: i64 = dst
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('col','decks','cards')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| fail(&tmp, format!("副本不可读：{e}")))?;
    if tables < 3 {
        return Err(fail(&tmp, "副本缺少核心表（读到的是空库）".into()));
    }
    Ok(Snapshot { tmp, conn: dst })
}

fn try_snapshot(src: &std::path::Path) -> Result<Snapshot, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let tmp = std::env::temp_dir().join(format!("anki-snap-{}", stamp));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let fail = |tmp: &std::path::Path, msg: String| {
        let _ = fs::remove_dir_all(tmp);
        msg
    };

    let main_from = src.to_path_buf();
    let main_to = tmp.join("collection.anki2");
    let before = fs::metadata(&main_from).map(|m| m.len()).unwrap_or(0);
    // 0 字节主库是 checkpoint 截断窗口的特征，SQLite 会把它当成合法空库，必须重试而不是读它。
    if before < 512 {
        return Err(fail(&tmp, "主库正在被重写（0 字节）".into()));
    }
    fs::copy(&main_from, &main_to).map_err(|e| fail(&tmp, format!("复制主库失败：{e}")))?;
    // 复制期间主库仍在变长说明拷到的不是同一时刻的快照，这张副本不可用。
    let after = fs::metadata(&main_from).map(|m| m.len()).unwrap_or(before);
    if after != before {
        return Err(fail(&tmp, "复制期间主库被改写".into()));
    }

    // 只复制 -wal，不复制 -shm：-shm 是 WAL 的内存索引，和 -wal 不是同一时刻会互相矛盾
    // （表现为读不到最新数据或直接报错）。副本目录可写，让 SQLite 自己按 -wal 重建索引。
    let wal_from = std::path::PathBuf::from(format!("{}-wal", src.display()));
    if wal_from.exists() {
        if let Err(e) = fs::copy(&wal_from, tmp.join("collection.anki2-wal")) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(fail(&tmp, format!("复制 WAL 失败：{e}")));
            }
        }
    }

    // 副本是临时的，用读写方式打开：SQLite 才能在临时目录里重建 -shm 并把 WAL 落到副本上。
    // 只读打开会因缺 -shm 而失败或退化成只读主库（旧数据）。
    let conn = match Connection::open_with_flags(&main_to, OpenFlags::SQLITE_OPEN_READ_WRITE) {
        Ok(c) => c,
        Err(e) => return Err(fail(&tmp, format!("打开集合副本失败：{e}"))),
    };
    // 结构校验：副本缺核心表（读到实际是空库）就当这次复制无效。
    let tables: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('col','decks','cards')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| fail(&tmp, format!("副本不可读：{e}")))?;
    if tables < 3 {
        return Err(fail(&tmp, "副本缺少核心表（读到的是空库）".into()));
    }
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

/// Anki 默认「新一天从凌晨 4 点开始」（col.conf 的 rollover，统计口径默认值）。
pub const DEFAULT_ROLLOVER_HOUR: i64 = 4;

/// 与 Anki 的 scheduler 对齐的「今天」编号：以 crt 当天的本地日期为第 0 天，
/// 把 now 往前拨 rollover 小时，再取本地日历日差。
///
/// 旧实现是 `(now - crt) / 86400`，只有当 crt 恰好落在本地 rollover 整点时才等价；
/// 一旦集合建库时间不在 4:00、改过「新一天开始时间」、跨时区或夏令时，
/// 就会与 Anki 差一天，导致「今日到期」多算或漏算。
fn today_number(snap: &Snapshot) -> Result<i64, String> {
    let crt: i64 = snap
        .conn
        .query_row("SELECT crt FROM col", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    let now = chrono::Local::now().timestamp();
    Ok(today_number_at(crt, now, DEFAULT_ROLLOVER_HOUR))
}

/// 纯函数版本，便于单测覆盖 rollover 边界。
fn today_number_at(crt: i64, now: i64, rollover_hours: i64) -> i64 {
    use chrono::TimeZone;
    let tz = chrono::Local;
    let crt_day = tz.timestamp_opt(crt, 0).single().map(|d| d.date_naive());
    let now_day = tz
        .timestamp_opt(now - rollover_hours * 3600, 0)
        .single()
        .map(|d| d.date_naive());
    match (crt_day, now_day) {
        (Some(a), Some(b)) => (b - a).num_days(),
        // 极端时间戳（超出本地时区可表示范围）时退回旧的估算方式。
        _ => (now - crt) / 86400,
    }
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

    // 集合里可能只有叶子行，缺中间的祖先牌组：例如外部导入器直接写入
    // 「码农翻身␟第2辑 Java 语言与 JVM␟篇002 我是一个Java class」，
    // 却没有「码农翻身」「码农翻身␟第2辑…」这两行。Anki 桌面端遇到这种数据会
    // 为缺失的祖先合成牌组，这里必须同样补全，否则叶子会被当成根牌组，
    // 界面上就会出现「篇002 我是一个Java class」这种顶层牌组，与 Anki 不一致。
    let real: HashMap<String, i64> = map.iter().map(|(id, n)| (n.clone(), *id)).collect();
    let mut paths: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for name in real.keys() {
        let segs: Vec<&str> = name.split('\u{1f}').collect();
        if segs.iter().any(|s| s.is_empty()) {
            // 名称本身不规范（空层级），不做拆分，按原样作为单个节点。
            if seen.insert(name.clone()) {
                paths.push(name.clone());
            }
            continue;
        }
        let mut acc = String::new();
        for seg in segs {
            if !acc.is_empty() {
                acc.push('\u{1f}');
            }
            acc.push_str(seg);
            if seen.insert(acc.clone()) {
                paths.push(acc.clone());
            }
        }
    }

    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    let mut roots: Vec<String> = Vec::new();
    for path in paths.iter() {
        match path.rfind('\u{1f}') {
            Some(pos) => children
                .entry(path[..pos].to_string())
                .or_default()
                .push(path.clone()),
            None => roots.push(path.clone()),
        }
    }

    fn subtree_counts(
        path: &str,
        real: &HashMap<String, i64>,
        per: &HashMap<i64, (u32, u32, u32, u32, u32, u32)>,
        children: &HashMap<String, Vec<String>>,
    ) -> (u32, u32, u32, u32, u32, u32) {
        let mut acc = real
            .get(path)
            .and_then(|id| per.get(id))
            .copied()
            .unwrap_or((0, 0, 0, 0, 0, 0));
        if let Some(kids) = children.get(path) {
            for k in kids {
                let c = subtree_counts(k, real, per, children);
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
        path: &str,
        real: &HashMap<String, i64>,
        per: &HashMap<i64, (u32, u32, u32, u32, u32, u32)>,
        children: &HashMap<String, Vec<String>>,
    ) -> DeckNode {
        let name = path.rsplit('\u{1f}').next().unwrap_or(path).to_string();
        let c = subtree_counts(path, real, per, children);
        let mut kids: Vec<DeckNode> = children
            .get(path)
            .map(|v| {
                v.iter()
                    .map(|k| node(k, real, per, children))
                    .collect()
            })
            .unwrap_or_default();
        // 与 Anki 桌面端牌组树保持一致：同级按牌组名做字节序（Unicode 码位）排序，
        // 而不是按卡片数量排序；中文按码位、英文数字按 ASCII 顺序，与 Anki 完全一致。
        kids.sort_by(|a, b| a.name.cmp(&b.name));
        // 虚拟父分组在集合里没有 deck id，用路径生成稳定 id，避免与真实牌组撞号。
        let id = match real.get(path) {
            Some(did) => format!("d{did}"),
            None => format!("v:{}", path.replace('\u{1f}', "::")),
        };
        DeckNode {
            id,
            name,
            full: path.replace('\u{1f}', "::"),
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
        .map(|r| node(r, &real, &per, &children))
        .filter(|n| !(n.name == "系统默认" && n.total == 0 && n.children.is_empty()))
        .collect();
    // 根牌组同样按完整名称排序，保证顺序稳定且与 Anki 牌组列表一致。
    out.sort_by(|a, b| a.full.cmp(&b.full));
    Ok(out)
}

/// 把界面的牌组路径解析成集合里真实存在的「最顶层」牌组名（界面格式，`::` 分隔）。
/// 虚拟父分组在集合里没有对应行，直接传给 AnkiConnect 会报 `deck was not found`；
/// 这里展开成其下的真实牌组，父牌组存在时只返回父牌组，靠 Anki 的级联删除覆盖子树。
pub fn real_top_decks(snap: &Snapshot, ui_full: &str) -> Result<Vec<String>, String> {
    let ui = ui_full.trim().trim_end_matches("::");
    if ui.is_empty() {
        return Ok(Vec::new());
    }
    let map = deck_map(snap)?;
    let root = db_deck_name(ui);
    let prefix = format!("{root}\u{1f}");
    let mut names: Vec<String> = map
        .values()
        .filter(|n| *n == &root || n.starts_with(&prefix))
        .cloned()
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let all: HashSet<String> = names.iter().cloned().collect();
    names.retain(|n| match n.rfind('\u{1f}') {
        Some(pos) => !all.contains(&n[..pos]),
        None => true,
    });
    names.sort();
    Ok(names.into_iter().map(|n| n.replace('\u{1f}', "::")).collect())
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
            Filter::NewAndDueToday => q == 0 || (q == 2 && due <= today),
            Filter::ReviewAll => q == 2,
            Filter::ReviewFuture => q == 2 && due > today,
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
    fn review_all_only_returns_review_queue_cards() {
        let snap = temp_snapshot();
        // 1 新卡；2/3 复习卡；4 学习中；5 重学中
        snap.conn
            .execute("UPDATE cards SET queue = 2, due = 5 WHERE id IN (2, 3)", [])
            .unwrap();
        snap.conn.execute("UPDATE cards SET queue = 1 WHERE id = 4", []).unwrap();
        snap.conn.execute("UPDATE cards SET queue = 3 WHERE id = 5", []).unwrap();
        let ids = card_ids_in(&snap, &["A".to_string()], Filter::ReviewAll, None).unwrap();
        assert_eq!(sorted(ids), vec![2, 3]);
    }

    #[test]
    fn review_future_only_returns_future_review_cards() {
        let snap = temp_snapshot();
        let today = today_number(&snap).unwrap();
        let rows = [
            (101i64, 1i64, 2i64, today - 1), // 逾期 → 不选
            (102, 1, 2, today),              // 今日到期 → 不选
            (103, 1, 2, today + 1),          // 未来到期 → 选中
            (104, 1, 2, today + 30),         // 未来到期 → 选中
            (105, 1, 0, today + 5),          // 新卡 → 不选
            (106, 1, 1, today + 5),          // 学习中 → 不选
            (107, 1, 3, today + 5),          // 重学中 → 不选
            (108, 1, -1, today + 5),         // 暂停 → 不选
        ];
        for (id, did, queue, due) in rows {
            snap.conn
                .execute(
                    "INSERT INTO cards (id, did, queue, due) VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![id, did, queue, due],
                )
                .unwrap();
        }
        let ids = card_ids_in(&snap, &["A".to_string()], Filter::ReviewFuture, None).unwrap();
        assert_eq!(sorted(ids), vec![103, 104]);
    }

    #[test]
    fn exact_card_ids_accepts_ui_and_internal_names() {
        let snap = temp_snapshot();
        assert_eq!(exact_card_ids(&snap, "A::B").unwrap().1, vec![2]);
        assert_eq!(exact_card_ids(&snap, "A\u{1f}B").unwrap().1, vec![2]);
    }

    /// 构造只有叶子行、缺祖先牌组的集合，模拟外部导入器写入的数据。
    fn temp_snapshot_leaf_only() -> Snapshot {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "anki-leaf-test-{}-{stamp}-{seq}",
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

        // 没有「树甲」「树甲␟第1辑」这两行，只有最深层的叶子。
        let decks = [
            (1i64, "系统默认"),
            (10, "树甲\u{1f}第1辑\u{1f}篇001"),
            (11, "树甲\u{1f}第1辑\u{1f}篇002"),
            (12, "树甲\u{1f}第2辑\u{1f}篇003"),
            (13, "根乙"),
        ];
        for (id, name) in decks {
            conn.execute(
                "INSERT INTO decks (id, name) VALUES (?1, ?2)",
                rusqlite::params![id, name],
            )
            .unwrap();
        }
        for (id, did) in [(100i64, 10i64), (101, 11), (102, 11), (103, 12), (104, 13)] {
            conn.execute(
                "INSERT INTO cards (id, did, queue, due) VALUES (?1, ?2, 0, 0)",
                rusqlite::params![id, did],
            )
            .unwrap();
        }
        Snapshot { tmp, conn }
    }

    fn find<'a>(nodes: &'a [DeckNode], full: &str) -> Option<&'a DeckNode> {
        for n in nodes {
            if n.full == full {
                return Some(n);
            }
            if let Some(c) = find(&n.children, full) {
                return Some(c);
            }
        }
        None
    }

    #[test]
    fn build_tree_fills_missing_parent_decks() {
        let snap = temp_snapshot_leaf_only();
        let tree = build_tree(&snap).unwrap();
        // 缺父行的叶子不再冒充根牌组，系统默认空壳被过滤。
        let roots: Vec<&str> = tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(roots, vec!["树甲", "根乙"]);

        let top = find(&tree, "树甲").unwrap();
        assert!(top.id.starts_with("v:"), "虚拟父分组应有独立 id：{}", top.id);
        assert_eq!(top.total, 4);
        let kids: Vec<(&str, u32)> = top
            .children
            .iter()
            .map(|n| (n.name.as_str(), n.total))
            .collect();
        assert_eq!(kids, vec![("第1辑", 3), ("第2辑", 1)]);

        let ep1 = find(&tree, "树甲::第1辑").unwrap();
        assert!(ep1.id.starts_with("v:"));
        assert_eq!(ep1.total, 3);
        let leaves: Vec<(&str, u32, String)> = ep1
            .children
            .iter()
            .map(|n| (n.name.as_str(), n.total, n.id.clone()))
            .collect();
        assert_eq!(leaves.len(), 2);
        assert_eq!(leaves[0].0, "篇001");
        assert_eq!(leaves[0].1, 1);
        // 真实叶子仍保留 deck id，便于删除/改名等写操作定位。
        assert_eq!(leaves[0].2, "d10");
        assert_eq!(leaves[1].2, "d11");
    }

    /// 今日到期 = 复习队列（queue=2）且到期日不晚于「今天」。
    /// 新卡、学习中、重学中、暂停卡都必须排除，未来到期的复习卡也不能被选中。
    #[test]
    fn due_today_filter_matches_anki_semantics() {
        let snap = temp_snapshot();
        let today = today_number(&snap).unwrap();
        let rows = [
            (101i64, 1i64, 2i64, today - 3), // 逾期复习卡 → 应选中
            (102, 1, 2, today),              // 今天到期 → 应选中
            (103, 1, 2, today + 1),          // 未来到期 → 不选
            (104, 1, 0, today),              // 新卡 → 不选
            (105, 1, 1, today),              // 学习中 → 不选
            (106, 1, 3, today),              // 重学中 → 不选
            (107, 1, -1, today),             // 暂停 → 不选
        ];
        for (id, did, queue, due) in rows {
            snap.conn
                .execute(
                    "INSERT INTO cards (id, did, queue, due) VALUES (?1, ?2, ?3, ?4)",
                    rusqlite::params![id, did, queue, due],
                )
                .unwrap();
        }
        let ids = card_ids_in(&snap, &["A".to_string()], Filter::DueToday, None).unwrap();
        assert_eq!(sorted(ids), vec![101, 102]);
    }

    /// 今日编号必须按 rollover 小时切日，而不是按 (now - crt) / 86400。
    #[test]
    fn today_number_respects_rollover_hour() {
        use chrono::TimeZone;
        let tz = chrono::Local;
        let at = |d, h| tz.with_ymd_and_hms(2026, 1, d, h, 0, 0).unwrap().timestamp();
        let crt = at(1, 4);
        assert_eq!(today_number_at(crt, at(1, 9), 4), 0);
        // 次日凌晨 3 点仍属于前一天
        assert_eq!(today_number_at(crt, at(2, 3), 4), 0);
        // 过了 4 点才算新的一天
        assert_eq!(today_number_at(crt, at(2, 5), 4), 1);
        // crt 不在 4:00 时旧算法会差一天，新算法不受影响
        let crt_evening = at(1, 20);
        assert_eq!(today_number_at(crt_evening, at(2, 9), 4), 1);
        // 改 rollover 到 0 点后，凌晨 3 点应算新的一天
        assert_eq!(today_number_at(crt, at(2, 3), 0), 1);
    }

    #[test]
    fn real_top_decks_expands_virtual_parents() {
        let snap = temp_snapshot_leaf_only();
        // 虚拟根 → 其下全部真实牌组
        assert_eq!(
            real_top_decks(&snap, "树甲").unwrap(),
            vec![
                "树甲::第1辑::篇001",
                "树甲::第1辑::篇002",
                "树甲::第2辑::篇003"
            ]
        );
        assert_eq!(
            real_top_decks(&snap, "树甲::第1辑").unwrap(),
            vec!["树甲::第1辑::篇001", "树甲::第1辑::篇002"]
        );
        // 真实根牌组只返回自己，交给 Anki 级联删除子树。
        assert_eq!(real_top_decks(&snap, "根乙").unwrap(), vec!["根乙"]);
        assert!(real_top_decks(&snap, "不存在的组").unwrap().is_empty());
    }

    #[test]
    fn backup_api_snapshot_is_consistent_and_rejects_broken_source() {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "anki-backup-api-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&base).unwrap();
        let good = base.join("good.anki2");
        {
            let c = Connection::open(&good).unwrap();
            c.execute_batch(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER NOT NULL);
                 CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                 CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER NOT NULL, did INTEGER NOT NULL);
                 CREATE TABLE notes (id INTEGER PRIMARY KEY, flds TEXT NOT NULL);
                 INSERT INTO col VALUES (1, 1700000000);
                 INSERT INTO decks VALUES (1, '未分类'), (2, '目标');
                 INSERT INTO notes VALUES (10, 'q'), (11, 'q2');
                 INSERT INTO cards VALUES (100, 10, 1), (101, 11, 1), (102, 11, 2);",
            )
            .unwrap();
        }
        // 源库处于 WAL 有未 checkpoint 内容时，Backup API 也应拿到完整一致快照
        {
            let c = Connection::open(&good).unwrap();
            c.execute("INSERT INTO notes VALUES (12, 'wal-only')", []).unwrap();
        }
        let snap = try_backup_snapshot(&good).expect("完整源库应备份成功");
        let notes: i64 = snap.conn.query_row("SELECT count(*) FROM notes", [], |r| r.get(0)).unwrap();
        let cards: i64 = snap.conn.query_row("SELECT count(*) FROM cards", [], |r| r.get(0)).unwrap();
        assert_eq!((notes, cards), (3, 3), "WAL 中刚写入的笔记也必须出现在快照中");
        let qc: String = snap.conn.query_row("PRAGMA quick_check", [], |r| r.get(0)).unwrap();
        assert_eq!(qc.to_lowercase(), "ok");
        drop(snap);

        // 缺核心表（只有 col）的库必须被拒绝，不能把半截库当快照
        let bad = base.join("bad.anki2");
        {
            let c = Connection::open(&bad).unwrap();
            c.execute_batch("CREATE TABLE col (id INTEGER PRIMARY KEY); INSERT INTO col VALUES (1);").unwrap();
        }
        let err = match try_backup_snapshot(&bad) {
            Ok(_) => panic!("缺核心表不应通过校验"),
            Err(e) => e,
        };
        assert!(err.contains("缺少核心表"), "错误应指出缺核心表: {err}");
        // 根本不是 SQLite 文件时必须报错而不是产出空快照
        let garbage = base.join("garbage.anki2");
        fs::write(&garbage, b"this is not a sqlite database").unwrap();
        assert!(try_backup_snapshot(&garbage).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
