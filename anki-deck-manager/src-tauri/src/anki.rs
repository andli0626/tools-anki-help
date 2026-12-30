use crate::collection::{self, Filter};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// 读取 AnkiConnect 插件配置中的监听地址/端口。
/// 用户或其它工具可能把 AnkiConnect 端口从默认 8765 改成别的值（如 18768），
/// 硬编码 8765 会导致 Windows / macOS 上所有依赖 AnkiConnect 的功能都连不上。
fn parse_ankiconnect_addr(config_text: &str) -> Option<(String, u16)> {
    let v: Value = serde_json::from_str(config_text).ok()?;
    let host = v
        .get("webBindAddress")
        .and_then(|x| x.as_str())
        .unwrap_or("127.0.0.1")
        .trim()
        .to_string();
    let port = v
        .get("webBindPort")
        .and_then(|x| {
            x.as_u64()
                .map(|p| p as u16)
                .or_else(|| x.as_str().and_then(|s| s.trim().parse::<u16>().ok()))
        })
        .unwrap_or(8765);
    Some((host, port))
}

/// 当前生效的 AnkiConnect 连接地址（host, port），依次读取 Anki2/addons21/2055492159/config.json，失败回退 127.0.0.1:8765。
pub(crate) fn ankiconnect_addr() -> (String, u16) {
    let parsed = dirs::data_dir()
        .map(|d| d.join("Anki2").join("addons21").join("2055492159").join("config.json"))
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|text| parse_ankiconnect_addr(&text));
    let (mut host, port) = parsed.unwrap_or_else(|| ("127.0.0.1".into(), 8765));
    if host.is_empty() || host == "0.0.0.0" || host == "::" || host.eq_ignore_ascii_case("localhost") {
        host = "127.0.0.1".into();
    }
    (host, port)
}

/// 用于 TCP 探测的 `host:port` 形式。
pub(crate) fn ankiconnect_connect_addr() -> String {
    let (host, port) = ankiconnect_addr();
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// AnkiConnect HTTP 端点；环境变量 `ANKIHUB_ANKICONNECT_URL` 可覆盖（测试用）。
pub(crate) fn ankiconnect_endpoint() -> String {
    std::env::var("ANKIHUB_ANKICONNECT_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("http://{}", ankiconnect_connect_addr()))
}

/// 全局共享 AnkiConnect HTTP 客户端：复用 keep-alive TCP 连接池，避免每次调用都新建 Client/TCP 握手。
/// 超时统一放在每次请求上设置（普通 30s / 探测 1.5s / 同步 600s）。
fn http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .pool_max_idle_per_host(8)
                .build()
                .expect("创建共享 AnkiConnect HTTP 客户端失败")
        })
        .clone()
}

pub(crate) async fn ac(action: &str, params: Value) -> Result<Value, String> {
    ac_with_timeout(action, params, Duration::from_secs(30)).await
}

pub(crate) async fn ac_with_timeout(
    action: &str,
    params: Value,
    timeout: Duration,
) -> Result<Value, String> {
    let body = json!({ "action": action, "version": 6, "params": params });
    let endpoint = ankiconnect_endpoint();
    let resp = http_client()
        .post(&endpoint)
        .json(&body)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| format!("无法连接 AnkiConnect（{endpoint}）：{e}"))?;
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 AnkiConnect 返回失败：{e}"))?;
    if !v["error"].is_null() {
        return Err(v["error"].as_str().unwrap_or("AnkiConnect 调用失败").to_string());
    }
    Ok(v["result"].clone())
}

/// 解析 AnkiConnect `multi` 单项返回值：AnkiConnect 外层 error 为 null，
/// 单项失败时该项是 `{"result": null, "error": "..."}`，成功时该项直接是原始 result。
fn parse_multi_item(item: &Value) -> Result<Value, String> {
    if let Some(obj) = item.as_object() {
        if let Some(err) = obj.get("error").filter(|e| !e.is_null()) {
            return Err(err.as_str().unwrap_or("AnkiConnect 调用失败").to_string());
        }
        if obj.contains_key("result") {
            return Ok(obj.get("result").cloned().unwrap_or(Value::Null));
        }
    }
    Ok(item.clone())
}

/// 批量调用 AnkiConnect `multi`：按 20 个 action 一包发送，显著减少多类型样式写入等场景的 HTTP 往返。
///
/// 安全约束（仅用于幂等写操作，如 updateModelStyling / updateModelTemplates / changeDeck / createDeck）：
/// - 只有「外层调用失败」（网络错误、外层 error 非空、结果长度不符，如不支持 multi）才回退逐项 `ac`；
/// - 单项自身报错直接以 `Err` 交给调用方处理，绝不整包重发已成功项。
pub(crate) async fn ac_multi_idempotent(
    actions: &[(String, Value)],
) -> Vec<Result<Value, String>> {
    const CHUNK: usize = 20;
    let mut out: Vec<Result<Value, String>> = Vec::with_capacity(actions.len());
    for batch in actions.chunks(CHUNK) {
        let inner: Vec<Value> = batch
            .iter()
            .map(|(a, p)| json!({ "action": a, "version": 6, "params": p }))
            .collect();
        let body = json!({ "action": "multi", "version": 6, "params": { "actions": inner } });
        let endpoint = ankiconnect_endpoint();
        let resp = http_client()
            .post(&endpoint)
            .json(&body)
            .timeout(Duration::from_secs(120))
            .send()
            .await;
        let mut batch_results: Option<Vec<Result<Value, String>>> = None;
        if let Ok(r) = resp {
            if let Ok(v) = r.json::<Value>().await {
                if v["error"].is_null() {
                    if let Some(arr) = v["result"].as_array() {
                        if arr.len() == batch.len() {
                            batch_results = Some(arr.iter().map(parse_multi_item).collect());
                        }
                    }
                }
            }
        }
        match batch_results {
            Some(mut br) => out.append(&mut br),
            None => {
                // 外层失败回退逐项调用（幂等操作安全重发）
                for (a, p) in batch {
                    out.push(ac(a, p.clone()).await);
                }
            }
        }
    }
    out
}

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
}

fn log_path() -> PathBuf {
    backup_root().join("operations.jsonl")
}

// —— 备份 / 日志保留策略 ——
/// 备份按份数保留：默认最多保留最近 3 份，超出后自动删除最早的备份
const DEFAULT_BACKUP_KEEP: u32 = 3;
const MIN_BACKUP_KEEP: u32 = 1;
const MAX_BACKUP_KEEP: u32 = 50;
/// 操作日志按天数保留
const DEFAULT_RETENTION_DAYS: u32 = 7;
const MIN_RETENTION_DAYS: u32 = 1;
const MAX_RETENTION_DAYS: u32 = 365;
/// 笔记样式备份按份数保留：默认最多保留最近 5 份（1–20）
pub(crate) const DEFAULT_STYLE_BACKUP_KEEP: u32 = 5;
pub(crate) const MIN_STYLE_BACKUP_KEEP: u32 = 1;
pub(crate) const MAX_STYLE_BACKUP_KEEP: u32 = 20;

/// 三方自建同步服务常用配置（绝不保存密码）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct ThirdPartyProfile {
    pub id: String,
    pub name: String,
    pub url: String,
    pub username: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub updated_at: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct AppSettings {
    /// 操作日志保留天数（旧字段，继续用于日志清理）
    #[serde(default = "default_retention_days")]
    retention_days: u32,
    /// 备份最多保留份数
    #[serde(default = "default_backup_keep")]
    backup_keep_count: u32,
    /// 用户自定义备份目录；为空表示跟随平台默认
    #[serde(default)]
    backup_dir: Option<String>,
    /// 三方自建服务常用配置列表
    #[serde(default)]
    pub(crate) third_party_profiles: Vec<ThirdPartyProfile>,
    /// 笔记样式：默认样式资产 id（为空表示使用 manifest 默认 paper-sheet-v2）
    #[serde(default)]
    pub(crate) default_style_asset_id: Option<String>,
    /// 笔记样式：按资产 id 保存的微调文档（稀疏参数，默认值不写入；结构由 `styles::tweak::TweakDoc` 解释，
    /// 这里用 JSON 值存放以避免 `anki.rs` 反向依赖 `styles` 模块——无界面示例只编译 `anki.rs`）
    #[serde(default)]
    pub(crate) style_tweaks: std::collections::BTreeMap<String, serde_json::Value>,
    /// 笔记样式：样式备份保留份数（1–20，默认 5）
    #[serde(default = "default_style_backup_keep")]
    pub(crate) style_backup_keep_count: u32,
    /// 三方自建服务内置默认配置是否已补齐过一次（老设置文件缺省为 false，启动后补齐并置 true）
    #[serde(default)]
    pub(crate) builtin_sync_defaults_seeded: bool,
    /// 技能同步发布：anki-card-generator 技能仓库目录（为空表示自动探测默认位置）
    #[serde(default)]
    pub(crate) skill_dir: Option<String>,
    /// 笔记样式：最近一次成功替换（漂移守护：记录当时目标 md5 与时间）
    #[serde(default)]
    pub(crate) last_style_apply: Option<serde_json::Value>,
    /// 笔记样式：历史兼容层开关（`{ "enabled": bool, "version": u32 }`，缺省开启；结构由 `styles::compat` 解释）
    #[serde(default)]
    pub(crate) style_compat_layer: Option<serde_json::Value>,
}

fn default_style_backup_keep() -> u32 {
    DEFAULT_STYLE_BACKUP_KEEP
}

fn default_retention_days() -> u32 {
    DEFAULT_RETENTION_DAYS
}

fn default_backup_keep() -> u32 {
    DEFAULT_BACKUP_KEEP
}

/// 设置文件所在目录（供同步辅助脚本、凭证快照文件定位）。
pub(crate) fn settings_dir() -> PathBuf {
    settings_path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir)
}

/// 设置文件位置：不依赖 backup_root()（否则 backup_root 读设置会循环）。
fn settings_path() -> PathBuf {
    if let Ok(d) = std::env::var("ANKIHUB_SETTINGS_DIR") {
        if !d.trim().is_empty() {
            return PathBuf::from(d).join("settings.json");
        }
    }
    if let Some(d) = dirs::config_dir() {
        return d.join("AnkiHub").join("settings.json");
    }
    if let Some(h) = dirs::home_dir() {
        return h.join(".ankihub").join("settings.json");
    }
    std::env::temp_dir().join("ankihub-settings.json")
}

pub(crate) fn load_settings() -> AppSettings {
    let parsed = fs::read_to_string(settings_path())
        .ok()
        .and_then(|s| serde_json::from_str::<AppSettings>(&s).ok());
    let (days, keep_count, backup_dir, third_party, style_default, style_tweaks, style_keep, builtin_seeded, skill_dir, last_style_apply, style_compat_layer) =
        match parsed {
            Some(s) => (
                s.retention_days,
                s.backup_keep_count,
                s.backup_dir
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
                s.third_party_profiles,
                s.default_style_asset_id
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
                s.style_tweaks,
                s.style_backup_keep_count,
                s.builtin_sync_defaults_seeded,
                s.skill_dir
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty()),
                s.last_style_apply,
                s.style_compat_layer,
            ),
            None => (
                DEFAULT_RETENTION_DAYS,
                DEFAULT_BACKUP_KEEP,
                None,
                Vec::new(),
                None,
                std::collections::BTreeMap::new(),
                DEFAULT_STYLE_BACKUP_KEEP,
                false,
                None,
                None,
                None,
            ),
        };
    let out = AppSettings {
        retention_days: days.clamp(MIN_RETENTION_DAYS, MAX_RETENTION_DAYS),
        backup_keep_count: keep_count.clamp(MIN_BACKUP_KEEP, MAX_BACKUP_KEEP),
        backup_dir,
        third_party_profiles: third_party,
        default_style_asset_id: style_default,
        style_tweaks,
        style_backup_keep_count: style_keep.clamp(MIN_STYLE_BACKUP_KEEP, MAX_STYLE_BACKUP_KEEP),
        builtin_sync_defaults_seeded: builtin_seeded,
        skill_dir,
        last_style_apply,
        style_compat_layer,
    };
    out
}

pub(crate) fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("保存设置失败（{}）：{e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(&path, text).map_err(|e| format!("保存设置失败：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// 通过 AnkiConnect 让当前运行的 Anki 同步到其当前配置的目标服务（三类目标通用）。
/// 长超时 600s，集合忙碌自动重试；不自动选择全量上传/下载方向。
pub(crate) async fn sync_via_ankiconnect() -> Result<Value, String> {
    let client = http_client();
    let endpoint = ankiconnect_endpoint();
    let start = std::time::Instant::now();
    let mut attempt = 0usize;
    loop {
        attempt += 1;
        let body = json!({ "action": "sync", "version": 6, "params": {} });
        let send = client
            .post(&endpoint)
            .json(&body)
            .timeout(Duration::from_secs(600))
            .send()
            .await;
        let resp = match send {
            Ok(r) => r,
            Err(e) => {
                return Err(format!(
                    "调用 AnkiConnect 同步失败：{e}。请确认 Anki 正在运行（若 Anki 正在弹出全量同步确认窗口，请先处理后再试）"
                ));
            }
        };
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("解析 AnkiConnect 同步返回失败：{e}"))?;
        if v["error"].is_null() {
            let r = &v["result"];
            let msg = if r.is_null() {
                "同步调用完成（Anki 未返回明细，可查看 Anki 右下角同步状态）".to_string()
            } else {
                format!(
                    "Anki 同步完成：集合 {:?}，媒体 {:?}",
                    r.get("collectionComplete").unwrap_or(&Value::Null),
                    r.get("mediaComplete").unwrap_or(&Value::Null)
                )
            };
            return Ok(json!({
                "ok": true,
                "message": msg,
                "output": format!("{msg}\n目标：Anki 当前同步服务\n耗时：{:.1}s，尝试次数：{attempt}", start.elapsed().as_secs_f64()),
                "elapsed_ms": start.elapsed().as_millis() as u64,
                "attempts": attempt,
                "result": r.clone(),
            }));
        }
        let err = v["error"].as_str().unwrap_or("AnkiConnect 同步失败").to_string();
        let busy = err.contains("collection operation is active")
            || err.contains("Please wait")
            || err.contains("正在同步")
            || err.contains("Collection is busy");
        if busy && attempt < 6 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        }
        return Err(sync_failure_message(&err));
    }
}

/// AnkiConnect 新版 `sync` 在 Anki 有打开的浏览/编辑窗口（卡片浏览器、添加卡片、编辑当前）时
/// 会直接拒绝执行并返回 `Close editors before changing collection lifecycle.`；
/// 这类错误需要把处理办法明确告诉用户，而不是把英文原文直接抛出去。
fn is_editor_conflict_error(err: &str) -> bool {
    let low = err.to_lowercase();
    low.contains("close editors before changing collection lifecycle")
        || low.contains("close the affected editor")
        || low.contains("editorconflict")
}

fn sync_failure_message(err: &str) -> String {
    if is_editor_conflict_error(err) {
        return "同步未完成：Anki 当前有打开的浏览/编辑窗口（如卡片浏览器、添加卡片、编辑当前）。请先关闭这些 Anki 窗口，再点「重试同步」；已写入的样式不受影响，无需重做".to_string();
    }
    let hint = if err.to_lowercase().contains("full")
        || err.contains("全量")
        || err.contains("choose")
        || err.contains("方向")
    {
        "（检测到可能需要全量同步或方向确认：请到 Anki 窗口选择「从服务器下载」或「上传本机」后再点同步，AnkiHub 不会自动覆盖任一端）"
    } else {
        ""
    };
    format!("同步未完成：{err}{hint}")
}

fn is_unsupported_action_error(err: &str) -> bool {
    err.to_lowercase().contains("unsupported action")
}

/// 替换前整库备份：优先让 Anki 自己 `createBackup` 生成原生备份；
/// 当前 AnkiConnect 版本没有该 action（返回 `unsupported action`）时，自动回退为
/// 把 collection.anki2（含 WAL）复制到 `fallback_dir`，返回给前端展示的备份说明。
pub(crate) async fn create_anki_backup(label: &str, fallback_dir: &Path) -> Result<String, String> {
    match ac("createBackup", json!({ "backupName": label })).await {
        Ok(v) => Ok(v
            .as_str()
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{v}"))),
        Err(e) if is_unsupported_action_error(&e) => {
            let dir = fallback_dir.to_path_buf();
            tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
                let src = collection::collection_path()?;
                fs::create_dir_all(&dir)
                    .map_err(|e| format!("创建整库快照目录失败（{}）：{e}", dir.display()))?;
                let mut last_err = String::new();
                for attempt in 0..6 {
                    if attempt > 0 {
                        std::thread::sleep(Duration::from_millis(120 * attempt as u64));
                    }
                    match copy_collection_files(&src, &dir) {
                        Ok(()) => {
                            return Ok(format!(
                                "整库快照 {}（当前 AnkiConnect 不支持 createBackup，已自动回退）",
                                dir.display()
                            ))
                        }
                        Err(err) => {
                            last_err = err;
                            for f in ["collection.anki2", "collection.anki2-wal", "collection.anki2-shm"] {
                                let _ = fs::remove_file(dir.join(f));
                            }
                        }
                    }
                }
                Err(format!("生成整库快照失败（已重试 6 次）：{last_err}"))
            })
            .await
            .map_err(|e| e.to_string())?
        }
        Err(e) => Err(e),
    }
}

/// 手动/重试触发一次 Anki 同步（样式替换失败后可关闭 Anki 编辑窗口再点重试）。
#[tauri::command]
pub async fn anki_sync_now() -> Result<Value, String> {
    sync_via_ankiconnect().await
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

/// 递归统计目录内文件总字节（不跟随符号链接）。
fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            total += dir_size(&entry.path());
        } else if file_type.is_file() {
            if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

/// 只取文件名前缀的时间戳（兼容 `YYYYMMDD-HHMMSS-2` 这类同秒去重后缀）。
fn stamp_prefix_ts(name: &str) -> Option<i64> {
    if name.len() < 15 {
        return None;
    }
    parse_local_ts(&name[..15], "%Y%m%d-%H%M%S")
}

/// 备份目录排序键：（时间戳，同秒去重序号）。无后缀视为 1，`-2` 视为 2，越新越大。
fn backup_stamp_key(name: &str) -> Option<(i64, u32)> {
    let ts = stamp_prefix_ts(name)?;
    let seq = name
        .get(15..)
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| *n >= 2)
        .unwrap_or(1);
    Some((ts, seq))
}

/// 按份数保留备份：把根目录下的时间戳备份目录与 `optimize/` 下的时间戳备份目录
/// 合并计数，按时间从新到旧保留最新 `keep` 份，其余整目录删除。
/// 仅处理时间戳命名的 AnkiHub 备份目录，其他文件夹与 `optimize/` 下的文件不动。
fn prune_backups_in(root: &Path, keep: u32) -> (usize, u64) {
    let Ok(entries) = fs::read_dir(root) else {
        return (0, 0);
    };
    let mut candidates: Vec<(PathBuf, (i64, u32))> = Vec::new();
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
                    if let Some(key) = backup_stamp_key(sub_name) {
                        candidates.push((sub_path, key));
                    }
                }
            }
            continue;
        }
        if let Some(key) = backup_stamp_key(name) {
            candidates.push((path, key));
        }
    }
    candidates.sort_by(|a, b| b.1.cmp(&a.1));
    let mut removed = 0usize;
    let mut freed = 0u64;
    for (path, _) in candidates.into_iter().skip(keep as usize) {
        let size = dir_size(&path);
        if fs::remove_dir_all(&path).is_ok() {
            removed += 1;
            freed += size;
        }
    }
    // optimize/ 里的备份清空后，空目录顺手删掉；仍有其他文件时保留
    let opt_dir = root.join("optimize");
    if opt_dir.is_dir() {
        let is_empty = fs::read_dir(&opt_dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if is_empty {
            let _ = fs::remove_dir(&opt_dir);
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

/// 按当前保留策略清理备份与日志，返回（清理备份数，清理日志条数，释放字节数）
pub(crate) fn prune_all() -> (usize, usize, u64) {
    // 多个命令可能同时触发清理（例如启动时并行读取备份与日志），串行执行避免互相覆盖
    let _guard = prune_lock().lock().unwrap_or_else(|e| e.into_inner());
    let settings = load_settings();
    let now_ts = chrono::Local::now().timestamp();
    let (backups, freed) = prune_backups_in(&backup_root(), settings.backup_keep_count);
    let logs = prune_logs_in(&log_path(), settings.retention_days, now_ts);
    (backups, logs, freed)
}

#[derive(Serialize, Clone)]
pub struct RetentionInfo {
    pub keep_count: u32,
    pub default_keep_count: u32,
    pub min_keep_count: u32,
    pub max_keep_count: u32,
    pub days: u32,
    pub default_days: u32,
    pub min_days: u32,
    pub max_days: u32,
}

#[derive(Serialize, Clone)]
pub struct RetentionSaveResult {
    pub keep_count: u32,
    pub days: u32,
    pub removed_backups: usize,
    pub removed_logs: usize,
    pub freed: u64,
}

#[derive(Serialize, Clone)]
pub struct ClearResult {
    pub backups: usize,
    pub logs: usize,
    pub freed: u64,
}

/// 读取当前保留策略：备份份数（默认 3 份）+ 操作日志天数（默认 7 天）
#[tauri::command]
pub fn retention_settings() -> RetentionInfo {
    let settings = load_settings();
    RetentionInfo {
        keep_count: settings.backup_keep_count,
        default_keep_count: DEFAULT_BACKUP_KEEP,
        min_keep_count: MIN_BACKUP_KEEP,
        max_keep_count: MAX_BACKUP_KEEP,
        days: settings.retention_days,
        default_days: DEFAULT_RETENTION_DAYS,
        min_days: MIN_RETENTION_DAYS,
        max_days: MAX_RETENTION_DAYS,
    }
}

/// 保存备份保留份数并立即清理一次超出份数的旧备份
#[tauri::command]
pub fn set_backup_keep_count(count: u32) -> Result<RetentionSaveResult, String> {
    if !(MIN_BACKUP_KEEP..=MAX_BACKUP_KEEP).contains(&count) {
        return Err(format!(
            "备份保留份数需在 {MIN_BACKUP_KEEP}–{MAX_BACKUP_KEEP} 份之间"
        ));
    }
    let mut settings = load_settings();
    settings.backup_keep_count = count;
    save_settings(&settings)?;
    prune_and_report(settings.backup_keep_count, settings.retention_days)
}

/// 保存操作日志保留天数并立即清理一次过期日志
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
    prune_and_report(settings.backup_keep_count, settings.retention_days)
}

fn prune_and_report(keep_count: u32, days: u32) -> Result<RetentionSaveResult, String> {
    let (removed_backups, removed_logs, freed) = prune_all();
    Ok(RetentionSaveResult {
        keep_count,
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

pub(crate) fn backup_dir() -> Result<PathBuf, String> {
    let src = collection::collection_path()?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let root = backup_root();
    if !root.exists() {
        fs::create_dir_all(&root).map_err(|e| {
            format!(
                "备份目录不可用：{}（目录不存在或无法创建？）· {e}",
                root.display()
            )
        })?;
    }
    let dir = root.join(stamp.to_string());
    fs::create_dir_all(&dir).map_err(|e| {
        format!(
            "备份目录不可写：{}（目录只读或权限不足？）· {e}",
            dir.display()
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
    ankiconnect_connect_addr()
        .parse()
        .ok()
        .and_then(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).ok())
        .is_some()
}

#[derive(Serialize)]
pub struct Health {
    api_version: i64,
    collection: String,
    endpoint: String,
}

/// 连接健康检查：只调 AnkiConnect `version` 并返回集合路径，
/// 不生成集合快照（快照在 Anki 持有数据库锁时可能阻塞，导致「未连接」状态一直不更新）。
#[tauri::command]
pub async fn health() -> Result<Health, String> {
    let v = ac("version", json!({})).await?;
    let api_version = v.as_i64().unwrap_or(0);
    let path = collection::collection_path()?;
    Ok(Health {
        api_version,
        collection: path.display().to_string(),
        endpoint: ankiconnect_connect_addr(),
    })
}

/// 轻量探测 AnkiConnect 是否可用：只调 `version`（1.5s 超时），不生成集合快照，供界面轮询连接状态。
#[tauri::command]
pub async fn ankiconnect_ping() -> Result<i64, String> {
    let endpoint = ankiconnect_endpoint();
    let body = json!({ "action": "version", "version": 6 });
    let resp = http_client()
        .post(&endpoint)
        .json(&body)
        .timeout(Duration::from_millis(1500))
        .send()
        .await
        .map_err(|e| format!("无法连接 AnkiConnect（{endpoint}）：{e}"))?;
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("解析 AnkiConnect 返回失败：{e}"))?;
    if !v["error"].is_null() {
        return Err(v["error"].as_str().unwrap_or("AnkiConnect 调用失败").to_string());
    }
    Ok(v["result"].as_i64().unwrap_or(0))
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
    /// 本次因「自动跳过今日已排期卡片」而未纳入处理的卡片数（非今日新增或关闭跳过时恒为 0）。
    #[serde(default)]
    pub skipped: usize,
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
    min_days: Option<u32>,
    max_days: Option<u32>,
    reset_interval: Option<bool>,
    spread_mode: Option<String>,
    today_added_scope: Option<String>,
    skip_today_spread: Option<bool>,
) -> Result<RunResult, String> {
    let card_type = card_type.as_deref().unwrap_or("new");
    if !matches!(card_type, "new" | "review" | "review_all" | "mixed" | "today_added") {
        return Err(format!("未知的处理对象：{card_type}"));
    }
    let today_added = card_type == "today_added";
    // 今日新增：全部模式允许 decks 为空（全库 added:1），custom 模式必须非空；校验在备份与写操作前完成。
    let today_added_all = if today_added {
        parse_today_added_scope(today_added_scope.as_deref(), &decks)?
    } else {
        false
    };
    if !today_added && decks.is_empty() {
        return Err("请先选择牌组".into());
    }
    let review_all = card_type == "review_all";
    let mixed = card_type == "mixed";
    let review = card_type == "review";
    // 随机排期：走 Anki 原生 setDueDate（与「更改到期日」同一语义），写新卡/复习卡的不同周期。
    let spread = !mixed && op.as_deref() == Some("spread");
    if review_all && !spread {
        return Err(
            "「全部复习卡」仅支持随机排期，避免误改未来复习计划；评分 / 重置请选择「今日到期复习卡」"
                .into(),
        );
    }
    if today_added && !spread {
        return Err("「今日新增卡片」仅支持随机排期，避免误改评分与学习记录；如需评分请选择其他处理对象".into());
    }
    // 参数校验放在备份与任何写操作之前：非法输入不备份、不动卡。
    let spread_cfg = if spread {
        let min = min_days.unwrap_or(1);
        let max = max_days.unwrap_or(30);
        validate_spread_range(min, max)?;
        let mode = parse_spread_mode(spread_mode.as_deref())?;
        Some((min, max, reset_interval.unwrap_or(false), mode))
    } else {
        None
    };
    // Easy 适合「这批卡确实太简单」，清到期积压应该用「重置为新卡」：
    // 前者把间隔乘 4 倍、并把 ease=4 写进 revlog；后者只把卡回到未学习队列，不污染评分与记忆曲线。
    // 复习卡默认随机评分：困难 / 良好 / 简单，避免整批都用同一个评分拉偏间隔。
    let random = !mixed && !spread && op.as_deref() == Some("random");
    let forget = !mixed && !spread && !random && op.as_deref() == Some("forget");
    let filter = if today_added {
        Filter::TodayAdded
    } else if mixed {
        Filter::NewAndDueToday
    } else if review_all {
        Filter::ReviewAll
    } else if review {
        Filter::DueToday
    } else {
        Filter::New
    };
    let scope = if today_added {
        "今日新增卡片"
    } else if mixed {
        "新卡 + 今日到期复习卡"
    } else if review_all {
        "全部复习卡"
    } else if review {
        "今日到期复习卡"
    } else {
        "新卡"
    };
    let action = if today_added {
        "随机排期（今日新增卡片）"
    } else if mixed {
        "混合处理（新卡 Easy + 复习卡随机）"
    } else if spread {
        "随机排期（随机学习周期）"
    } else if random {
        "批量随机评分（困难/良好/简单）"
    } else if forget {
        "重置为新卡"
    } else {
        "批量标记简单"
    };
    let core_decks = if today_added && today_added_all {
        Vec::new()
    } else {
        decks.clone()
    };
    let custom_deck_count = core_decks.len();
    let backup = make_backup().await?;
    let mut progress = |done: usize, total: usize, failed: usize| {
        emit_progress(&app, done, total, failed);
    };
    // 今日新增随机排期：默认自动跳过本机台账里今日已排期成功的卡片（只跳过，不改其到期日）。
    let skip_today_done = today_added && spread && skip_today_spread.unwrap_or(true);
    let spread_day_key = if today_added && spread {
        current_today_added_day_key().await
    } else {
        String::new()
    };
    let exclude_done = if skip_today_done {
        let path = today_added_ledger_path();
        let key = spread_day_key.clone();
        Some(
            tokio::task::spawn_blocking(move || read_spread_ledger_at(&path, &key))
                .await
                .unwrap_or_default(),
        )
    } else {
        None
    };
    let mut ledger_warn: Option<String> = None;
    let result = if let Some((min, max, reset, mode)) = spread_cfg {
        let outcome = run_spread_filtered_core(
            core_decks, batch, filter, min, max, reset, mode, exclude_done.as_ref(), &mut progress,
        )
        .await?;
        // 无论本次是否开启跳过，都把本次成功排期的卡并入今日台账（并集），方便后续开启跳过时不重复。
        if !outcome.succeeded_ids.is_empty() {
            let path = today_added_ledger_path();
            let key = spread_day_key.clone();
            let ids = outcome.succeeded_ids.clone();
            match tokio::task::spawn_blocking(move || merge_into_spread_ledger_at(&path, &key, &ids)).await {
                Ok(Ok(_)) => {}
                Ok(Err(e)) => ledger_warn = Some(format!("已排期名单写入失败（不影响本次排期结果）：{e}")),
                Err(e) => ledger_warn = Some(format!("已排期名单写入任务异常：{e}")),
            }
        }
        outcome.result
    } else {
        run_action_core(core_decks, batch, filter, forget, mixed, random, &mut progress).await?
    };
    collection::invalidate_snapshot_cache();
    let _ = app.emit("deck-refresh", json!({}));
    let mut detail = format!("成功 {} / 失败 {}", result.done, result.failed);
    if today_added && spread {
        detail.push_str(&format!(
            " · 本次待排 {} 张 · 跳过今日已排 {} 张",
            result.matched, result.skipped
        ));
    }
    if let Some(w) = &ledger_warn {
        detail.push_str(" · ");
        detail.push_str(w);
    }
    if let Some(e) = &result.error {
        detail.push_str(" · ");
        detail.push_str(e);
    }
    if result.matched > 0 {
        detail.push_str(&format!(" · 备份 {}", backup));
    }
    let mut log_scope = if today_added && today_added_all {
        format!("全部今日卡片（全库）· {scope}")
    } else {
        format!("{custom_deck_count} 个牌组 · {scope}")
    };
    if let Some((min, max, reset, mode)) = spread_cfg {
        log_scope.push_str(&format!(
            " · {}–{} 天 · {}",
            min,
            max,
            match mode {
                SpreadMode::Random => "均匀随机",
                SpreadMode::Balanced => "均衡铺开",
            }
        ));
        if reset && filter != Filter::New {
            log_scope.push_str(" · 重置间隔");
        }
    }
    if today_added && spread && skip_today_done {
        log_scope.push_str(&format!(" · 自动跳过已排期 {}", result.skipped));
    }
    write_log(action, &log_scope, result.done as i64, &detail);
    Ok(result)
}

/// 解析「今日新增」目标范围：返回 true 表示全部今日卡片（全库，不过滤牌组），false 表示指定目标牌组。
/// 默认（未传或 "all"）为全部今日卡片；仅当明确传 "custom" 时才要求目标牌组非空。
fn parse_today_added_scope(scope: Option<&str>, decks: &[String]) -> Result<bool, String> {
    match scope.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("all") => Ok(true),
        Some("custom") => {
            let has_named = decks.iter().any(|d| !d.trim().trim_end_matches("::").is_empty());
            if !has_named {
                return Err("请选择今日新增卡片的目标牌组".into());
            }
            Ok(false)
        }
        Some(other) => Err(format!("未知的今日新增目标范围：{other}")),
    }
}

/// 只读查询当前目标范围下的今日新增卡片数，供前端徽标与预估精确显示。
/// `pool`：`None` / `"all"` 为全部今日新增（`added:1 -is:suspended -is:buried`）；
/// `"future_review"` 为「今日新增中当前未来到期的复习卡」（用于从今日新增生成今日复习的可抽池预估）。
#[tauri::command]
pub async fn find_today_added_count(
    decks: Option<Vec<String>>,
    pool: Option<String>,
) -> Result<usize, String> {
    let list = decks.unwrap_or_default();
    let cleaned: Vec<String> = list
        .into_iter()
        .map(|d| d.trim().trim_end_matches("::").to_string())
        .filter(|d| !d.is_empty())
        .collect();
    let from_today_added_pool = match pool.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("all") => false,
        Some("future_review") => true,
        Some(other) => return Err(format!("未知的今日新增计数口径：{other}")),
    };
    let query = if from_today_added_pool {
        today_added_draw_pool_query(&cleaned)
    } else {
        filter_query(&cleaned, Filter::TodayAdded)
    };
    let ids = find_ids(&query).await?;
    Ok(ids.len())
}

// ===== 今日新增随机排期：本机「已排期跳过名单」（不写 Anki 标签、不改笔记字段）=====

const TODAY_ADDED_LEDGER_FILE: &str = "today-added-spread-ledger.json";

#[derive(Serialize, Deserialize)]
struct TodayAddedLedgerFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    day_key: String,
    #[serde(default)]
    card_ids: Vec<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodayAddedSpreadPreview {
    /// 当前范围内全部今日新增（排除暂停/埋藏）的精确张数。
    pub total: usize,
    /// 本次会被自动跳过的「今日已排期」卡片张数（关闭跳过时为 0）。
    pub skipped: usize,
    /// 本次实际待排期张数。
    pub remaining: usize,
    /// 今日已排期跳过名单中累计记录的卡片 ID 总数。
    pub recorded_total: usize,
}

fn today_added_ledger_path() -> PathBuf {
    settings_dir().join(TODAY_ADDED_LEDGER_FILE)
}

/// 与 Anki `added:1` 对齐的调度日 key：按切日点（默认凌晨 4 点）取当天调度日的本地日期字符串。
fn compute_today_added_day_key() -> String {
    if let Ok(snap) = collection::snapshot() {
        let start_ms = collection::day_start_ms(&snap.conn);
        if let Some(dt) = chrono::DateTime::from_timestamp_millis(start_ms) {
            return dt.with_timezone(&chrono::Local).date_naive().to_string();
        }
    }
    chrono::Local::now().date_naive().to_string()
}

async fn current_today_added_day_key() -> String {
    tokio::task::spawn_blocking(compute_today_added_day_key)
        .await
        .unwrap_or_else(|_| chrono::Local::now().date_naive().to_string())
}

/// 读取指定调度日的已排期 ID 集合；文件不存在、跨天或内容损坏时安全回退为空集。
fn read_spread_ledger_at(path: &Path, day_key: &str) -> std::collections::BTreeSet<i64> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<TodayAddedLedgerFile>(&s).ok())
        .filter(|f| f.day_key == day_key)
        .map(|f| f.card_ids.into_iter().collect())
        .unwrap_or_default()
}

/// 原子写入指定调度日的已排期 ID 集合（先写临时文件再 rename）；空集合直接删除旧文件避免残留。
fn write_spread_ledger_at(
    path: &Path,
    day_key: &str,
    ids: &std::collections::BTreeSet<i64>,
) -> Result<(), String> {
    if ids.is_empty() {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("清理已排期名单失败：{e}")),
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建名单目录失败：{e}"))?;
    }
    let payload = TodayAddedLedgerFile {
        version: 1,
        day_key: day_key.to_string(),
        card_ids: ids.iter().copied().collect(),
    };
    let text = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text).map_err(|e| format!("写入已排期名单失败：{e}"))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("保存已排期名单失败：{e}")
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn merge_into_spread_ledger_at(
    path: &Path,
    day_key: &str,
    add_ids: &[i64],
) -> Result<usize, String> {
    if add_ids.is_empty() {
        return Ok(read_spread_ledger_at(path, day_key).len());
    }
    let mut set = read_spread_ledger_at(path, day_key);
    for id in add_ids {
        set.insert(*id);
    }
    write_spread_ledger_at(path, day_key, &set)?;
    Ok(set.len())
}

fn clean_deck_list(decks: Option<Vec<String>>) -> Vec<String> {
    decks
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.trim().trim_end_matches("::").to_string())
        .filter(|d| !d.is_empty())
        .collect()
}

async fn compute_spread_preview_at(
    cleaned: Vec<String>,
    is_all: bool,
    skip_done: bool,
    ledger_file: &Path,
    day_key: &str,
) -> Result<TodayAddedSpreadPreview, String> {
    let ids = if !is_all && cleaned.is_empty() {
        Vec::new()
    } else {
        find_ids(&filter_query(&cleaned, Filter::TodayAdded)).await?
    };
    let total = ids.len();
    let done_set = read_spread_ledger_at(ledger_file, day_key);
    let skipped = if skip_done {
        ids.iter().filter(|id| done_set.contains(id)).count()
    } else {
        0
    };
    Ok(TodayAddedSpreadPreview {
        total,
        skipped,
        remaining: total.saturating_sub(skipped),
        recorded_total: done_set.len(),
    })
}

/// 只读查询「今日新增随机排期」当前范围的待排预估：总今日新增、本次自动跳过、本次实际待排与台账累计记录数。
#[tauri::command]
pub async fn find_today_added_spread_preview(
    decks: Option<Vec<String>>,
    scope: Option<String>,
    skip_done: Option<bool>,
) -> Result<TodayAddedSpreadPreview, String> {
    let cleaned = clean_deck_list(decks);
    let custom_empty = scope.as_deref().map(str::trim) == Some("custom") && cleaned.is_empty();
    let is_all = if custom_empty {
        false
    } else {
        parse_today_added_scope(scope.as_deref(), &cleaned)?
    };
    let day_key = current_today_added_day_key().await;
    let ledger_file = today_added_ledger_path();
    compute_spread_preview_at(cleaned, is_all, skip_done.unwrap_or(true), &ledger_file, &day_key).await
}

/// 把当前范围内「已排到未来日期的今日新增复习卡」（即升级前已手动排期过的那批卡）补记进今日跳过名单。
/// 只写本机名单文件，不修改任何卡片的到期日或标签；返回补记后今日名单累计总数。
#[tauri::command]
pub async fn mark_future_today_added_spread(
    decks: Option<Vec<String>>,
    scope: Option<String>,
) -> Result<usize, String> {
    let cleaned = clean_deck_list(decks);
    let is_all = parse_today_added_scope(scope.as_deref(), &cleaned)?;
    let effective_decks = if is_all { Vec::new() } else { cleaned };
    let query = today_added_draw_pool_query(&effective_decks);
    let ids = find_ids(&query).await?;
    let day_key = current_today_added_day_key().await;
    let ledger_file = today_added_ledger_path();
    tokio::task::spawn_blocking(move || merge_into_spread_ledger_at(&ledger_file, &day_key, &ids))
        .await
        .map_err(|e| format!("写入跳过名单任务失败：{e}"))?
}

/// 清空本机今日已排期跳过名单（不改动任何卡片到期日）。
#[tauri::command]
pub async fn clear_today_added_spread_ledger() -> Result<(), String> {
    let path = today_added_ledger_path();
    tokio::task::spawn_blocking(move || write_spread_ledger_at(&path, "", &std::collections::BTreeSet::new()))
        .await
        .map_err(|e| format!("清空跳过名单任务失败：{e}"))?
}

fn validate_draw_today_count(count: u32) -> Result<(), String> {
    if !(1..=1000).contains(&count) {
        return Err("今日抽卡数量需为 1–1000 的整数".into());
    }
    Ok(())
}

// ===== 生成今日复习卡片：抽中卡片的当前间隔分档规则 =====
const DRAW_RECENT_NOTE_DAYS: u32 = 30;
const DRAW_YEAR_NOTE_DAYS: u32 = 365;
const DRAW_RECENT_MAX_IVL: i64 = 30;
const DRAW_MID_INTERVAL_DAYS: i64 = 180;
const DRAW_OLD_IVL_CAP: i64 = 180;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DrawNoteTier {
    /// 笔记新增 ≤30 天
    Recent,
    /// 笔记新增 31–364 天
    Mid,
    /// 笔记新增 ≥365 天
    Old,
}

fn draw_note_tier(is_recent: bool, within_year: bool) -> DrawNoteTier {
    if is_recent {
        DrawNoteTier::Recent
    } else if within_year {
        DrawNoteTier::Mid
    } else {
        DrawNoteTier::Old
    }
}

/// 纯函数：根据分档查询集合，计算需要对哪些抽中卡设置新 `ivl`。
/// - Recent：仅当前 `ivl > 30` 的卡改为 1–30 天随机（原间隔已在 1–30 天则保留）
/// - Mid：全部设为 180 天
/// - Old：仅当前 `ivl > 180` 的卡压到 180 天（更短的历史周期保留）
fn plan_draw_interval_changes(
    live: &[i64],
    recent: &std::collections::HashSet<i64>,
    within_year: &std::collections::HashSet<i64>,
    over30: &std::collections::HashSet<i64>,
    over180: &std::collections::HashSet<i64>,
    seed: &mut u64,
) -> Vec<(i64, i64)> {
    let mut changes = Vec::new();
    for &card in live {
        let tier = draw_note_tier(recent.contains(&card), within_year.contains(&card));
        let new_ivl = match tier {
            DrawNoteTier::Recent => {
                if over30.contains(&card) {
                    Some(1 + (next_rand(seed) % DRAW_RECENT_MAX_IVL as u64) as i64)
                } else {
                    None
                }
            }
            DrawNoteTier::Mid => Some(DRAW_MID_INTERVAL_DAYS),
            DrawNoteTier::Old => {
                if over180.contains(&card) {
                    Some(DRAW_OLD_IVL_CAP)
                } else {
                    None
                }
            }
        };
        if let Some(ivl) = new_ivl {
            changes.push((card, ivl));
        }
    }
    changes
}

/// 查询本批卡片的新增时间分档与当前间隔超限集合，生成需要写的 `(card_id, new_ivl)`。
async fn compute_draw_interval_changes(
    live: &[i64],
    seed: &mut u64,
) -> Result<Vec<(i64, i64)>, String> {
    if live.is_empty() {
        return Ok(Vec::new());
    }
    let cid = live
        .iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let recent: std::collections::HashSet<i64> = find_ids(&format!(
        "(cid:{cid}) added:{DRAW_RECENT_NOTE_DAYS}"
    ))
    .await?
    .into_iter()
    .collect();
    let within_year: std::collections::HashSet<i64> = find_ids(&format!(
        "(cid:{cid}) added:{DRAW_YEAR_NOTE_DAYS}"
    ))
    .await?
    .into_iter()
    .collect();
    let over30: std::collections::HashSet<i64> = find_ids(&format!(
        "(cid:{cid}) added:{DRAW_RECENT_NOTE_DAYS} prop:ivl>{DRAW_RECENT_MAX_IVL}"
    ))
    .await?
    .into_iter()
    .collect();
    let over180: std::collections::HashSet<i64> = find_ids(&format!(
        "(cid:{cid}) prop:ivl>{DRAW_MID_INTERVAL_DAYS}"
    ))
    .await?
    .into_iter()
    .collect();
    Ok(plan_draw_interval_changes(
        live,
        &recent,
        &within_year,
        &over30,
        &over180,
        seed,
    ))
}

fn interval_set_ok(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.first().map(|x| x.as_bool() == Some(true)).unwrap_or(false),
        Value::Bool(b) => *b,
        _ => false,
    }
}

/// 批量设置卡片当前间隔：AnkiConnect `setSpecificValueOfCard(card, keys=["ivl"], newValues=[N], warning_check=true)`。
/// 写操作幂等（同一卡写同一值），通过 `ac_multi_idempotent` 每 20 个打包并在外层失败时逐项回退。
async fn apply_interval_changes(changes: &[(i64, i64)]) -> (usize, usize, Option<String>) {
    if changes.is_empty() {
        return (0, 0, None);
    }
    let actions: Vec<(String, Value)> = changes
        .iter()
        .map(|(card, ivl)| {
            (
                "setSpecificValueOfCard".to_string(),
                json!({
                    "card": card,
                    "keys": ["ivl"],
                    "newValues": [ivl],
                    "warning_check": true
                }),
            )
        })
        .collect();
    let results = ac_multi_idempotent(&actions).await;
    let mut ok = 0usize;
    let mut fail = 0usize;
    let mut first_err: Option<String> = None;
    for (res, (card, ivl)) in results.into_iter().zip(changes.iter()) {
        match res {
            Ok(v) if interval_set_ok(&v) => ok += 1,
            Ok(v) => {
                fail += 1;
                if first_err.is_none() {
                    first_err = Some(format!("卡片 {card} 设置间隔 {ivl} 天被 Anki 拒绝：{v}"));
                }
            }
            Err(e) => {
                fail += 1;
                if first_err.is_none() {
                    first_err = Some(format!("卡片 {card} 设置间隔 {ivl} 天失败：{e}"));
                }
            }
        }
    }
    (ok, fail, first_err)
}

/// 从 ids 中随机抽取 n 张（部分 Fisher–Yates，O(n)）；n 大于可用数时返回全部。
/// 同 seed 结果可复现，便于单测。
fn pick_random_ids(ids: &[i64], n: usize, seed: u64) -> Vec<i64> {
    if n == 0 || ids.is_empty() {
        return Vec::new();
    }
    let mut pool = ids.to_vec();
    let take = n.min(pool.len());
    let mut s = seed | 1;
    for i in 0..take {
        let j = i + (next_rand(&mut s) as usize) % (pool.len() - i);
        pool.swap(i, j);
    }
    pool.truncate(take);
    pool
}

/// 生成今日复习卡片：从目标牌组的未来复习卡中随机抽 count 张，到期日改为今天。
/// 走 Anki 原生 setDueDate(days="0")，并按笔记新增时间分档调整当前间隔，不写 revlog、不清复习历史。
#[tauri::command]
pub async fn draw_today(
    app: AppHandle,
    decks: Vec<String>,
    count: Option<u32>,
    per_deck: Option<bool>,
    from_today_added: Option<bool>,
    today_added_scope: Option<String>,
) -> Result<RunResult, String> {
    let from_ta = from_today_added.unwrap_or(false);
    let count = count.unwrap_or(100);
    // 校验放在备份与任何写操作之前：非法输入不备份、不动卡。
    validate_draw_today_count(count)?;
    let (core_decks, pool, per_deck, scope) = if from_ta {
        // 从今日新增生成今日复习：复用今日新增范围规则（all 全库 / custom 目标牌组），合并池随机抽取。
        let ta_all = parse_today_added_scope(today_added_scope.as_deref(), &decks)?;
        let core = if ta_all { Vec::new() } else { decks.clone() };
        let scope = if ta_all {
            format!("全部今日卡片（全库）· 今日新增未到期复习卡 · 固定抽取 {count} 张")
        } else {
            format!("目标牌组 {} 个 · 今日新增未到期复习卡 · 固定抽取 {count} 张", core.len())
        };
        (core, DrawPool::TodayAddedFutureReview, false, scope)
    } else {
        if decks.is_empty() {
            return Err("请选择今日复习目标牌组".into());
        }
        let per_deck = per_deck.unwrap_or(false);
        let deck_total = decks.len();
        let scope = if per_deck {
            format!("一级牌组 {deck_total} 个 · 全部复习卡 · 每组固定新增 {count} 张")
        } else {
            format!("目标牌组 {deck_total} 个 · 全部复习卡 · 固定新增 {count} 张")
        };
        (decks, DrawPool::ReviewFuture, per_deck, scope)
    };
    let backup = make_backup().await?;
    let mut progress = |done: usize, total: usize, failed: usize| {
        emit_progress(&app, done, total, failed);
    };
    let result = run_draw_today_pool_core(
        core_decks,
        count as usize,
        per_deck,
        pool,
        &mut progress,
    )
    .await?;
    collection::invalidate_snapshot_cache();
    let _ = app.emit("deck-refresh", json!({}));
    let mut detail = format!(
        "成功 {} / 失败 {} · 实际可抽 {} · 备份 {}",
        result.done, result.failed, result.matched, backup
    );
    if let Some(e) = &result.error {
        detail.push_str(" · ");
        detail.push_str(e);
    }
    let action = if from_ta { "生成今日复习卡片（今日新增）" } else { "生成今日复习卡片" };
    write_log(action, &scope, result.done as i64, &detail);
    Ok(result)
}

/// 今日新增卡中「当前未来到期的复习卡」抽取池查询：`added:1` 排除暂停/埋藏 + `is:review -is:learn -is:due`。
/// 不抽今天已到期的卡（重复排期无意义），也不把 `is:new` 未学习新卡强制转为复习卡（setDueDate 会改类型/初始间隔）。
fn today_added_draw_pool_query(decks: &[String]) -> String {
    format!("{} is:review -is:learn -is:due", filter_query(decks, Filter::TodayAdded))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DrawPool {
    ReviewFuture,
    TodayAddedFutureReview,
}

impl DrawPool {
    fn query(self, decks: &[String]) -> String {
        match self {
            DrawPool::ReviewFuture => filter_query(decks, Filter::ReviewFuture),
            DrawPool::TodayAddedFutureReview => today_added_draw_pool_query(decks),
        }
    }
}

/// 生成今日复习卡片核心。
/// `per_deck = false`：把 `decks` 合并为一个池，总共抽 `count` 张；
/// `per_deck = true`：对 `decks` 中每个牌组（通常是一级牌组，含其子牌组）分别抽 `count` 张，互不影响。
async fn run_draw_today_core<F>(
    decks: Vec<String>,
    count: usize,
    per_deck: bool,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    run_draw_today_pool_core(decks, count, per_deck, DrawPool::ReviewFuture, progress).await
}

async fn run_draw_today_pool_core<F>(
    decks: Vec<String>,
    count: usize,
    per_deck: bool,
    pool: DrawPool,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    let query = pool.query(&decks);
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let (picked, matched) = if per_deck {
        let mut matched = 0usize;
        let mut picked: Vec<i64> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (idx, deck) in decks.iter().enumerate() {
            let q = pool.query(std::slice::from_ref(deck));
            let ids = find_ids(&q).await?;
            matched += ids.len();
            if ids.is_empty() {
                continue;
            }
            // 每个一级牌组独立配额、独立随机种子，避免某些牌组被其它牌组挤占名额
            let deck_seed = seed
                .wrapping_add((idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
            for id in pick_random_ids(&ids, count, deck_seed) {
                if seen.insert(id) {
                    picked.push(id);
                }
            }
        }
        (picked, matched)
    } else {
        let ids = find_ids(&query).await?;
        let matched = ids.len();
        (pick_random_ids(&ids, count, seed), matched)
    };
    if picked.is_empty() {
        return Ok(RunResult { matched, done: 0, failed: 0, error: None, skipped: 0 });
    }
    let total = picked.len();
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    let mut ivl_seed = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(0xD1B5_4A32_D192_ED03);
    progress(0, total, 0);
    for chunk in picked.chunks(500) {
        let live = match still_matching(&query, chunk).await {
            Ok(v) => v,
            // 校验调用本身失败时不阻塞主流程，仍按计划处理，失败会体现在返回值里。
            Err(_) => chunk.to_vec(),
        };
        if live.is_empty() {
            failed += chunk.len();
            if first_err.is_none() {
                first_err = Some("部分卡片已不在目标队列（可能已被手动处理）".to_string());
            }
            progress(done, total, failed);
            continue;
        }
        let due_ok = match ac("setDueDate", json!({ "cards": live, "days": "0" })).await {
            Ok(v) if v.as_bool() == Some(true) => live.len(),
            Ok(_) => {
                if first_err.is_none() {
                    first_err = Some("Anki 未接受今日到期设置（setDueDate 返回 false）".to_string());
                }
                0
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
                0
            }
        };
        let mut ok = due_ok;
        if due_ok > 0 {
            // 设为今日到期后，再按笔记新增时间分档调整「当前间隔」：
            // ≤30 天：原间隔不在 1–30 天的重置到 1–30 天；31–364 天：统一 180 天；
            // ≥365 天：历史周期封顶 180 天（当前 ivl > 180 才压到 180，保留更短周期）。
            match compute_draw_interval_changes(&live, &mut ivl_seed).await {
                Ok(changes) if !changes.is_empty() => {
                    let (adj_ok, adj_fail, adj_err) = apply_interval_changes(&changes).await;
                    if adj_fail > 0 {
                        ok = ok.saturating_sub(adj_fail);
                        if first_err.is_none() {
                            first_err = Some(format!(
                                "部分卡片间隔调整失败 {adj_fail} 张{}",
                                adj_err.map(|e| format!("：{e}")).unwrap_or_default()
                            ));
                        }
                    }
                    let _ = adj_ok;
                }
                Ok(_) => {}
                Err(e) => {
                    // 分档查询失败时保留 setDueDate 结果，不阻断主流程，但记录错误。
                    if first_err.is_none() {
                        first_err = Some(format!("卡片间隔分档查询失败：{e}"));
                    }
                }
            }
        }
        done += ok.min(due_ok);
        failed += chunk.len() - ok.min(due_ok);
        progress(done, total, failed);
        tokio::task::yield_now().await;
    }
    collection::invalidate_snapshot_cache();
    Ok(RunResult { matched, done, failed, error: first_err, skipped: 0 })
}

fn deck_terms(decks: &[String]) -> String {
    // Anki 的 `deck:"父"` 查询已包含其全部子牌组：若列表里同时选了父和它的后代，去掉冗余后代词，
    // 大幅缩短传给 Anki 搜索的 OR 表达式（在 OR 列表内删除被父项覆盖的子项数学上完全等价）。
    let mut cleaned: Vec<String> = Vec::new();
    for d in decks {
        let t = d.trim().trim_end_matches("::");
        if !t.is_empty() && !cleaned.iter().any(|c| c == t) {
            cleaned.push(t.to_string());
        }
    }
    cleaned.sort_by_key(|s| s.len());
    let mut kept: Vec<String> = Vec::new();
    for t in cleaned {
        let redundant = kept.iter().any(|k| t.starts_with(&format!("{k}::")));
        if !redundant {
            kept.push(t);
        }
    }
    let ors: Vec<String> = kept.iter().map(|d| deck_query(d)).collect();
    format!("({})", ors.join(" or "))
}

/// 取卡查询统一交给 Anki 自己的搜索语法：`is:due` 用的就是 Anki 的「今天」，
/// 不再由本地快照按 (now - crt)/86400 推算，避免跨时区/rollover 差一天。
fn filter_query(decks: &[String], filter: Filter) -> String {
    if filter == Filter::TodayAdded {
        let cleaned: Vec<String> = decks
            .iter()
            .map(|d| d.trim().trim_end_matches("::").to_string())
            .filter(|d| !d.is_empty())
            .collect();
        return if cleaned.is_empty() {
            "added:1 -is:suspended -is:buried".to_string()
        } else {
            format!("{} added:1 -is:suspended -is:buried", deck_terms(&cleaned))
        };
    }
    let base = deck_terms(decks);
    match filter {
        Filter::New => format!("{base} is:new"),
        Filter::DueToday => format!("{base} is:due -is:learn"),
        Filter::NewAndDueToday => {
            format!("({base} is:new) or ({base} is:due -is:learn)")
        }
        Filter::Learn => format!("{base} is:learn"),
        Filter::Due => format!("{base} is:due"),
        Filter::ReviewAll => format!("{base} is:review -is:learn"),
        Filter::ReviewFuture => format!("{base} is:review -is:learn -is:due"),
        Filter::All => base,
        Filter::TodayAdded => unreachable!("Filter::TodayAdded 已在上方单独处理"),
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
/// `allow_easy = false` 用于笔记新增超过 1 年的成熟卡：只在困难/良好中随机，不再随机给简单把间隔继续放大。
fn random_ease_with(seed: &mut u64, allow_easy: bool) -> u8 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let span = if allow_easy { 3 } else { 2 };
    2 + ((*seed >> 33) % span) as u8
}

fn random_ease(seed: &mut u64) -> u8 {
    random_ease_with(seed, true)
}

// ===== 随机排期（随机学习周期）=====

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SpreadMode {
    /// Anki 原生区间随机：`setDueDate(days = "min-max")`，每张卡在区间内独立随机落点。
    Random,
    /// 均衡铺开：后端洗牌后把卡均分到区间每一天（每天张数最多差 1），按天分组调用 setDueDate。
    Balanced,
}

fn parse_spread_mode(s: Option<&str>) -> Result<SpreadMode, String> {
    match s.unwrap_or("random") {
        "" | "random" => Ok(SpreadMode::Random),
        "balanced" => Ok(SpreadMode::Balanced),
        other => Err(format!(
            "未知的分布方式：{other}（可选 random / balanced）"
        )),
    }
}

fn validate_spread_range(min: u32, max: u32) -> Result<(), String> {
    if max > 3650 {
        return Err("最晚天数不能超过 3650 天".into());
    }
    if min > max {
        return Err("最早天数不能大于最晚天数".into());
    }
    Ok(())
}

/// 组装 Anki「更改到期日」的 days 参数：单值 `7`、区间 `1-30`、带 `!` 连间隔一起重置（`1-30!`）。
/// 新卡不需要 `!`：Anki 会把新卡转为复习卡并把初始间隔设为随机到的天数。
fn spread_days_arg(min: u32, max: u32, force_reset: bool) -> String {
    let mut s = if min == max {
        min.to_string()
    } else {
        format!("{min}-{max}")
    };
    if force_reset {
        s.push('!');
    }
    s
}

fn next_rand(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *seed >> 33
}

/// 均衡铺开：把 n 张卡均分到 [min, max] 的每一天（每天张数最多差 1），再按 seed 洗牌打散，
/// 避免「靠前的卡永远落在前几天」。同 seed 结果可复现，便于单测。
fn balanced_day_assignments(n: usize, min: u32, max: u32, seed: u64) -> Vec<u32> {
    if n == 0 || min > max {
        return Vec::new();
    }
    let span = (max - min + 1) as usize;
    let mut days: Vec<u32> = (0..n).map(|i| min + (i % span) as u32).collect();
    let mut s = seed | 1;
    for i in (1..n).rev() {
        let j = (next_rand(&mut s) as usize) % (i + 1);
        days.swap(i, j);
    }
    days
}

/// 随机排期核心：走 Anki 原生 `setDueDate`（与客户端「更改到期日」同一语义）。
/// - 新卡（Filter::New）：转为复习卡，初始间隔 = 随机到的天数；不写 revlog。
/// - 复习卡：默认只改到期日、保留原间隔；reset_interval=true 时末尾追加 `!`，连间隔一起重置为随机天数。
#[cfg(test)]
async fn run_spread_core<F>(
    decks: Vec<String>,
    batch: Option<usize>,
    filter: Filter,
    min_days: u32,
    max_days: u32,
    reset_interval: bool,
    mode: SpreadMode,
    progress: &mut F,
) -> Result<RunResult, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    run_spread_filtered_core(decks, batch, filter, min_days, max_days, reset_interval, mode, None, progress)
        .await
        .map(|o| o.result)
}

struct SpreadFilteredOutcome {
    result: RunResult,
    /// 本次 setDueDate 实际成功的卡片 ID（用于写入「今日已排期」跳过台账）。
    succeeded_ids: Vec<i64>,
}

/// 从候选 card ID 中剔除已记入台账的 ID；返回（待处理 ID，被跳过张数）。
fn split_unscheduled_ids(
    ids: Vec<i64>,
    exclude_ids: Option<&std::collections::BTreeSet<i64>>,
) -> (Vec<i64>, usize) {
    match exclude_ids {
        None => (ids, 0),
        Some(ex) => {
            let mut kept = Vec::with_capacity(ids.len());
            let mut skipped = 0usize;
            for id in ids {
                if ex.contains(&id) {
                    skipped += 1;
                } else {
                    kept.push(id);
                }
            }
            (kept, skipped)
        }
    }
}

/// 带可选「排除已排期卡片 ID 集合」的随机排期内核。
/// 只把本次 `setDueDate` 确认成功的卡片收进 `succeeded_ids`，失败卡不记台账，方便下次重试。
async fn run_spread_filtered_core<F>(
    decks: Vec<String>,
    batch: Option<usize>,
    filter: Filter,
    min_days: u32,
    max_days: u32,
    reset_interval: bool,
    mode: SpreadMode,
    exclude_ids: Option<&std::collections::BTreeSet<i64>>,
    progress: &mut F,
) -> Result<SpreadFilteredOutcome, String>
where
    F: FnMut(usize, usize, usize) + Send,
{
    let batch = batch.unwrap_or(60).clamp(1, 500);
    let query = filter_query(&decks, filter);
    // filter_query 已带 Anki 侧实时条件（今日新增含 `-is:suspended -is:buried`），
    // 不再叠加本地快照过滤，避免快照缓存滞后漏掉刚建/刚解除暂停的卡；写前仍有 still_matching 兜底。
    let all_ids = find_ids(&query).await?;
    let (ids, skipped_before) = split_unscheduled_ids(all_ids, exclude_ids);
    let total = ids.len();
    if total == 0 {
        return Ok(SpreadFilteredOutcome {
            result: RunResult { matched: 0, done: 0, failed: 0, error: None, skipped: skipped_before },
            succeeded_ids: Vec::new(),
        });
    }
    // 新卡永远不带 `!`：Anki 对「新卡设到期日」本身就会按 delay 设置初始间隔。
    let force_reset = filter != Filter::New && reset_interval;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    let mut succeeded_ids: Vec<i64> = Vec::with_capacity(total);
    // 均衡铺开：按整批卡预先分好各自的日期（洗牌后均分到每一天）。
    let day_of: Vec<u32> = if mode == SpreadMode::Balanced {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        balanced_day_assignments(total, min_days, max_days, seed)
    } else {
        Vec::new()
    };
    // 预建 cid -> day 映射（旧实现对每张卡 chunk.iter().position()，批内 O(n²)）。
    let day_map: std::collections::HashMap<i64, u32> = if mode == SpreadMode::Balanced {
        ids.iter().copied().zip(day_of.iter().copied()).collect()
    } else {
        std::collections::HashMap::new()
    };
    let mut days_arg_cache: Option<String> = None;
    progress(0, total, 0);
    for chunk in ids.chunks(batch) {
        let live = match still_matching(&query, chunk).await {
            Ok(v) => v,
            // 校验调用本身失败时不阻塞主流程，仍按计划处理，失败会体现在返回值里。
            Err(_) => chunk.to_vec(),
        };
        if live.is_empty() {
            failed += chunk.len();
            if first_err.is_none() {
                first_err = Some("部分卡片已不在目标队列（可能已被手动处理）".to_string());
            }
            progress(done, total, failed);
            continue;
        }
        let ok = match mode {
            SpreadMode::Random => {
                let days_arg = days_arg_cache
                    .get_or_insert_with(|| spread_days_arg(min_days, max_days, force_reset))
                    .clone();
                match ac("setDueDate", json!({ "cards": live, "days": days_arg })).await {
                    Ok(v) if v.as_bool() == Some(true) => {
                        succeeded_ids.extend_from_slice(&live);
                        live.len()
                    }
                    Ok(_) => {
                        if first_err.is_none() {
                            first_err =
                                Some("Anki 未接受随机排期（setDueDate 返回 false）".to_string());
                        }
                        0
                    }
                    Err(e) => {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                        0
                    }
                }
            }
            SpreadMode::Balanced => {
                // 按预分配日期分组：同一批里同一天的卡合并成一次 setDueDate，并用 multi 一次发完所有日期组。
                let mut groups: std::collections::BTreeMap<u32, Vec<i64>> =
                    std::collections::BTreeMap::new();
                for cid in &live {
                    let day = day_map.get(cid).copied().unwrap_or(min_days);
                    groups.entry(day).or_default().push(*cid);
                }
                let group_items: Vec<(Vec<i64>, String)> = groups
                    .into_iter()
                    .map(|(day, group)| {
                        let days_arg = format!("{day}{}", if force_reset { "!" } else { "" });
                        (group, days_arg)
                    })
                    .collect();
                let group_lens: Vec<usize> = group_items.iter().map(|(g, _)| g.len()).collect();
                let calls: Vec<(String, Value)> = group_items
                    .iter()
                    .map(|(group, days_arg)| {
                        ("setDueDate".to_string(), json!({ "cards": group, "days": days_arg }))
                    })
                    .collect();
                let results = ac_multi_idempotent(&calls).await;
                let mut ok = 0usize;
                for ((res, len), (group, _)) in results
                    .into_iter()
                    .zip(group_lens.into_iter())
                    .zip(group_items.iter())
                {
                    match res {
                        Ok(v) if v.as_bool() == Some(true) => {
                            ok += len;
                            succeeded_ids.extend_from_slice(group);
                        }
                        Ok(_) => {
                            if first_err.is_none() {
                                first_err = Some("均衡排期时 Anki 未接受（setDueDate 返回 false）".into());
                            }
                        }
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                    }
                }
                ok
            }
        };
        done += ok;
        failed += chunk.len() - ok;
        progress(done, total, failed);
        tokio::task::yield_now().await;
    }
    collection::invalidate_snapshot_cache();
    Ok(SpreadFilteredOutcome {
        result: RunResult { matched: total, done, failed, error: first_err, skipped: skipped_before },
        succeeded_ids,
    })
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
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None, skipped: 0 });
    }
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    // 混合模式给复习卡随机评分，种子取启动时刻，避免每次运行分布完全相同。
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    // 混合模式的新卡集合在循环前一次性查出（旧实现每批额外发一次 cid:... is:new 搜索并对 Vec 线性 contains）。
    let new_set: std::collections::HashSet<i64> = if !forget && mixed {
        find_ids(&format!("({query}) is:new")).await?.into_iter().collect()
    } else {
        std::collections::HashSet::new()
    };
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
            // 混合模式：新卡按 Easy，复习卡随机（困难/良好/简单；笔记新增超过 1 年的成熟卡不含简单）。
            let mature_ids: std::collections::HashSet<i64> = if !forget && (mixed || random) {
                let cid = live
                    .iter()
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                find_ids(&format!("(cid:{cid}) -added:{DRAW_YEAR_NOTE_DAYS}"))
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .collect()
            } else {
                std::collections::HashSet::new()
            };
            let answers: Vec<Value> = if mixed {
                live.iter()
                    .map(|id| {
                        let ease = if new_set.contains(id) {
                            4
                        } else {
                            random_ease_with(&mut seed, !mature_ids.contains(id))
                        };
                        json!({ "cardId": id, "ease": ease })
                    })
                    .collect()
            } else if random {
                live.iter()
                    .map(|id| {
                        let ease = random_ease_with(&mut seed, !mature_ids.contains(id));
                        json!({ "cardId": id, "ease": ease })
                    })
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
        tokio::task::yield_now().await;
    }
    collection::invalidate_snapshot_cache();
    Ok(RunResult { matched: total, done, failed, error: first_err, skipped: 0 })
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
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None, skipped: 0 });
    }
    let backup = make_backup().await?;
    ac("createDeck", json!({ "deck": target })).await?;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    emit_progress(&app, 0, total, 0);
    for chunk in ids.chunks(1000) {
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
        tokio::task::yield_now().await;
    }
    collection::invalidate_snapshot_cache();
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
    Ok(RunResult { matched: total, done, failed, error: first_err, skipped: 0 })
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
    tauri::async_runtime::spawn_blocking(backup_dir)
        .await
        .map_err(|e| e.to_string())??;
    ac("deleteDecks", json!({ "decks": resolved, "cardsToo": cards_too })).await?;
    collection::invalidate_snapshot_cache();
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
    // 一次性在同一个快照里取齐子树卡片、已存在牌组名与待删根牌组（旧实现开了 3 次快照，且精确取卡逐个重读 decks）。
    let (decks, existing, delete_names) = tauri::async_runtime::spawn_blocking({
        let old_db = old_db.clone();
        let old_ui = old.to_string();
        move || -> Result<(Vec<(String, i64, Vec<i64>)>, std::collections::HashSet<String>, Vec<String>), String> {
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
            let existing: std::collections::HashSet<String> =
                map.into_values().collect();
            let delete_names = collection::real_top_decks(&snap, &old_ui)?;
            Ok((decks, existing, delete_names))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if decks.is_empty() {
        return Err("未找到该牌组".into());
    }

    // 目标名称不能覆盖一个已存在、且不属于本次迁移源的牌组，否则会变成隐式合并。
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
    // 4. 删除旧牌组（含子牌组），此时卡片已迁空（delete_names 已在迁移前从初始快照解析）。
    if !delete_names.is_empty() {
        ac("deleteDecks", json!({ "decks": delete_names, "cardsToo": true })).await?;
    }
    collection::invalidate_snapshot_cache();
    Ok(RunResult { matched: total, done, failed, error: None, skipped: 0 })
}

/// 牌组改名/挂载/合并成功后，同步分类调整的规则方案与台账里的旧牌组名（best-effort，不影响主流程）。
fn sync_classify_after_deck_rename(old: &str, new: &str) -> String {
    let mut notes: Vec<String> = Vec::new();
    match crate::classify::rules::remap_saved_rule_sets(old, new) {
        Ok(n) if n > 0 => notes.push(format!("已同步分类规则 {n} 处牌组引用")),
        Ok(_) => {}
        Err(e) => notes.push(format!("分类规则方案同步失败（可在分类调整中一键适配）：{e}")),
    }
    match crate::classify::ledger::remap_deck_names(old, new) {
        Ok(n) if n > 0 => notes.push(format!("已同步分类台账 {n} 条牌组名")),
        Ok(_) => {}
        Err(e) => notes.push(format!("分类台账牌组名同步失败：{e}")),
    }
    if notes.is_empty() {
        String::new()
    } else {
        format!(" · {}", notes.join(" · "))
    }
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
    let sync_note = sync_classify_after_deck_rename(old.trim(), new.trim());
    let _ = app.emit("deck-refresh", json!({}));
    write_log(
        "牌组重命名（在线）",
        &format!("{} → {}", old, new),
        result.done as i64,
        &format!("成功 {} / 失败 {} · 备份 {}{}", result.done, result.failed, backup, sync_note),
    );
    Ok(result)
}

fn deck_query(name: &str) -> String {
    format!("deck:\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

async fn source_has_cards(names: &[String]) -> Result<usize, String> {
    if names.is_empty() {
        return Ok(0);
    }
    // 合并成单次 OR 查询（不同牌组的卡片集合互不相交，总数等于各牌组之和），避免逐个牌组发请求。
    let q = format!("({})", names.iter().map(|n| deck_query(n)).collect::<Vec<_>>().join(" or "));
    let cards = ac("findCards", json!({ "query": q })).await?;
    Ok(cards.as_array().map(|a| a.len()).unwrap_or(0))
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
    let sync_note = sync_classify_after_deck_rename(&deck, &new_name);
    let _ = app.emit("deck-refresh", json!({}));
    write_log(
        "牌组挂载",
        &format!("{} → {}", deck, new_name),
        result.done as i64,
        &format!(
            "成功 {} / 失败 {} · 备份 {}{}",
            result.done,
            result.failed,
            backup,
            sync_note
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

    let (names, ids, delete_names) = tauri::async_runtime::spawn_blocking({
        let source = source.clone();
        move || -> Result<(Vec<String>, Vec<i64>, Vec<String>), String> {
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
            // 复用同一份快照取卡与解析待删牌组，消除嵌套 snapshot() 与二次整库复制。
            let ids = collection::card_ids_in(&snap, &[source_db], Filter::All, None)?;
            let delete_names = collection::real_top_decks(&snap, &source)?;
            Ok((names, ids, delete_names))
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    if names.is_empty() {
        return Err(format!("未找到分组「{source}」"));
    }
    let total = ids.len();
    if total == 0 {
        return Ok(RunResult { matched: 0, done: 0, failed: 0, error: None, skipped: 0 });
    }

    let backup = make_backup().await?;
    ac("createDeck", json!({ "deck": target })).await?;
    let mut done = 0usize;
    let mut failed = 0usize;
    let mut first_err: Option<String> = None;
    progress(0, total, 0);
    for chunk in ids.chunks(1000) {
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
        tokio::task::yield_now().await;
    }
    if failed > 0 {
        collection::invalidate_snapshot_cache();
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

    // 只删源分组根节点（delete_names 已在迁移前解析）；子树由 AnkiConnect 一起删除。
    if !delete_names.is_empty() {
        ac("deleteDecks", json!({ "decks": delete_names, "cardsToo": true })).await?;
    }
    collection::invalidate_snapshot_cache();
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
    Ok(RunResult { matched: total, done, failed: 0, error: None, skipped: 0 })
}

#[tauri::command]
pub async fn merge_group(
    app: AppHandle,
    source: String,
    target: String,
) -> Result<RunResult, String> {
    let mut cb = |d: usize, t: usize, f: usize| emit_progress(&app, d, t, f);
    let result = merge_group_core(&source, &target, &mut cb).await;
    if result.is_ok() {
        let sync_note = sync_classify_after_deck_rename(&source, &target);
        if !sync_note.is_empty() {
            write_log("整组合并·分类同步", &format!("{} → {}", source, target), 0, sync_note.trim_start_matches(" · "));
        }
    }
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
    tauri::async_runtime::spawn_blocking(backup_dir)
        .await
        .map_err(|e| e.to_string())??;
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
    collection::invalidate_snapshot_cache();
    let sync_note = sync_classify_after_deck_rename(&old, &new);
    let _ = app.emit("deck-refresh", json!({}));
    write_log("牌组重命名（离线）", &format!("{} → {}", old, new), 1, &format!("已改名{sync_note}"));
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
    let root = root.canonicalize().map_err(|e| format!("备份目录不可用：{e}"))?;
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
    let dir = tauri::async_runtime::spawn_blocking(backup_dir)
        .await
        .map_err(|e| e.to_string())??;
    collection::invalidate_snapshot_cache();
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

    #[test]
    fn deck_terms_removes_covered_descendants() {
        let decks = vec![
            "A".to_string(),
            "A::B".to_string(),
            "A::B::C".to_string(),
            "D::E".to_string(),
        ];
        let q = deck_terms(&decks);
        assert!(q.contains("deck:\"A\""));
        assert!(q.contains("deck:\"D::E\""));
        assert!(!q.contains("A::B"), "子牌组在父牌组 OR 中已冗余：{q}");
    }

    #[test]
    fn multi_item_parser_handles_all_ankiconnect_shapes() {
        assert_eq!(parse_multi_item(&json!(6)).unwrap(), json!(6));
        assert_eq!(parse_multi_item(&json!({"result": 5, "error": null})).unwrap(), json!(5));
        let err = parse_multi_item(&json!({"result": null, "error": "bad card"})).unwrap_err();
        assert_eq!(err, "bad card");
    }

    #[test]
    fn draw_interval_plan_follows_note_age_tiers() {
        use std::collections::HashSet;
        // 1=recent 保留(15)，2=recent 超30→1..30，3=mid→180，4=old 超180→180，5=old 保留(90)
        let live = vec![1i64, 2, 3, 4, 5];
        let recent: HashSet<i64> = [1, 2].into_iter().collect();
        let within_year: HashSet<i64> = [1, 2, 3].into_iter().collect();
        let over30: HashSet<i64> = [2].into_iter().collect();
        let over180: HashSet<i64> = [4].into_iter().collect();
        let mut seed = 12345u64;
        let changes = plan_draw_interval_changes(
            &live, &recent, &within_year, &over30, &over180, &mut seed,
        );
        assert!(!changes.iter().any(|(c, _)| *c == 1), "recent 1–30 天保留原间隔");
        let c2 = changes.iter().find(|(c, _)| *c == 2).unwrap().1;
        assert!((1..=30).contains(&c2), "recent 超 30 天重置到 1–30，实际 {c2}");
        assert_eq!(changes.iter().find(|(c, _)| *c == 3).unwrap().1, 180);
        assert_eq!(changes.iter().find(|(c, _)| *c == 4).unwrap().1, 180);
        assert!(!changes.iter().any(|(c, _)| *c == 5), "old 历史周期 <180 保留");
    }

    #[test]
    fn mature_random_ease_never_gives_easy() {
        let mut seed = 0x1234_5678_9ABC_DEF0u64;
        for i in 0..3000 {
            let e = random_ease_with(&mut seed, false);
            assert!((2..=3).contains(&e), "成熟卡第 {i} 次评分出现非法 ease={e}");
        }
        let mut seed2 = 0x1234_5678_9ABC_DEF0u64;
        let mut seen = [false; 5];
        for _ in 0..3000 {
            seen[random_ease_with(&mut seed2, true) as usize] = true;
        }
        assert!(seen[2] && seen[3] && seen[4], "普通卡应覆盖困难/良好/简单");
        assert!(!seen[1], "不应出现重来");
    }

    /// 本地最小 HTTP mock：按预设响应依次回包，验证 multi 分批大小与外层失败回退逐项调用。
    #[test]
    fn ac_multi_chunks_and_falls_back_on_outer_error() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ENV_LOCK: Mutex<()> = Mutex::new(());
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let bodies: std::sync::Arc<Mutex<Vec<Value>>> = Default::default();
        let bodies_bg = std::sync::Arc::clone(&bodies);
        let hits = std::sync::Arc::new(AtomicUsize::new(0));
        let hits_bg = std::sync::Arc::clone(&hits);

        let server = std::thread::spawn(move || {
            // 预期共 3（multi 20+20+5）+ 1（外层失败的 multi）+ 2（回退逐项）= 6 次连接
            for idx in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end;
                loop {
                    let n = stream.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
                        header_end = pos + 4;
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
                let clen: usize = head
                    .lines()
                    .find_map(|l| l.to_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok()))
                    .unwrap_or(0);
                while buf.len() < header_end + clen {
                    let n = stream.read(&mut chunk).unwrap();
                    assert!(n > 0);
                    buf.extend_from_slice(&chunk[..n]);
                }
                let v: Value = serde_json::from_slice(&buf[header_end..header_end + clen]).unwrap();
                bodies_bg.lock().unwrap().push(v);
                hits_bg.fetch_add(1, Ordering::SeqCst);
                let resp_json = if idx < 3 {
                    let n = [20usize, 20, 5][idx];
                    let arr: Vec<Value> = (0..n)
                        .map(|i| if idx == 0 && i == 1 { json!({"result": null, "error": "item-fail"}) } else { json!(true) })
                        .collect();
                    json!({ "result": arr, "error": null }).to_string()
                } else if idx == 3 {
                    json!({ "result": null, "error": "multi not supported" }).to_string()
                } else {
                    json!({ "result": "fallback-ok", "error": null }).to_string()
                };
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_json.len(),
                    resp_json
                );
                stream.write_all(http.as_bytes()).unwrap();
                let _ = stream.flush();
            }
        });

        fn find_subslice(hay: &[u8], needle: &[u8]) -> Option<usize> {
            hay.windows(needle.len()).position(|w| w == needle)
        }

        tauri::async_runtime::block_on(async {
            let prev = std::env::var("ANKIHUB_ANKICONNECT_URL").ok();
            std::env::set_var("ANKIHUB_ANKICONNECT_URL", format!("http://127.0.0.1:{port}"));
            let actions: Vec<(String, Value)> = (0..45)
                .map(|i| ("findCards".to_string(), json!({ "query": format!("cid:{i}") })))
                .collect();
            let res = ac_multi_idempotent(&actions).await;
            assert_eq!(res.len(), 45);
            assert!(res[0].is_ok());
            assert_eq!(res[1].as_ref().unwrap_err(), "item-fail");
            assert!(res[44].is_ok());

            // 外层 error 非空 → 回退逐项 ac（这两个是幂等写动作）
            let fallback_actions = vec![
                ("updateModelStyling".to_string(), json!({"name": "A", "css": "b"})),
                ("updateModelStyling".to_string(), json!({"name": "C", "css": "d"})),
            ];
            let fb = ac_multi_idempotent(&fallback_actions).await;
            assert_eq!(fb.len(), 2);
            assert_eq!(fb[0].as_ref().unwrap(), &json!("fallback-ok"));
            match prev {
                Some(p) => std::env::set_var("ANKIHUB_ANKICONNECT_URL", p),
                None => std::env::remove_var("ANKIHUB_ANKICONNECT_URL"),
            }
        });
        server.join().unwrap();
        let bodies = bodies.lock().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 6);
        assert_eq!(bodies[0]["action"], "multi");
        assert_eq!(bodies[0]["params"]["actions"].as_array().unwrap().len(), 20);
        assert_eq!(bodies[2]["params"]["actions"].as_array().unwrap().len(), 5);
        assert_eq!(bodies[3]["action"], "multi");
        assert_eq!(bodies[4]["action"], "updateModelStyling");
        assert_eq!(bodies[5]["action"], "updateModelStyling");
    }

    /// 真机端到端（需本机 Anki + AnkiConnect 8765，手动触发）：
    /// `cargo test e2e_spread_live_ankiconnect -- --ignored --nocapture`
    /// 只在 `_AI测试::随机排期E2E-*` 临时子牌组内建卡，结束后删除，不触碰正式牌组。
    #[test]
    #[ignore = "需要本机 Anki + AnkiConnect；使用临时牌组"]
    fn e2e_spread_live_ankiconnect() {
        tauri::async_runtime::block_on(async {
            let base = "_AI测试::随机排期E2E";
            let _ = ac("createDeck", json!({"deck": base})).await;
            let decks = ["s1", "s2", "s3", "s5", "s6"].map(|s| format!("{base}-{s}"));

            async fn add_new(deck: &str, prefix: &str, n: usize) -> Vec<i64> {
                let notes: Vec<Value> = (0..n)
                    .map(|i| {
                        json!({
                            "deckName": deck, "modelName": "Basic",
                            "fields": {"Front": format!("{prefix}-{i}"), "Back": "e2e"},
                            "tags": ["e2e_spread"]
                        })
                    })
                    .collect();
                let r = ac("addNotes", json!({"notes": notes})).await.unwrap();
                assert_eq!(
                    r.as_array().map(|a| a.iter().filter(|x| x.is_i64()).count()).unwrap_or(0),
                    n,
                    "addNotes 返回异常: {r}"
                );
                find_ids(&format!("deck:\"{deck}\" tag:e2e_spread")).await.unwrap()
            }
            async fn set_due(cards: &[i64], days: &str) {
                let ok = ac("setDueDate", json!({"cards": cards, "days": days}))
                    .await
                    .unwrap();
                assert_eq!(ok.as_bool(), Some(true), "setDueDate({days}) 失败");
            }
            async fn infos(cids: &[i64]) -> std::collections::BTreeMap<i64, Value> {
                let v = ac("cardsInfo", json!({"cards": cids})).await.unwrap();
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c["cardId"].as_i64().unwrap(), c.clone()))
                    .collect()
            }
            async fn reviewed_today() -> Option<i64> {
                ac("getNumCardsReviewedToday", json!({})).await.ok()?.as_i64()
            }
            // 复习卡 due 是「距今天的相对天数 + 今日序号」，用 due - interval 反推今日（随机天数=interval 时）
            async fn today_index(probe: &str) -> i64 {
                ac("createDeck", json!({"deck": probe})).await.unwrap();
                let ids = add_new(probe, "today", 1).await;
                set_due(&ids, "0").await;
                let info = infos(&ids).await;
                let today = info.values().next().unwrap()["due"].as_i64().unwrap();
                ac("deleteDecks", json!({"decks": [probe], "cardsToo": true}))
                    .await
                    .unwrap();
                today
            }

            for d in &decks {
                ac("createDeck", json!({"deck": d})).await.unwrap();
            }
            let today = today_index(&format!("{base}-probe")).await;
            let mut errs: Vec<String> = Vec::new();
            let mut p = |_: usize, _: usize, _: usize| {};
            let fmt_r = |r: &RunResult| {
                format!("matched={} done={} failed={} err={:?}", r.matched, r.done, r.failed, r.error)
            };

            // —— 1. 新卡 + 均匀随机 1–10：转复习卡、due-today∈[1,10]、interval=随机天数、reps=0、revlog 无新增 ——
            let rev0 = reviewed_today().await;
            let c1 = add_new(&decks[0], "n1", 20).await;
            let r1 = run_spread_core(
                vec![decks[0].clone()], Some(7), Filter::New, 1, 10, false, SpreadMode::Random,
                &mut p,
            )
            .await
            .unwrap();
            if !(r1.matched == 20 && r1.done == 20 && r1.failed == 0) {
                errs.push(format!("新卡随机：返回异常 {}", fmt_r(&r1)));
            }
            let i1 = infos(&c1).await;
            let mut s1_days = std::collections::BTreeMap::<i64, usize>::new();
            for (cid, c) in &i1 {
                let type_ = c["type"].as_i64().unwrap_or(-1);
                let queue = c["queue"].as_i64().unwrap_or(-1);
                let rel = c["due"].as_i64().unwrap() - today;
                let ivl = c["interval"].as_i64().unwrap();
                let reps = c["reps"].as_i64().unwrap();
                if type_ != 2 || queue != 2 || reps != 0 || !(1..=10).contains(&rel) || ivl != rel {
                    errs.push(format!("新卡随机卡 {cid}: type={type_} queue={queue} reps={reps} rel={rel} ivl={ivl}"));
                }
                *s1_days.entry(rel).or_default() += 1;
            }
            if s1_days.len() < 2 {
                errs.push(format!("新卡均匀随机：20 张只落在 {} 个日期 {s1_days:?}", s1_days.len()));
            }
            if reviewed_today().await != rev0 {
                errs.push("新卡随机后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }
            println!("场景1 新卡·均匀随机 1–10 分布: {s1_days:?}");

            // —— 2. 新卡 + 均衡铺开 1–10：20 张每天恰好 2 张 ——
            let c2 = add_new(&decks[1], "n2", 20).await;
            let r2 = run_spread_core(
                vec![decks[1].clone()], Some(9), Filter::New, 1, 10, false, SpreadMode::Balanced,
                &mut p,
            )
            .await
            .unwrap();
            if !(r2.matched == 20 && r2.done == 20 && r2.failed == 0) {
                errs.push(format!("新卡均衡：返回异常 {}", fmt_r(&r2)));
            }
            let i2 = infos(&c2).await;
            let mut s2_days = std::collections::BTreeMap::<i64, usize>::new();
            for (cid, c) in &i2 {
                let rel = c["due"].as_i64().unwrap() - today;
                let ivl = c["interval"].as_i64().unwrap();
                if c["type"].as_i64() != Some(2) || c["queue"].as_i64() != Some(2) || ivl != rel {
                    errs.push(format!("新卡均衡卡 {cid}: rel={rel} ivl={ivl} info={c}"));
                }
                *s2_days.entry(rel).or_default() += 1;
            }
            if s2_days.len() != 10 || s2_days.values().any(|&n| n != 2) {
                errs.push(format!("新卡均衡：每天应恰好 2 张，实际 {s2_days:?}"));
            }
            println!("场景2 新卡·均衡铺开 1–10 分布: {s2_days:?}");

            // —— 3. 全部复习卡 + 均匀随机 1–10（不重置）：due 落区间、interval 不变 ——
            let c3 = add_new(&decks[2], "r3", 10).await;
            let old_days = [3i64, 5, 7, 10, 12, 15, 20, 25, 30, 40];
            for (cid, d) in c3.iter().zip(old_days.iter()) {
                set_due(&[*cid], &format!("{d}!")).await;
            }
            let before3 = infos(&c3).await;
            let rev3 = reviewed_today().await;
            let r3 = run_spread_core(
                vec![decks[2].clone()], Some(4), Filter::ReviewAll, 1, 10, false, SpreadMode::Random,
                &mut p,
            )
            .await
            .unwrap();
            if !(r3.matched == 10 && r3.done == 10 && r3.failed == 0) {
                errs.push(format!("全部复习卡随机：返回异常 {}", fmt_r(&r3)));
            }
            let after3 = infos(&c3).await;
            for cid in &c3 {
                let b = &before3[cid];
                let a = &after3[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                if !(1..=10).contains(&rel) {
                    errs.push(format!("全部复习卡随机卡 {cid}: 相对到期 {rel} 不在 1–10"));
                }
                if a["interval"] != b["interval"] {
                    errs.push(format!(
                        "全部复习卡随机(不重置) 卡 {cid}: interval 被改动 {} → {}",
                        b["interval"], a["interval"]
                    ));
                }
                if a["reps"] != b["reps"] {
                    errs.push(format!("全部复习卡随机卡 {cid}: reps 被改动"));
                }
            }
            if reviewed_today().await != rev3 {
                errs.push("全部复习卡随机后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }

            // —— 4. 全部复习卡 + 均衡铺开 + 重置间隔（!）：interval 也变成 1–10 且等于相对到期 ——
            let r4 = run_spread_core(
                vec![decks[2].clone()], Some(4), Filter::ReviewAll, 1, 10, true, SpreadMode::Balanced,
                &mut p,
            )
            .await
            .unwrap();
            if !(r4.matched == 10 && r4.done == 10 && r4.failed == 0) {
                errs.push(format!("全部复习卡均衡+重置：返回异常 {}", fmt_r(&r4)));
            }
            let after4 = infos(&c3).await;
            let mut s4_days = std::collections::BTreeMap::<i64, usize>::new();
            for cid in &c3 {
                let a = &after4[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                let ivl = a["interval"].as_i64().unwrap();
                if !(1..=10).contains(&rel) || ivl != rel {
                    errs.push(format!("全部复习卡均衡+重置卡 {cid}: rel={rel} ivl={ivl}"));
                }
                *s4_days.entry(rel).or_default() += 1;
            }
            println!("场景3/4 全部复习卡 均衡+重置 1–10 分布: {s4_days:?}（应每天恰好 1 张）");
            if s4_days.values().any(|&n| n != 1) {
                errs.push(format!("全部复习卡均衡：10 张应每天 1 张，实际 {s4_days:?}"));
            }

            // —— 5. 今日到期复习卡 + 随机排期：只影响今日到期卡，未来到期卡不动 ——
            let c5 = add_new(&decks[3], "d5", 6).await;
            set_due(&c5[0..3], "0").await;
            set_due(&c5[3..6], "15!").await;
            let before5 = infos(&c5).await;
            let r5 = run_spread_core(
                vec![decks[3].clone()], None, Filter::DueToday, 1, 10, false, SpreadMode::Random,
                &mut p,
            )
            .await
            .unwrap();
            if !(r5.matched == 3 && r5.done == 3 && r5.failed == 0) {
                errs.push(format!("今日到期随机：返回异常 {}", fmt_r(&r5)));
            }
            let after5 = infos(&c5).await;
            for cid in &c5[0..3] {
                let a = &after5[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                if !(1..=10).contains(&rel) {
                    errs.push(format!("今日到期卡 {cid}: 相对到期 {rel} 不在 1–10"));
                }
                if a["interval"] != before5[cid]["interval"] {
                    errs.push(format!("今日到期卡 {cid}: 不重置时 interval 不应变化"));
                }
            }
            for cid in &c5[3..6] {
                if after5[cid]["due"] != before5[cid]["due"] || after5[cid]["interval"] != before5[cid]["interval"] {
                    errs.push(format!("未来到期卡 {cid} 被误改"));
                }
            }

            // —— 6. 回归：今日到期复习卡 + 随机评分（run_action_core）仍正常写 revlog ——
            let c6 = add_new(&decks[4], "g6", 4).await;
            set_due(&c6, "0").await;
            let r6 = run_action_core(
                vec![decks[4].clone()], Some(2), Filter::DueToday, false, false, true, &mut p,
            )
            .await
            .unwrap();
            if !(r6.matched == 4 && r6.done == 4 && r6.failed == 0) {
                errs.push(format!("回归·今日到期随机评分：返回异常 {}", fmt_r(&r6)));
            }
            let after6 = infos(&c6).await;
            for cid in &c6 {
                let a = &after6[cid];
                if a["reps"].as_i64() != Some(1) || a["queue"].as_i64() != Some(2) {
                    errs.push(format!("回归·随机评分卡 {cid}: reps={} queue={}", a["reps"], a["queue"]));
                }
            }

            // —— 清理临时牌组 ——
            let target: Vec<&str> = decks.iter().map(|s| s.as_str()).collect();
            let _ = ac("deleteDecks", json!({"decks": target, "cardsToo": true})).await;
            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;

            assert!(errs.is_empty(), "端到端验证失败：\n{}", errs.join("\n"));
            println!("端到端验证全部通过（6 个场景）");
        });
    }

    /// 真机端到端（需本机 Anki + AnkiConnect 8765，手动触发）：
    /// `cargo test e2e_draw_today_live_ankiconnect -- --ignored --nocapture`
    /// 只在 `_AI测试::今日复习E2E` 临时牌组内建卡，结束后删除，不触碰正式牌组。
    #[test]
    #[ignore = "需要本机 Anki + AnkiConnect；使用临时牌组"]
    fn e2e_draw_today_live_ankiconnect() {
        tauri::async_runtime::block_on(async {
            let base = "_AI测试::今日复习E2E";
            let deck_a = format!("{base}::A");
            let deck_child = format!("{base}::A::子");
            let deck_b = format!("{base}::B");
            let probe = format!("{base}::probe");

            async fn add_new(deck: &str, prefix: &str, n: usize) -> Vec<i64> {
                let tag = format!("e2e_{prefix}");
                let notes: Vec<Value> = (0..n)
                    .map(|i| {
                        json!({
                            "deckName": deck, "modelName": "Basic",
                            "fields": {"Front": format!("{prefix}-{i}"), "Back": "e2e"},
                            "tags": [&tag]
                        })
                    })
                    .collect();
                let r = ac("addNotes", json!({"notes": notes})).await.unwrap();
                assert_eq!(
                    r.as_array().map(|a| a.iter().filter(|x| x.is_i64()).count()).unwrap_or(0),
                    n,
                    "addNotes 返回异常: {r}"
                );
                find_ids(&format!("deck:\"{deck}\" tag:{tag}")).await.unwrap()
            }
            async fn set_due(cards: &[i64], days: &str) {
                let ok = ac("setDueDate", json!({"cards": cards, "days": days}))
                    .await
                    .unwrap();
                assert_eq!(ok.as_bool(), Some(true), "setDueDate({days}) 失败");
            }
            async fn infos(cids: &[i64]) -> std::collections::BTreeMap<i64, Value> {
                let v = ac("cardsInfo", json!({"cards": cids})).await.unwrap();
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c["cardId"].as_i64().unwrap(), c.clone()))
                    .collect()
            }
            async fn reviewed_today() -> Option<i64> {
                ac("getNumCardsReviewedToday", json!({})).await.ok()?.as_i64()
            }
            async fn today_index(probe_deck: &str) -> i64 {
                ac("createDeck", json!({"deck": probe_deck})).await.unwrap();
                let ids = add_new(probe_deck, "today", 1).await;
                set_due(&ids, "0").await;
                let info = infos(&ids).await;
                let today = info.values().next().unwrap()["due"].as_i64().unwrap();
                ac("deleteDecks", json!({"decks": [probe_deck], "cardsToo": true}))
                    .await
                    .unwrap();
                today
            }

            for d in [&deck_a, &deck_child, &deck_b] {
                ac("createDeck", json!({"deck": d})).await.unwrap();
            }
            let today = today_index(&probe).await;
            let mut errs: Vec<String> = Vec::new();
            let mut p = |_: usize, _: usize, _: usize| {};

            // 准备：A 自有 30 张未来复习卡 + 1 张今日到期卡；A::子 5 张未来卡；B 30 张未来卡
            let a_future = add_new(&deck_a, "af", 30).await;
            for (i, cid) in a_future.iter().enumerate() {
                set_due(&[*cid], &format!("{}!", 5 + i)).await;
            }
            let a_today = add_new(&deck_a, "at", 1).await;
            set_due(&a_today, "0!").await;
            let child_future = add_new(&deck_child, "cf", 5).await;
            for cid in &child_future {
                set_due(&[*cid], "12!").await;
            }
            let b_future = add_new(&deck_b, "bf", 30).await;
            for (i, cid) in b_future.iter().enumerate() {
                set_due(&[*cid], &format!("{}!", 7 + i)).await;
            }
            let all_a: Vec<i64> = a_future.iter().chain(child_future.iter()).copied().collect();
            let before_a = infos(&all_a).await;
            let before_today = infos(&a_today).await;
            let before_b = infos(&b_future).await;
            let rev0 = reviewed_today().await;

            // 1. 仅传 A：父牌组查询应覆盖 A::子（可抽 35 张未来卡），抽 10 张，只影响 A 子树
            let r1 = run_draw_today_core(vec![deck_a.clone()], 10, false, &mut p).await.unwrap();
            if !(r1.matched == 35 && r1.done == 10 && r1.failed == 0) {
                errs.push(format!(
                    "第 1 次抽取：matched={} done={} failed={} err={:?}（期望 35/10/0）",
                    r1.matched, r1.done, r1.failed, r1.error
                ));
            }
            let after1 = infos(&all_a).await;
            let after1_today = infos(&a_today).await;
            let mut picked1: Vec<i64> = Vec::new();
            for cid in &all_a {
                let b = &before_a[cid];
                let a = &after1[cid];
                if a["due"].as_i64() == Some(today) && b["due"].as_i64() != Some(today) {
                    picked1.push(*cid);
                    if a["type"].as_i64() != Some(2) || a["queue"].as_i64() != Some(2) {
                        errs.push(format!("抽中卡 {cid}: type/queue 异常 {a}"));
                    }
                    let bi = b["interval"].as_i64().unwrap_or(0);
                    let ai = a["interval"].as_i64().unwrap_or(-1);
                    let ivl_ok = if bi <= 30 { ai == bi } else { (1..=30).contains(&ai) };
                    if !ivl_ok || a["reps"] != b["reps"] {
                        errs.push(format!(
                            "抽中卡 {cid}: 新笔记间隔规则不符/ reps 被改动 {} → {} / {} → {}",
                            b["interval"], a["interval"], b["reps"], a["reps"]
                        ));
                    }
                }
            }
            if picked1.len() != 10 {
                errs.push(format!("第 1 次抽取后应有 10 张变为今日到期，实际 {}", picked1.len()));
            }
            if let Some(t) = a_today.first() {
                let bt = &before_today[t];
                let at = &after1_today[t];
                if at["due"] != bt["due"] || at["interval"] != bt["interval"] || at["reps"] != bt["reps"] {
                    errs.push("原有今日到期卡被误改（due/interval/reps 变化）".into());
                }
            }
            let after1_b = infos(&b_future).await;
            for cid in &b_future {
                if after1_b[cid]["due"] != before_b[cid]["due"]
                    || after1_b[cid]["interval"] != before_b[cid]["interval"]
                {
                    errs.push(format!("非目标牌组 B 的卡 {cid} 被误改"));
                }
            }
            if reviewed_today().await != rev0 {
                errs.push("生成今日复习卡后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }

            // 2. 再次仅传 A：再抽 10 张，与第 1 次无交集，可抽总数降为 25
            let r2 = run_draw_today_core(vec![deck_a.clone()], 10, false, &mut p).await.unwrap();
            if !(r2.matched == 25 && r2.done == 10 && r2.failed == 0) {
                errs.push(format!(
                    "第 2 次抽取：matched={} done={} failed={} err={:?}（期望 25/10/0）",
                    r2.matched, r2.done, r2.failed, r2.error
                ));
            }
            let after2 = infos(&all_a).await;
            let mut picked2: Vec<i64> = Vec::new();
            for cid in &all_a {
                if !picked1.contains(cid)
                    && after2[cid]["due"].as_i64() == Some(today)
                    && before_a[cid]["due"].as_i64() != Some(today)
                {
                    picked2.push(*cid);
                }
            }
            if picked2.len() != 10 {
                errs.push(format!("第 2 次抽取后应新增 10 张今日到期，实际 {}", picked2.len()));
            }
            if picked1.iter().any(|c| picked2.contains(c)) {
                errs.push("两次抽取出现重复卡".into());
            }

            // 3. 可抽不足：请求 999 张，应返回剩余 15 张并全部成功
            let r3 = run_draw_today_core(vec![deck_a.clone()], 999, false, &mut p).await.unwrap();
            if !(r3.matched == 15 && r3.done == 15 && r3.failed == 0) {
                errs.push(format!(
                    "可抽不足场景：matched={} done={} failed={} err={:?}（期望 15/15/0）",
                    r3.matched, r3.done, r3.failed, r3.error
                ));
            }
            let r4 = run_draw_today_core(vec![deck_a.clone()], 10, false, &mut p).await.unwrap();
            if !(r4.matched == 0 && r4.done == 0 && r4.failed == 0) {
                errs.push(format!(
                    "可抽为空场景：matched={} done={} failed={}（期望 0/0/0）",
                    r4.matched, r4.done, r4.failed
                ));
            }
            let after_all = infos(&b_future).await;
            for cid in &b_future {
                if after_all[cid]["due"] != before_b[cid]["due"]
                    || after_all[cid]["interval"] != before_b[cid]["interval"]
                {
                    errs.push(format!("非目标牌组 B 的卡 {cid} 在后续抽取中被误改"));
                }
            }
            if reviewed_today().await != rev0 {
                errs.push("多次抽取后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }

            // 清理临时牌组（只删临时根牌组及其子牌组）
            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;
            let _ = ac("deleteDecks", json!({"decks": [probe], "cardsToo": true})).await;

            assert!(errs.is_empty(), "端到端验证失败：\n{}", errs.join("\n"));
            println!("今日复习卡片端到端验证全部通过（3 个场景）");
        });
    }

    /// 真机端到端（需本机 Anki + AnkiConnect 8765，手动触发）：
    /// `cargo test e2e_draw_today_per_deck_live_ankiconnect -- --ignored --nocapture`
    /// 验证「全部一级牌组」模式下：每个一级牌组独立分配 N 个名额，互不挤占；不足的牌组取全部，空牌组跳过。
    #[test]
    #[ignore = "需要本机 Anki + AnkiConnect；使用临时牌组"]
    fn e2e_draw_today_per_deck_live_ankiconnect() {
        tauri::async_runtime::block_on(async {
            let base = "_AI测试::今日复习每组E2E";
            let deck_a = format!("{base}::A");
            let deck_b = format!("{base}::B");
            let deck_c = format!("{base}::C");

            async fn add_new(deck: &str, prefix: &str, n: usize) -> Vec<i64> {
                let tag = format!("e2e_pd_{prefix}");
                let notes: Vec<Value> = (0..n)
                    .map(|i| {
                        json!({
                            "deckName": deck, "modelName": "Basic",
                            "fields": {"Front": format!("{prefix}-{i}"), "Back": "e2e"},
                            "tags": [&tag]
                        })
                    })
                    .collect();
                let r = ac("addNotes", json!({"notes": notes})).await.unwrap();
                assert_eq!(
                    r.as_array().map(|a| a.iter().filter(|x| x.is_i64()).count()).unwrap_or(0),
                    n,
                    "addNotes 返回异常: {r}"
                );
                find_ids(&format!("deck:\"{deck}\" tag:{tag}")).await.unwrap()
            }
            async fn set_due(cards: &[i64], days: &str) {
                let ok = ac("setDueDate", json!({"cards": cards, "days": days}))
                    .await
                    .unwrap();
                assert_eq!(ok.as_bool(), Some(true), "setDueDate({days}) 失败");
            }
            async fn infos(cids: &[i64]) -> std::collections::BTreeMap<i64, Value> {
                let v = ac("cardsInfo", json!({"cards": cids})).await.unwrap();
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c["cardId"].as_i64().unwrap(), c.clone()))
                    .collect()
            }
            async fn reviewed_today() -> Option<i64> {
                ac("getNumCardsReviewedToday", json!({})).await.ok()?.as_i64()
            }
            async fn today_index(probe_deck: &str) -> i64 {
                ac("createDeck", json!({"deck": probe_deck})).await.unwrap();
                let ids = add_new(probe_deck, "today", 1).await;
                set_due(&ids, "0").await;
                let info = infos(&ids).await;
                let today = info.values().next().unwrap()["due"].as_i64().unwrap();
                ac("deleteDecks", json!({"decks": [probe_deck], "cardsToo": true}))
                    .await
                    .unwrap();
                today
            }

            for d in [&deck_a, &deck_b, &deck_c] {
                ac("createDeck", json!({"deck": d})).await.unwrap();
            }
            let today = today_index(&format!("{base}::probe")).await;
            let mut errs: Vec<String> = Vec::new();
            let mut p = |_: usize, _: usize, _: usize| {};

            // A：30 张未来卡 + 1 张今日到期卡；B：5 张未来卡；C：无卡
            let a_future = add_new(&deck_a, "af", 30).await;
            for (i, cid) in a_future.iter().enumerate() {
                set_due(&[*cid], &format!("{}!", 5 + i)).await;
            }
            let a_today = add_new(&deck_a, "at", 1).await;
            set_due(&a_today, "0!").await;
            let b_future = add_new(&deck_b, "bf", 5).await;
            set_due(&b_future, "9!").await;

            let before_a = infos(&a_future).await;
            let before_b = infos(&b_future).await;
            let rev0 = reviewed_today().await;

            // 1. 一级牌组 A/B/C 分别抽 10 张：A 抽 10、B 不足取 5、C 跳过 → 共 15
            let r1 = run_draw_today_core(
                vec![deck_a.clone(), deck_b.clone(), deck_c.clone()],
                10,
                true,
                &mut p,
            )
            .await
            .unwrap();
            if !(r1.matched == 35 && r1.done == 15 && r1.failed == 0) {
                errs.push(format!(
                    "第 1 次每组抽取：matched={} done={} failed={} err={:?}（期望 35/15/0）",
                    r1.matched, r1.done, r1.failed, r1.error
                ));
            }
            let after1_a = infos(&a_future).await;
            let after1_b = infos(&b_future).await;
            let mut new_a1 = 0usize;
            let mut new_b1 = 0usize;
            for cid in &a_future {
                if after1_a[cid]["due"].as_i64() == Some(today)
                    && before_a[cid]["due"].as_i64() != Some(today)
                {
                    new_a1 += 1;
                    let bi = before_a[cid]["interval"].as_i64().unwrap_or(0);
                    let ai = after1_a[cid]["interval"].as_i64().unwrap_or(-1);
                    let ivl_ok = if bi <= 30 { ai == bi } else { (1..=30).contains(&ai) };
                    if !ivl_ok || after1_a[cid]["reps"] != before_a[cid]["reps"] {
                        errs.push(format!("A 抽中卡 {cid}: 新笔记间隔规则不符 {} → {}", bi, ai));
                    }
                }
            }
            for cid in &b_future {
                if after1_b[cid]["due"].as_i64() == Some(today)
                    && before_b[cid]["due"].as_i64() != Some(today)
                {
                    new_b1 += 1;
                    let bi = before_b[cid]["interval"].as_i64().unwrap_or(0);
                    let ai = after1_b[cid]["interval"].as_i64().unwrap_or(-1);
                    let ivl_ok = if bi <= 30 { ai == bi } else { (1..=30).contains(&ai) };
                    if !ivl_ok || after1_b[cid]["reps"] != before_b[cid]["reps"] {
                        errs.push(format!("B 抽中卡 {cid}: 新笔记间隔规则不符 {} → {}", bi, ai));
                    }
                }
            }
            if new_a1 != 10 {
                errs.push(format!("A 应抽取 10 张，实际 {new_a1}"));
            }
            if new_b1 != 5 {
                errs.push(format!("B 应抽取全部 5 张，实际 {new_b1}"));
            }
            if reviewed_today().await != rev0 {
                errs.push("每组抽取后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }

            // 2. 再次对 A/B 每组抽 10：A 再抽 10，B 已无可抽 → 共 10
            let r2 = run_draw_today_core(vec![deck_a.clone(), deck_b.clone()], 10, true, &mut p)
                .await
                .unwrap();
            if !(r2.matched == 20 && r2.done == 10 && r2.failed == 0) {
                errs.push(format!(
                    "第 2 次每组抽取：matched={} done={} failed={} err={:?}（期望 20/10/0）",
                    r2.matched, r2.done, r2.failed, r2.error
                ));
            }
            let after2_a = infos(&a_future).await;
            let after2_b = infos(&b_future).await;
            let new_a2 = a_future
                .iter()
                .filter(|cid| {
                    after2_a[*cid]["due"].as_i64() == Some(today)
                        && before_a[*cid]["due"].as_i64() != Some(today)
                })
                .count();
            if new_a2 != 20 {
                errs.push(format!("两次群组抽取后 A 应累计抽中 20 张，实际 {new_a2}"));
            }
            for cid in &b_future {
                if after2_b[cid]["due"] != after1_b[cid]["due"]
                    || after2_b[cid]["interval"] != after1_b[cid]["interval"]
                {
                    errs.push(format!("B 的卡 {cid} 在第二次抽取中被误改"));
                }
            }
            if reviewed_today().await != rev0 {
                errs.push("多次每组抽取后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }

            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;
            let _ = ac("deleteDecks", json!({"decks": [format!("{base}::probe")], "cardsToo": true})).await;

            assert!(errs.is_empty(), "每组端到端验证失败：\n{}", errs.join("\n"));
            println!("今日复习卡片·按一级牌组每组抽取端到端验证全部通过");
        });
    }

    #[test]
    fn spread_days_arg_builds_anki_due_syntax() {
        assert_eq!(spread_days_arg(1, 30, false), "1-30");
        assert_eq!(spread_days_arg(7, 7, false), "7");
        assert_eq!(spread_days_arg(3, 7, true), "3-7!");
        assert_eq!(spread_days_arg(5, 5, true), "5!");
    }

    #[test]
    fn validate_spread_range_rejects_bad_input() {
        assert!(validate_spread_range(1, 30).is_ok());
        assert!(validate_spread_range(0, 0).is_ok());
        assert!(validate_spread_range(1, 3650).is_ok());
        assert!(validate_spread_range(45, 30).is_err());
        assert!(validate_spread_range(1, 3651).is_err());
    }

    #[test]
    fn parse_spread_mode_defaults_random_and_rejects_unknown() {
        assert_eq!(parse_spread_mode(None).unwrap(), SpreadMode::Random);
        assert_eq!(parse_spread_mode(Some("")).unwrap(), SpreadMode::Random);
        assert_eq!(parse_spread_mode(Some("random")).unwrap(), SpreadMode::Random);
        assert_eq!(parse_spread_mode(Some("balanced")).unwrap(), SpreadMode::Balanced);
        assert!(parse_spread_mode(Some("weird")).is_err());
    }

    #[test]
    fn balanced_day_assignments_spreads_evenly_within_range() {
        let n = 124;
        let days = balanced_day_assignments(n, 1, 30, 0xC0FFEE);
        assert_eq!(days.len(), n);
        assert!(days.iter().all(|d| (1..=30).contains(d)));
        let mut cnt = [0usize; 31];
        for d in &days {
            cnt[*d as usize] += 1;
        }
        let mn = (1..=30).map(|d| cnt[d]).min().unwrap();
        let mx = (1..=30).map(|d| cnt[d]).max().unwrap();
        assert_eq!(mn, 4);
        assert_eq!(mx, 5);
        // 同 seed 可复现
        assert_eq!(days, balanced_day_assignments(n, 1, 30, 0xC0FFEE));
        // min == max（单值区间）
        assert!(balanced_day_assignments(10, 7, 7, 1).iter().all(|d| *d == 7));
        // n < span：每张卡落在不同天
        let few = balanced_day_assignments(10, 1, 30, 42);
        let mut uniq = few.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), 10);
        // 空列表 / 非法区间安全返回
        assert!(balanced_day_assignments(0, 1, 30, 1).is_empty());
        assert!(balanced_day_assignments(5, 30, 1, 1).is_empty());
    }

    #[test]
    fn filter_query_today_added_all_and_custom() {
        let all = filter_query(&[], Filter::TodayAdded);
        assert_eq!(all, "added:1 -is:suspended -is:buried");
        assert!(!all.contains("deck:"));
        assert!(!all.contains("is:new"));

        // 全空白牌组名同样按全库处理，不生成空括号 `()`
        let blank = filter_query(&["   ".to_string(), "".to_string()], Filter::TodayAdded);
        assert_eq!(blank, "added:1 -is:suspended -is:buried");

        // 父子同时选择时走 deck_terms 裁剪掉后代，且不加 is:new
        let custom = filter_query(
            &[
                "全栈交付::子组".to_string(),
                "全栈交付".to_string(),
                "英语".to_string(),
            ],
            Filter::TodayAdded,
        );
        assert!(custom.starts_with('(') && custom.contains(") added:1 -is:suspended -is:buried"));
        assert!(custom.contains("deck:\"全栈交付\""));
        assert!(custom.contains("deck:\"英语\""));
        assert!(!custom.contains("全栈交付::子组"));
        assert!(!custom.contains("is:new"));
    }

    #[test]
    fn parse_today_added_scope_validates_custom_and_all() {
        assert_eq!(parse_today_added_scope(None, &[]), Ok(true));
        assert_eq!(parse_today_added_scope(Some("all"), &[]), Ok(true));
        assert_eq!(parse_today_added_scope(Some(""), &[]), Ok(true));
        // all 模式忽略 decks（由 run_easy 强制清空 core_decks）
        assert_eq!(
            parse_today_added_scope(Some("all"), &["任意牌组".to_string()]),
            Ok(true)
        );
        assert!(parse_today_added_scope(Some("custom"), &[]).is_err());
        assert!(parse_today_added_scope(Some("custom"), &["  ".to_string(), "::".to_string()]).is_err());
        assert_eq!(
            parse_today_added_scope(Some("custom"), &["英语::听力".to_string()]),
            Ok(false)
        );
        assert!(parse_today_added_scope(Some("bogus"), &[]).is_err());
    }

    #[test]
    fn spread_ledger_persists_only_same_day_and_merges() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("ankihub-ta-ledger-test-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ledger.json");
        let day = "2026-12-30";

        assert!(read_spread_ledger_at(&file, day).is_empty());
        let ids: std::collections::BTreeSet<i64> = [10, 20, 30].into_iter().collect();
        write_spread_ledger_at(&file, day, &ids).unwrap();
        assert_eq!(read_spread_ledger_at(&file, day), ids);
        assert!(read_spread_ledger_at(&file, "2026-12-31").is_empty(), "跨调度日不应命中昨日台账");
        // 跨天写入覆盖旧台账
        let next_day_ids: std::collections::BTreeSet<i64> = [99].into_iter().collect();
        write_spread_ledger_at(&file, "2026-12-31", &next_day_ids).unwrap();
        assert!(read_spread_ledger_at(&file, day).is_empty());
        assert_eq!(read_spread_ledger_at(&file, "2026-12-31"), next_day_ids);
        write_spread_ledger_at(&file, day, &ids).unwrap();

        // 合并去重且保留原有记录
        let total = merge_into_spread_ledger_at(&file, day, &[30, 40, 40]).unwrap();
        assert_eq!(total, 4);
        let merged = read_spread_ledger_at(&file, day);
        assert!(merged.contains(&10) && merged.contains(&40) && merged.len() == 4);

        // 损坏 JSON 安全回退为空集，不 panic
        fs::write(&file, "{not-valid-json").unwrap();
        assert!(read_spread_ledger_at(&file, day).is_empty());

        // 空集写入删除文件
        write_spread_ledger_at(&file, day, &ids).unwrap();
        write_spread_ledger_at(&file, day, &std::collections::BTreeSet::new()).unwrap();
        assert!(!file.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn split_unscheduled_ids_respects_exclude_and_none() {
        let ex: std::collections::BTreeSet<i64> = [2, 4, 99].into_iter().collect();
        let (kept, skipped) = split_unscheduled_ids(vec![1, 2, 3, 4, 5], Some(&ex));
        assert_eq!(kept, vec![1, 3, 5]);
        assert_eq!(skipped, 2);
        let (kept_all, skipped_none) = split_unscheduled_ids(vec![1, 2, 3], None);
        assert_eq!(kept_all, vec![1, 2, 3]);
        assert_eq!(skipped_none, 0);
        let (empty_kept, all_skipped) = split_unscheduled_ids(vec![7, 8], Some(&[7, 8].into_iter().collect()));
        assert!(empty_kept.is_empty());
        assert_eq!(all_skipped, 2);
    }

    /// 真机端到端（需本机 Anki + AnkiConnect 8765，手动触发）：
    /// `cargo test e2e_today_added_skip_spread_live_ankiconnect -- --ignored --nocapture`
    /// 只在 `_AI测试::今日新增跳过排期E2E*` 临时牌组内建卡并删除；台账使用系统临时目录的独立文件，
    /// 绝不触碰用户真实台账文件，也不执行全库写入。
    #[test]
    #[ignore = "需要本机 Anki + AnkiConnect；使用临时牌组"]
    fn e2e_today_added_skip_spread_live_ankiconnect() {
        tauri::async_runtime::block_on(async {
            let base = "_AI测试::今日新增跳过排期E2E";
            let d1 = format!("{base}-a");
            let d_other = format!("{base}-b");
            let all_decks = vec![d1.clone(), d_other.clone()];
            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;
            for d in &all_decks {
                ac("createDeck", json!({"deck": d})).await.unwrap();
            }
            let ledger_path = std::env::temp_dir().join(format!("ankihub-ta-skip-e2e-{}.json", std::process::id()));
            let _ = fs::remove_file(&ledger_path);

            async fn add_cards(deck: &str, prefix: &str, n: usize) -> Vec<i64> {
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() % 1_000_000)
                    .unwrap_or(0);
                let tag = format!("e2e_taskip_{prefix}_{nanos}");
                let notes: Vec<Value> = (0..n)
                    .map(|i| {
                        json!({
                            "deckName": deck, "modelName": "Basic",
                            "fields": {"Front": format!("taskip-{prefix}-{i}"), "Back": "e2e"}, "tags": [tag.clone()]
                        })
                    })
                    .collect();
                let r = ac("addNotes", json!({"notes": notes})).await.unwrap();
                assert_eq!(r.as_array().map(|a| a.len()).unwrap_or(0), n, "addNotes 失败: {r}");
                find_ids(&format!("tag:{tag}")).await.unwrap()
            }
            async fn set_due(cards: &[i64], days: &str) {
                let ok = ac("setDueDate", json!({"cards": cards, "days": days})).await.unwrap();
                assert_eq!(ok.as_bool(), Some(true), "setDueDate({days}) 失败");
            }
            async fn infos(cids: &[i64]) -> std::collections::BTreeMap<i64, Value> {
                let v = ac("cardsInfo", json!({"cards": cids})).await.unwrap();
                v.as_array().unwrap().iter().map(|c| (c["cardId"].as_i64().unwrap(), c.clone())).collect()
            }

            let mut errs: Vec<String> = Vec::new();
            let mut p = |_: usize, _: usize, _: usize| {};
            let day_key = compute_today_added_day_key();
            let rev0 = ac("getNumCardsReviewedToday", json!({})).await.ok().and_then(|v| v.as_i64());

            // 探针拿 Anki 今日序号
            let probe = format!("{base}-probe");
            let _ = ac("createDeck", json!({"deck": probe})).await;
            let pids = add_cards(&probe, "probe", 1).await;
            set_due(&pids, "0").await;
            let today = infos(&pids).await.values().next().unwrap()["due"].as_i64().unwrap();
            let _ = ac("deleteDecks", json!({"decks": [probe], "cardsToo": true})).await;

            // d1 先建 8 张已学复习卡（模拟早上新增并学习过的卡，原间隔 40）
            let first8 = add_cards(&d1, "first8", 8).await;
            set_due(&first8, "40!").await;
            // 非目标牌组 4 张对照卡（验证 custom 范围跳过互不干扰）
            let other4 = add_cards(&d_other, "other4", 4).await;
            set_due(&other4, "60!").await;

            let prev0 = compute_spread_preview_at(vec![d1.clone()], false, true, &ledger_path, &day_key).await.unwrap();
            if prev0.total != 8 || prev0.skipped != 0 || prev0.remaining != 8 {
                errs.push(format!("初始预览异常: total={} skipped={} remaining={}", prev0.total, prev0.skipped, prev0.remaining));
            }

            // 第一次排期 2–10 天（均匀随机），并把成功卡 ID 写入临时台账
            let o1 = run_spread_filtered_core(
                vec![d1.clone()], Some(4), Filter::TodayAdded, 2, 10, false, SpreadMode::Random, None, &mut p,
            ).await.unwrap();
            if o1.result.matched != 8 || o1.result.done != 8 || o1.result.skipped != 0 || o1.succeeded_ids.len() != 8 {
                errs.push(format!("第一次排期结果异常: matched={} done={} skipped={} ids={}", o1.result.matched, o1.result.done, o1.result.skipped, o1.succeeded_ids.len()));
            }
            merge_into_spread_ledger_at(&ledger_path, &day_key, &o1.succeeded_ids).unwrap();
            let after1 = infos(&first8).await;

            // 模拟下午又有新增：同牌组再建 5 张未来复习卡（间隔 50）+ 1 张今日到期复习卡，另 2 张非目标牌组未来复习卡
            let later5 = add_cards(&d1, "later5", 5).await;
            set_due(&later5, "50!").await;
            let due_today1 = add_cards(&d1, "duetoday1", 1).await;
            set_due(&due_today1, "5!").await;
            set_due(&due_today1, "0").await;
            let later_other2 = add_cards(&d_other, "laterother2", 2).await;
            set_due(&later_other2, "70!").await;

            let prev1 = compute_spread_preview_at(vec![d1.clone()], false, true, &ledger_path, &day_key).await.unwrap();
            if prev1.total != 14 || prev1.skipped != 8 || prev1.remaining != 6 || prev1.recorded_total != 8 {
                errs.push(format!("增量预览异常: total={} skipped={} remaining={} recorded={}", prev1.total, prev1.skipped, prev1.remaining, prev1.recorded_total));
            }
            let prev_off = compute_spread_preview_at(vec![d1.clone()], false, false, &ledger_path, &day_key).await.unwrap();
            if prev_off.skipped != 0 || prev_off.remaining != 14 {
                errs.push(format!("关闭跳过时预览异常: skipped={} remaining={}", prev_off.skipped, prev_off.remaining));
            }

            // 第二次排期 15–25 天（均衡铺开 + 跳过已排期）：只动新加的 6 张，早上的 8 张保持不动
            let done_set1 = read_spread_ledger_at(&ledger_path, &day_key);
            let o2 = run_spread_filtered_core(
                vec![d1.clone()], Some(4), Filter::TodayAdded, 15, 25, false, SpreadMode::Balanced, Some(&done_set1), &mut p,
            ).await.unwrap();
            if o2.result.matched != 6 || o2.result.done != 6 || o2.result.failed != 0 || o2.result.skipped != 8 || o2.succeeded_ids.len() != 6 {
                errs.push(format!("第二次增量排期结果异常: matched={} done={} failed={} skipped={} ids={}", o2.result.matched, o2.result.done, o2.result.failed, o2.result.skipped, o2.succeeded_ids.len()));
            }
            merge_into_spread_ledger_at(&ledger_path, &day_key, &o2.succeeded_ids).unwrap();

            let after2_first8 = infos(&first8).await;
            for cid in &first8 {
                if after2_first8[cid]["due"] != after1[cid]["due"] || after2_first8[cid]["interval"] != after1[cid]["interval"] {
                    errs.push(format!("第一次已排期的卡 {cid} 被重复改期！due {} -> {}", after1[cid]["due"], after2_first8[cid]["due"]));
                }
            }
            let new6: Vec<i64> = later5.iter().chain(due_today1.iter()).copied().collect();
            let after2_new6 = infos(&new6).await;
            for cid in &new6 {
                let rel = after2_new6[cid]["due"].as_i64().unwrap() - today;
                if !(15..=25).contains(&rel) {
                    errs.push(format!("下午新增卡 {cid} 未落入 15–25 天区间: rel={rel}"));
                }
            }
            let other_check = infos(&other4.iter().chain(later_other2.iter()).copied().collect::<Vec<_>>()).await;
            for cid in &other4 {
                if other_check[cid]["due"].as_i64().unwrap() - today != 60 {
                    errs.push(format!("非目标牌组原对照卡 {cid} 被误改: due_rel={}", other_check[cid]["due"].as_i64().unwrap() - today));
                }
            }
            for cid in &later_other2 {
                if other_check[cid]["due"].as_i64().unwrap() - today != 70 {
                    errs.push(format!("非目标牌组后增卡 {cid} 被误改"));
                }
            }

            // 第三次排期（已无可排卡）：matched=0、done=0、skipped=14，全部到期日保持不变
            let before_third = infos(&[first8.clone(), later5.clone(), due_today1.clone()].concat()).await;
            let done_set2 = read_spread_ledger_at(&ledger_path, &day_key);
            let o3 = run_spread_filtered_core(
                vec![d1.clone()], Some(4), Filter::TodayAdded, 3, 7, false, SpreadMode::Random, Some(&done_set2), &mut p,
            ).await.unwrap();
            if o3.result.matched != 0 || o3.result.done != 0 || o3.result.skipped != 14 || !o3.succeeded_ids.is_empty() {
                errs.push(format!("第三次无增量排期异常: matched={} done={} skipped={}", o3.result.matched, o3.result.done, o3.result.skipped));
            }
            let after_third = infos(&[first8.clone(), later5.clone(), due_today1.clone()].concat()).await;
            for (cid, v) in &before_third {
                if after_third[cid]["due"] != v["due"] {
                    errs.push(format!("无可排时卡 {cid} 到期日被改动"));
                }
            }

            // 验证「补记当前未来到期卡」口径：只收未来复习卡，不收今日已到期复习卡
            let manual1 = add_cards(&d1, "manual1", 1).await;
            set_due(&manual1, "33!").await;
            let due_now2 = add_cards(&d1, "duenow2", 1).await;
            set_due(&due_now2, "6!").await;
            set_due(&due_now2, "0").await;
            let future_q_ids = find_ids(&today_added_draw_pool_query(&[d1.clone()])).await.unwrap();
            if !future_q_ids.contains(&manual1[0]) || future_q_ids.contains(&due_now2[0]) {
                errs.push("补记口径应包含未来到期复习卡、排除今日已到期复习卡".into());
            }
            let before_recorded = read_spread_ledger_at(&ledger_path, &day_key);
            merge_into_spread_ledger_at(&ledger_path, &day_key, &future_q_ids).unwrap();
            let after_mark = read_spread_ledger_at(&ledger_path, &day_key);
            if after_mark.len() != before_recorded.len() + 1 || !after_mark.contains(&manual1[0]) || after_mark.contains(&due_now2[0]) {
                errs.push(format!("补记台账结果异常: before={} after={}", before_recorded.len(), after_mark.len()));
            }

            // 关闭跳过（exclude=None）时，当日到期卡等仍会被纳入候选（total 为全量 16 张）
            let prev_final_off = compute_spread_preview_at(vec![d1.clone()], false, false, &ledger_path, &day_key).await.unwrap();
            if prev_final_off.total != 16 || prev_final_off.remaining != 16 || prev_final_off.skipped != 0 {
                errs.push(format!("最终关闭跳过预览异常: total={} skipped={} remaining={}", prev_final_off.total, prev_final_off.skipped, prev_final_off.remaining));
            }

            // 清理临时牌组与临时台账文件
            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;
            for d in &all_decks {
                let _ = ac("deleteDecks", json!({"decks": [d], "cardsToo": true})).await;
            }
            let names = ac("deckNames", json!({})).await.unwrap();
            if names.as_array().map(|a| a.iter().any(|n| n.as_str().unwrap_or("").starts_with(base))).unwrap_or(true) {
                errs.push(format!("临时牌组未清理干净: {names}"));
            }
            let _ = fs::remove_file(&ledger_path);
            if ac("getNumCardsReviewedToday", json!({})).await.ok().and_then(|v| v.as_i64()) != rev0 {
                errs.push("全过程 getNumCardsReviewedToday 发生变化（不应写 revlog）".into());
            }

            assert!(errs.is_empty(), "今日新增跳过重复排期 E2E 失败项：\n{}", errs.join("\n"));
            println!("e2e_today_added_skip_spread_live_ankiconnect 全部通过，临时牌组与临时台账已清理");
        });
    }

    /// 真机端到端（需本机 Anki + AnkiConnect 8765，手动触发）：
    /// `cargo test e2e_today_added_spread_live_ankiconnect -- --ignored --nocapture`
    /// 只在 `_AI测试::今日新增E2E` 下的临时牌组内建卡，结束后删除并核对已删除，绝不跑全库写测试。
    #[test]
    #[ignore = "需要本机 Anki + AnkiConnect；使用临时牌组"]
    fn e2e_today_added_spread_live_ankiconnect() {
        tauri::async_runtime::block_on(async {
            let base = "_AI测试::今日新增E2E";
            let d1 = format!("{base}-a");
            let d2 = format!("{base}-a::sub");
            let d3 = format!("{base}-b"); // 非目标对照牌组（不能被 d1 的 deck 查询命中）
            let all_decks = vec![d1.clone(), d2.clone(), d3.clone()];
            let _ = ac("createDeck", json!({"deck": base})).await;
            for d in &all_decks {
                ac("createDeck", json!({"deck": d})).await.unwrap();
            }

            async fn add_cards(deck: &str, prefix: &str, n: usize) -> Vec<i64> {
                // 每次建卡用唯一标签，避免同牌组后续反查把之前建的测试卡一起带出
                let tag = format!("e2e_ta_{prefix}");
                let notes: Vec<Value> = (0..n)
                    .map(|i| {
                        json!({
                            "deckName": deck, "modelName": "Basic",
                            "fields": {"Front": format!("ta-{prefix}-{i}"), "Back": "e2e-ta"},
                            "tags": [tag.clone()]
                        })
                    })
                    .collect();
                let r = ac("addNotes", json!({"notes": notes})).await.unwrap();
                assert_eq!(
                    r.as_array().map(|a| a.iter().filter(|x| x.is_i64()).count()).unwrap_or(0),
                    n,
                    "addNotes 返回异常: {r}"
                );
                find_ids(&format!("tag:{tag}")).await.unwrap()
            }
            async fn set_due(cards: &[i64], days: &str) {
                let ok = ac("setDueDate", json!({"cards": cards, "days": days})).await.unwrap();
                assert_eq!(ok.as_bool(), Some(true), "setDueDate({days}) 失败");
            }
            async fn infos(cids: &[i64]) -> std::collections::BTreeMap<i64, Value> {
                let v = ac("cardsInfo", json!({"cards": cids})).await.unwrap();
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c["cardId"].as_i64().unwrap(), c.clone()))
                    .collect()
            }
            async fn reviewed_today() -> Option<i64> {
                ac("getNumCardsReviewedToday", json!({})).await.ok()?.as_i64()
            }

            // 探针求今日序号
            let probe = format!("{base}-probe");
            ac("createDeck", json!({"deck": probe})).await.unwrap();
            let pids = add_cards(&probe, "probe", 1).await;
            set_due(&pids, "0").await;
            let today = infos(&pids).await.values().next().unwrap()["due"].as_i64().unwrap();
            let _ = ac("deleteDecks", json!({"decks": [probe], "cardsToo": true})).await;

            // d1: 12 张今日新增但已学复习卡，原间隔 20..=31（均大于测试排期上限 12）
            let c_rev = add_cards(&d1, "rev", 12).await;
            for (i, cid) in c_rev.iter().enumerate() {
                set_due(&[*cid], &format!("{}!", 20 + i)).await;
            }
            // d2: 4 张复习卡（间隔 40）+ 6 张纯新卡 + 1 张暂停复习卡
            let c_sub_rev = add_cards(&d2, "subrev", 4).await;
            for cid in &c_sub_rev {
                set_due(&[*cid], "40!").await;
            }
            let c_sub_new = add_cards(&d2, "subnew", 6).await;
            let c_susp = add_cards(&d2, "susp", 1).await;
            set_due(&c_susp, "50!").await;
            let susp_ok = ac("suspend", json!({"cards": c_susp})).await.unwrap();
            assert_eq!(susp_ok.as_bool(), Some(true), "suspend 失败");
            // d3: 非目标牌组今日新增 5 张复习卡
            let c_other = add_cards(&d3, "other", 5).await;
            for cid in &c_other {
                set_due(&[*cid], "30!").await;
            }

            let mut errs: Vec<String> = Vec::new();
            let mut p = |_: usize, _: usize, _: usize| {};
            let tracked: Vec<i64> = c_rev
                .iter()
                .chain(c_sub_rev.iter())
                .chain(c_sub_new.iter())
                .chain(c_other.iter())
                .copied()
                .collect();
            let before_all = infos(&tracked).await;
            let before_susp = infos(&c_susp).await[&c_susp[0]].clone();
            let rev0 = reviewed_today().await;

            // —— 场景 A：custom 选父牌组 d1（含子牌组 d2），保留间隔、均匀随机 2–12 ——
            let cnt_custom = find_today_added_count(Some(vec![d1.clone()]), None).await.unwrap();
            if cnt_custom != 22 {
                errs.push(format!("custom 精确计数应为 22（不含暂停卡），实际 {cnt_custom}"));
            }
            let r1 = run_spread_core(
                vec![d1.clone()], Some(5), Filter::TodayAdded, 2, 12, false, SpreadMode::Random, &mut p,
            )
            .await
            .unwrap();
            if r1.matched != 22 || r1.done != 22 || r1.failed != 0 {
                errs.push(format!(
                    "场景A 返回异常: matched={} done={} failed={} err={:?}",
                    r1.matched, r1.done, r1.failed, r1.error
                ));
            }
            let after_a = infos(&tracked).await;
            for (i, cid) in c_rev.iter().enumerate() {
                let a = &after_a[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                if !(2..=12).contains(&rel) || a["interval"] != before_all[cid]["interval"] {
                    errs.push(format!("场景A 复习卡 {cid}: rel={rel} ivl={}（原间隔应 {} 不变）", a["interval"], 20 + i));
                }
            }
            for cid in &c_sub_rev {
                let a = &after_a[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                if !(2..=12).contains(&rel) || a["interval"].as_i64() != Some(40) {
                    errs.push(format!("场景A 子牌组复习卡 {cid} 异常: rel={rel} ivl={}", a["interval"]));
                }
            }
            for cid in &c_sub_new {
                let a = &after_a[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                if !(2..=12).contains(&rel) || a["queue"].as_i64() != Some(2) {
                    errs.push(format!("场景A 子牌组新卡 {cid} 未正常转为复习卡并排入区间: queue={} rel={rel}", a["queue"]));
                }
            }
            if infos(&c_susp).await[&c_susp[0]]["queue"] != before_susp["queue"]
                || infos(&c_susp).await[&c_susp[0]]["due"] != before_susp["due"]
            {
                errs.push("暂停卡被误改（应排除）".into());
            }
            for cid in &c_other {
                if after_a[cid]["due"] != before_all[cid]["due"] || after_a[cid]["interval"] != before_all[cid]["interval"] {
                    errs.push(format!("非目标牌组 d3 卡片 {cid} 被误改"));
                }
            }
            if reviewed_today().await != rev0 {
                errs.push("场景A 后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }

            // —— 场景 B：均衡铺开 + 重置间隔（!）2–12，22 张卡均摊到 11 天每天恰好 2 张且 interval=rel ——
            let r2 = run_spread_core(
                vec![d1.clone()], Some(7), Filter::TodayAdded, 2, 12, true, SpreadMode::Balanced, &mut p,
            )
            .await
            .unwrap();
            if r2.matched != 22 || r2.done != 22 || r2.failed != 0 {
                errs.push(format!("场景B 返回异常: matched={} done={} failed={}", r2.matched, r2.done, r2.failed));
            }
            let after_b = infos(&c_rev.iter().chain(c_sub_rev.iter()).chain(c_sub_new.iter()).copied().collect::<Vec<_>>()).await;
            let mut day_counts = std::collections::BTreeMap::<i64, usize>::new();
            for (cid, a) in &after_b {
                let rel = a["due"].as_i64().unwrap() - today;
                let ivl = a["interval"].as_i64().unwrap();
                if !(2..=12).contains(&rel) || ivl != rel {
                    errs.push(format!("场景B 卡 {cid}: rel={rel} ivl={ivl}（重置后应相等且在 2–12）"));
                }
                *day_counts.entry(rel).or_default() += 1;
            }
            if day_counts.len() != 11 || day_counts.values().any(|&n| n != 2) {
                errs.push(format!("场景B 均衡铺开应 11 天每天 2 张，实际 {day_counts:?}"));
            }
            if reviewed_today().await != rev0 {
                errs.push("场景B 后 getNumCardsReviewedToday 变化（不应写 revlog）".into());
            }
            println!("今日新增 E2E 均衡+重置 2–12 分布: {day_counts:?}");

            // —— 场景 C：all 模式只读计数与 Anki 原生搜索一致（只读不写）——
            let cnt_all = find_today_added_count(None, None).await.unwrap();
            let raw_all = find_ids("added:1 -is:suspended -is:buried").await.unwrap().len();
            if cnt_all != raw_all {
                errs.push(format!("全库只读计数不一致: find_today_added_count={cnt_all} vs Anki={raw_all}"));
            }
            let q_all = filter_query(&[], Filter::TodayAdded);
            assert_eq!(q_all, "added:1 -is:suspended -is:buried");

            // —— 清理临时牌组并核验 ——
            let _ = ac("deleteDecks", json!({"decks": all_decks, "cardsToo": true})).await;
            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;
            let names = ac("deckNames", json!({})).await.unwrap();
            if names.as_array().map(|a| a.iter().any(|n| n.as_str().unwrap_or("").starts_with(base))).unwrap_or(true) {
                errs.push(format!("临时牌组未清理干净: {names}"));
            }

            assert!(errs.is_empty(), "今日新增 E2E 失败项：\n{}", errs.join("\n"));
            println!("e2e_today_added_spread_live_ankiconnect 全部通过，临时牌组已清理");
        });
    }

    #[test]
    fn today_added_draw_pool_query_scopes_and_excludes_due_and_inactive() {
        let all = today_added_draw_pool_query(&[]);
        assert_eq!(
            all,
            "added:1 -is:suspended -is:buried is:review -is:learn -is:due"
        );
        assert!(!all.contains("()"));
        assert!(!all.contains("is:new"));

        let custom = today_added_draw_pool_query(&["英语".to_string(), "英语::听力".to_string()]);
        assert!(custom.starts_with("(deck:\"英语\") added:1 -is:suspended -is:buried is:review -is:learn -is:due"), "查询应为 {custom}");
        assert!(!custom.contains("英语::听力"));
        // 无顶层 or，追加括号拼接 cid 也安全
        let legacy = DrawPool::ReviewFuture.query(&["英语".to_string()]);
        assert_eq!(legacy, filter_query(&["英语".to_string()], Filter::ReviewFuture));
    }

    /// 真机端到端（需本机 Anki + AnkiConnect 8765，手动触发）：
    /// `cargo test e2e_draw_today_from_today_added_live_ankiconnect -- --ignored --nocapture`
    /// 只在 `_AI测试::今日新增抽卡E2E*` 临时牌组内操作，结束后删除；全库抽取池只做只读计数核验，绝不全库写。
    #[test]
    #[ignore = "需要本机 Anki + AnkiConnect；使用临时牌组"]
    fn e2e_draw_today_from_today_added_live_ankiconnect() {
        tauri::async_runtime::block_on(async {
            let base = "_AI测试::今日新增抽卡E2E";
            let d1 = format!("{base}-a");
            let d2 = format!("{base}-b");
            let d_other = format!("{base}-c");
            let all_decks = vec![d1.clone(), d2.clone(), d_other.clone()];
            let _ = ac("createDeck", json!({"deck": base})).await;
            for d in &all_decks {
                ac("createDeck", json!({"deck": d})).await.unwrap();
            }

            async fn add_cards(deck: &str, prefix: &str, n: usize) -> Vec<i64> {
                let tag = format!("e2e_tadraw_{prefix}");
                let notes: Vec<Value> = (0..n)
                    .map(|i| {
                        json!({
                            "deckName": deck, "modelName": "Basic",
                            "fields": {"Front": format!("tad-{prefix}-{i}"), "Back": "e2e"},
                            "tags": [tag.clone()]
                        })
                    })
                    .collect();
                let r = ac("addNotes", json!({"notes": notes})).await.unwrap();
                assert_eq!(r.as_array().map(|a| a.len()).unwrap_or(0), n);
                find_ids(&format!("tag:{tag}")).await.unwrap()
            }
            async fn set_due(cards: &[i64], days: &str) {
                let ok = ac("setDueDate", json!({"cards": cards, "days": days})).await.unwrap();
                assert_eq!(ok.as_bool(), Some(true), "setDueDate({days}) 失败");
            }
            async fn infos(cids: &[i64]) -> std::collections::BTreeMap<i64, Value> {
                let v = ac("cardsInfo", json!({"cards": cids})).await.unwrap();
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|c| (c["cardId"].as_i64().unwrap(), c.clone()))
                    .collect()
            }
            async fn reviewed_today() -> Option<i64> {
                ac("getNumCardsReviewedToday", json!({})).await.ok()?.as_i64()
            }

            // d1：12 张未来到期今日新增复习卡（ivl=25）+ 3 张今天已到期的今日新增复习卡
            let c1_fut = add_cards(&d1, "d1fut", 12).await;
            for cid in &c1_fut { set_due(&[*cid], "25!").await; }
            let c1_due = add_cards(&d1, "d1due", 3).await;
            set_due(&c1_due, "0!").await;
            // d2：8 张未来到期今日新增复习卡（ivl=40）+ 2 张暂停未来复习卡
            let c2_fut = add_cards(&d2, "d2fut", 8).await;
            for cid in &c2_fut { set_due(&[*cid], "40!").await; }
            let c2_susp = add_cards(&d2, "d2susp", 2).await;
            set_due(&c2_susp, "40!").await;
            ac("suspend", json!({"cards": c2_susp})).await.unwrap();
            // d_other：5 张未来到期今日新增复习卡（非目标牌组对照）
            let c_other = add_cards(&d_other, "other", 5).await;
            for cid in &c_other { set_due(&[*cid], "30!").await; }

            // 探针求今日序号
            let probe = format!("{base}-probe");
            ac("createDeck", json!({"deck": probe})).await.unwrap();
            let pids = add_cards(&probe, "probe", 1).await;
            set_due(&pids, "0").await;
            let today = infos(&pids).await.values().next().unwrap()["due"].as_i64().unwrap();
            let _ = ac("deleteDecks", json!({"decks": [probe], "cardsToo": true})).await;

            let mut errs: Vec<String> = Vec::new();
            let mut p = |_: usize, _: usize, _: usize| {};
            let tracked: Vec<i64> = c1_fut.iter().chain(c1_due.iter()).chain(c2_fut.iter()).chain(c_other.iter()).copied().collect();
            let before = infos(&tracked).await;
            let susp_before = infos(&c2_susp).await;
            let rev0 = reviewed_today().await;

            // —— 1. 可抽池精确计数：d1+d2 应为 20（排除今天已到期 3 张、暂停 2 张、非目标 5 张）——
            let pool_cnt = find_today_added_count(Some(vec![d1.clone(), d2.clone()]), Some("future_review".to_string())).await.unwrap();
            if pool_cnt != 20 {
                errs.push(format!("可抽池计数应为 20，实际 {pool_cnt}"));
            }
            let bad_pool = find_today_added_count(None, Some("bogus".to_string())).await;
            if bad_pool.is_ok() {
                errs.push("未知 pool 口径应报错".into());
            }

            // —— 2. custom 范围只从 d1 抽 5 张：due-today=0、interval 25 不变、revlog 不变，其余不动 ——
            let r1 = run_draw_today_pool_core(vec![d1.clone()], 5, false, DrawPool::TodayAddedFutureReview, &mut p).await.unwrap();
            if r1.matched != 12 || r1.done != 5 || r1.failed != 0 {
                errs.push(format!("场景A 返回异常: matched={} done={} failed={}", r1.matched, r1.done, r1.failed));
            }
            let after1 = infos(&tracked).await;
            let mut moved1 = 0;
            for cid in &c1_fut {
                let a = &after1[cid];
                let rel = a["due"].as_i64().unwrap() - today;
                if rel == 0 {
                    moved1 += 1;
                    if a["interval"].as_i64() != Some(25) {
                        errs.push(format!("场景A 抽中卡 {cid} 间隔被改动: {}", a["interval"]));
                    }
                } else if a["due"] != before[cid]["due"] {
                    errs.push(format!("场景A 未抽中卡 {cid} due 被改动"));
                }
            }
            if moved1 != 5 { errs.push(format!("场景A d1 实际变为今天到期 {moved1} 张（应 5 张）")); }
            for cid in c1_due.iter().chain(c2_fut.iter()).chain(c_other.iter()) {
                if after1[cid]["due"] != before[cid]["due"] || after1[cid]["interval"] != before[cid]["interval"] {
                    errs.push(format!("场景A 非抽取对象卡 {cid} 被误改"));
                }
            }
            if reviewed_today().await != rev0 { errs.push("场景A 后 revlog 数量变化".into()); }

            // —— 3. custom 范围选 d2 抽 999（超额取全部）：8 张可抽全部变今天到期，d2 可抽池清零 ——
            let r2 = run_draw_today_pool_core(vec![d2.clone()], 999, false, DrawPool::TodayAddedFutureReview, &mut p).await.unwrap();
            if r2.matched != 8 || r2.done != 8 || r2.failed != 0 {
                errs.push(format!("场景B 返回异常: matched={} done={} failed={}", r2.matched, r2.done, r2.failed));
            }
            let after2 = infos(&c2_fut).await;
            for (cid, a) in &after2 {
                if a["due"].as_i64().unwrap() - today != 0 || a["interval"].as_i64() != Some(40) {
                    errs.push(format!("场景B 卡 {cid} 未按预期改为今天到期且保留间隔: due={} ivl={}", a["due"], a["interval"]));
                }
            }
            let pool_cnt2 = find_today_added_count(Some(vec![d2.clone()]), Some("future_review".to_string())).await.unwrap();
            if pool_cnt2 != 0 { errs.push(format!("场景B 抽完后 d2 可抽池应清零，实际 {pool_cnt2}")); }
            let susp_after = infos(&c2_susp).await;
            for (cid, b) in &susp_before {
                if susp_after[cid]["queue"].as_i64() != b["queue"].as_i64() || susp_after[cid]["due"] != b["due"] {
                    errs.push(format!("暂停卡 {cid} 被误改"));
                }
            }
            if reviewed_today().await != rev0 { errs.push("场景B 后 revlog 数量变化".into()); }

            // —— 4. 全库可抽池只读核验（不执行全库写）——
            let cnt_all_pool = find_today_added_count(None, Some("future_review".to_string())).await.unwrap();
            let raw_all_pool = find_ids(&today_added_draw_pool_query(&[])).await.unwrap().len();
            if cnt_all_pool != raw_all_pool {
                errs.push(format!("全库可抽池只读计数不一致: {cnt_all_pool} vs {raw_all_pool}"));
            }

            // —— 清理临时牌组并核验 ——
            let _ = ac("deleteDecks", json!({"decks": all_decks, "cardsToo": true})).await;
            let _ = ac("deleteDecks", json!({"decks": [base], "cardsToo": true})).await;
            let names = ac("deckNames", json!({})).await.unwrap();
            if names.as_array().map(|a| a.iter().any(|n| n.as_str().unwrap_or("").starts_with(base))).unwrap_or(true) {
                errs.push(format!("临时牌组未清理干净: {names}"));
            }

            assert!(errs.is_empty(), "今日新增抽卡 E2E 失败项：\n{}", errs.join("\n"));
            println!("e2e_draw_today_from_today_added_live_ankiconnect 全部通过，临时牌组已清理");
        });
    }

    #[test]
    fn filter_query_review_all_excludes_learning() {
        let q = filter_query(&["全栈交付".to_string()], Filter::ReviewAll);
        assert!(q.contains("is:review -is:learn"));
        assert!(!q.contains("-is:due"));
    }

    #[test]
    fn filter_query_review_future_excludes_due_and_learning() {
        let q = filter_query(&["全栈交付".to_string()], Filter::ReviewFuture);
        assert!(q.contains("is:review -is:learn -is:due"));
        assert!(q.contains("deck:"));
    }

    #[test]
    fn validate_draw_today_count_enforces_range() {
        assert!(validate_draw_today_count(1).is_ok());
        assert!(validate_draw_today_count(100).is_ok());
        assert!(validate_draw_today_count(1000).is_ok());
        assert!(validate_draw_today_count(0).is_err());
        assert!(validate_draw_today_count(1001).is_err());
    }

    #[test]
    fn pick_random_ids_is_bounded_unique_and_reproducible() {
        let ids = (1..=1000).collect::<Vec<i64>>();
        let a = pick_random_ids(&ids, 100, 42);
        assert_eq!(a.len(), 100);
        let uniq: std::collections::BTreeSet<i64> = a.iter().copied().collect();
        assert_eq!(uniq.len(), 100);
        assert!(a.iter().all(|id| ids.contains(id)));
        assert_eq!(a, pick_random_ids(&ids, 100, 42));
        // 抽满 / 超额时返回全部且顺序可复现
        let all = pick_random_ids(&ids, 2000, 7);
        assert_eq!(all.len(), ids.len());
        let all_uniq: std::collections::BTreeSet<i64> = all.iter().copied().collect();
        assert_eq!(all_uniq.len(), ids.len());
        // 边界：n=0 / 空列表
        assert!(pick_random_ids(&ids, 0, 1).is_empty());
        assert!(pick_random_ids(&[], 10, 1).is_empty());
        // 小样本：4 选 2 必须 2 个不重复
        let small = pick_random_ids(&[10, 20, 30, 40], 2, 9);
        assert_eq!(small.len(), 2);
        assert_ne!(small[0], small[1]);
    }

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
        assert_eq!(parsed.backup_keep_count, DEFAULT_BACKUP_KEEP);
        assert_eq!(parsed.backup_dir, None);
        let parsed: AppSettings = serde_json::from_str(
            r#"{"retention_days":7,"backup_keep_count":5,"backup_dir":"/data/bk"}"#,
        )
        .unwrap();
        assert_eq!(parsed.backup_keep_count, 5);
        assert_eq!(parsed.backup_dir.as_deref(), Some("/data/bk"));
    }

    fn make_backup_dir(root: &Path, name: &str, bytes: usize) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("collection.anki2"), vec![0u8; bytes]).unwrap();
        dir
    }

    #[test]
    fn prune_backups_keeps_newest_configured_copies() {
        let root = temp_dir("prune-keep-count");
        let names = [
            "20261201-100000",
            "20261202-100000",
            "20261203-100000",
            "20261204-100000",
            "20261205-100000",
        ];
        for (i, n) in names.iter().enumerate() {
            make_backup_dir(&root, n, 16 * (i + 1));
        }
        let other = root.join("manual-folder");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("note.txt"), b"keep").unwrap();

        let (removed, freed) = prune_backups_in(&root, 3);
        assert_eq!(removed, 2);
        assert_eq!(freed, 16 + 32);
        assert!(!root.join(names[0]).exists());
        assert!(!root.join(names[1]).exists());
        for n in &names[2..] {
            assert!(root.join(n).exists(), "{n} 应保留");
        }
        assert!(other.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_backups_keeps_all_when_under_limit() {
        let root = temp_dir("prune-under-limit");
        let a = make_backup_dir(&root, "20261201-100000", 8);
        let b = make_backup_dir(&root, "20261202-100000", 8);
        let (removed, freed) = prune_backups_in(&root, 3);
        assert_eq!(removed, 0);
        assert_eq!(freed, 0);
        assert!(a.exists());
        assert!(b.exists());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_backups_counts_root_and_optimize_together() {
        let root = temp_dir("prune-merge-optimize");
        let opt = root.join("optimize");
        let r1 = make_backup_dir(&root, "20261201-100000", 10);
        let r2 = make_backup_dir(&root, "20261203-100000", 20);
        let o1 = make_backup_dir(&opt, "20261202-100000", 30);
        let o2 = make_backup_dir(&opt, "20261203-100000-2", 40); // 与 r2 同秒，-2 后缀视为更新
        let media = o2.join("media");
        fs::create_dir_all(&media).unwrap();
        fs::write(media.join("a.jpg"), vec![0u8; 100]).unwrap();
        let csv = opt.join("media-audit-20261201-000000.csv");
        fs::write(&csv, b"a,b").unwrap();

        // 递归统计：子目录里的原图备份也计入
        assert_eq!(dir_size(&o2), 140);

        // 4 份留 2 份：最新为 o2、r2，删 o1 与 r1
        let (removed, freed) = prune_backups_in(&root, 2);
        assert_eq!(removed, 2);
        assert_eq!(freed, 10 + 30);
        assert!(!r1.exists());
        assert!(!o1.exists());
        assert!(r2.exists());
        assert!(o2.exists());
        assert!(csv.exists());

        // 份数收紧到 1：r2 被删，只剩 o2
        let (removed, freed) = prune_backups_in(&root, 1);
        assert_eq!(removed, 1);
        assert_eq!(freed, 20);
        assert!(!r2.exists());
        assert!(o2.exists());
        assert!(csv.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_backups_removes_empty_optimize_dir_but_keeps_its_files() {
        let root = temp_dir("prune-optimize-empty");
        let opt = root.join("optimize");
        let a = make_backup_dir(&opt, "20261201-100000", 12);
        let b = make_backup_dir(&opt, "20261202-100000-2", 16);
        let csv = opt.join("media-audit-20261201-000000.csv");
        fs::write(&csv, b"a,b").unwrap();

        let (removed, freed) = prune_backups_in(&root, 0);
        assert_eq!(removed, 2);
        assert_eq!(freed, 28);
        assert!(!a.exists());
        assert!(!b.exists());
        // 还有 CSV 时 optimize 目录保留
        assert!(opt.exists());
        assert!(csv.exists());

        fs::remove_file(&csv).unwrap();
        // CSV 也清掉后，空的 optimize 目录被顺手删除
        let _ = prune_backups_in(&root, 1);
        assert!(!opt.exists());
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
}

#[cfg(test)]
mod ankiconnect_config_tests {
    use super::parse_ankiconnect_addr;

    #[test]
    fn reads_custom_ankiconnect_port_and_defaults() {
        assert_eq!(
            parse_ankiconnect_addr(r#"{"webBindAddress":"127.0.0.1","webBindPort":18768}"#),
            Some(("127.0.0.1".to_string(), 18768))
        );
        assert_eq!(
            parse_ankiconnect_addr(r#"{"webBindPort":"18769"}"#),
            Some(("127.0.0.1".to_string(), 18769))
        );
        assert_eq!(
            parse_ankiconnect_addr(r#"{"apiKey":null}"#),
            Some(("127.0.0.1".to_string(), 8765))
        );
        assert_eq!(parse_ankiconnect_addr("not json"), None);
    }
}

#[cfg(test)]
mod sync_error_tests {
    use super::{is_editor_conflict_error, is_unsupported_action_error, sync_failure_message};

    #[test]
    fn editor_conflict_becomes_actionable_chinese_hint() {
        let raw = "Close editors before changing collection lifecycle.";
        assert!(is_editor_conflict_error(raw));
        let msg = sync_failure_message(raw);
        assert!(msg.contains("浏览/编辑窗口"), "应说明冲突原因：{msg}");
        assert!(msg.contains("重试同步"), "应给出重试入口：{msg}");
        assert!(!msg.contains("lifecycle"), "不应直接暴露英文原文：{msg}");
    }

    #[test]
    fn other_sync_errors_keep_original_detail() {
        let msg = sync_failure_message("authentication required");
        assert!(msg.starts_with("同步未完成：authentication required"));
        assert!(!is_editor_conflict_error("authentication required"));
    }

    #[test]
    fn detects_ankiconnect_unsupported_action() {
        assert!(is_unsupported_action_error("unsupported action"));
        assert!(is_unsupported_action_error("Unsupported Action"));
        assert!(!is_unsupported_action_error("collection operation is active"));
    }
}
