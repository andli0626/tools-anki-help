use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    /// 今日新增（`added:1` 同口径：当日调度日内创建的笔记所对应、且未暂停/未埋藏的卡片数，含子树）。
    pub today_added: u32,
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
    /// 今日新增的卡片（按创建时间 `added:1`，不限 `is:new`；排除暂停/埋藏）
    TodayAdded,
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

/// Anki schema 的索引依赖 `unicase` 排序规则；快照库上执行 GROUP BY / 索引查询前必须注册。
pub(crate) fn register_collations(conn: &Connection) -> Result<(), String> {
    conn.create_collation("unicase", |a: &str, b: &str| {
        a.to_lowercase().cmp(&b.to_lowercase())
    })
    .map_err(|e| format!("注册排序规则失败：{e}"))
}

struct CachedSnapshotDir {
    dir: PathBuf,
}

impl Drop for CachedSnapshotDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

pub struct Snapshot {
    pub tmp: PathBuf,
    pub conn: Connection,
    /// 缓存快照目录的引用计数持有者：放在 conn 之后声明，确保先关连接再删目录。
    owner: Option<Arc<CachedSnapshotDir>>,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        // 缓存/独占快照目录由 owner 在 conn 关闭后统一清理；这里只处理测试自建的临时目录。
        if self.owner.is_none() && !self.tmp.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.tmp);
        }
    }
}

/// 源库 + WAL 的大小与修改时间指纹：Anki 写入后 WAL 大小或 mtime 变化，缓存自动失效。
#[derive(Clone, PartialEq, Eq, Debug)]
struct SourceSig {
    main_len: u64,
    main_mtime_ns: u128,
    wal_len: u64,
    wal_mtime_ns: u128,
}

fn file_sig(p: &Path) -> (u64, u128) {
    let Ok(m) = fs::metadata(p) else { return (0, 0) };
    let ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (m.len(), ns)
}

fn source_sig(src: &Path) -> SourceSig {
    let (main_len, main_mtime_ns) = file_sig(src);
    let wal = PathBuf::from(format!("{}-wal", src.display()));
    let (wal_len, wal_mtime_ns) = file_sig(&wal);
    SourceSig { main_len, main_mtime_ns, wal_len, wal_mtime_ns }
}

struct SnapshotCacheState {
    entry: Option<(Arc<CachedSnapshotDir>, SourceSig, Instant)>,
    building: bool,
}

fn snapshot_cache() -> &'static (Mutex<SnapshotCacheState>, Condvar) {
    static CACHE: OnceLock<(Mutex<SnapshotCacheState>, Condvar)> = OnceLock::new();
    CACHE.get_or_init(|| {
        (
            Mutex::new(SnapshotCacheState { entry: None, building: false }),
            Condvar::new(),
        )
    })
}

/// 主动失效快照缓存：任何写操作完成后或回读校验前调用，避免读到写前快照。
pub fn invalidate_snapshot_cache() {
    let (lock, cvar) = snapshot_cache();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    st.entry = None;
    cvar.notify_all();
}

fn open_cached_conn(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("打开缓存快照失败：{e}"))?;
    register_collations(&conn)?;
    let _ = conn.busy_timeout(Duration::from_millis(1500));
    let _ = conn.execute_batch(
        "PRAGMA query_only = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16384;
         PRAGMA mmap_size = 268435456;",
    );
    Ok(conn)
}

fn cached_snapshot_from(dir: Arc<CachedSnapshotDir>) -> Result<Snapshot, String> {
    let db = dir.dir.join("collection.anki2");
    let conn = open_cached_conn(&db)?;
    Ok(Snapshot {
        tmp: PathBuf::new(),
        conn,
        owner: Some(dir),
    })
}

fn new_tmp_dir(prefix: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("{prefix}-{}-{stamp}-{seq}", std::process::id()))
}

/// 生成一份独立的临时快照库（已把 WAL checkpoint 进主库文件并切回 DELETE 模式），返回其目录。
/// 缓存只持有这份已落盘的独立文件，后续所有并发读取各自开只读连接，不再整库复制或抢写锁。
fn build_standalone_snapshot_dir(src: &Path) -> Result<PathBuf, String> {
    // 1) Online Backup API：Anki 未独占锁库时最快且一致性最好。
    //    Anki 运行时持有 EXCLUSIVE 锁，给 250ms 快速失败预算即可转文件复制回退，不再每次白等 1.5s。
    if let Ok((dir, conn)) = build_backup_db(src) {
        drop(conn);
        return Ok(dir);
    }
    // 2) 文件复制回退（Anki 运行且 EXCLUSIVE 锁时唯一可行路径）：只做一次，不再外层重试 6 次。
    let (dir, conn) = build_copy_db(src)?;
    drop(conn);
    Ok(dir)
}

/// 把当前集合的一致性副本写入指定备份目录（单文件、已合并 WAL、DELETE 日志模式，无半帧 WAL 风险）。
/// 目录所有权由局部 guard 管理，拷贝完成或出错都会自动清理临时目录。
pub fn write_consistent_backup_db(dst_dir: &Path) -> Result<(), String> {
    let src = collection_path()?;
    let tmp_dir = build_standalone_snapshot_dir(&src)?;
    let guard = CachedSnapshotDir { dir: tmp_dir };
    fs::create_dir_all(dst_dir).map_err(|e| format!("创建备份目录失败：{e}"))?;
    for suffix in ["-wal", "-shm"] {
        let _ = fs::remove_file(dst_dir.join(format!("collection.anki2{suffix}")));
    }
    fs::copy(guard.dir.join("collection.anki2"), dst_dir.join("collection.anki2"))
        .map_err(|e| format!("复制一致性备份库失败：{e}"))?;
    Ok(())
}

/// 强制生成全新快照（跳过缓存）：用于写后回读校验等必须立即看到最新数据的场景。
/// 返回的 Snapshot 独占自己的临时目录，关闭连接后由 owner 自动清理目录。
pub fn snapshot_fresh() -> Result<Snapshot, String> {
    invalidate_snapshot_cache();
    let src = collection_path()?;
    // 独立生成，不写全局缓存槽，避免多个并发回读互相覆盖缓存或延长写前缓存寿命。
    let dir = build_standalone_snapshot_dir(&src)?;
    cached_snapshot_from(Arc::new(CachedSnapshotDir { dir }))
}

/// 获取集合快照（带单飞与指纹缓存）。
/// 同一集合文件（含 -wal）未变化时直接复用已落盘的快照副本；并发首次请求只复制一次 362MB 库，
/// 其余请求等待同一构建结果或直接复用，避免进入「笔记样式」页瞬间触发 6–8 次整库复制。
pub fn snapshot() -> Result<Snapshot, String> {
    let src = collection_path()?;
    let sig = source_sig(&src);
    let (lock, cvar) = snapshot_cache();
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some((dir, cached_sig, born)) = &st.entry {
            if cached_sig == &sig && born.elapsed() < Duration::from_secs(15) {
                let dir = Arc::clone(dir);
                drop(st);
                return cached_snapshot_from(dir);
            }
            // 另一个线程正在刷新快照，且手头快照刚生成不久（页面并发加载场景）→ 立即复用，不排长队。
            if st.building && born.elapsed() < Duration::from_secs(3) {
                let dir = Arc::clone(dir);
                drop(st);
                return cached_snapshot_from(dir);
            }
        }
        if !st.building {
            st.building = true;
            break;
        }
        let (guard, _) = cvar
            .wait_timeout(st, Duration::from_secs(30))
            .map_err(|e| e.to_string())?;
        st = guard;
        // 若等待后仍卡在 building（异常死锁保护），允许自己尝试构建
        if st.building {
            continue;
        }
    }
    drop(st);

    let built = build_standalone_snapshot_dir(&src);
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    match built {
        Ok(dir) => {
            let dir_arc = Arc::new(CachedSnapshotDir { dir });
            // 存构建前的源指纹（sig）：构建期间若源库又被写入，下次 source_sig 不匹配会立即重建。
            st.entry = Some((Arc::clone(&dir_arc), sig, Instant::now()));
            st.building = false;
            cvar.notify_all();
            drop(st);
            cached_snapshot_from(dir_arc)
        }
        Err(e) => {
            st.building = false;
            cvar.notify_all();
            Err(e)
        }
    }
}

fn try_backup_snapshot(src: &std::path::Path) -> Result<Snapshot, String> {
    let (tmp, conn) = build_backup_db(src)?;
    Ok(Snapshot { tmp, conn, owner: None })
}

/// 用 SQLite Online Backup API 生成独立快照库（源库只读打开，绝不写源库 WAL）。
fn build_backup_db(src: &std::path::Path) -> Result<(PathBuf, Connection), String> {
    use rusqlite::backup::Backup;
    let tmp = new_tmp_dir("anki-snap");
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
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            match backup.step(512) {
                Ok(StepResult::Done) => break,
                Ok(StepResult::More) => {}
                Ok(StepResult::Busy) | Ok(StepResult::Locked) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(fail(&tmp, "源库被占用（等待数据库锁超时）".into()));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                Ok(_) => {}
                Err(e) => return Err(fail(&tmp, format!("备份中断：{e}"))),
            }
        }
    }
    drop(src_conn);
    // Online Backup API 本身按页生成一致性快照；不再每次全库 quick_check（26 万卡库上耗时数秒）。
    // 改为轻量结构校验 + 触发一次核心表读取，确保副本可用。
    register_collations(&dst).map_err(|e| fail(&tmp, e))?;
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
    let _card_probe: i64 = dst
        .query_row("SELECT count(*) FROM cards LIMIT 1", [], |r| r.get(0))
        .map_err(|e| fail(&tmp, format!("副本卡片表不可读：{e}")))?;
    dst.execute_batch("PRAGMA journal_mode=DELETE;")
        .map_err(|e| fail(&tmp, format!("切换副本日志模式失败：{e}")))?;
    Ok((tmp, dst))
}

fn build_copy_db(src: &std::path::Path) -> Result<(PathBuf, Connection), String> {
    let tmp = new_tmp_dir("anki-snap-copy");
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
    register_collations(&conn).map_err(|e| fail(&tmp, e))?;
    let _ = conn.busy_timeout(Duration::from_secs(3));
    let _ = conn.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA synchronous=OFF;");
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
    // 强制触发 WAL 重放并把数据合并进副本主文件，然后切回 DELETE 日志模式：
    // 之后缓存的多个只读连接无需 WAL/-shm 即可直接并发读取同一个副本文件。
    let _ = conn.query_row("SELECT count(*) FROM cards", [], |r| r.get::<_, i64>(0));
    conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
        .map_err(|e| fail(&tmp, format!("合并副本 WAL 失败：{e}")))?;
    Ok((tmp, conn))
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

/// 读取「新一天开始时间」（小时）：优先取 Anki 23.10+ `preferences` 表的 config JSON，
/// 回退旧版 `col.conf` JSON 的 `rollover`，缺列/解析失败均回退默认 4 点。
pub fn rollover_hour(conn: &Connection) -> i64 {
    let from_json = |s: &str| -> Option<i64> {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        v.get("rollover")
            .and_then(|x| x.as_i64().or_else(|| x.as_str()?.parse().ok()))
    };
    if let Ok(conf_json) = conn.query_row(
        "SELECT CAST(value AS TEXT) FROM preferences WHERE key = 'config'",
        [],
        |r| r.get::<_, String>(0),
    ) {
        if let Some(h) = from_json(&conf_json) {
            return h.clamp(0, 23);
        }
    }
    if let Ok(conf_json) = conn.query_row("SELECT conf FROM col LIMIT 1", [], |r| r.get::<_, String>(0)) {
        if let Some(h) = from_json(&conf_json) {
            return h.clamp(0, 23);
        }
    }
    DEFAULT_ROLLOVER_HOUR
}

/// 当前调度日的切日时刻（本地时间 rollover:00:00）对应的 Unix 毫秒，用于对齐 Anki `added:1` 的本地计数。
pub fn day_start_ms(conn: &Connection) -> i64 {
    use chrono::{Local, TimeZone};
    let rollover = rollover_hour(conn);
    let now = Local::now();
    let shifted_sec = now.timestamp() - rollover * 3600;
    let date = Local
        .timestamp_opt(shifted_sec, 0)
        .single()
        .map(|d| d.date_naive())
        .unwrap_or_else(|| now.date_naive());
    let naive = date.and_hms_opt(rollover as u32, 0, 0);
    naive
        .and_then(|ndt| {
            Local
                .from_local_datetime(&ndt)
                .single()
                .or_else(|| Local.from_local_datetime(&ndt).earliest())
        })
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| now.timestamp_millis() - (now.timestamp() - shifted_sec) * 1000)
}

/// 按牌组统计今日新增卡数（含 `queue >= 0` 排除暂停/埋藏）。
/// 通过 `notes.id`（笔记创建时间毫秒）主键范围扫描今日笔记，只回查这几千条笔记的卡，不扫全表 26.8 万张卡。
/// 测试用简易快照若缺 `notes` 表 / `nid` 列则返回空 Map，不影响原有牌组树功能。
fn today_added_by_deck(snap: &Snapshot) -> HashMap<i64, u32> {
    let cutoff = day_start_ms(&snap.conn);
    let mut out = HashMap::new();
    let mut stmt = match snap.conn.prepare(
        "SELECT c.did, count(*) FROM cards c JOIN notes n ON n.id = c.nid WHERE n.id >= ?1 AND c.queue >= 0 GROUP BY c.did",
    ) {
        Ok(s) => s,
        Err(_) => return out,
    };
    let rows = match stmt.query_map([cutoff], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?))) {
        Ok(r) => r,
        Err(_) => return out,
    };
    for row in rows.flatten() {
        out.insert(row.0, row.1);
    }
    out
}

/// 从给定卡片 ID 中筛出未暂停、未埋藏（`queue >= 0`）的卡片，保持输入顺序。
/// 按主键 `id` 分批 `IN` 查询，不加载无关卡片。
#[cfg(test)]
pub fn filter_active_card_ids(conn: &Connection, ids: &[i64]) -> Result<Vec<i64>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut queues: HashMap<i64, i64> = HashMap::with_capacity(ids.len().min(4096));
    for chunk in ids.chunks(800) {
        let ph = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let sql = format!("SELECT id, queue FROM cards WHERE id IN ({ph})");
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let params: Vec<&dyn rusqlite::types::ToSql> = chunk
            .iter()
            .map(|c| c as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(params.as_slice(), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, q) = row.map_err(|e| e.to_string())?;
            queues.insert(id, q);
        }
    }
    Ok(ids
        .iter()
        .copied()
        .filter(|id| queues.get(id).map(|q| *q >= 0).unwrap_or(false))
        .collect())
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
    let ta_per = today_added_by_deck(snap);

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

    fn node(
        path: &str,
        real: &HashMap<String, i64>,
        per: &HashMap<i64, (u32, u32, u32, u32, u32, u32)>,
        ta_per: &HashMap<i64, u32>,
        children: &HashMap<String, Vec<String>>,
    ) -> DeckNode {
        let name = path.rsplit('\u{1f}').next().unwrap_or(path).to_string();
        let direct = real
            .get(path)
            .and_then(|id| per.get(id))
            .copied()
            .unwrap_or((0, 0, 0, 0, 0, 0));
        let mut ta_c: u32 = real.get(path).and_then(|id| ta_per.get(id)).copied().unwrap_or(0);
        // 一次后序遍历同时算出子树合计（旧实现每个节点都重算一遍子树，牌组多时是 O(N*H)）。
        let mut kids: Vec<DeckNode> = children
            .get(path)
            .map(|v| {
                v.iter()
                    .map(|k| node(k, real, per, ta_per, children))
                    .collect()
            })
            .unwrap_or_default();
        let (mut new_c, mut learn_c, mut due_c, mut due_today_c, mut susp_c, mut total_c) =
            (direct.0, direct.1, direct.2, direct.5, direct.3, direct.4);
        for k in &kids {
            new_c += k.new;
            learn_c += k.learn;
            due_c += k.due;
            due_today_c += k.due_today;
            susp_c += k.susp;
            total_c += k.total;
            ta_c += k.today_added;
        }
        // 与 Anki 桌面端牌组树保持一致：同级按牌组名做字节序（Unicode 码位）排序，
        // 而不是按卡片数量排序；中文按码位、英文数字按 ASCII 顺序，与 Anki 完全一致。
        kids.sort_by(|a, b| a.name.cmp(&b.name));
        let c = (new_c, learn_c, due_c, due_today_c, susp_c, total_c);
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
            due_today: c.3,
            susp: c.4,
            total: c.5,
            today_added: ta_c,
            children: kids,
        }
    }

    let mut out: Vec<DeckNode> = roots
        .iter()
        .map(|r| node(r, &real, &per, &ta_per, &children))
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
    // 一次性加载牌组映射并在内存求子树并集（旧实现每个选中牌组都全量重读 decks 表）。
    let map = deck_map(snap)?;
    let mut did_set: HashSet<i64> = HashSet::new();
    for d in decks {
        let root = db_deck_name(d);
        let prefix = format!("{root}\u{1f}");
        for (id, name) in &map {
            if name == &root || name.starts_with(&prefix) {
                did_set.insert(*id);
            }
        }
    }
    if did_set.is_empty() || limit == Some(0) {
        return Ok(Vec::new());
    }
    let mut dids: Vec<i64> = did_set.into_iter().collect();
    dids.sort_unstable();

    let today = today_number(snap)?;
    // queue/due 条件下推到 SQL（配合 did 索引，只扫选中牌组的卡），不再把 26.8 万张卡全部拉进 Rust。
    let cond = match filter {
        Filter::New => "queue = 0".to_string(),
        Filter::Learn => "queue IN (1, 3)".to_string(),
        Filter::Due | Filter::ReviewAll => "queue = 2".to_string(),
        Filter::DueToday => format!("queue = 2 AND due <= {today}"),
        Filter::NewAndDueToday => format!("(queue = 0 OR (queue = 2 AND due <= {today}))"),
        Filter::ReviewFuture => format!("queue = 2 AND due > {today}"),
        Filter::All => "1=1".to_string(),
        Filter::TodayAdded => {
            format!("nid IN (SELECT id FROM notes WHERE id >= {}) AND queue >= 0", day_start_ms(&snap.conn))
        }
    };

    let mut ids = Vec::new();
    // SQLite 默认变量上限保守按 900 分批 IN 查询，按 id 升序保持与原全表扫描一致的顺序。
    for chunk in dids.chunks(900) {
        let placeholders = (1..=chunk.len()).map(|i| format!("?{i}")).collect::<Vec<_>>().join(",");
        let lim = match limit {
            Some(l) => format!(" LIMIT {}", l.saturating_sub(ids.len())),
            None => String::new(),
        };
        let sql = format!(
            "SELECT id FROM cards WHERE did IN ({placeholders}) AND ({cond}) ORDER BY id{lim}"
        );
        let mut stmt = snap.conn.prepare(&sql).map_err(|e| e.to_string())?;
        let params: Vec<&dyn rusqlite::types::ToSql> = chunk
            .iter()
            .map(|d| d as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(params.as_slice(), |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            ids.push(row.map_err(|e| e.to_string())?);
        }
        if let Some(l) = limit {
            if ids.len() >= l {
                ids.truncate(l);
                break;
            }
        }
    }
    Ok(ids)
}

pub fn exact_card_ids(snap: &Snapshot, deck_full: &str) -> Result<(i64, Vec<i64>), String> {
    let deck_full = db_deck_name(deck_full);
    let did: Option<i64> = snap
        .conn
        .query_row("SELECT id FROM decks WHERE name = ?1 LIMIT 1", [&deck_full], |r| r.get(0))
        .ok();
    let did = match did {
        Some(id) => id,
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
        Snapshot { tmp, conn, owner: None }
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
        Snapshot { tmp, conn, owner: None }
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
    fn today_added_counts_notes_by_creation_cutoff_and_excludes_inactive_and_yesterday() {
        use chrono::{Local, TimeZone, Timelike};
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let tmp = std::env::temp_dir().join(format!("anki-today-added-{}-{stamp}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let conn = Connection::open(tmp.join("collection.anki2")).unwrap();
        conn.execute_batch(
            "CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER NOT NULL, conf TEXT);
             CREATE TABLE preferences (key TEXT PRIMARY KEY, value TEXT);
             CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE notes (id INTEGER PRIMARY KEY);
             CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER NOT NULL, did INTEGER NOT NULL, queue INTEGER NOT NULL, due INTEGER NOT NULL);",
        )
        .unwrap();
        conn.execute("INSERT INTO col (id, crt, conf) VALUES (1, 1700000000, '{}')", []).unwrap();
        let day_ms = day_start_ms(&conn);
        assert_eq!(
            Local.timestamp_millis_opt(day_ms).single().map(|d| (d.hour(), d.minute())),
            Some((DEFAULT_ROLLOVER_HOUR as u32, 0)),
            "默认切日点应为当日凌晨 4 点"
        );

        // decks: 1=A, 2=A::B
        conn.execute("INSERT INTO decks VALUES (1, 'A'), (2, 'A\u{1f}B')", []).unwrap();
        // Anki 的 notes.id 本身就是笔记创建时间（Unix 毫秒）
        let n1 = day_ms + 60_000;      // 今日内 A
        let n2 = day_ms + 120_000;     // 今日内 A::B
        let n_yest = day_ms - 1;       // 切日点前 1ms（昨天）
        let n_susp = day_ms + 180_000; // 今日内 A，但卡片已暂停
        let n_bury = day_ms + 240_000; // 今日内 A::B，卡片已埋藏
        for nid in [n1, n2, n_yest, n_susp, n_bury] {
            conn.execute("INSERT INTO notes (id) VALUES (?1)", [nid]).unwrap();
        }
        let cards = [
            (1100i64, n1, 1, 0),
            (1101, n2, 2, 2),
            (1102, n_yest, 1, 0), // 昨天的笔记，即便仍是新卡也不算今日新增
            (1103, n_susp, 1, -1),
            (1104, n_bury, 2, -2),
        ];
        for (cid, nid, did, q) in cards {
            conn.execute(
                "INSERT INTO cards (id, nid, did, queue, due) VALUES (?1, ?2, ?3, ?4, 0)",
                rusqlite::params![cid, nid, did, q],
            )
            .unwrap();
        }
        let snap = Snapshot { tmp: tmp.clone(), conn, owner: None };

        let ta = today_added_by_deck(&snap);
        assert_eq!(ta.get(&1).copied(), Some(1));
        assert_eq!(ta.get(&2).copied(), Some(1));
        let tree = build_tree(&snap).unwrap();
        let a = tree.iter().find(|n| n.full == "A").unwrap();
        assert_eq!(a.today_added, 2, "A 节点应含自身 1 + 子树 A::B 的 1，共 2 张");

        let ids_a = card_ids_in(&snap, &["A".into()], Filter::TodayAdded, None).unwrap();
        assert_eq!(ids_a, vec![1100, 1101]);
        let ids_ab = card_ids_in(&snap, &["A::B".into()], Filter::TodayAdded, None).unwrap();
        assert_eq!(ids_ab, vec![1101]);

        let active = filter_active_card_ids(&snap.conn, &[1100, 1102, 1103, 1104, 999999]).unwrap();
        assert_eq!(active, vec![1100, 1102], "1100(queue=0)/1102(queue=0) 保留，暂停-1/埋藏-2/不存在卡剔除");

        // 自定义 rollover=0 时切日点变为 0 点（col.conf 兜底路径）
        snap.conn.execute("UPDATE col SET conf = '{\"rollover\":0}'", []).unwrap();
        assert_eq!(rollover_hour(&snap.conn), 0);

        drop(snap);
        let _ = fs::remove_dir_all(&tmp);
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

    #[test]
    #[ignore = "读取本机真实 Anki 集合，仅手动只读基准测试"]
    fn real_collection_snapshot_bench() {
        use std::time::Instant;
        invalidate_snapshot_cache();
        let t0 = Instant::now();
        let s1 = snapshot().expect("cold snapshot");
        let cold_ms = t0.elapsed().as_millis();

        let t1 = Instant::now();
        for _ in 0..5 {
            drop(snapshot().expect("warm snapshot"));
        }
        let warm_avg_ms = t1.elapsed().as_millis() as f64 / 5.0;

        let t2 = Instant::now();
        let tree = build_tree(&s1).expect("build_tree");
        let tree_ms = t2.elapsed().as_millis();

        let top: Vec<String> = {
            let mut stmt = s1.conn.prepare("SELECT name FROM decks ORDER BY name LIMIT 50").unwrap();
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap();
            rows.filter_map(|r| r.ok()).map(|n| n.replace('\u{1f}', "::")).collect()
        };
        let t3 = Instant::now();
        let ids_all = card_ids_in(&s1, &top, Filter::All, None).expect("card_ids_in all");
        let all_ms = t3.elapsed().as_millis();

        drop(s1);
        println!(
            "SNAP_BENCH cold_ms={} warm_avg_ms={:.1} tree_ms={} tree_roots={} card_ids_50_decks_n={} card_ids_ms={}",
            cold_ms, warm_avg_ms, tree_ms, tree.len(), ids_all.len(), all_ms
        );
    }
}
