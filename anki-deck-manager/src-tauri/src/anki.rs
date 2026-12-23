use crate::collection::{self, Filter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

const ENDPOINT: &str = "http://127.0.0.1:8765";

async fn ac(action: &str, params: Value) -> Result<Value, String> {
    let client = reqwest::Client::new();
    let body = json!({ "action": action, "version": 6, "params": params });
    let resp = client
        .post(ENDPOINT)
        .json(&body)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("无法连接 AnkiConnect（127.0.0.1:8765）：{e}"))?;
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 AnkiConnect 返回失败：{e}"))?;
    if !v["error"].is_null() {
        return Err(v["error"].as_str().unwrap_or("AnkiConnect 调用失败").to_string());
    }
    Ok(v["result"].clone())
}

<<<<<<< HEAD
/// 平台默认备份根目录（相对当前登录用户目录计算，绝不写死用户名）：
/// - macOS：`~/Soft/备份anki`
/// - Windows：`%USERPROFILE%\AnkiBackups\AnkiHub`（纯 ASCII，避开可能被 OneDrive 接管的「文档」）
/// - 其他系统：`~/AnkiBackups/AnkiHub`
/// 取不到用户目录时依次回落到本地数据目录、系统临时目录。
fn platform_default_in(os: &str, home: &Path) -> PathBuf {
    if os == "macos" {
        home.join("Soft").join("备份anki")
    } else {
        home.join("AnkiBackups").join("AnkiHub")
    }
}

fn default_backup_root_for(
    os: &str,
    home: Option<&Path>,
    data_local: Option<&Path>,
    temp: &Path,
) -> PathBuf {
    if let Some(home) = home {
        return platform_default_in(os, home);
    }
    if let Some(data) = data_local {
        return data.join("AnkiHub").join("backups");
    }
    temp.join("AnkiHub-backups")
}

pub(crate) fn default_backup_root() -> PathBuf {
    default_backup_root_for(
        std::env::consts::OS,
        dirs::home_dir().as_deref(),
        dirs::data_local_dir().as_deref(),
        &std::env::temp_dir(),
    )
}

/// 备份目录来源：环境变量 / 应用设置 / 平台默认。
#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum BackupDirSource {
    Env,
    Custom,
    Default,
}

#[derive(Serialize, Clone, Debug)]
pub struct BackupDirInfo {
    pub path: String,
    pub source: BackupDirSource,
    pub default_path: String,
    pub custom_path: Option<String>,
    pub env_path: Option<String>,
    /// 环境变量生效时不允许在界面里修改（它优先级最高）
    pub editable: bool,
}

/// 规范化用户输入的目录：去首尾空白、成对引号（Windows「复制文件地址」会带引号）、
/// 展开开头的 `~`、去掉末尾分隔符。输入为空返回 None。
fn normalize_backup_dir_input(raw: &str, home: Option<&Path>) -> Option<PathBuf> {
    let mut s = raw.trim();
    if s.len() >= 2 {
        let bytes = s.as_bytes();
        let first = bytes[0];
        let last = bytes[bytes.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            s = s[1..s.len() - 1].trim();
        }
    }
    if s.is_empty() {
        return None;
    }
    let expanded = if s == "~" || s == "~/" || s == "~\\" {
        match home {
            Some(h) => h.to_path_buf(),
            None => PathBuf::from(s),
        }
    } else if let Some(rest) = s.strip_prefix("~/").or_else(|| s.strip_prefix("~\\")) {
        match home {
            Some(h) => h.join(rest),
            None => PathBuf::from(s),
        }
    } else {
        PathBuf::from(s)
    };
    let text = expanded.to_string_lossy();
    let trimmed = text.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.ends_with(':') {
        // 根目录（/、C:\）保持原样
        return Some(expanded);
    }
    Some(PathBuf::from(trimmed))
}

/// 解析优先级：环境变量 `ANKIHUB_BACKUP_DIR` > 应用设置 `backup_dir` > 平台默认。
fn resolve_backup_root(
    env_raw: Option<&str>,
    custom_raw: Option<&str>,
    home: Option<&Path>,
    default: &Path,
) -> (PathBuf, BackupDirSource) {
    if let Some(env) = env_raw {
        let trimmed = env.trim();
        if !trimmed.is_empty() {
            return (
                normalize_backup_dir_input(trimmed, home).unwrap_or_else(|| PathBuf::from(trimmed)),
                BackupDirSource::Env,
            );
        }
    }
    if let Some(custom) = custom_raw {
        if let Some(p) = normalize_backup_dir_input(custom, home) {
            return (p, BackupDirSource::Custom);
        }
    }
    (default.to_path_buf(), BackupDirSource::Default)
}

fn resolve_backup_root_current() -> (PathBuf, BackupDirSource) {
    let env_raw = std::env::var("ANKIHUB_BACKUP_DIR").ok();
    let settings = load_settings();
    resolve_backup_root(
        env_raw.as_deref(),
        settings.backup_dir.as_deref(),
        dirs::home_dir().as_deref(),
        &default_backup_root(),
    )
}

/// 当前生效的备份根目录（随时可能因设置变化，不要缓存）。
pub(crate) fn backup_root() -> PathBuf {
    resolve_backup_root_current().0
}

fn backup_dir_info_current() -> BackupDirInfo {
    let env_raw = std::env::var("ANKIHUB_BACKUP_DIR").ok();
    let env_clean = env_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let settings = load_settings();
    let default = default_backup_root();
    let (path, source) = resolve_backup_root(
        env_clean.as_deref(),
        settings.backup_dir.as_deref(),
        dirs::home_dir().as_deref(),
        &default,
    );
    BackupDirInfo {
        path: path.display().to_string(),
        source,
        default_path: default.display().to_string(),
        custom_path: settings.backup_dir.clone(),
        editable: env_clean.is_none(),
        env_path: env_clean,
    }
=======
/// 备份根目录默认放在用户目录下，避免外置盘未挂载导致首次安装即写入失败。
/// 用户可在「备份与日志 / 设置」页手动改路径（保存到 settings.json），
/// 例如指到外置盘与 Anki 笔记库同盘；环境变量 `ANKIHUB_BACKUP_DIR` 优先级最高。
const HOME_BACKUP_ROOT: &str = "~/AnkiBackups/AnkiDeckManager";
/// 可选的旧外置盘路径，仍作为一个快捷切换项提供给用户（非默认）。
const EXTERNAL_BACKUP_ROOT: &str = "/Volumes/SanDis1TB/anki笔记/AnkiDeckManager";

/// 默认备份根目录：优先用户目录，保证首次安装即可写；用户可手动改回外置盘。
fn default_backup_root() -> PathBuf {
    expand_user_path(HOME_BACKUP_ROOT)
}

/// 把用户输入的 `~/...` 展开为绝对路径；其余路径原样返回。
fn expand_user_path(input: &str) -> PathBuf {
    let text = input.trim();
    if text == "~" || text.starts_with("~/") || text.starts_with("~\\") {
        if let Some(home) = dirs::home_dir() {
            let rest = text
                .strip_prefix('~')
                .unwrap_or(text)
                .trim_start_matches(|c| c == '/' || c == '\\');
            return home.join(rest);
        }
    }
    PathBuf::from(text)
}

fn backup_root() -> PathBuf {
    if let Ok(custom) = std::env::var("ANKIHUB_BACKUP_DIR") {
        let custom = custom.trim();
        if !custom.is_empty() {
            return expand_user_path(custom);
        }
    }
    if let Some(custom) = load_settings().backup_root {
        let custom = custom.trim();
        if !custom.is_empty() {
            return expand_user_path(custom);
        }
    }
    default_backup_root()
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
}

fn log_path() -> PathBuf {
    backup_root().join("operations.jsonl")
}

// —— 备份 / 日志保留策略 ——
const DEFAULT_RETENTION_DAYS: u32 = 7;
const MIN_RETENTION_DAYS: u32 = 1;
const MAX_RETENTION_DAYS: u32 = 365;

#[derive(Serialize, Deserialize, Clone)]
struct AppSettings {
    #[serde(default = "default_retention_days")]
    retention_days: u32,
<<<<<<< HEAD
    /// 用户自定义备份目录；为空表示跟随平台默认
    #[serde(default)]
    backup_dir: Option<String>,
=======
    /// 用户手动设置的备份目录；None 表示使用默认（外置盘）路径。
    #[serde(default)]
    backup_root: Option<String>,
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
}

fn default_retention_days() -> u32 {
    DEFAULT_RETENTION_DAYS
}

/// 设置文件位置：不依赖 backup_root()（否则 backup_root 读设置会循环）。
fn settings_path() -> PathBuf {
<<<<<<< HEAD
    if let Some(d) = dirs::config_dir() {
        return d.join("AnkiHub").join("settings.json");
    }
    if let Some(h) = dirs::home_dir() {
        return h.join(".ankihub").join("settings.json");
    }
    std::env::temp_dir().join("ankihub-settings.json")
}

fn load_settings() -> AppSettings {
    let parsed = fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok());
    let (days, backup_dir) = match parsed {
        Some(s) => (
            s.retention_days,
            s.backup_dir
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty()),
        ),
        None => (DEFAULT_RETENTION_DAYS, None),
    };
    AppSettings {
        retention_days: days.clamp(MIN_RETENTION_DAYS, MAX_RETENTION_DAYS),
        backup_dir,
    }
=======
    dirs::config_dir()
        .map(|d| d.join("AnkiHub").join("settings.json"))
        .or_else(|| dirs::home_dir().map(|h| h.join("AnkiHub").join("settings.json")))
        .unwrap_or_else(|| PathBuf::from("settings.json"))
}

fn load_settings() -> AppSettings {
    let mut settings = fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok())
        .unwrap_or(AppSettings {
            retention_days: DEFAULT_RETENTION_DAYS,
            backup_root: None,
        });
    settings.retention_days = settings.retention_days.clamp(MIN_RETENTION_DAYS, MAX_RETENTION_DAYS);
    settings.backup_root = settings
        .backup_root
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty());
    settings
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
}

fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("保存设置失败（{}）：{e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("保存设置失败：{e}"))
}

fn parse_local_ts(text: &str, fmt: &str) -> Option<i64> {
    chrono::NaiveDateTime::parse_from_str(text, fmt)
        .ok()
        .and_then(|n| n.and_local_timezone(chrono::Local).single())
        .map(|d| d.timestamp())
}

fn backup_name_ts(name: &str) -> Option<i64> {
    parse_local_ts(name, "%Y%m%d-%H%M%S")
}

fn dir_size(path: &Path) -> u64 {
    fs::read_dir(path)
        .map(|entries| {
            entries
                .flatten()
                .filter_map(|e| e.metadata().ok())
                .filter(|m| m.is_file())
                .map(|m| m.len())
                .sum()
        })
        .unwrap_or(0)
}

/// 只取文件名前缀的时间戳（兼容 `YYYYMMDD-HHMMSS-2` 这类同秒去重后缀）。
fn stamp_prefix_ts(name: &str) -> Option<i64> {
    if name.len() < 15 {
        return None;
    }
    parse_local_ts(&name[..15], "%Y%m%d-%H%M%S")
}

/// 删除备份根目录下超过保留天数的备份文件夹（仅处理时间戳命名的 AnkiHub 备份目录）；
/// 同时清理 `optimize/` 子目录下体检压缩生成的备份。
fn prune_backups_in(root: &Path, days: u32, now_ts: i64) -> (usize, u64) {
    let cutoff = now_ts - (days as i64) * 86_400;
    let mut removed = 0usize;
    let mut freed = 0u64;
    let Ok(entries) = fs::read_dir(root) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name == "optimize" {
            if let Ok(sub) = fs::read_dir(&path) {
                for sub_entry in sub.flatten() {
                    let sub_path = sub_entry.path();
                    if !sub_path.is_dir() {
                        continue;
                    }
                    let Some(sub_name) = sub_path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    let Some(ts) = stamp_prefix_ts(sub_name) else {
                        continue;
                    };
                    if ts < cutoff {
                        let size = dir_size(&sub_path);
                        if fs::remove_dir_all(&sub_path).is_ok() {
                            removed += 1;
                            freed += size;
                        }
                    }
                }
            }
            continue;
        }
        let Some(ts) = backup_name_ts(name) else {
            continue;
        };
        if ts < cutoff {
            let size = dir_size(&path);
            if fs::remove_dir_all(&path).is_ok() {
                removed += 1;
                freed += size;
            }
        }
    }
    (removed, freed)
}

/// 删除操作日志中超过保留天数的记录，保留无法解析时间的行
fn prune_logs_in(path: &Path, days: u32, now_ts: i64) -> usize {
    let Ok(content) = fs::read_to_string(path) else {
        return 0;
    };
    let cutoff = now_ts - (days as i64) * 86_400;
    let mut kept: Vec<&str> = Vec::new();
    let mut removed = 0usize;
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let keep = serde_json::from_str::<LogEntry>(line)
            .ok()
            .and_then(|e| parse_local_ts(&e.time, "%Y-%m-%d %H:%M:%S"))
            .map(|ts| ts >= cutoff)
            .unwrap_or(true);
        if keep {
            kept.push(line);
        } else {
            removed += 1;
        }
    }
    if removed > 0 {
        let mut out = kept.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        let _ = fs::write(path, out);
    }
    removed
}

fn prune_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// 按当前保留策略清理过期备份与日志，返回（清理备份数，清理日志条数，释放字节数）
pub(crate) fn prune_all() -> (usize, usize, u64) {
    // 多个命令可能同时触发清理（例如启动时并行读取备份与日志），串行执行避免互相覆盖
    let _guard = prune_lock().lock().unwrap_or_else(|e| e.into_inner());
    let days = load_settings().retention_days;
    let now_ts = chrono::Local::now().timestamp();
    let (backups, freed) = prune_backups_in(&backup_root(), days, now_ts);
    let logs = prune_logs_in(&log_path(), days, now_ts);
    (backups, logs, freed)
}

#[derive(Serialize, Clone)]
pub struct RetentionInfo {
    pub days: u32,
    pub default_days: u32,
    pub min_days: u32,
    pub max_days: u32,
}

#[derive(Serialize, Clone)]
pub struct RetentionSaveResult {
    pub days: u32,
    pub removed_backups: usize,
    pub removed_logs: usize,
    pub freed: u64,
}

// —— 备份目录手动设置 ——
#[derive(Serialize, Clone)]
pub struct BackupSettingsInfo {
    pub path: String,
    pub default_path: String,
    pub home_path: String,
    pub app_data_path: String,
    /// 可选的外置盘路径（旧默认），供用户快捷切换；非默认。
    pub external_path: String,
    /// env / custom / default
    pub source: String,
    pub exists: bool,
    pub writable: bool,
    pub error: Option<String>,
    pub env_override: bool,
}

#[derive(Serialize, Clone)]
pub struct BackupSettingsSaveResult {
    pub path: String,
    pub source: String,
    pub exists: bool,
    pub writable: bool,
}

fn env_backup_override() -> bool {
    std::env::var("ANKIHUB_BACKUP_DIR")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
}

/// 只读检查目录是否存在、可写；不会创建目录。
fn backup_root_status(path: &Path) -> (bool, bool, Option<String>) {
    if !path.exists() {
        return (
            false,
            false,
            Some(format!("目录不存在：{}（外置盘可能未挂载）", path.display())),
        );
    }
    if !path.is_dir() {
        return (true, false, Some(format!("路径不是文件夹：{}", path.display())));
    }
    let probe = path.join(format!(".ankihub-write-test-{}", std::process::id()));
    match OpenOptions::new().write(true).create(true).truncate(true).open(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            (true, true, None)
        }
        Err(e) => (true, false, Some(format!("目录不可写：{e}"))),
    }
}

/// 读取当前备份目录及其可用性；目录不可用时也能返回，供界面提供修改入口。
#[tauri::command]
pub fn backup_settings() -> BackupSettingsInfo {
    let path = backup_root();
    let (exists, writable, error) = backup_root_status(&path);
    let env_override = env_backup_override();
    let source = if env_override {
        "env"
    } else if load_settings().backup_root.is_some() {
        "custom"
    } else {
        "default"
    };
    let home = expand_user_path(HOME_BACKUP_ROOT);
    let app_data = dirs::data_dir()
        .map(|d| d.join("AnkiHub").join("backups"))
        .unwrap_or_else(|| home.join("backups"));
    BackupSettingsInfo {
        path: path.display().to_string(),
        default_path: default_backup_root().display().to_string(),
        home_path: home.display().to_string(),
        app_data_path: app_data.display().to_string(),
        external_path: PathBuf::from(EXTERNAL_BACKUP_ROOT).display().to_string(),
        source: source.to_string(),
        exists,
        writable,
        error,
        env_override,
    }
}

/// 手动设置备份目录：会检查/创建目录并验证可写，然后持久化到 settings.json。
#[tauri::command]
pub fn set_backup_dir(path: String) -> Result<BackupSettingsSaveResult, String> {
    let raw = path.trim();
    if raw.is_empty() {
        return Err("备份目录不能为空".into());
    }
    let target = expand_user_path(raw);
    if !target.is_absolute() {
        return Err("请输入绝对路径（例如 /Users/你/AnkiBackups/AnkiDeckManager）".into());
    }
    fs::create_dir_all(&target)
        .map_err(|e| format!("无法创建备份目录 {}：{e}", target.display()))?;
    let (exists, writable, error) = backup_root_status(&target);
    if !writable {
        return Err(error.unwrap_or_else(|| "目录不可写".into()));
    }
    let stored = target.canonicalize().unwrap_or_else(|_| target.clone());
    let mut settings = load_settings();
    settings.backup_root = Some(stored.display().to_string());
    save_settings(&settings)?;
    Ok(BackupSettingsSaveResult {
        path: stored.display().to_string(),
        source: "custom".into(),
        exists,
        writable,
    })
}

/// 清除手动设置，恢复默认外置盘路径（若设置了环境变量仍以环境变量为准）。
#[tauri::command]
pub fn reset_backup_dir() -> Result<BackupSettingsSaveResult, String> {
    let mut settings = load_settings();
    settings.backup_root = None;
    save_settings(&settings)?;
    let path = backup_root();
    let (exists, writable, _) = backup_root_status(&path);
    Ok(BackupSettingsSaveResult {
        path: path.display().to_string(),
        source: (if env_backup_override() { "env" } else { "default" }).into(),
        exists,
        writable,
    })
}

#[derive(Serialize, Clone)]
pub struct ClearResult {
    pub backups: usize,
    pub logs: usize,
    pub freed: u64,
}

/// 读取当前保留天数设置（默认 7 天）
#[tauri::command]
pub fn retention_settings() -> RetentionInfo {
    RetentionInfo {
        days: load_settings().retention_days,
        default_days: DEFAULT_RETENTION_DAYS,
        min_days: MIN_RETENTION_DAYS,
        max_days: MAX_RETENTION_DAYS,
    }
}

/// 保存保留天数并立即清理一次过期备份与日志
#[tauri::command]
pub fn set_retention_days(days: u32) -> Result<RetentionSaveResult, String> {
    if !(MIN_RETENTION_DAYS..=MAX_RETENTION_DAYS).contains(&days) {
        return Err(format!(
            "保留天数需在 {MIN_RETENTION_DAYS}–{MAX_RETENTION_DAYS} 天之间"
        ));
    }
    let mut settings = load_settings();
    settings.retention_days = days;
    save_settings(&settings)?;
    let (removed_backups, removed_logs, freed) = prune_all();
    Ok(RetentionSaveResult {
        days,
        removed_backups,
        removed_logs,
        freed,
    })
}

fn clear_all_in(root: &Path) -> Result<ClearResult, String> {
    let mut backups = 0usize;
    let mut logs = 0usize;
    let mut freed = 0u64;
    if root.exists() {
        let entries = fs::read_dir(root).map_err(|e| format!("读取备份目录失败：{e}"))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                // 体检压缩的备份在 optimize/ 子目录下，按份计数、逐份删除
                if path.file_name().and_then(|n| n.to_str()) == Some("optimize") {
                    if let Ok(sub) = fs::read_dir(&path) {
                        for sub_entry in sub.flatten() {
                            let sub_path = sub_entry.path();
                            if !sub_path.is_dir() {
                                continue;
                            }
                            if sub_path.join("collection.anki2").exists()
                                || sub_path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .and_then(stamp_prefix_ts)
                                    .is_some()
                            {
                                let size = dir_size(&sub_path);
                                fs::remove_dir_all(&sub_path).map_err(|e| {
                                    format!("删除备份失败（{}）：{e}", sub_path.display())
                                })?;
                                backups += 1;
                                freed += size;
                            }
                        }
                    }
                    let _ = fs::remove_dir(&path); // 空目录顺手删掉，失败无妨
                    continue;
                }
                let is_backup = path.join("collection.anki2").exists()
                    || path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(backup_name_ts)
                        .is_some();
                if !is_backup {
                    continue;
                }
                let size = dir_size(&path);
                fs::remove_dir_all(&path)
                    .map_err(|e| format!("删除备份失败（{}）：{e}", path.display()))?;
                backups += 1;
                freed += size;
            } else if path.file_name().and_then(|n| n.to_str()) == Some("operations.jsonl") {
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                let count = fs::read_to_string(&path)
                    .map(|c| c.lines().filter(|l| !l.trim().is_empty()).count())
                    .unwrap_or(0);
                fs::remove_file(&path).map_err(|e| format!("删除操作日志失败：{e}"))?;
                logs = count;
                freed += size;
            }
        }
    }
    Ok(ClearResult { backups, logs, freed })
}

/// 一键清空所有备份与操作日志（保留备份根目录与保留策略设置）
#[tauri::command]
pub async fn clear_all_backups_and_logs() -> Result<ClearResult, String> {
    clear_all_in(&backup_root())
}

#[derive(Serialize, Deserialize, Clone)]
pub struct LogEntry {
    pub time: String,
    pub action: String,
    pub scope: String,
    pub count: i64,
    pub result: String,
}

pub(crate) fn write_log(action: &str, scope: &str, count: i64, result: &str) {
    let path = log_path();
    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
    let entry = LogEntry {
        time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
        action: action.to_string(),
        scope: scope.to_string(),
        count,
        result: result.to_string(),
    };
    if let Ok(line) = serde_json::to_string(&entry) {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn backup_dir() -> Result<PathBuf, String> {
    let src = collection::collection_path()?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let root = backup_root();

    // 目录不存在时尝试创建；创建失败按错误类型给出准确提示，避免把权限问题说成“未挂载”。
    if !root.exists() {
<<<<<<< HEAD
        fs::create_dir_all(&root).map_err(|e| {
            format!(
                "备份目录不可用：{}（目录不存在或无法创建？）· {e}",
                root.display()
            )
        })?;
=======
        if let Err(e) = fs::create_dir_all(&root) {
            let reason = match e.kind() {
                std::io::ErrorKind::PermissionDenied => {
                    "当前用户对该路径没有写入权限"
                }
                std::io::ErrorKind::NotFound => "父目录不存在",
                _ => "无法创建备份目录",
            };
            return Err(format!(
                "备份目录不可用：{}（{}；可在「备份与日志 → 备份目录」手动改路径，或设置 ANKIHUB_BACKUP_DIR）· {e}",
                root.display(),
                reason
            ));
        }
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
    }

    // 目录已存在或刚创建，再校验一次是否真正可写。
    let (_, writable, error) = backup_root_status(&root);
    if !writable {
        return Err(error.unwrap_or_else(|| format!("备份目录不可写：{}", root.display())));
    }

    let dir = root.join(stamp.to_string());
    fs::create_dir_all(&dir).map_err(|e| {
        format!(
<<<<<<< HEAD
            "备份目录不可写：{}（目录只读或权限不足？）· {e}",
            dir.display()
=======
            "备份目录不可写：{}（{}；可在「备份与日志 → 备份目录」手动改路径）· {e}",
            dir.display(),
            match e.kind() {
                std::io::ErrorKind::PermissionDenied => "当前用户对该路径没有写入权限",
                _ => "外置盘是否只读或已断开？",
            }
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
        )
    })?;
    // 主库在 WAL checkpoint 期间会被截断重写：复制到 0 字节或复制中大小变化，
    // 得到的都是一份不能用于回滚的备份。这里同样按「大小稳定 + 非空」判定并退避重试。
    let mut last_err = String::new();
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(120 * attempt as u64));
        }
        match copy_collection_files(&src, &dir) {
            Ok(()) => {
                // 备份成功后按保留策略循环清理旧备份与过期日志，避免备份目录无限膨胀
                let _ = prune_all();
                return Ok(dir);
            }
            Err(e) => {
                last_err = e;
                let _ = fs::remove_dir_all(&dir);
                fs::create_dir_all(&dir).map_err(|e| format!("备份目录不可写：{e}"))?;
            }
        }
    }
    Err(format!("备份失败（已重试 6 次）：{last_err}"))
}

pub(crate) fn copy_collection_files(src: &Path, dir: &Path) -> Result<(), String> {
    let before = fs::metadata(src).map(|m| m.len()).unwrap_or(0);
    if before < 512 {
        return Err("主库正在被重写（0 字节）".into());
    }
    fs::copy(src, dir.join("collection.anki2")).map_err(|e| format!("备份主库失败：{e}"))?;
    let after = fs::metadata(src).map(|m| m.len()).unwrap_or(before);
    if after != before {
        return Err("复制期间主库被改写，备份不完整".into());
    }
    // -wal/-shm 是瞬时文件，checkpoint 时会被删掉；缺失不算失败，主库本身已包含已落盘的数据。
    for suffix in ["-wal", "-shm"] {
        let from = PathBuf::from(format!("{}{}", src.display(), suffix));
        if let Ok(meta) = fs::metadata(&from) {
            if meta.len() > 0 {
                if let Err(e) = fs::copy(&from, dir.join(format!("collection.anki2{suffix}"))) {
                    if e.kind() != std::io::ErrorKind::NotFound {
                        return Err(format!("备份 {suffix} 失败：{e}"));
                    }
                }
            }
        }
    }
    Ok(())
}

fn anki_running() -> bool {
    use std::net::TcpStream;
    "127.0.0.1:8765"
        .parse()
        .ok()
        .and_then(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok())
        .is_some()
}

#[derive(Serialize)]
pub struct Health {
    api_version: i64,
    collection: String,
    deck_count: usize,
}

#[tauri::command]
pub async fn health() -> Result<Health, String> {
    let v = ac("version", json!({})).await?;
    let api_version = v.as_i64().unwrap_or(0);
    let path = collection::collection_path()?;
    let deck_count = tauri::async_runtime::spawn_blocking(|| {
        collection::snapshot()
            .ok()
            .and_then(|s| collection::deck_map(&s).ok())
            .map(|m| m.len())
            .unwrap_or(0)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(Health {
        api_version,
        collection: path.display().to_string(),
        deck_count,
    })
}

#[tauri::command]
pub async fn deck_tree() -> Result<Vec<collection::DeckNode>, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let snap = collection::snapshot()?;
        collection::build_tree(&snap)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct RunResult {
    pub matched: usize,
    pub done: usize,
    pub failed: usize,
    pub error: Option<String>,
}

fn emit_progress(app: &AppHandle, done: usize, total: usize, failed: usize) {
    let _ = app.emit(
        "op-progress",
        json!({ "done": done, "total": total, "failed": failed }),
    );
}

#[tauri::command]
pub async fn run_easy(
    app: AppHandle,
    decks: Vec<String>,
    batch: Option<usize>,
    card_type: Option<String>,
    op: Option<String>,
) -> Result<RunResult, String> {
    if decks.is_empty() {
        return Err("请先选择牌组".into());
    }
    let deck_total = decks.len();
    let card_type = card_type.as_deref().unwrap_or("new");
    let review = card_type == "review";
    let mixed = card_type == "mixed";
    // Easy 适合「这批卡确实太简单」，清到期积压应该用「重置为新卡」：
    // 前者把间隔乘 4 倍、并把 ease=4 写进 revlog；后者只把卡回到未学习队列，不污染评分与记忆曲线。
    // 复习卡默认随机评分：困难 / 良好 / 简单，避免整批都用同一个评分拉偏间隔。
    let random = !mixed && op.as_deref() == Some("random");
    let forget = !mixed && !random && op.as_deref() == Some("forget");
    let filter = if mixed {
        Filter::NewAndDueToday
    } else if review {
        Filter::DueToday
    } else {
        Filter::New
    };
    let scope = if mixed {
        "新卡 + 今日到期复习卡"
    } else if review {
        "今日到期复习卡"
    } else {
        "新卡"
    };
    let action = if mixed {
        "混合处理（新卡 Easy + 复习卡随机）"
    } else if random {
        "批量随机评分（困难/良好/简单）"
    } else if forget {
        "重置为新卡"
    } else {
        "批量标记简单"
    };
    let backup = make_backup().await?;
    let mut progress = |done: usize, total: usize, failed: usize| {
        emit_progress(&app, done, total, failed);
    };
    let result = run_action_core(decks, batch, filter, forget, mixed, random, &mut progress).await?;
    let _ = app.emit("deck-refresh", json!({}));
    let mut detail = format!("成功 {} / 失败 {}", result.done, result.failed);
    if let Some(e) = &result.error {
        detail.push_str(" · ");
        detail.push_str(e);
    }
    if result.matched > 0 {
        detail.push_str(&format!(" · 备份 {}", backup));
    }
    write_log(
        action,
        &format!("{} 个牌组 · {}", deck_total, scope),
        result.done as i64,
        &detail,
    );
    Ok(result)
}

fn deck_terms(decks: &[String]) -> String {
    let ors: Vec<String> = decks.iter().map(|d| deck_query(d)).collect();
    format!("({})", ors.join(" or "))
}

/// 取卡查询统一交给 Anki 自己的搜索语法：`is:due` 用的就是 Anki 的「今天」，
/// 不再由本地快照按 (now - crt)/86400 推算，避免跨时区/rollover 差一天。
fn filter_query(decks: &[String], filter: Filter) -> String {
    let base = deck_terms(decks);
    match filter {
        Filter::New => format!("{base} is:new"),
        Filter::DueToday => format!("{base} is:due -is:learn"),
        Filter::NewAndDueToday => {
            format!("({base} is:new) or ({base} is:due -is:learn)")
        }
        Filter::Learn => format!("{base} is:learn"),
        Filter::Due => format!("{base} is:due"),
        Filter::All => base,
    }
}

async fn find_ids(query: &str) -> Result<Vec<i64>, String> {
    let v = ac("findCards", json!({ "query": query })).await?;
    Ok(v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default())
}

/// 作答前二次校验：只返回「此刻仍满足队列条件」的卡。
/// 若上一批作答后卡片状态已变化（或被手动复习过），这里会把它排除，避免重复计分。
/// 两侧都加括号：查询里可能含 `or`，裸拼会让 `or` 把 cid 限制也绕过。
async fn still_matching(base_query: &str, chunk: &[i64]) -> Result<Vec<i64>, String> {
    let cid = chunk
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(",");
    find_ids(&format!("(cid:{cid}) ({base_query})")).await
}

/// 复习卡随机评分：困难(2) / 良好(3) / 简单(4)，不含「重来」(1)——重来会把卡打回今日队列，等于没清积压。
fn random_ease(seed: &mut u64) -> u8 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    2 + ((*seed >> 33) % 3) as u8
}

/// 取卡改由 Anki 搜索完成（本地快照仍用于牌组树统计与分组移动等离线操作）。
pub async fn run_action_core<F>(
    decks: Vec<String>,
    batch: Option<usize>,
    filter: Filter,
    forget: bool,
    mixed: bool,
    random: bool,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    let batch = batch.unwrap_or(60).clamp(1, 500);
    let query = filter_query(&decks, filter);
    let ids = find_ids(&query).await?;
    let total = ids.len();
    if total == 0 {
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None });
    }
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    // 混合模式给复习卡随机评分，种子取启动时刻，避免每次运行分布完全相同。
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    progress(0, total, 0);
    for chunk in ids.chunks(batch) {
        let live = match still_matching(&query, chunk).await {
            Ok(v) => v,
            // 校验调用本身失败时不阻塞主流程，仍按计划作答，失败会体现在返回值里。
            Err(_) => chunk.to_vec(),
        };
        if live.is_empty() {
            failed += chunk.len();
            if first_err.is_none() {
                first_err = Some("部分卡片已不在目标队列（可能已被手动复习）".to_string());
            }
            progress(done, total, failed);
            continue;
        }
        let ok = if forget {
            match ac("forgetCards", json!({ "cards": live })).await {
                Ok(_) => live.len(),
                Err(e) => {
                    failed += live.len();
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                    0
                }
            }
        } else {
            // 混合模式：新卡按 Easy，复习卡随机（困难/良好/简单）。先在这批卡里区分出新卡。
            let answers: Vec<Value> = if mixed {
                let cid = live
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                let new_ids = match find_ids(&format!("cid:{cid} is:new")).await {
                    Ok(v) => v,
                    Err(e) => {
                        failed += live.len();
                        if first_err.is_none() {
                            first_err = Some(format!("无法区分新卡与复习卡：{e}"));
                        }
                        progress(done, total, failed);
                        continue;
                    }
                };
                live.iter()
                    .map(|id| {
                        let ease = if new_ids.contains(id) { 4 } else { random_ease(&mut seed) };
                        json!({ "cardId": id, "ease": ease })
                    })
                    .collect()
            } else if random {
                live.iter()
                    .map(|id| json!({ "cardId": id, "ease": random_ease(&mut seed) }))
                    .collect()
            } else {
                live.iter()
                    .map(|id| json!({ "cardId": id, "ease": 4 }))
                    .collect()
            };
            match ac("answerCards", json!({ "answers": answers })).await {
                Ok(v) => {
                    let ok = v
                        .as_array()
                        .map(|arr| arr.iter().filter(|x| x.as_bool() == Some(true)).count())
                        .unwrap_or(0);
                    if ok < live.len() && first_err.is_none() {
                        first_err = Some("部分卡片未能作答（可能已不在目标队列）".to_string());
                    }
                    ok
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                    0
                }
            }
        };
        done += ok;
        failed += chunk.len() - ok;
        progress(done, total, failed);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    Ok(RunResult { matched: total, done, failed, error: first_err })
}

#[tauri::command]
pub async fn move_cards(
    app: AppHandle,
    decks: Vec<String>,
    target: String,
    card_type: String,
) -> Result<RunResult, String> {
    let target = target.trim().to_string();
    if decks.is_empty() {
        return Err("请先选择来源牌组".into());
    }
    if target.is_empty() {
        return Err("请填写目标牌组".into());
    }
    // 来源名支持子分组（`父::子`），与目标同名时移动等于原地不动，直接拦掉。
    if decks.iter().any(|d| d.trim() == target) {
        return Err("目标牌组不能是来源牌组本身".into());
    }
    let filter = match card_type.as_str() {
        "learn" => Filter::Learn,
        "due" => Filter::Due,
        "all" => Filter::All,
        _ => Filter::New,
    };
    let deck_total = decks.len();
    let deck_names = decks.clone();
    let ids = tauri::async_runtime::spawn_blocking(move || collection::card_ids(&decks, filter, None))
        .await
        .map_err(|e| e.to_string())??;
    let total = ids.len();
    if total == 0 {
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None });
    }
    let backup = make_backup().await?;
    ac("createDeck", json!({ "deck": target })).await?;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    emit_progress(&app, 0, total, 0);
    for chunk in ids.chunks(500) {
        let cards: Vec<i64> = chunk.to_vec();
        match ac("changeDeck", json!({ "cards": cards, "deck": target })).await {
            Ok(_) => done += chunk.len(),
            Err(e) => {
                failed += chunk.len();
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        emit_progress(&app, done, total, failed);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let _ = app.emit("deck-refresh", json!({}));
    let scope = if deck_total <= 3 {
        format!("{} → {}", deck_names.join("、"), target)
    } else {
        format!(
            "{} 等 {} 个牌组 → {}",
            deck_names.iter().take(3).cloned().collect::<Vec<_>>().join("、"),
            deck_total,
            target
        )
    };
    write_log(
        "分组变更",
        &scope,
        done as i64,
        &format!(
            "成功 {} / 失败 {} · 备份 {}",
            done,
            failed,
            backup
        ),
    );
    Ok(RunResult { matched: total, done, failed, error: first_err })
}

#[tauri::command]
pub async fn delete_decks(
    app: AppHandle,
    decks: Vec<String>,
    cards_too: bool,
) -> Result<String, String> {
    if decks.is_empty() {
        return Err("请先选择要删除的牌组".into());
    }
    // 界面上可能有虚拟父分组（集合里没有对应行），直接交给 AnkiConnect 会报
    // `deck was not found`。这里统一展开成真实牌组名，并按最顶层去重。
    let picked = decks.clone();
    let resolved = tauri::async_runtime::spawn_blocking(move || -> Result<Vec<String>, String> {
        let snap = collection::snapshot()?;
        let mut out: Vec<String> = Vec::new();
        for name in picked.iter() {
            for real in collection::real_top_decks(&snap, name)? {
                if !out.contains(&real) {
                    out.push(real);
                }
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    if resolved.is_empty() {
        return Err("未在 Anki 集合中找到所选牌组".into());
    }
    backup_dir()?;
    ac("deleteDecks", json!({ "decks": resolved, "cardsToo": cards_too })).await?;
    let _ = app.emit("deck-refresh", json!({}));
    write_log("牌组删除", &resolved.join("、"), resolved.len() as i64, "已删除");
    Ok("已删除".into())
}

/// 在线迁移的核心实现：建新牌组 → 逐组移卡 → 全部成功后删除旧牌组。
/// 不做备份、不写日志，由调用方负责，避免 mount / rename 重复实现。
pub async fn rename_online_core<F>(
    old: &str,
    new: &str,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    if old == new {
        return Err("新旧名称相同，无需迁移".into());
    }
    // 界面名称用 `::`，集合里的牌组名用 U+001F；入口统一成内部格式再做前缀比对，
    // 否则嵌套名称（如 `A::B`）永远匹配不到。
    let old_db = collection::db_deck_name(old);
    let new_db = collection::db_deck_name(new);
    if old_db == new_db {
        return Err("新旧名称相同，无需迁移".into());
    }
    let snap = tauri::async_runtime::spawn_blocking({
        let old_db = old_db.clone();
        move || -> Result<(Vec<(String, i64, Vec<i64>)>,), String> {
            let snap = collection::snapshot()?;
            let map = collection::deck_map(&snap)?;
            let prefix = format!("{}\u{1f}", old_db);
            let mut decks = Vec::new();
            for (id, name) in map.iter() {
                if name == &old_db || name.starts_with(&prefix) {
                    let (_, ids) = collection::exact_card_ids(&snap, name)?;
                    decks.push((name.clone(), *id, ids));
                }
            }
            Ok((decks,))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let (decks,) = snap;
    if decks.is_empty() {
        return Err("未找到该牌组".into());
    }

    // 目标名称不能覆盖一个已存在、且不属于本次迁移源的牌组，否则会变成隐式合并。
    let existing: std::collections::HashSet<String> = collection::deck_map(
        &collection::snapshot().map_err(|e| e)?,
    )
    .map_err(|e| e)?
    .into_iter()
    .map(|(_, n)| n)
    .collect();
    let source_names: std::collections::HashSet<String> =
        decks.iter().map(|d| d.0.clone()).collect();
    let target_names: Vec<String> = decks
        .iter()
        .map(|(name, _, _)| {
            let rest = name.strip_prefix(&old_db).unwrap_or("");
            format!("{new_db}{rest}").replace('\u{1f}', "::")
        })
        .collect();
    for name in &target_names {
        let internal = name.replace("::", "\u{1f}");
        if existing.contains(&internal) && !source_names.contains(&internal) {
            return Err(format!("目标名称已存在：{name}"));
        }
    }

    // 1. 依次创建新牌组
    for name in target_names.iter() {
        ac("createDeck", json!({ "deck": name })).await?;
    }
    // 2. 逐牌组移卡
    let total: usize = decks.iter().map(|d| d.2.len()).sum();
    let mut done = 0usize;
    let mut failed = 0usize;
    progress(0, total, 0);
    for (name, _, ids) in decks.iter() {
        if ids.is_empty() {
            continue;
        }
        let rest = name.strip_prefix(&old_db).unwrap_or("");
        let new_name = format!("{new_db}{rest}").replace('\u{1f}', "::");
        for chunk in ids.chunks(500) {
            let cards: Vec<i64> = chunk.to_vec();
            match ac("changeDeck", json!({ "cards": cards, "deck": new_name })).await {
                Ok(_) => done += chunk.len(),
                Err(_) => failed += chunk.len(),
            }
            progress(done, total, failed);
        }
    }
    // 3. 有失败时保留旧牌组，避免丢卡
    if failed > 0 {
        return Err(format!(
            "有 {} 张卡片未能迁移，已保留旧牌组「{}」，请检查后重试",
            failed, old
        ));
    }
    // 4. 删除旧牌组（含子牌组），此时卡片已迁空
    // 只删根牌组；AnkiConnect 会连带删除它的子牌组。
    // 旧名可能是虚拟父分组（集合里没有对应行），先展开成真实牌组再删，
    // 否则会报 deck was not found，留下空壳。
    let delete_names = tauri::async_runtime::spawn_blocking({
        let old = old.to_string();
        move || -> Result<Vec<String>, String> {
            let snap = collection::snapshot()?;
            collection::real_top_decks(&snap, &old)
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if !delete_names.is_empty() {
        ac("deleteDecks", json!({ "decks": delete_names, "cardsToo": true })).await?;
    }
    Ok(RunResult { matched: total, done, failed, error: None })
}

#[tauri::command]
pub async fn rename_online(
    app: AppHandle,
    old: String,
    new: String,
) -> Result<RunResult, String> {
    if old.trim().is_empty() || new.trim().is_empty() {
        return Err("牌组名称不能为空".into());
    }
    let backup = make_backup().await?;
    let mut cb = |d: usize, t: usize, f: usize| emit_progress(&app, d, t, f);
    let result = rename_online_core(old.trim(), new.trim(), &mut cb).await?;
    let _ = app.emit("deck-refresh", json!({}));
    write_log(
        "牌组重命名（在线）",
        &format!("{} → {}", old, new),
        result.done as i64,
        &format!("成功 {} / 失败 {} · 备份 {}", result.done, result.failed, backup),
    );
    Ok(result)
}

fn deck_query(name: &str) -> String {
    format!("deck:\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

async fn source_has_cards(names: &[String]) -> Result<usize, String> {
    let mut remaining = 0usize;
    for name in names {
        let cards = ac("findCards", json!({ "query": deck_query(name) })).await?;
        remaining += cards.as_array().map(|a| a.len()).unwrap_or(0);
    }
    Ok(remaining)
}

/// 把一棵牌组子树整棵挂到另一个分组下；old 只需要给当前完整名，
/// 子牌组会按同名后缀一起迁移，学习进度与 revlog 原样保留。
#[tauri::command]
pub async fn mount_deck(
    app: AppHandle,
    deck: String,
    parent: String,
) -> Result<RunResult, String> {
    let deck = deck.trim().trim_end_matches("::").to_string();
    let parent = parent.trim().trim_end_matches("::").to_string();
    if deck.is_empty() {
        return Err("请先选择要挂载的牌组".into());
    }
    if !parent.is_empty() && (parent == deck || parent.starts_with(&format!("{deck}::"))) {
        return Err("不能把牌组挂到它自己或它的子牌组下面".into());
    }
    let leaf = deck.rsplit("::").next().unwrap_or(&deck);
    let new_name = if parent.is_empty() {
        leaf.to_string()
    } else {
        format!("{parent}::{leaf}")
    };
    if new_name == deck {
        return Err("已经在该分组下，无需挂载".into());
    }
    let backup = make_backup().await?;
    let mut cb = |d: usize, t: usize, f: usize| emit_progress(&app, d, t, f);
    let result = rename_online_core(&deck, &new_name, &mut cb).await?;
    let _ = app.emit("deck-refresh", json!({}));
    write_log(
        "牌组挂载",
        &format!("{} → {}", deck, new_name),
        result.done as i64,
        &format!(
            "成功 {} / 失败 {} · 备份 {}",
            result.done,
            result.failed,
            backup
        ),
    );
    Ok(result)
}

/// 把某个分组（含全部子牌组）下的所有卡片合并到目标牌组，确认源分组已空后再删除原牌组。
pub async fn merge_group_core<F>(
    source: &str,
    target: &str,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    let source = source.trim().trim_end_matches("::").to_string();
    let target = target.trim().trim_end_matches("::").to_string();
    if source.is_empty() || target.is_empty() {
        return Err("源分组和目标牌组不能为空".into());
    }
    if target == source || target.starts_with(&format!("{source}::")) {
        return Err("目标牌组不能是源分组自己或它的子牌组".into());
    }

    let (names, ids) = tauri::async_runtime::spawn_blocking({
        let source = source.clone();
        move || -> Result<(Vec<String>, Vec<i64>), String> {
            let snap = collection::snapshot()?;
            let map = collection::deck_map(&snap)?;
            // 集合内部的牌组名用 \u{1f} 分隔层级，这里统一成内部格式再比对，
            // 否则对「父组::子组」这类嵌套源分组会误报“未找到分组”。
            let source_db = source.replace("::", "\u{1f}");
            let prefix = format!("{}\u{1f}", source_db);
            let mut names: Vec<String> = map
                .into_iter()
                .filter(|(_, n)| n == &source_db || n.starts_with(&prefix))
                .map(|(_, n)| n.replace('\u{1f}', "::"))
                .collect();
            names.sort();
            let ids = collection::card_ids(&[source_db.clone()], Filter::All, None)?;
            Ok((names, ids))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if names.is_empty() {
        return Err(format!("未找到分组「{source}」"));
    }
    let total = ids.len();
    if total == 0 {
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None });
    }

    let backup = make_backup().await?;
    ac("createDeck", json!({ "deck": target })).await?;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    progress(0, total, 0);
    for chunk in ids.chunks(500) {
        let cards: Vec<i64> = chunk.to_vec();
        match ac("changeDeck", json!({ "cards": cards, "deck": target })).await {
            Ok(_) => done += chunk.len(),
            Err(e) => {
                failed += chunk.len();
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        progress(done, total, failed);
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    if failed > 0 {
        let msg = format!(
            "有 {failed} 张卡片未能合并，已保留原分组「{source}」：{}",
            first_err.unwrap_or_else(|| "未知错误".into())
        );
        write_log("整组合并", &format!("{source} → {target}"), done as i64, &msg);
        return Err(msg);
    }

    // 删除前用 AnkiConnect 再查一次源子树，确认没有残留卡片；查询失败则保留原牌组。
    match source_has_cards(&names).await {
        Ok(0) => {}
        Ok(n) => {
            let msg = format!("源分组仍有 {n} 张卡片未迁走，已保留原牌组「{source}」");
            write_log("整组合并", &format!("{source} → {target}"), done as i64, &msg);
            return Err(msg);
        }
        Err(e) => {
            let msg = format!("删除前校验失败，已保留原牌组「{source}」：{e}");
            write_log("整组合并", &format!("{source} → {target}"), done as i64, &msg);
            return Err(msg);
        }
    }

    // 只删源分组根节点；子树由 AnkiConnect 一起删除，避免重复删子牌组报 Deck not found。
    // 源分组可能是虚拟父分组（集合里没有对应行），先展开成真实牌组再删。
    let delete_names = tauri::async_runtime::spawn_blocking({
        let source = source.clone();
        move || -> Result<Vec<String>, String> {
            let snap = collection::snapshot()?;
            collection::real_top_decks(&snap, &source)
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if !delete_names.is_empty() {
        ac("deleteDecks", json!({ "decks": delete_names, "cardsToo": true })).await?;
    }
    write_log(
        "整组合并",
        &format!("{source} → {target}"),
        done as i64,
        &format!(
            "成功 {} / 失败 0 · 删除旧牌组 {} 个 · 备份 {}",
            done,
            names.len(),
            backup
        ),
    );
    Ok(RunResult { matched: total, done, failed: 0, error: None })
}

#[tauri::command]
pub async fn merge_group(
    app: AppHandle,
    source: String,
    target: String,
) -> Result<RunResult, String> {
    let mut cb = |d: usize, t: usize, f: usize| emit_progress(&app, d, t, f);
    let result = merge_group_core(&source, &target, &mut cb).await;
    let _ = app.emit("deck-refresh", json!({}));
    result
}

#[tauri::command]
pub async fn rename_offline(
    app: AppHandle,
    old: String,
    new: String,
) -> Result<String, String> {
    if anki_running() {
        return Err("Anki 正在运行，请先完全退出 Anki 再执行离线改名".into());
    }
    backup_dir()?;
    let db = collection::collection_path()?;
    let old_sep = old.replace("::", "\u{1f}");
    let new_sep = new.replace("::", "\u{1f}");
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let mut conn = rusqlite::Connection::open(&db).map_err(|e| e.to_string())?;
        let mut stmt = conn
            .prepare("SELECT id, name FROM decks")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;
        let mut targets: Vec<(i64, String)> = Vec::new();
        let mut existing = std::collections::HashSet::new();
        for row in rows {
            let (id, name) = row.map_err(|e| e.to_string())?;
            existing.insert(name.clone());
            let prefix = format!("{}\u{1f}", old_sep);
            let new_name = if name == old_sep {
                Some(new_sep.clone())
            } else if name.starts_with(&prefix) {
                Some(format!("{}{}", new_sep, &name[old_sep.len()..]))
            } else {
                None
            };
            if let Some(n) = new_name {
                if existing.contains(&n) || targets.iter().any(|(_, x)| x == &n) {
                    return Err(format!("目标名称已存在：{}", n.replace('\u{1f}', "::")));
                }
                targets.push((id, n));
            }
        }
        drop(stmt);
        if targets.is_empty() {
            return Err("未找到该牌组".into());
        }
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for (id, name) in targets.iter() {
            tx.execute("UPDATE decks SET name = ?1 WHERE id = ?2", rusqlite::params![name, id])
                .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("deck-refresh", json!({}));
    write_log("牌组重命名（离线）", &format!("{} → {}", old, new), 1, "已改名");
    Ok("改名完成，请重新打开 Anki 校验".into())
}

#[derive(Serialize, Clone)]
pub struct BackupInfo {
    pub name: String,
    pub path: String,
    pub created: String,
    pub size: u64,
    pub files: u32,
    pub has_wal: bool,
}

/// 当前备份根目录，供界面展示，避免把路径写死在 UI 文案里。
#[tauri::command]
pub fn backup_root_path() -> String {
    backup_root().display().to_string()
}

/// 备份目录详情：当前路径、来源、平台默认路径、自定义路径（供「备份与日志」页展示）。
#[tauri::command]
pub fn backup_dir_info() -> BackupDirInfo {
    backup_dir_info_current()
}

/// 修改备份目录；传 None 恢复平台默认。校验失败不会写入设置。
#[tauri::command]
pub fn set_backup_dir(path: Option<String>) -> Result<BackupDirInfo, String> {
    let env_set = std::env::var("ANKIHUB_BACKUP_DIR")
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    if env_set {
        return Err("当前备份目录由环境变量 ANKIHUB_BACKUP_DIR 指定，请先移除该变量再修改".into());
    }
    let mut settings = load_settings();
    match path {
        None => {
            settings.backup_dir = None;
        }
        Some(raw) => {
            let home = dirs::home_dir();
            let cleaned = normalize_backup_dir_input(&raw, home.as_deref())
                .ok_or_else(|| "备份目录不能为空".to_string())?;
            if !cleaned.is_absolute() {
                return Err(format!(
                    "请填写绝对路径：{}",
                    cleaned.display()
                ));
            }
            if cleaned.exists() && !cleaned.is_dir() {
                return Err(format!("该路径不是文件夹：{}", cleaned.display()));
            }
            fs::create_dir_all(&cleaned).map_err(|e| {
                format!("备份目录不可用：{}（目录不存在或无法创建？）· {e}", cleaned.display())
            })?;
            let probe = cleaned.join(format!(".ankihub-write-test-{}", std::process::id()));
            fs::write(&probe, b"ok").map_err(|e| {
                format!("备份目录不可写：{}（目录只读或权限不足？）· {e}", cleaned.display())
            })?;
            let _ = fs::remove_file(&probe);
            settings.backup_dir = Some(cleaned.to_string_lossy().to_string());
        }
    }
    save_settings(&settings)?;
    Ok(backup_dir_info_current())
}

/// Windows 上 `canonicalize` 会带 `\\?\` 前缀，资源管理器不认，打开前去掉。
fn explorer_friendly_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// 列出本地整库备份；只读目录元数据，不会覆盖或修改任何备份。
#[tauri::command]
pub async fn backups() -> Result<Vec<BackupInfo>, String> {
    // 打开备份页 / 启动应用时顺带执行一次过期清理
    let _ = prune_all();
    let root = backup_root();
    if !root.exists() {
        return Ok(Vec::new());
    }
    let entries = fs::read_dir(&root).map_err(|e| format!("读取备份目录失败：{e}"))?;
    let mut out = Vec::new();
    let push_backup = |dir: &Path, name: String, out: &mut Vec<BackupInfo>| {
        let mut size = 0u64;
        let mut files = 0u32;
        let mut has_wal = false;
        if let Ok(children) = fs::read_dir(dir) {
            for child in children.flatten() {
                if let Ok(md) = child.metadata() {
                    if md.is_file() {
                        size += md.len();
                        files += 1;
                        if child.file_name().to_string_lossy().ends_with("-wal") {
                            has_wal = true;
                        }
                    }
                }
            }
        }
        if files == 0 {
            return;
        }
        let created = fs::metadata(dir)
            .and_then(|m| m.modified())
            .map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y-%m-%d %H:%M:%S").to_string())
            .unwrap_or_default();
        out.push(BackupInfo {
            name,
            path: dir.display().to_string(),
            created,
            size,
            files,
            has_wal,
        });
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let fname = entry.file_name().to_string_lossy().to_string();
        if fname == "optimize" {
            if let Ok(sub) = fs::read_dir(&path) {
                for sub_entry in sub.flatten() {
                    let sub_path = sub_entry.path();
                    if sub_path.is_dir() {
                        let sub_name = sub_entry.file_name().to_string_lossy().to_string();
                        push_backup(&sub_path, format!("optimize/{sub_name}"), &mut out);
                    }
                }
            }
            continue;
        }
        push_backup(&path, fname, &mut out);
    }
    // 按目录名里的时间戳倒序（optimize/<时间戳> 与顶层 <时间戳> 统一排序）
    out.sort_by(|a, b| {
        let key = |n: &str| n.rsplit('/').next().unwrap_or(n).to_string();
        key(&b.name).cmp(&key(&a.name))
    });
    Ok(out)
}

/// 在系统文件管理器中打开某个备份目录；路径必须位于备份根目录内。
#[tauri::command]
pub fn open_backup_dir(path: String) -> Result<(), String> {
    let root = backup_root();
    let root = root.canonicalize().map_err(|e| {
        let reason = match e.kind() {
            std::io::ErrorKind::PermissionDenied => "当前用户对该路径没有读取权限",
            _ => "备份目录不存在或无法访问",
        };
        format!("备份目录不可用：{}（{}）· {e}", root.display(), reason)
    })?;
    let target = Path::new(&path).canonicalize().map_err(|e| format!("备份目录不存在：{e}"))?;
    if !target.starts_with(&root) || !target.is_dir() {
        return Err("只能打开 AnkiHub 备份目录内的文件夹".into());
    }
    let friendly = explorer_friendly_path(&target);
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = std::process::Command::new("explorer");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(friendly).spawn().map_err(|e| format!("打开备份目录失败：{e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn make_backup() -> Result<String, String> {
    let dir = backup_dir()?;
    write_log("手动备份", "整库", 1, &format!("备份 {}", dir.display()));
    Ok(dir.display().to_string())
}

#[tauri::command]
pub async fn logs(limit: Option<usize>) -> Result<Vec<LogEntry>, String> {
    // 日志读取时同样按保留策略清理过期记录
    let _ = prune_all();
    let limit = limit.unwrap_or(100);
    let path = log_path();
    if !path.exists() {
        return Ok(vec![]);
    }
    let content = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut out: Vec<LogEntry> = content
        .lines()
        .filter_map(|l| serde_json::from_str::<LogEntry>(l).ok())
        .collect();
    if out.len() > limit {
        out = out.split_off(out.len() - limit);
    }
    out.reverse();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ankihub-test-{tag}-{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn platform_default_is_derived_from_home_not_hardcoded_user() {
        let home = Path::new("/home/alice");
        assert_eq!(
            platform_default_in("macos", home),
            PathBuf::from("/home/alice/Soft/备份anki")
        );
        assert_eq!(
            platform_default_in("windows", home),
            PathBuf::from("/home/alice/AnkiBackups/AnkiHub")
        );
        assert_eq!(
            platform_default_in("linux", home),
            PathBuf::from("/home/alice/AnkiBackups/AnkiHub")
        );
        // 取不到用户目录时回落到本地数据目录，再不行用临时目录
        assert_eq!(
            default_backup_root_for("windows", None, Some(home), Path::new("/tmp")),
            PathBuf::from("/home/alice/AnkiHub/backups")
        );
        assert_eq!(
            default_backup_root_for("windows", None, None, Path::new("/tmp")),
            PathBuf::from("/tmp/AnkiHub-backups")
        );
    }

    #[test]
    fn resolve_backup_root_priority_env_over_custom_over_default() {
        let home = Path::new("/home/alice");
        let default = PathBuf::from("/home/alice/Soft/备份anki");
        let (p, s) = resolve_backup_root(Some("/env/dir"), Some("/custom/dir"), Some(home), &default);
        assert_eq!(p, PathBuf::from("/env/dir"));
        assert_eq!(s, BackupDirSource::Env);

        let (p, s) = resolve_backup_root(Some("   "), Some("/custom/dir"), Some(home), &default);
        assert_eq!(p, PathBuf::from("/custom/dir"));
        assert_eq!(s, BackupDirSource::Custom);

        let (p, s) = resolve_backup_root(None, None, Some(home), &default);
        assert_eq!(p, default);
        assert_eq!(s, BackupDirSource::Default);

        // 空白自定义值视同未设置
        let (p, s) = resolve_backup_root(None, Some("  "), Some(home), &default);
        assert_eq!(p, default);
        assert_eq!(s, BackupDirSource::Default);
    }

    #[test]
    fn normalize_backup_dir_handles_quotes_tilde_and_trailing_sep() {
        let home = Path::new("/home/alice");
        assert_eq!(normalize_backup_dir_input("   ", Some(home)), None);
        assert_eq!(normalize_backup_dir_input("\"\"", Some(home)), None);
        assert_eq!(
            normalize_backup_dir_input("  \"/data/backup/\"  ", Some(home)),
            Some(PathBuf::from("/data/backup"))
        );
        assert_eq!(
            normalize_backup_dir_input("~/Soft/备份anki/", Some(home)),
            Some(PathBuf::from("/home/alice/Soft/备份anki"))
        );
        assert_eq!(
            normalize_backup_dir_input("~", Some(home)),
            Some(PathBuf::from("/home/alice"))
        );
        // 根目录不能被剥成空路径
        assert_eq!(
            normalize_backup_dir_input("/", Some(home)),
            Some(PathBuf::from("/"))
        );
    }

    #[test]
    fn settings_default_without_backup_dir_does_not_auto_bind_path() {
        let parsed: AppSettings = serde_json::from_str(r#"{"retention_days":3}"#).unwrap();
        assert_eq!(parsed.retention_days, 3);
        assert_eq!(parsed.backup_dir, None);
        let parsed: AppSettings =
            serde_json::from_str(r#"{"retention_days":7,"backup_dir":"/data/bk"}"#).unwrap();
        assert_eq!(parsed.backup_dir.as_deref(), Some("/data/bk"));
    }

    #[test]
    fn prune_backups_removes_only_expired_timestamp_dirs() {
        let root = temp_dir("prune-backups");
        let now = chrono::Local::now();
        let old = now - chrono::TimeDelta::try_days(10).unwrap();
        let recent = now - chrono::TimeDelta::try_days(2).unwrap();
        let old_dir = root.join(old.format("%Y%m%d-%H%M%S").to_string());
        let recent_dir = root.join(recent.format("%Y%m%d-%H%M%S").to_string());
        let other_dir = root.join("manual-folder");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&recent_dir).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        fs::write(old_dir.join("collection.anki2"), vec![0u8; 128]).unwrap();
        fs::write(recent_dir.join("collection.anki2"), vec![0u8; 64]).unwrap();

        let (removed, freed) = prune_backups_in(&root, 7, now.timestamp());
        assert_eq!(removed, 1);
        assert_eq!(freed, 128);
        assert!(!old_dir.exists());
        assert!(recent_dir.exists());
        assert!(other_dir.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_backups_handles_optimize_subdir() {
        let root = temp_dir("prune-optimize");
        let now = chrono::Local::now();
        let old = now - chrono::TimeDelta::try_days(10).unwrap();
        let recent = now - chrono::TimeDelta::try_days(1).unwrap();
        let opt = root.join("optimize");
        let old_dir = opt.join(format!("{}-2", old.format("%Y%m%d-%H%M%S")));
        let recent_dir = opt.join(recent.format("%Y%m%d-%H%M%S").to_string());
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&recent_dir).unwrap();
        fs::write(old_dir.join("collection.anki2"), vec![0u8; 96]).unwrap();
        fs::write(recent_dir.join("collection.anki2"), vec![0u8; 16]).unwrap();
        fs::write(opt.join("media-audit-20261201-000000.csv"), b"a,b").unwrap();

        let (removed, freed) = prune_backups_in(&root, 7, now.timestamp());
        assert_eq!(removed, 1);
        assert_eq!(freed, 96);
        assert!(!old_dir.exists());
        assert!(recent_dir.exists());
        assert!(opt.join("media-audit-20261201-000000.csv").exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_all_removes_optimize_backups() {
        let root = temp_dir("clear-optimize");
        let opt = root.join("optimize");
        let a = opt.join("20261218-100000");
        let b = opt.join("20261219-100000-2");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("collection.anki2"), vec![0u8; 40]).unwrap();
        fs::write(b.join("collection.anki2"), vec![0u8; 8]).unwrap();

        let r = clear_all_in(&root).unwrap();
        assert_eq!(r.backups, 2);
        assert_eq!(r.freed, 48);
        assert!(!a.exists());
        assert!(!b.exists());
        assert!(!opt.exists());
        assert!(root.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_all_removes_backups_and_logs_only() {
        let root = temp_dir("clear-all");
        let backup_a = root.join("20261218-100000");
        let backup_b = root.join("20261219-100000");
        let other = root.join("keep-me");
        fs::create_dir_all(&backup_a).unwrap();
        fs::create_dir_all(&backup_b).unwrap();
        fs::create_dir_all(&other).unwrap();
        fs::write(backup_a.join("collection.anki2"), vec![0u8; 32]).unwrap();
        fs::write(backup_b.join("collection.anki2"), vec![0u8; 64]).unwrap();
        fs::write(other.join("note.txt"), b"keep").unwrap();
        let log = root.join("operations.jsonl");
        fs::write(&log, "{\"a\":1}\n{\"a\":2}\n").unwrap();

        let r = clear_all_in(&root).unwrap();
        assert_eq!(r.backups, 2);
        assert_eq!(r.logs, 2);
        assert_eq!(r.freed, 32 + 64 + 16);
        assert!(!backup_a.exists());
        assert!(!backup_b.exists());
        assert!(!log.exists());
        assert!(other.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_logs_keeps_recent_and_unparsable_lines() {
        let root = temp_dir("prune-logs");
        let path = root.join("operations.jsonl");
        let now = chrono::Local::now();
        let old = now - chrono::TimeDelta::try_days(10).unwrap();
        let recent = now - chrono::TimeDelta::try_days(1).unwrap();
        let lines = [
            serde_json::to_string(&LogEntry {
                time: old.format("%Y-%m-%d %H:%M:%S").to_string(),
                action: "旧操作".into(),
                scope: "整库".into(),
                count: 1,
                result: "成功".into(),
            })
            .unwrap(),
            serde_json::to_string(&LogEntry {
                time: recent.format("%Y-%m-%d %H:%M:%S").to_string(),
                action: "新操作".into(),
                scope: "整库".into(),
                count: 2,
                result: "成功".into(),
            })
            .unwrap(),
            "not-json".to_string(),
        ];
        fs::write(&path, lines.join("\n") + "\n").unwrap();

        let removed = prune_logs_in(&path, 7, now.timestamp());
        assert_eq!(removed, 1);
        let left = fs::read_to_string(&path).unwrap();
        assert!(!left.contains("旧操作"));
        assert!(left.contains("新操作"));
        assert!(left.contains("not-json"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn expand_user_path_expands_tilde() {
        let home = dirs::home_dir().expect("home dir should exist in tests");
        assert_eq!(
            expand_user_path("~/AnkiBackups/AnkiDeckManager"),
            home.join("AnkiBackups/AnkiDeckManager")
        );
        assert_eq!(
            expand_user_path("  /tmp/ankihub  "),
            PathBuf::from("/tmp/ankihub")
        );
    }

    #[test]
    fn backup_root_status_detects_missing_and_writable() {
        let root = temp_dir("backup-status");
        let missing = root.join("missing");
        let (exists, writable, err) = backup_root_status(&missing);
        assert!(!exists);
        assert!(!writable);
        assert!(err.is_some());

        let (exists, writable, err) = backup_root_status(&root);
        assert!(exists);
        assert!(writable);
        assert!(err.is_none());
        let _ = fs::remove_dir_all(&root);
    }
}
