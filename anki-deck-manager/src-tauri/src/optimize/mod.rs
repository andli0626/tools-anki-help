//! 笔记体检 + 一键压缩（对应 anki-card-generator 技能的 `anki_optimize.py`）。
//!
//! 设计原则与脚本一致：
//! 1) 体检只读：把 collection.anki2 与 -wal 复制到临时目录再读（复用 collection::snapshot）。
//! 2) 写操作必须先正常退出 Anki、先备份、校验完整性，成功后抬 `col.scm` 强制同步走全量上传。
//! 3) 只做减法：折叠 WAL / 删旧复习记录 / 合并重复笔记类型 / 样式去重 / 附件引用去重 / VACUUM，
//!    不碰笔记正文、不删附件文件。

pub mod cleanup;
pub mod content;
pub mod deck_usage;
pub mod inline_media;
pub mod media;
pub mod media_compress;
pub mod merge;
pub mod pb;
pub mod report;

use crate::{anki, collection};
use rusqlite::{params, Connection, OpenFlags};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

const LOG_ACTION: &str = "笔记体检压缩";

static OPT_LOCK: Mutex<()> = Mutex::new(());
static OPT_CANCEL: AtomicBool = AtomicBool::new(false);
/// 仅由 Tauri 命令 `optimize_compress` 在执行期间置位：实时监测 Anki 是否被用户重新打开。
/// 单元测试不启用（测试机上 Anki 正在运行时会误判）。
static WATCH_ANKI: AtomicBool = AtomicBool::new(false);
/// 本次压缩过程中检测到 Anki 被重新打开（用户手动启动）。
static ANKI_REOPENED: AtomicBool = AtomicBool::new(false);
/// 多线程调用点（附件压缩）对 `is_anki_running()` 的全局探测节流时间戳（毫秒）。
static LAST_ANKI_POLL_MS: AtomicU64 = AtomicU64::new(0);

fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 压缩期间若 Anki 被重新打开，立即把 `cancel` 置位并返回 true（调用方应尽快停止后续步骤）。
/// 只在 `optimize_compress` 命令执行期间生效；`throttle` 为 true 时全局限流约 1 秒探测一次，
/// 供附件压缩多线程 worker 与清理循环高频调用。
pub(crate) fn stop_if_anki_reopened(cancel: &AtomicBool, throttle: bool) -> bool {
    if !WATCH_ANKI.load(Ordering::Relaxed) {
        return false;
    }
    if ANKI_REOPENED.load(Ordering::Acquire) {
        cancel.store(true, Ordering::SeqCst);
        return true;
    }
    if throttle {
        let now = wall_clock_ms();
        let last = LAST_ANKI_POLL_MS.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 1000 {
            return false;
        }
        if LAST_ANKI_POLL_MS
            .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
    }
    if is_anki_running() {
        ANKI_REOPENED.store(true, Ordering::Release);
        cancel.store(true, Ordering::SeqCst);
        return true;
    }
    false
}

/// 确保压缩任务结束时一定关闭 Anki 监测（含提前报错 / panic 展开路径）。
struct WatchAnkiGuard;
impl Drop for WatchAnkiGuard {
    fn drop(&mut self) {
        WATCH_ANKI.store(false, Ordering::SeqCst);
    }
}

pub(crate) fn lock() -> MutexGuard<'static, ()> {
    OPT_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// 体检 / 预估共享的有界 I/O 线程池（用于附件元数据、图片头读取与文件哈希并行化），
/// 避免每次预估临时创建 rayon 线程池，也不挤占全局 CPU 池做重编码。
pub(crate) fn io_pool() -> &'static rayon::ThreadPool {
    static POOL: std::sync::OnceLock<rayon::ThreadPool> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(12)
            .thread_name(|i| format!("opt-io-{i}"))
            .build()
            .expect("create optimize io pool")
    })
}

// ---------------------------------------------------------------- 基础

/// 打开真实集合连接。必须注册 `unicase` collation：Anki schema 的索引依赖它，
/// 不注册时 DELETE / VACUUM 会报 `no such collation sequence: unicase`。
/// 注册 Anki schema 依赖的排序规则。不注册时，带 `COLLATE unicase` 唯一索引的
/// `notetypes` 表在 INSERT / DELETE / VACUUM 时会报 `no such collation sequence: unicase`。
pub(crate) fn register_collations(conn: &Connection) -> Result<(), String> {
    conn.create_collation("unicase", |a: &str, b: &str| {
        a.to_lowercase().cmp(&b.to_lowercase())
    })
    .map_err(|e| format!("注册排序规则失败：{e}"))
}

pub fn open_live(db: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("无法打开集合（是否被 Anki 占用？）：{e}"))?;
    register_collations(&conn)?;
    Ok(conn)
}

fn integrity_ok(conn: &Connection) -> Result<bool, String> {
    let msg: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| format!("完整性检查失败：{e}"))?;
    Ok(msg == "ok")
}

fn human_bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if v < 1024.0 || unit == "TiB" {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{v:.1} {unit}")
            };
        }
        v /= 1024.0;
    }
    format!("{n} B")
}

// ---------------------------------------------------------------- Anki 进程

#[cfg(unix)]
fn unix_anki_pids() -> Vec<u32> {
    let Ok(out) = std::process::Command::new("ps").args(["-Ao", "pid=,args="]).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut pids = Vec::new();
    for line in text.lines() {
        if line.contains("grep") {
            continue;
        }
        // 与脚本一致：aqt.run 即 Anki 主进程；macOS 应用包入口也一并匹配
        if line.contains("aqt.run") || line.contains("Anki.app/Contents/MacOS") {
            if let Some(first) = line.split_whitespace().next() {
                if let Ok(pid) = first.parse::<u32>() {
                    pids.push(pid);
                }
            }
        }
    }
    pids
}

/// 判断进程可执行路径是否属于 Anki。
/// Windows 版 Anki 采用启动器结构：`anki.exe` 只是外壳，真正运行界面和持有集合的是
/// `%LOCALAPPDATA%\AnkiProgramFiles\...\pythonw.exe`（命令行含 `aqt.run`）。
/// 只结束 `anki.exe` 会留下 pythonw 孤儿进程，集合仍被占用，导致同步配置切换报
/// “Anki already open, or media currently syncing.”。
fn is_anki_process_path(path_lower: &str) -> bool {
    path_lower.contains("\\ankiprogramfiles\\")
        || path_lower.contains("\\programs\\anki\\")
}

#[cfg(target_os = "windows")]
fn windows_anki_pids() -> Vec<u32> {
    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dwflags: u32, th32processid: u32) -> isize;
        fn Process32FirstW(hsnapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(hsnapshot: isize, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(dwdesiredaccess: u32, binherithandle: i32, dwprocessid: u32) -> isize;
        fn QueryFullProcessImageNameW(
            hprocess: isize,
            dwflags: u32,
            lpexename: *mut u16,
            lpdwsize: *mut u32,
        ) -> i32;
        fn CloseHandle(hobject: isize) -> i32;
    }
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const INVALID_HANDLE_VALUE: isize = -1;

    let mut pids = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap == 0 {
            return pids;
        }
        let mut entry: ProcessEntry32W = std::mem::zeroed();
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let exe = String::from_utf16_lossy(&entry.sz_exe_file[..len]).to_ascii_lowercase();
                let pid = entry.th32_process_id;
                if exe == "anki.exe" || exe == "anki-console.exe" {
                    pids.push(pid);
                } else if exe == "pythonw.exe" || exe == "python.exe" {
                    // 用完整可执行路径识别 Anki 自带 Python，避免误杀其它 Python 进程
                    let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if handle != 0 {
                        let mut buf = vec![0u16; 1024];
                        let mut size = buf.len() as u32;
                        if QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size) != 0 {
                            let path = String::from_utf16_lossy(&buf[..size as usize])
                                .to_ascii_lowercase();
                            if is_anki_process_path(&path) {
                                pids.push(pid);
                            }
                        }
                        CloseHandle(handle);
                    }
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    pids
}

#[cfg(unix)]
pub fn anki_pids() -> Vec<u32> {
    unix_anki_pids()
}

#[cfg(target_os = "windows")]
pub fn anki_pids() -> Vec<u32> {
    windows_anki_pids()
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn anki_pids() -> Vec<u32> {
    Vec::new()
}

fn port_open() -> bool {
    use std::net::TcpStream;
    crate::anki::ankiconnect_connect_addr()
        .parse()
        .ok()
        .and_then(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok())
        .is_some()
}

pub fn is_anki_running() -> bool {
    !anki_pids().is_empty() || port_open()
}

#[cfg(target_os = "macos")]
pub(crate) fn close_anki() -> Result<bool, String> {
    let pids = anki_pids();
    if pids.is_empty() {
        return Ok(false);
    }
    // 先让 Anki 正常退出（触发它自己的落盘与清理）
    let _ = std::process::Command::new("osascript")
        .args(["-e", r#"tell application "Anki" to quit"#])
        .output();
    for _ in 0..30 {
        if anki_pids().is_empty() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    for pid in anki_pids() {
        let _ = std::process::Command::new("kill")
            .args(["-15", &pid.to_string()])
            .status();
    }
    for _ in 0..20 {
        if anki_pids().is_empty() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    for pid in anki_pids() {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
    for _ in 0..10 {
        if anki_pids().is_empty() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("Anki 没有在预期时间内退出，请手动退出后重试".into())
}

#[cfg(target_os = "windows")]
pub(crate) fn close_anki() -> Result<bool, String> {
    use std::process::Stdio;
    let initial = anki_pids();
    if initial.is_empty() && !port_open() {
        return Ok(false);
    }
    // 先按 PID 请求正常退出（含 Anki 实际的 pythonw 主进程；taskkill 不带 /F 会给 GUI 窗口发关闭消息，让 Anki 自己落盘）
    for pid in &initial {
        let mut cmd = std::process::Command::new("taskkill");
        crate::winproc::hide_console(&mut cmd);
        let _ = cmd
            .args(["/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    // Anki 退出时要落盘大集合，实测 300MB+ 集合可能耗时 10 秒以上，给足 20 秒再强杀
    for _ in 0..40 {
        if anki_pids().is_empty() && !port_open() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    // 仍未退出则强制结束（与 macOS 分支的 SIGTERM → SIGKILL 兜底一致）
    for pid in anki_pids() {
        let mut cmd = std::process::Command::new("taskkill");
        crate::winproc::hide_console(&mut cmd);
        let _ = cmd
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    for _ in 0..10 {
        if anki_pids().is_empty() && !port_open() {
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("Anki 没有在预期时间内退出，请手动退出后重试".into())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn close_anki() -> Result<bool, String> {
    if anki_pids().is_empty() {
        return Ok(false);
    }
    Err("请先完全退出 Anki 再重试（当前平台不支持自动关闭）".into())
}

#[cfg(target_os = "macos")]
pub(crate) fn reopen_anki() -> bool {
    std::process::Command::new("open")
        .args(["-a", "Anki"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
pub(crate) fn reopen_anki() -> bool {
    // Windows 默认安装位置：%LOCALAPPDATA%\Programs\Anki\anki.exe
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(&la).join("Programs").join("Anki").join("anki.exe"));
        candidates.push(PathBuf::from(&la).join("AnkiProgramFiles").join("anki.exe"));
    }
    if let Ok(pf) = std::env::var("PROGRAMFILES") {
        candidates.push(PathBuf::from(&pf).join("Anki").join("anki.exe"));
    }
    for exe in candidates {
        if exe.is_file() {
            return std::process::Command::new(&exe).spawn().is_ok();
        }
    }
    false
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub(crate) fn reopen_anki() -> bool {
    false
}

/// 写操作前确保 Anki 已退出：返回 true 表示「本来在运行，已由我们关闭（结束后要重开）」。
fn ensure_closed_for_write() -> Result<bool, String> {
    if !is_anki_running() {
        return Ok(false);
    }
    #[cfg(target_os = "macos")]
    {
        close_anki()?;
        if is_anki_running() {
            return Err("Anki 仍在运行，请手动完全退出后重试".into());
        }
        Ok(true)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("Anki 正在运行，请完全退出 Anki 后重试".into())
    }
}

fn available_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        let out = std::process::Command::new("df")
            .args(["-kP", &dir.display().to_string()])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().last()?;
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 {
            cols[3].parse::<u64>().ok().map(|kb| kb * 1024)
        } else {
            None
        }
    }
    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "(Get-Item -LiteralPath '{}').PSDrive.Free",
            dir.display().to_string().replace('\'', "''")
        );
        let mut cmd = std::process::Command::new("powershell");
        crate::winproc::hide_console(&mut cmd);
        let out = cmd
            .args(["-NoProfile", "-Command", &script])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok()
    }
    #[cfg(not(any(unix, target_os = "windows")))]
    {
        let _ = dir;
        None
    }
}

// ---------------------------------------------------------------- 备份

/// 压缩/合并前的整库备份：落到 `<backup_root>/optimize/<时间戳>/`，复制失败或大小不一致直接中止。
pub fn optimize_backup(db: &Path, backup_root: &Path) -> Result<(PathBuf, u64), String> {
    let root = backup_root.join("optimize");
    fs::create_dir_all(&root)
        .map_err(|e| format!("备份目录不可用：{}（目录不存在或无法创建？）· {e}", root.display()))?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut dir = root.join(&stamp);
    let mut n = 2;
    while dir.exists() {
        dir = root.join(format!("{stamp}-{n}"));
        n += 1;
    }
    let src_len = fs::metadata(db).map(|m| m.len()).unwrap_or(0);
    let mut last_err = String::new();
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(120 * attempt as u64));
        }
        fs::create_dir_all(&dir).map_err(|e| format!("备份目录不可写：{} · {e}", dir.display()))?;
        match anki::copy_collection_files(db, &dir) {
            Ok(()) => {
                let copied = fs::metadata(dir.join("collection.anki2"))
                    .map(|m| m.len())
                    .unwrap_or(0);
                if copied != src_len || copied == 0 {
                    last_err = "备份大小与源文件不一致".into();
                } else {
                    let _ = anki::prune_all();
                    return Ok((dir, copied));
                }
            }
            Err(e) => last_err = e,
        }
        let _ = fs::remove_dir_all(&dir);
    }
    Err(format!("备份失败，已中止（{last_err}）"))
}

// ---------------------------------------------------------------- 折叠 WAL

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct FoldResult {
    pub wal_before: u64,
    pub wal_after: u64,
    pub db_bytes: u64,
    pub removed: Vec<String>,
    pub reopened: bool,
}

pub fn fold_wal_impl(db: &Path) -> Result<FoldResult, String> {
    let wal_before = fs::metadata(format!("{}-wal", db.display()))
        .map(|m| m.len())
        .unwrap_or(0);
    {
        let conn = open_live(db)?;
        let _: (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| format!("折叠 WAL 失败：{e}"))?;
    } // 关闭连接后再删文件（Windows 上句柄未释放无法删除）
    let mut removed = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{}", db.display(), suffix));
        if let Ok(meta) = fs::metadata(&p) {
            if meta.len() == 0 && fs::remove_file(&p).is_ok() {
                removed.push(suffix.to_string());
            }
        }
    }
    let wal_after = fs::metadata(format!("{}-wal", db.display()))
        .map(|m| m.len())
        .unwrap_or(0);
    let db_bytes = fs::metadata(db).map(|m| m.len()).unwrap_or(0);
    Ok(FoldResult {
        wal_before,
        wal_after,
        db_bytes,
        removed,
        reopened: false,
    })
}

// ---------------------------------------------------------------- 压缩

#[derive(Debug, Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct CompressResult {
    pub before: u64,
    pub after: u64,
    pub freed: u64,
    pub purged: i64,
    pub merged_notes: i64,
    pub removed_types: i64,
    pub merge_groups: usize,
    pub backup: String,
    pub reopened: bool,
    /// 压缩期间 Anki 被用户重新打开：已提前停止剩余步骤，避免与 Anki 争抢集合数据库。
    pub anki_reopened: bool,
    pub notes_changed: u64,
    pub notes_raw_before: u64,
    pub notes_raw_after: u64,
    pub notes_saved: u64,
    pub media: media_compress::MediaCompressStats,
    pub cleanup: cleanup::CleanupResult,
    pub inline_media: inline_media::InlineResult,
}

#[derive(Clone, Debug)]
pub struct CompressOptions {
    pub purge_days: Option<u32>,
    pub merge_models: bool,
    pub compress_notes: bool,
    pub compress_media: bool,
    pub media: media_compress::MediaCompressOptions,
    pub cleanup: cleanup::CleanupOptions,
    pub extract_inline_media: bool,
}

impl Default for CompressOptions {
    fn default() -> Self {
        Self {
            purge_days: None,
            merge_models: false,
            compress_notes: false,
            compress_media: false,
            media: media_compress::MediaCompressOptions::default(),
            cleanup: cleanup::CleanupOptions {
                empty_notes: false,
                empty_include_studied: false,
                orphan: false,
                duplicate_notes: false,
                malformed_notes: false,
                unused_media: false,
                delete_media_permanent: false,
                png_to_webp: false,
            },
            extract_inline_media: false,
        }
    }
}

/// 进度回调：(phase, done, total, savedBytes, current)
pub type ProgressFn<'a> = &'a (dyn Fn(&str, u64, u64, u64, &str) + Sync);

/// 先折叠 WAL → 备份 → 删旧 revlog / 合并重复类型 / 压缩笔记内容 → 抬 scm → VACUUM → 压缩附件图片。
/// 任一步失败都会保留备份并返回错误；附件阶段失败/取消不回滚已提交的数据库压缩。
pub fn compress_full_impl(
    db: &Path,
    backup_root: &Path,
    opts: &CompressOptions,
    cancel: &AtomicBool,
    on_progress: ProgressFn<'_>,
) -> Result<CompressResult, String> {
    let before = fs::metadata(db).map(|m| m.len()).map_err(|e| format!("找不到集合：{e}"))?;
    let parent = db.parent().unwrap_or_else(|| Path::new("."));
    let media_dir = parent.join("collection.media");
    if let Some(free) = available_bytes(parent) {
        let need = before.saturating_mul(2).saturating_add(512 * 1024 * 1024);
        if free < need {
            return Err(format!(
                "磁盘可用空间不足（需要约 {}，当前可用 {}），已中止",
                human_bytes(need),
                human_bytes(free)
            ));
        }
    }
    // 开「备份原图」时，动任何文件前先确认能放下候选原图总量
    if opts.compress_media && opts.media.backup {
        let candidates_bytes = media_compress::candidates_total_bytes(&media_compress::scan_media_candidates(&media_dir));
        let need = candidates_bytes.saturating_add(512 * 1024 * 1024);
        if let Some(free) = available_bytes(parent).or_else(|| available_bytes(&media_dir)) {
            if free < need {
                return Err(format!(
                    "磁盘可用空间不足以备份原图（需要约 {}，当前可用 {}），已中止；可关闭「备份原图」或清理磁盘后重试",
                    human_bytes(need),
                    human_bytes(free)
                ));
            }
        }
    }

    if WATCH_ANKI.load(Ordering::Relaxed) {
        ANKI_REOPENED.store(false, Ordering::SeqCst);
        LAST_ANKI_POLL_MS.store(0, Ordering::Relaxed);
    }
    // 进度回调包装：附件压缩阶段（rayon 多线程、节流回调）也会顺带探测 Anki 是否被重新打开
    let progress = |phase: &str, done: u64, total: u64, saved: u64, current: &str| {
        stop_if_anki_reopened(cancel, true);
        on_progress(phase, done, total, saved, current);
    };
    progress("db", 0, 1, 0, "");
    if stop_if_anki_reopened(cancel, false) {
        return Err("检测到 Anki 被重新打开，已中止（尚未改动集合数据）".into());
    }
    fold_wal_impl(db)?;
    let (dest, _bsize) = optimize_backup(db, backup_root)?;
    let mut result = CompressResult {
        before,
        backup: dest.display().to_string(),
        ..Default::default()
    };
    let backup_note = dest.display().to_string();
    // 备份期间用户可能已经把 Anki 重新打开：还没动过集合数据，直接中止最安全
    if stop_if_anki_reopened(cancel, false) {
        return Err(format!(
            "检测到 Anki 被重新打开，已中止（尚未改动集合数据；备份在 {backup_note}）"
        ));
    }

    let conn = open_live(db)?;
    if !integrity_ok(&conn)? {
        return Err(format!("压缩前完整性检查未通过，已中止（备份在 {backup_note}）"));
    }
    // 内联外置前先检查磁盘：新增附件需要额外空间
    if opts.extract_inline_media {
        let pre = inline_media::preview_inline_media(&conn, &media_dir)?;
        if let Some(free) = available_bytes(parent).or_else(|| available_bytes(&media_dir)) {
            let need = pre.new_media_bytes.saturating_add(512 * 1024 * 1024);
            if free < need {
                return Err(format!(
                    "磁盘可用空间不足以写入内联附件（需要约 {}，当前可用 {}），已中止（备份在 {backup_note}）",
                    human_bytes(need),
                    human_bytes(free)
                ));
            }
        }
    }
    if let Some(days) = opts.purge_days {
        if days > 0 {
            let cutoff = (chrono::Local::now().timestamp() - days as i64 * 86400) * 1000;
            result.purged = conn
                .execute("DELETE FROM revlog WHERE id < ?1", params![cutoff])
                .map_err(|e| format!("删除旧复习记录失败：{e}"))? as i64;
        }
    }
    if opts.merge_models && merge::has_notetype_tables(&conn) {
        let (plan, _info) = merge::plan_model_merge(&conn, "strict")?;
        if !plan.is_empty() {
            let applied = merge::apply_model_merge(&conn, &plan, chrono::Local::now().timestamp())?;
            result.merged_notes = applied.merged_notes;
            result.removed_types = applied.removed;
            result.merge_groups = applied.groups;
        }
    }
    if opts.cleanup.any_db() || opts.extract_inline_media {
        progress("cleanup", 0, 1, 0, "");
        if opts.cleanup.any_db() {
            let cr = cleanup::run_db_cleanup(&conn, &opts.cleanup, chrono::Local::now().timestamp())?;
            result.cleanup = cr;
        }
        if opts.extract_inline_media {
            let ir = inline_media::extract_inline_media(&conn, &media_dir, chrono::Local::now().timestamp(), cancel)?;
            result.inline_media = ir;
        }
        let saved = result.cleanup.db_bytes_estimate.saturating_add(result.inline_media.db_shrink_bytes);
        progress("cleanup", 1, 1, saved, "");
    }
    if opts.compress_notes {
        progress("content", 0, 1, 0, "");
        let cst = content::compress_notes_in(&conn, chrono::Local::now().timestamp())?;
        result.notes_changed = cst.changed_notes;
        result.notes_raw_before = cst.raw_before;
        result.notes_raw_after = cst.raw_after;
        result.notes_saved = cst.saved;
        progress("content", 1, 1, cst.saved, "");
    }
    let now_ms = chrono::Local::now().timestamp_millis();
    conn.execute(
        "UPDATE col SET scm = ?1, mod = ?2",
        params![now_ms, now_ms / 1000],
    )
    .map_err(|e| format!("抬升 scm 失败：{e}"))?;
    drop(conn);

    // 数据库已改完并释放连接：若期间 Anki 被重新打开，不再抢着 VACUUM / 压缩附件 / 清理附件
    if stop_if_anki_reopened(cancel, false) {
        result.anki_reopened = true;
        result.after = fs::metadata(db).map(|m| m.len()).unwrap_or(result.before);
        result.freed = result.before.saturating_sub(result.after);
        return Ok(result);
    }
    {
        let conn = open_live(db)?;
        conn.execute_batch("PRAGMA journal_mode=DELETE; VACUUM;")
            .map_err(|e| format!("VACUUM 失败：{e}"))?;
        if !integrity_ok(&conn)? {
            return Err(format!("压缩后完整性检查未通过（备份在 {backup_note}）"));
        }
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(|e| format!("恢复 WAL 模式失败：{e}"))?;
    }
    result.after = fs::metadata(db).map(|m| m.len()).unwrap_or(result.before);
    result.freed = result.before.saturating_sub(result.after);
    progress("db", 1, 1, result.notes_saved, "");

    if opts.compress_media {
        if stop_if_anki_reopened(cancel, false) {
            result.anki_reopened = true;
        } else {
            let mstats = media_compress::compress_media_dir(
                &media_dir,
                Some(&dest),
                &opts.media,
                cancel,
                &|done, total, saved, current| progress("media", done, total, saved, current),
            )
            .map_err(|e| format!("数据库已压缩（备份在 {backup_note}），但附件压缩启动失败：{e}"))?;
            result.media = mstats;
        }
    }
    if (opts.cleanup.unused_media || opts.cleanup.png_to_webp) && !result.anki_reopened {
        // 附件清理会在整个 PNG→WebP / 未引用清理期间一直持有在线集合连接：
        // 若此时 Anki 被重新打开（或正在同步），必须先放手，否则 Anki 全量同步后无法打开集合（CollectionNotOpen）。
        if stop_if_anki_reopened(cancel, false) {
            result.anki_reopened = true;
        } else {
            let conn2 = open_live(db)?;
            let prev = std::mem::take(&mut result.cleanup);
            let cr = cleanup::run_media_cleanup(
                &conn2,
                &media_dir,
                Some(&dest),
                &opts.cleanup,
                opts.media.quality,
                cancel,
                prev,
            )?;
            result.cleanup = cr;
            drop(conn2);
        }
    }
    if ANKI_REOPENED.load(Ordering::Acquire) {
        result.anki_reopened = true;
    }
    Ok(result)
}

/// 兼容旧签名：仅数据库压缩（不压缩笔记内容/附件）。
pub fn compress_impl(
    db: &Path,
    backup_root: &Path,
    purge_days: Option<u32>,
    merge_models: bool,
) -> Result<CompressResult, String> {
    let opts = CompressOptions { purge_days, merge_models, ..Default::default() };
    let cancel = AtomicBool::new(false);
    compress_full_impl(db, backup_root, &opts, &cancel, &|_, _, _, _, _| {})
}

// ---------------------------------------------------------------- 样式去重

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StylePreview {
    pub supported: bool,
    pub before: usize,
    pub after: usize,
    pub groups: usize,
    pub types: usize,
    pub items: Vec<merge::MergePlanItem>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct StyleMergeResult {
    pub before: u64,
    pub after: u64,
    pub freed: u64,
    pub groups: usize,
    pub merged_notes: i64,
    pub removed_types: i64,
    pub before_types: usize,
    pub after_types: usize,
    pub backup: String,
    pub reopened: bool,
}

pub fn preview_styles_impl(conn: &Connection) -> Result<StylePreview, String> {
    if !merge::has_notetype_tables(conn) {
        return Err("当前集合结构不支持笔记类型合并（缺少 notetypes / fields / templates 表）".into());
    }
    let (mut plan, info) = merge::plan_model_merge(conn, "style")?;
    plan.sort_by_key(|p| std::cmp::Reverse(p.notes));
    Ok(StylePreview {
        supported: true,
        before: info.before,
        after: info.after,
        groups: info.groups,
        types: info.types,
        items: plan,
    })
}

pub fn style_merge_impl(db: &Path, backup_root: &Path) -> Result<StyleMergeResult, String> {
    let before = fs::metadata(db).map(|m| m.len()).map_err(|e| format!("找不到集合：{e}"))?;
    fold_wal_impl(db)?;
    let (dest, _bsize) = optimize_backup(db, backup_root)?;
    let backup_note = dest.display().to_string();
    let conn = open_live(db)?;
    if !integrity_ok(&conn)? {
        return Err(format!("合并前完整性检查未通过（备份在 {backup_note}）"));
    }
    let (plan, info) = merge::plan_model_merge(&conn, "style")?;
    if plan.is_empty() {
        return Ok(StyleMergeResult {
            before,
            after: before,
            freed: 0,
            groups: 0,
            merged_notes: 0,
            removed_types: 0,
            before_types: info.before,
            after_types: info.before,
            backup: backup_note,
            reopened: false,
        });
    }
    let applied = merge::apply_model_merge(&conn, &plan, chrono::Local::now().timestamp())?;
    let now_ms = chrono::Local::now().timestamp_millis();
    conn.execute(
        "UPDATE col SET scm = ?1, mod = ?2",
        params![now_ms, now_ms / 1000],
    )
    .map_err(|e| format!("抬升 scm 失败：{e}"))?;
    drop(conn);

    {
        let conn = open_live(db)?;
        conn.execute_batch("PRAGMA journal_mode=DELETE; VACUUM;")
            .map_err(|e| format!("VACUUM 失败：{e}"))?;
        if !integrity_ok(&conn)? {
            return Err(format!("合并后完整性检查未通过（备份在 {backup_note}）"));
        }
        conn.execute_batch("PRAGMA journal_mode=WAL;")
            .map_err(|e| format!("恢复 WAL 模式失败：{e}"))?;
    }
    let after = fs::metadata(db).map(|m| m.len()).unwrap_or(before);
    Ok(StyleMergeResult {
        before,
        after,
        freed: before.saturating_sub(after),
        groups: applied.groups,
        merged_notes: applied.merged_notes,
        removed_types: applied.removed,
        before_types: info.before,
        after_types: info.after,
        backup: backup_note,
        reopened: false,
    })
}

// ---------------------------------------------------------------- 附件去重

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct MediaDedupeOutcome {
    pub before: u64,
    pub after: u64,
    pub backup: String,
    pub files: usize,
    pub notes: usize,
    pub dup_files: usize,
    pub dup_bytes: u64,
    pub reopened: bool,
}

pub fn media_dedupe_impl(
    db: &Path,
    media_dir: &Path,
    backup_root: &Path,
) -> Result<MediaDedupeOutcome, String> {
    let before = fs::metadata(db).map(|m| m.len()).map_err(|e| format!("找不到集合：{e}"))?;
    fold_wal_impl(db)?;
    let (dest, _bsize) = optimize_backup(db, backup_root)?;
    let backup_note = dest.display().to_string();
    let conn = open_live(db)?;
    let info = media::analyze_media(&conn, media_dir)?;
    let res = media::dedupe_media(&conn, &info)?;
    if !integrity_ok(&conn)? {
        return Err(format!("改写后完整性检查未通过（备份在 {backup_note}）"));
    }
    drop(conn);
    let after = fs::metadata(db).map(|m| m.len()).unwrap_or(before);
    Ok(MediaDedupeOutcome {
        before,
        after,
        backup: backup_note,
        files: res.files,
        notes: res.notes,
        dup_files: info.dup_files,
        dup_bytes: info.dup_bytes,
        reopened: false,
    })
}

// ---------------------------------------------------------------- 命令

#[tauri::command]
pub async fn optimize_report(force: Option<bool>) -> Result<report::OptimizeReport, String> {
    tauri::async_runtime::spawn_blocking(move || report::build_report_cached(force.unwrap_or(false)))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AnkiStatus {
    pub running: bool,
    pub pids: Vec<u32>,
    pub can_close: bool,
}

#[tauri::command]
pub async fn optimize_anki_status() -> AnkiStatus {
    // `ps` 子进程与 TCP 端口探测（最长 400ms）放到阻塞线程池，避免阻塞主线程 IPC。
    tauri::async_runtime::spawn_blocking(|| {
        let pids = anki_pids();
        AnkiStatus {
            running: !pids.is_empty() || port_open(),
            pids,
            can_close: cfg!(target_os = "macos"),
        }
    })
    .await
    .unwrap_or(AnkiStatus {
        running: false,
        pids: Vec::new(),
        can_close: cfg!(target_os = "macos"),
    })
}

#[tauri::command]
pub async fn optimize_close_anki() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let _g = lock();
        if !is_anki_running() {
            return Ok(false);
        }
        let r = close_anki();
        invalidate_opt_caches();
        r
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn optimize_fold_wal(app: AppHandle) -> Result<FoldResult, String> {
    let res = tauri::async_runtime::spawn_blocking(|| -> Result<FoldResult, String> {
        let _g = lock();
        let db = collection::collection_path()?;
        let was_running = ensure_closed_for_write()?;
        let r = fold_wal_impl(&db);
        invalidate_opt_caches();
        let reopened = if was_running { reopen_anki() } else { false };
        r.map(|mut x| {
            x.reopened = reopened;
            x
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    match &res {
        Ok(r) => {
            anki::write_log(
                LOG_ACTION,
                "只折叠 WAL",
                1,
                &format!(
                    "WAL {} → {}{}",
                    human_bytes(r.wal_before),
                    human_bytes(r.wal_after),
                    if r.removed.is_empty() {
                        String::new()
                    } else {
                        format!("，清理 {}", r.removed.join("/"))
                    }
                ),
            );
            let _ = app.emit("deck-refresh", serde_json::json!({}));
        }
        Err(e) => anki::write_log(LOG_ACTION, "只折叠 WAL", 0, &format!("失败：{e}")),
    }
    res
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn optimize_compress(
    app: AppHandle,
    purge_days: Option<u32>,
    merge_models: bool,
    compress_notes: Option<bool>,
    compress_media: Option<bool>,
    media_quality: Option<u8>,
    media_max_edge: Option<u32>,
    backup_media: Option<bool>,
    extract_inline_media: Option<bool>,
    cleanup_empty_notes: Option<bool>,
    cleanup_include_studied: Option<bool>,
    cleanup_orphan: Option<bool>,
    cleanup_duplicate_notes: Option<bool>,
    cleanup_malformed_notes: Option<bool>,
    cleanup_unused_media: Option<bool>,
    cleanup_delete_permanent: Option<bool>,
    cleanup_png_to_webp: Option<bool>,
) -> Result<CompressResult, String> {
    let opts = CompressOptions {
        purge_days,
        merge_models,
        compress_notes: compress_notes.unwrap_or(false),
        compress_media: compress_media.unwrap_or(false),
        media: media_compress::MediaCompressOptions::sanitized(media_quality, media_max_edge, backup_media),
        cleanup: cleanup::CleanupOptions {
            empty_notes: cleanup_empty_notes.unwrap_or(false),
            empty_include_studied: cleanup_include_studied.unwrap_or(false),
            orphan: cleanup_orphan.unwrap_or(false),
            duplicate_notes: cleanup_duplicate_notes.unwrap_or(false),
            malformed_notes: cleanup_malformed_notes.unwrap_or(false),
            unused_media: cleanup_unused_media.unwrap_or(false),
            delete_media_permanent: cleanup_delete_permanent.unwrap_or(false),
            png_to_webp: cleanup_png_to_webp.unwrap_or(false),
        },
        extract_inline_media: extract_inline_media.unwrap_or(false),
    };
    let opts_for_log = opts.clone();
    OPT_CANCEL.store(false, Ordering::SeqCst);
    ANKI_REOPENED.store(false, Ordering::SeqCst);
    LAST_ANKI_POLL_MS.store(0, Ordering::Relaxed);
    let progress_app = app.clone();
    let res = tauri::async_runtime::spawn_blocking(move || -> Result<CompressResult, String> {
        let _g = lock();
        // 压缩期间实时监测「Anki 被重新打开」：发现后立即取消剩余长耗时步骤并释放集合连接
        WATCH_ANKI.store(true, Ordering::SeqCst);
        let _watch = WatchAnkiGuard;
        let db = collection::collection_path()?;
        let root = anki::backup_root();
        let was_running = ensure_closed_for_write()?;
        let r = compress_full_impl(&db, &root, &opts, &OPT_CANCEL, &|phase, done, total, saved, current| {
            let _ = progress_app.emit(
                "optimize-progress",
                serde_json::json!({
                    "phase": phase,
                    "done": done,
                    "total": total,
                    "savedBytes": saved,
                    "current": current,
                }),
            );
        });
        invalidate_opt_caches();
        // 用户已经自己把 Anki 重新打开时不再重复拉起（避免抢焦点 / 双实例等待）
        let reopened = if was_running && !is_anki_running() { reopen_anki() } else { false };
        r.map(|mut x| {
            x.reopened = reopened;
            x
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    let scope = if opts_for_log.merge_models { "深度压缩" } else { "一键压缩" };
    match &res {
        Ok(r) => {
            anki::write_log(
                LOG_ACTION,
                scope,
                r.purged
                    + r.notes_changed as i64
                    + r.media.replaced as i64
                    + r.inline_media.notes_changed as i64
                    + (r.cleanup.empty_notes
                        + r.cleanup.malformed_notes
                        + r.cleanup.duplicate_notes
                        + r.cleanup.orphan_notes
                        + r.cleanup.media_removed_files) as i64,
                &format!(
                    "{} → {}（释放 {}）· 合并类型 {} 组 / 改写 {} 条笔记 · 清理 空{} 异常{} 重复{} 孤立{}/{}/{} · 内联转附件 {} 处/{} 条 · 未引用附件 {} 个 {} · PNG→WebP {} 个 · 笔记内容 {} 条省 {} · 附件图片 {} 个省 {}{} · 备份 {}",
                    human_bytes(r.before),
                    human_bytes(r.after),
                    human_bytes(r.freed),
                    r.merge_groups,
                    r.merged_notes,
                    r.cleanup.empty_notes,
                    r.cleanup.malformed_notes,
                    r.cleanup.duplicate_notes,
                    r.cleanup.orphan_notes,
                    r.cleanup.orphan_cards,
                    r.cleanup.orphan_revlog,
                    r.inline_media.items,
                    r.inline_media.notes_changed,
                    r.cleanup.media_removed_files,
                    human_bytes(r.cleanup.media_removed_bytes),
                    r.cleanup.png_webp_converted,
                    r.notes_changed,
                    human_bytes(r.notes_saved),
                    r.media.replaced,
                    human_bytes(r.media.saved),
                    if r.anki_reopened {
                        "（检测到 Anki 被重新打开，已提前停止；剩余项请关闭 Anki 后重试）"
                    } else if r.media.canceled || r.inline_media.canceled || r.cleanup.media_canceled {
                        "（已取消，部分完成）"
                    } else {
                        ""
                    },
                    r.backup
                ),
            );
            let _ = app.emit("deck-refresh", serde_json::json!({}));
        }
        Err(e) => anki::write_log(LOG_ACTION, scope, 0, &format!("失败：{e}")),
    }
    res
}

#[tauri::command]
pub fn optimize_cancel() {
    OPT_CANCEL.store(true, Ordering::SeqCst);
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct CompressPreview {
    pub content: content::ContentStats,
    pub media: media_compress::MediaPreview,
    pub cleanup: cleanup::CleanupPreview,
    pub inline_media: inline_media::InlinePreview,
}

/// 只读预估：笔记内容压缩收益 + 附件图片抽样重编码估算 + 清理可回收 + 内联附件外置
/// （不写集合、不改附件）。
fn open_snapshot_reader(db_file: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        db_file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("打开快照只读连接失败：{e}"))?;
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

/// 在多个独立只读连接上并行执行预估的四个互不依赖子项，结果与串行执行完全一致。
pub(crate) fn preview_compress_parallel(
    db_file: &Path,
    media_dir: &Path,
    quality: Option<u8>,
    max_edge: Option<u32>,
) -> Result<CompressPreview, String> {
    let c_cleanup = open_snapshot_reader(db_file)?;
    let c_content = open_snapshot_reader(db_file)?;
    let c_inline = open_snapshot_reader(db_file)?;
    let opts = media_compress::MediaCompressOptions::sanitized(quality, max_edge, None);
    std::thread::scope(|s| {
        let h_cleanup = s.spawn(move || cleanup::scan_cleanup_preview(&c_cleanup, media_dir));
        let h_content = s.spawn(move || content::preview_content_in(&c_content));
        let h_inline = s.spawn(move || inline_media::preview_inline_media(&c_inline, media_dir));
        // 媒体候选扫描 / 尺寸读取 / 抽样重编码在当前线程执行（内部另有 I/O 线程池并行尺寸读取）
        let mp = media_compress::preview_media(media_dir, &opts);
        let cp = h_cleanup
            .join()
            .map_err(|_| "清理预估线程异常退出".to_string())?;
        let cst = h_content
            .join()
            .map_err(|_| "内容压缩预估线程异常退出".to_string())?;
        let ip = h_inline
            .join()
            .map_err(|_| "内联附件预估线程异常退出".to_string())?;
        Ok(CompressPreview {
            content: cst?,
            media: mp?,
            cleanup: cp?,
            inline_media: ip?,
        })
    })
}

pub fn preview_compress_impl(quality: Option<u8>, max_edge: Option<u32>) -> Result<CompressPreview, String> {
    let db = collection::collection_path()?;
    let media_dir = db
        .parent()
        .ok_or_else(|| "无法定位集合目录".to_string())?
        .join("collection.media");
    let snap = collection::snapshot()?;
    register_collations(&snap.conn)?;
    if let Some(db_file) = snap.conn.path().map(|p| PathBuf::from(p)) {
        if let Ok(out) = preview_compress_parallel(&db_file, &media_dir, quality, max_edge) {
            return Ok(out);
        }
    }
    // 兜底：无法打开额外只读连接时在原快照连接上串行执行（结果口径相同）
    let cst = content::preview_content_in(&snap.conn)?;
    let opts = media_compress::MediaCompressOptions::sanitized(quality, max_edge, None);
    let mp = media_compress::preview_media(&media_dir, &opts)?;
    let cp = cleanup::scan_cleanup_preview(&snap.conn, &media_dir)?;
    let ip = inline_media::preview_inline_media(&snap.conn, &media_dir)?;
    Ok(CompressPreview { content: cst, media: mp, cleanup: cp, inline_media: ip })
}

// ---------------------------------------------------------------- 预估结果缓存

type PreviewSig = (u64, u128, u64, u128, u128);

fn file_len_mtime(p: &Path) -> (u64, u128) {
    let Ok(m) = fs::metadata(p) else { return (0, 0) };
    let ns = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    (m.len(), ns)
}

fn preview_cache() -> &'static Mutex<std::collections::HashMap<(u8, u32), (PreviewSig, Instant, CompressPreview)>> {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<(u8, u32), (PreviewSig, Instant, CompressPreview)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn current_preview_sig(db: &Path, media_dir: &Path) -> PreviewSig {
    let (ml, mn) = file_len_mtime(db);
    let (wl, wn) = file_len_mtime(&PathBuf::from(format!("{}-wal", db.display())));
    let ( _ , media_ns) = file_len_mtime(media_dir);
    (ml, mn, wl, wn, media_ns)
}

pub fn invalidate_opt_caches() {
    collection::invalidate_snapshot_cache();
    report::invalidate_report_cache();
    preview_cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

#[tauri::command]
pub async fn optimize_preview_compress(
    quality: Option<u8>,
    max_edge: Option<u32>,
) -> Result<CompressPreview, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let db = collection::collection_path()?;
        let media_dir = db
            .parent()
            .ok_or_else(|| "无法定位集合目录".to_string())?
            .join("collection.media");
        let opts = media_compress::MediaCompressOptions::sanitized(quality, max_edge, None);
        let key = (opts.quality, opts.max_edge);
        let sig = current_preview_sig(&db, &media_dir);
        {
            let map = preview_cache().lock().unwrap_or_else(|e| e.into_inner());
            if let Some((cached_sig, born, cached)) = map.get(&key) {
                if *cached_sig == sig && born.elapsed() < Duration::from_secs(45) {
                    return Ok(cached.clone());
                }
            }
        }
        let res = preview_compress_impl(Some(opts.quality), Some(opts.max_edge))?;
        {
            let mut map = preview_cache().lock().unwrap_or_else(|e| e.into_inner());
            if map.len() >= 8 {
                map.clear();
            }
            map.insert(key, (sig, Instant::now(), res.clone()));
        }
        Ok(res)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn optimize_preview_styles() -> Result<StylePreview, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<StylePreview, String> {
        let snap = collection::snapshot()?;
        register_collations(&snap.conn)?;
        preview_styles_impl(&snap.conn)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn optimize_dedupe_styles(app: AppHandle) -> Result<StyleMergeResult, String> {
    let res = tauri::async_runtime::spawn_blocking(|| -> Result<StyleMergeResult, String> {
        let _g = lock();
        let db = collection::collection_path()?;
        let root = anki::backup_root();
        let was_running = ensure_closed_for_write()?;
        let r = style_merge_impl(&db, &root);
        invalidate_opt_caches();
        let reopened = if was_running { reopen_anki() } else { false };
        r.map(|mut x| {
            x.reopened = reopened;
            x
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    match &res {
        Ok(r) => {
            anki::write_log(
                LOG_ACTION,
                "样式去重合并",
                r.merged_notes,
                &format!(
                    "类型 {} → {} · 改写 {} 条笔记 · {} → {}（释放 {}）· 备份 {}",
                    r.before_types,
                    r.after_types,
                    r.merged_notes,
                    human_bytes(r.before),
                    human_bytes(r.after),
                    human_bytes(r.freed),
                    r.backup
                ),
            );
            let _ = app.emit("deck-refresh", serde_json::json!({}));
        }
        Err(e) => anki::write_log(LOG_ACTION, "样式去重合并", 0, &format!("失败：{e}")),
    }
    res
}

#[tauri::command]
pub async fn optimize_preview_media() -> Result<media::MediaReport, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<media::MediaReport, String> {
        let db = collection::collection_path()?;
        let media_dir = db
            .parent()
            .ok_or_else(|| "无法定位集合目录".to_string())?
            .join("collection.media");
        let snap = collection::snapshot()?;
        register_collations(&snap.conn)?;
        let info = media::analyze_media(&snap.conn, &media_dir)?;
        Ok(media::to_report(&info))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn media_export_root() -> PathBuf {
    let root = anki::backup_root();
    if fs::create_dir_all(&root).is_ok() {
        return root;
    }
    let fallback = dirs::home_dir()
        .map(|h| h.join("anki-备份"))
        .unwrap_or_else(|| std::env::temp_dir().join("anki-备份"));
    let _ = fs::create_dir_all(&fallback);
    fallback
}

#[tauri::command]
pub async fn optimize_export_media_csv() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| -> Result<String, String> {
        let db = collection::collection_path()?;
        let media_dir = db
            .parent()
            .ok_or_else(|| "无法定位集合目录".to_string())?
            .join("collection.media");
        let snap = collection::snapshot()?;
        register_collations(&snap.conn)?;
        let info = media::analyze_media(&snap.conn, &media_dir)?;
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        let path = media_export_root().join(format!("media-audit-{stamp}.csv"));
        media::export_media_csv(&info, &path)?;
        Ok(path.display().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn optimize_dedupe_media(app: AppHandle) -> Result<MediaDedupeOutcome, String> {
    let res = tauri::async_runtime::spawn_blocking(|| -> Result<MediaDedupeOutcome, String> {
        let _g = lock();
        let db = collection::collection_path()?;
        let media_dir = db
            .parent()
            .ok_or_else(|| "无法定位集合目录".to_string())?
            .join("collection.media");
        let root = anki::backup_root();
        let was_running = ensure_closed_for_write()?;
        let r = media_dedupe_impl(&db, &media_dir, &root);
        invalidate_opt_caches();
        let reopened = if was_running { reopen_anki() } else { false };
        r.map(|mut x| {
            x.reopened = reopened;
            x
        })
    })
    .await
    .map_err(|e| e.to_string())?;
    match &res {
        Ok(r) => {
            anki::write_log(
                LOG_ACTION,
                "附件去重",
                r.notes as i64,
                &format!(
                    "合并 {} 个重复文件引用 · 涉及 {} 条笔记 · 可回收 {} · 备份 {}",
                    r.files,
                    r.notes,
                    human_bytes(r.dup_bytes),
                    r.backup
                ),
            );
            let _ = app.emit("deck-refresh", serde_json::json!({}));
        }
        Err(e) => anki::write_log(LOG_ACTION, "附件去重", 0, &format!("失败：{e}")),
    }
    res
}

pub(crate) fn open_in_file_manager(target: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = std::process::Command::new("explorer");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(target)
        .spawn()
        .map_err(|e| format!("打开目录失败：{e}"))?;
    Ok(())
}

#[tauri::command]
pub fn open_collection_dir() -> Result<(), String> {
    let db = collection::collection_path()?;
    let dir = db
        .parent()
        .ok_or_else(|| "无法定位集合目录".to_string())?
        .to_path_buf();
    open_in_file_manager(&dir)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod win_path_tests {
    use super::is_anki_process_path;

    #[test]
    fn detects_anki_python_and_launcher_paths() {
        assert!(is_anki_process_path(
            r"c:\users\administrator\appdata\local\ankiprogramfiles\python\cpython-3.13.5-windows-x86_64-none\pythonw.exe"
        ));
        assert!(is_anki_process_path(
            r"c:\users\administrator\appdata\local\programs\anki\anki.exe"
        ));
        assert!(!is_anki_process_path(
            r"c:\users\administrator\appdata\local\programs\python\python313\pythonw.exe"
        ));
        assert!(!is_anki_process_path(r"c:\windows\system32\python.exe"));
    }
}
