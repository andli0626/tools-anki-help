//! 三类同步服务（Anki 官方 ankiweb / 本机自建 local / 三方自建 third_party）统一编排与状态汇总。
//!
//! 核心原则：
//! - 「Anki 客户端同步目标」与「本机服务进程运行状态」解耦；
//! - 密码只通过 stdin 传给内嵌 Python 辅助脚本，绝不落盘到 settings.json、不进日志；
//! - 写 prefs21.db 前必须退出 Anki，写前自动备份，AnkiWeb 凭证快照不被自建凭证覆盖。

use crate::anki::ThirdPartyProfile;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const HELPER_SOURCE: &str = include_str!("../scripts/anki_sync_client_ctl.py");
const HELPER_ENV: &str = "ANKIHUB_HELPER_SCRIPT";
const ANKI_PY_ENV: &str = "ANKIHUB_ANKI_PYTHON";
const ANKI_CONNECT_WAIT: Duration = Duration::from_secs(60);

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ThirdPartyInput {
    pub id: Option<String>,
    pub name: Option<String>,
    pub url: String,
    pub username: String,
    pub profile: Option<String>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SwitchTargetInput {
    pub kind: String, // "ankiweb" | "local" | "third_party"
    pub url: Option<String>,
    pub name: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub profile: Option<String>,
    pub save_profile: Option<bool>,
}

pub(crate) fn mask_user(user: &str) -> String {
    let u = user.trim();
    if u.is_empty() {
        return String::new();
    }
    if let Some((name, domain)) = u.split_once('@') {
        let keep: String = name.chars().take(2).collect();
        return format!("{}***@{}", if keep.is_empty() { "*" } else { &keep }, domain);
    }
    "***".to_string()
}

/// 规范化自建同步服务 URL：补 http://、限定 http(s)、去 query/fragment、保证路径以 / 结尾。
pub(crate) fn normalize_url(raw: &str) -> Result<String, String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return Err("服务地址不能为空".into());
    }
    if !s.contains("://") {
        s = format!("http://{s}");
    }
    let scheme_end = s.find("://").unwrap_or(0);
    let scheme = s[..scheme_end].to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(format!("仅支持 http / https 服务地址：{s}"));
    }
    let rest = &s[scheme_end + 3..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return Err("服务地址无效（缺少主机名，且不支持内嵌账号密码）".into());
    }
    let tail = &rest[authority_end..];
    if tail.contains('?') || tail.contains('#') {
        return Err("服务地址不能包含查询参数（?）或片段（#）".into());
    }
    let path = if tail.is_empty() { "/" } else { tail };
    let path = if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    };
    let default_port = if scheme == "https" { 443 } else { 80 };
    let (host_part, port) = parse_authority(authority, default_port)?;
    if port == 0 {
        return Err(format!("端口号无效：{authority}"));
    }
    let netloc = if port == default_port {
        host_part
    } else {
        format!("{host_part}:{port}")
    };
    Ok(format!("{scheme}://{netloc}{path}"))
}

fn parse_authority(authority: &str, default_port: u16) -> Result<(String, u16), String> {
    if authority.starts_with('[') {
        let end = authority
            .find(']')
            .ok_or_else(|| "IPv6 地址缺少 ]".to_string())?;
        let host = format!("{}", &authority[..=end]).to_ascii_lowercase();
        let after = &authority[end + 1..];
        if after.is_empty() {
            return Ok((host, default_port));
        }
        let p = after
            .strip_prefix(':')
            .ok_or_else(|| "IPv6 地址端口格式错误".to_string())?
            .parse::<u16>()
            .map_err(|_| format!("端口无效：{after}"))?;
        return Ok((host, p));
    }
    if let Some((h, p)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return Err("IPv6 地址请用 [ ] 括起来".into());
        }
        let port = p.parse::<u16>().map_err(|_| format!("端口无效：{p}"))?;
        return Ok((h.to_ascii_lowercase(), port));
    }
    Ok((authority.to_ascii_lowercase(), default_port))
}

/// 提取 (host, port)，缺省端口按 http=80 / https=443 处理。
pub(crate) fn extract_host_port(url: &str) -> Option<(String, u16)> {
    let u = normalize_url(url).ok()?;
    let scheme_end = u.find("://")?;
    let scheme = &u[..scheme_end];
    let default_port: u16 = if scheme == "https" { 443 } else { 80 };
    let rest = &u[scheme_end + 3..];
    let end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.starts_with('[') {
        let rb = authority.find(']')?;
        let host = authority[1..rb].to_ascii_lowercase();
        let after = &authority[rb + 1..];
        if after.is_empty() {
            return Some((host, default_port));
        }
        let p = after.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host, p));
    }
    if let Some((h, p)) = authority.rsplit_once(':') {
        return Some((h.to_ascii_lowercase(), p.parse::<u16>().ok()?));
    }
    Some((authority.to_ascii_lowercase(), default_port))
}

/// 判定当前客户端自定义 URL 属于三类中的哪一类；返回 (kind, 显示名称, 匹配到的三方配置 id)。
pub(crate) fn classify_target(
    custom_sync_url: &str,
    local_port: u16,
    saved: &[ThirdPartyProfile],
) -> (String, String, Option<String>) {
    let cu = custom_sync_url.trim();
    if cu.is_empty() || cu.to_ascii_lowercase().contains("ankiweb.net") {
        return ("ankiweb".into(), "Anki 官方服务".into(), None);
    }
    let norm = normalize_url(cu).unwrap_or_else(|_| cu.to_string());
    for p in saved {
        if normalize_url(&p.url).ok().as_deref() == Some(norm.as_str()) {
            let name = if p.name.trim().is_empty() {
                extract_host_port(&p.url)
                    .map(|(h, pt)| format!("{h}:{pt}"))
                    .unwrap_or_else(|| p.url.clone())
            } else {
                p.name.trim().to_string()
            };
            return ("third_party".into(), format!("三方自建 · {name}"), Some(p.id.clone()));
        }
    }
    if let Some((host, port)) = extract_host_port(&norm) {
        if matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1") && port == local_port {
            return ("local".into(), "本机自建服务".into(), None);
        }
    }
    ("other".into(), "其他自定义服务".into(), None)
}

fn find_anki_python() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var(ANKI_PY_ENV) {
        if !p.trim().is_empty() && Path::new(p.trim()).is_file() {
            return Ok(PathBuf::from(p.trim()));
        }
    }
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    let mut candidates = vec![
        home.join("Library/Application Support/AnkiProgramFiles/.venv/bin/python"),
        home.join(".local/share/AnkiProgramFiles/.venv/bin/python"),
    ];
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(&la).join("AnkiProgramFiles/.venv/Scripts/python.exe"));
        candidates.push(PathBuf::from(&la).join("Programs/Anki/.venv/Scripts/python.exe"));
    }
    for c in candidates {
        if c.is_file() {
            return Ok(c);
        }
    }
    Err(format!(
        "找不到 Anki 自带 Python（请确认已安装桌面版 Anki；macOS 默认路径为 ~/Library/Application Support/AnkiProgramFiles/.venv/bin/python，Windows 默认路径为 %LOCALAPPDATA%\\AnkiProgramFiles\\.venv\\Scripts\\python.exe，也可用环境变量 {ANKI_PY_ENV} 指定）"
    ))
}

pub(crate) fn state_file_path() -> PathBuf {
    if let Ok(p) = std::env::var("ANKIHUB_SYNC_STATE_FILE") {
        if !p.trim().is_empty() {
            return PathBuf::from(p.trim());
        }
    }
    crate::anki::settings_dir().join("sync_client_state.json")
}

fn helper_script_path() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var(HELPER_ENV) {
        if !p.trim().is_empty() {
            let path = PathBuf::from(p.trim());
            if path.is_file() {
                return Ok(path);
            }
            return Err(format!("指定的同步辅助脚本不存在：{}", path.display()));
        }
    }
    let path = crate::anki::settings_dir()
        .join("scripts")
        .join("anki_sync_client_ctl.py");
    let need_write = match std::fs::read_to_string(&path) {
        Ok(cur) => cur != HELPER_SOURCE,
        Err(_) => true,
    };
    if need_write {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建辅助脚本目录失败：{e}"))?;
        }
        let tmp = path.with_extension("py.tmp");
        std::fs::write(&tmp, HELPER_SOURCE).map_err(|e| format!("写入同步辅助脚本失败：{e}"))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("替换同步辅助脚本失败：{e}"))?;
    }
    Ok(path)
}

fn parse_last_json(stdout: &str) -> Option<Value> {
    for line in stdout.lines().rev() {
        let t = line.trim();
        if t.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(t) {
                return Some(v);
            }
        }
    }
    serde_json::from_str::<Value>(stdout.trim()).ok()
}

/// 调用内嵌 Python 辅助脚本；password 非空时只从 stdin 写入，不拼进命令行参数。
pub(crate) fn run_helper(args: &[String], password: Option<&str>) -> Result<Value, String> {
    let python = find_anki_python()?;
    let script = helper_script_path()?;
    let mut full: Vec<String> = vec![
        script.display().to_string(),
        args[0].clone(),
        "--state-file".into(),
        state_file_path().display().to_string(),
    ];
    full.extend_from_slice(&args[1..]);
    let mut cmd = Command::new(&python);
    // GUI 进程拉起 Anki 的 python.exe（控制台程序）时必须隐藏控制台窗口，否则每次刷新状态都会闪出黑框
    crate::winproc::hide_console(&mut cmd);
    cmd.args(&full)
        // Windows 下 Python 管道默认按系统代码页（如 GBK）编码输出，Rust 侧按 UTF-8 解析会乱码；
        // 统一要求辅助脚本用 UTF-8 输出（脚本内部也会 reconfigure stdout/stderr）。
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .stdin(if password.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 Anki Python 辅助脚本失败：{e}"))?;
    if let Some(pw) = password {
        if let Some(mut stdin) = child.stdin.take() {
            let payload = format!("{pw}\n");
            stdin
                .write_all(payload.as_bytes())
                .map_err(|e| format!("向辅助脚本传递凭证失败：{e}"))?;
            drop(stdin);
        }
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("等待辅助脚本完成失败：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    match parse_last_json(&stdout) {
        Some(v) => Ok(v),
        None => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let detail = if stderr.trim().is_empty() { stdout.trim() } else { stderr.trim() };
            Err(format!("同步辅助脚本输出无法解析：{}", tail_chars(detail, 300)))
        }
    }
}

fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        s.chars().skip(n - max).collect()
    }
}

fn helper_err(v: &Value, fallback: &str) -> String {
    v.get("error")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| v.get("message").and_then(|x| x.as_str()).filter(|s| !s.is_empty()))
        .unwrap_or(fallback)
        .to_string()
}

async fn probe_health(base_url: &str, timeout: Duration) -> (bool, u64, String) {
    let base = match normalize_url(base_url) {
        Ok(u) => u,
        Err(e) => return (false, 0, e),
    };
    let health_url = format!("{base}health");
    // 不走系统代理：Windows 系统代理（如 127.0.0.1:7897）默认只绕过 localhost/192.168/10/172.16-31，
    // 会把节点小宝（100.66.1.2）这类 ZeroTier/Tailscale 内网地址也代理出去，导致 /health 返回 502、页面误报“服务不可达”。
    let client = match reqwest::Client::builder().no_proxy().timeout(timeout).build() {
        Ok(c) => c,
        Err(e) => return (false, 0, format!("创建 HTTP 客户端失败：{e}")),
    };
    let t0 = Instant::now();
    match client.get(&health_url).send().await {
        Ok(resp) => {
            let ms = t0.elapsed().as_millis() as u64;
            let status = resp.status();
            if status.is_success() {
                (true, ms, format!("服务在线（HTTP {}）", status.as_u16()))
            } else {
                (false, ms, format!("服务返回 HTTP {}", status.as_u16()))
            }
        }
        Err(e) => (false, t0.elapsed().as_millis() as u64, format!("无法连接服务：{e}")),
    }
}

fn public_profile(p: &ThirdPartyProfile) -> Value {
    let host_label = extract_host_port(&p.url)
        .map(|(h, port)| format!("{h}:{port}"))
        .unwrap_or_else(|| p.url.clone());
    let builtin = crate::builtin_sync::builtin_for(&p.url, &p.username);
    json!({
        "id": p.id,
        "name": if p.name.trim().is_empty() { host_label } else { p.name.clone() },
        "url": p.url,
        "username": p.username,
        "username_masked": mask_user(&p.username),
        "profile": p.profile,
        "updated_at": p.updated_at,
        "password_saved": false,
        "builtin": builtin.is_some(),
        "is_preferred": builtin.map(|b| b.preferred).unwrap_or(false),
        "has_default_password": crate::builtin_sync::has_default_password(&p.url, &p.username),
    })
}

fn third_party_public_list() -> Vec<Value> {
    let mut list: Vec<ThirdPartyProfile> = crate::anki::load_settings().third_party_profiles;
    // 内置默认首选项（节点小宝）排最前，其余保持原顺序
    list.sort_by_key(|p| {
        let is_preferred = crate::builtin_sync::builtin_for(&p.url, &p.username)
            .map(|b| b.preferred)
            .unwrap_or(false);
        if is_preferred { 0 } else { 1 }
    });
    list.iter().map(public_profile).collect()
}

/// 解析三方自建服务密码：用户手输优先；为空且 URL + 账号匹配内置默认时用内置默认密码。
pub(crate) fn resolve_third_party_password(url: &str, username: &str, input_password: &str) -> Result<String, String> {
    if !input_password.is_empty() {
        return Ok(input_password.to_string());
    }
    if let Some(pw) = crate::builtin_sync::default_password_for(url, username) {
        return Ok(pw.to_string());
    }
    if crate::builtin_sync::builtin_for(url, username).is_some() {
        return Err("该服务为内置默认配置，但当前安装包未内置默认同步密码，请手动输入同步密码".into());
    }
    Err("请填写三方自建服务的同步密码（密码不会被保存，仅用于本次登录换取同步凭证）".into())
}

fn upsert_third_party(input: ThirdPartyInput, fallback_username: &str, fallback_profile: &str) -> Result<Value, String> {
    let url = normalize_url(&input.url)?;
    let username = if input.username.trim().is_empty() {
        fallback_username.trim().to_string()
    } else {
        input.username.trim().to_string()
    };
    if username.is_empty() {
        return Err("请填写同步账号".into());
    }
    let profile = input
        .profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_profile.trim())
        .to_string();
    let name: String = input
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            extract_host_port(&url)
                .map(|(h, p)| format!("{h}:{p}"))
                .unwrap_or_else(|| url.clone())
        });
    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut settings = crate::anki::load_settings();
    let mut matched_id: Option<String> = None;
    for item in &mut settings.third_party_profiles {
        let same_id = input.id.as_deref().map(|id| item.id == id).unwrap_or(false);
        let same_target = item.url == url && item.username.eq_ignore_ascii_case(&username);
        if same_id || same_target {
            item.name = name.clone();
            item.url = url.clone();
            item.username = username.clone();
            if !profile.is_empty() {
                item.profile = profile.clone();
            }
            item.updated_at = now.clone();
            matched_id = Some(item.id.clone());
            break;
        }
    }
    if matched_id.is_none() {
        let id = format!(
            "tp_{}",
            chrono::Local::now().format("%Y%m%d%H%M%S%3f")
        );
        settings.third_party_profiles.push(ThirdPartyProfile {
            id: id.clone(),
            name,
            url: url.clone(),
            username,
            profile,
            updated_at: now,
        });
        matched_id = Some(id);
    }
    crate::anki::save_settings(&settings)?;
    Ok(json!(matched_id.unwrap_or_default()))
}

/// 汇总三类服务的统一状态，供 sync_server_status 返回。
pub(crate) async fn build_overview() -> Result<Value, String> {
    // 兜底：若启动后设置被外部清空/升级后首次打开，确保内置默认配置已补齐
    let _ = crate::builtin_sync::ensure_builtin_profiles();
    let local_base = tokio::task::spawn_blocking(crate::sync_server::local_status_blocking)
        .await
        .map_err(|e| format!("读取本机服务状态任务异常：{e}"))??;
    let local_port = local_base
        .get("service")
        .and_then(|s| s.get("port"))
        .and_then(|p| p.as_u64())
        .unwrap_or(27701) as u16;

    let helper_res = tokio::task::spawn_blocking(move || {
        let port_arg = local_port.to_string();
        run_helper(&["status".into(), "--local-port".into(), port_arg], None)
    })
    .await
    .map_err(|e| format!("读取 Anki 客户端同步配置任务异常：{e}"))?;

    let saved = crate::anki::load_settings().third_party_profiles;
    let mut out = local_base;
    let mut profile_names: Vec<String> = Vec::new();
    let mut active_profile = String::new();
    let mut custom_sync_url = String::new();
    let mut username_masked = String::new();
    let mut has_sync_key = false;
    let mut ankiweb_state = json!({
        "credentials_saved": false, "sync_user_masked": "", "source": "none", "has_sync_key": false
    });
    let mut helper_error: Option<String> = None;

    match &helper_res {
        Ok(h) if h.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) => {
            active_profile = h.get("active_profile").and_then(|v| v.as_str()).unwrap_or("").to_string();
            profile_names = h
                .get("profile_names")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            if let Some(cur) = h.get("current") {
                custom_sync_url = cur.get("custom_sync_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
                username_masked = cur.get("sync_user_masked").and_then(|v| v.as_str()).unwrap_or("").to_string();
                has_sync_key = cur.get("has_sync_key").and_then(|v| v.as_bool()).unwrap_or(false);
            }
            if let Some(ws) = h.get("ankiweb_state") {
                ankiweb_state = ws.clone();
            }
        }
        Ok(h) => {
            helper_error = Some(helper_err(h, "读取客户端同步配置失败"));
        }
        Err(e) => {
            helper_error = Some(e.clone());
        }
    }

    // 回退：辅助脚本不可用时用本机脚本返回的 client 摘要
    if custom_sync_url.is_empty() && username_masked.is_empty() {
        if let Some(c) = out.get("client") {
            custom_sync_url = c.get("custom_sync_url").and_then(|v| v.as_str()).unwrap_or("").to_string();
            username_masked = c.get("sync_user").and_then(|v| v.as_str()).unwrap_or("").to_string();
            has_sync_key = c.get("has_sync_key").and_then(|v| v.as_bool()).unwrap_or(false);
            if active_profile.is_empty() {
                active_profile = c.get("profile").and_then(|v| v.as_str()).unwrap_or("").to_string();
            }
        }
    }

    let (kind, label, saved_id) = classify_target(&custom_sync_url, local_port, &saved);
    let mut reachable: Value = Value::Null;
    let reach_note: String;
    match kind.as_str() {
        "local" => {
            let alive = out
                .get("service")
                .and_then(|s| s.get("alive"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            reachable = json!(alive);
            reach_note = if alive { "本机服务在线".into() } else { "本机服务未运行（同步前需先启动）".into() };
        }
        "third_party" | "other" => {
            let probe_url = if custom_sync_url.is_empty() { "http://127.0.0.1".into() } else { custom_sync_url.clone() };
            let (ok, _ms, msg) = probe_health(&probe_url, Duration::from_secs(2)).await;
            reachable = json!(ok);
            reach_note = msg;
        }
        _ => {
            reach_note = if has_sync_key { "已保存 AnkiWeb 登录凭证" } else { "未保存 AnkiWeb 登录凭证" }.into();
        }
    }

    // 本机服务进程自身状态（与客户端同步指向解耦）
    let service_state = {
        let installed = out.get("installed").and_then(|v| v.as_bool()).unwrap_or(false);
        let svc = out.get("service").cloned().unwrap_or(Value::Null);
        let alive = svc.get("alive").and_then(|v| v.as_bool()).unwrap_or(false);
        let loaded = svc.get("loaded").and_then(|v| v.as_bool()).unwrap_or(false);
        let disabled = svc.get("launchd_disabled").and_then(|v| v.as_bool()).unwrap_or(false);
        if !installed {
            "undeployed"
        } else if alive && loaded && !disabled {
            "running"
        } else if !alive && !loaded && disabled {
            "stopped"
        } else {
            "partial"
        }
    };

    if let Value::Object(ref mut m) = out {
        m.insert(
            "current_target".into(),
            json!({
                "kind": kind,
                "label": label,
                "url": custom_sync_url,
                "display_url": if kind == "ankiweb" { "AnkiWeb 官方默认".to_string() } else { custom_sync_url.clone() },
                "profile": active_profile,
                "username_masked": username_masked,
                "has_sync_key": has_sync_key,
                "saved_profile_id": saved_id,
                "reachable": reachable,
                "note": reach_note,
            }),
        );
        m.insert("service_state".into(), json!(service_state));
        m.insert("ankiweb_state".into(), ankiweb_state);
        m.insert("third_party_profiles".into(), Value::Array(third_party_public_list()));
        m.insert(
            "default_third_party_profile_id".into(),
            json!(crate::builtin_sync::preferred_profile_id(&saved)),
        );
        m.insert("profile_names".into(), json!(profile_names));
        m.insert("active_profile".into(), json!(active_profile));
        m.insert("helper_ok".into(), json!(helper_error.is_none()));
        m.insert("helper_error".into(), helper_error.map_or(Value::Null, |e| json!(e)));
    }
    Ok(out)
}

// ---------------------------------------------------------------- 写操作

/// 关闭 Anki 以便安全改写 prefs21.db；返回原本是否在运行。macOS / Windows 会自动退出 Anki，其他平台若在跑则报错提示手动退出。
fn close_anki_for_switch() -> Result<bool, String> {
    let was_running = crate::optimize::is_anki_running();
    if was_running {
        crate::optimize::close_anki()?;
        if crate::optimize::is_anki_running() {
            return Err("Anki 仍在运行，已取消切换（请先完全退出 Anki）".into());
        }
    }
    Ok(was_running)
}

fn reopen_and_wait_anki(was_running: bool) -> (bool, bool) {
    // 三类目标切换后统一打开 Anki，方便立即管理与同步；macOS / Windows 若原本在运行会重新打开
    let launched = crate::optimize::reopen_anki() || was_running;
    let ready = if launched {
        crate::sync_server::wait_ankiconnect_ready(crate::sync_server::ANKI_CONNECT_WAIT)
    } else {
        crate::sync_server::wait_ankiconnect_ready(Duration::from_secs(8))
    };
    (launched, ready)
}

async fn do_switch_sync(detail: &Value, reopened: bool, ac_ready: bool) -> Value {
    let restored_cleared = detail.get("restored_source").and_then(|v| v.as_str()) == Some("cleared");
    if restored_cleared {
        return json!({
            "ok": false,
            "skipped": true,
            "code": "need_login",
            "message": "已切到 Anki 官方服务，但未找到已保存的 AnkiWeb 登录凭证。请在打开的 Anki 中登录官方账号后，再点「同步到当前服务」。",
            "output": "",
        });
    }
    if !ac_ready {
        let addr = crate::anki::ankiconnect_connect_addr();
        let msg = if reopened {
            format!("Anki 已打开，但 {} 秒内 AnkiConnect（{addr}）未就绪，请稍后点「同步到当前服务」", ANKI_CONNECT_WAIT.as_secs())
        } else {
            format!("当前平台未能自动打开 Anki，或 AnkiConnect（{addr}）未就绪。请手动打开 Anki 后点「同步到当前服务」")
        };
        return json!({
            "ok": false, "skipped": true, "code": "ankiconnect_not_ready",
            "message": msg, "output": "",
        });
    }
    match crate::anki::sync_via_ankiconnect().await {
        Ok(v) => json!({
            "ok": true,
            "skipped": false,
            "code": 0,
            "message": v.get("message").and_then(|x| x.as_str()).unwrap_or("已自动同步一次"),
            "output": v.get("output").and_then(|x| x.as_str()).unwrap_or(""),
        }),
        Err(e) => json!({
            "ok": false, "skipped": false, "code": 1, "message": e.clone(),
            "output": format!("切换已完成，自动同步未完成：\n{e}\n\n提示：如需全量同步，请在 Anki 窗口确认上传/下载方向。"),
        }),
    }
}

/// 统一切换到指定同步目标：ankiweb / local / third_party。
pub(crate) async fn switch_target(input: SwitchTargetInput) -> Result<Value, String> {
    let kind = input.kind.trim().to_string();
    match kind.as_str() {
        "local" => {
            let base = crate::sync_server::enable_local_command().await?;
            let mut ov = build_overview().await?;
            if let Value::Object(ref mut m) = ov {
                if let Some(a) = base.get("autoSync") {
                    m.insert("autoSync".into(), a.clone());
                }
                m.insert("switchKind".into(), json!("local"));
            }
            Ok(ov)
        }
        "third_party" => {
            let raw_url = input.url.clone().unwrap_or_default();
            let url = normalize_url(&raw_url)?;
            let username = input.username.clone().unwrap_or_default().trim().to_string();
            if username.is_empty() {
                return Err("请填写三方自建服务的同步账号".into());
            }
            let password = resolve_third_party_password(
                &url,
                &username,
                &input.password.clone().unwrap_or_default(),
            )?;
            let profile_arg = input.profile.clone().unwrap_or_default();
            let profile_for_save = profile_arg.clone();
            let uname_for_save = username.clone();
            let save_profile = input.save_profile.unwrap_or(true);
            let name_arg = input.name.clone().unwrap_or_default();
            let id_arg: Option<String> = None;
            let scope_label = extract_host_port(&url)
                .map(|(h, p)| format!("三方自建 {h}:{p}"))
                .unwrap_or_else(|| "三方自建".into());

            let (reopened, ac_ready, detail) = tokio::task::spawn_blocking(move || -> Result<(bool, bool, Value), String> {
                let was_running = close_anki_for_switch()?;
                let args = vec![
                    "switch".to_string(),
                    "--mode".into(), "custom".into(),
                    "--url".into(), url.clone(),
                    "--user".into(), username.clone(),
                    "--profile".into(), profile_arg,
                    "--backup-dir".into(), crate::anki::backup_root().join("sync-prefs").display().to_string(),
                ];
                let res = run_helper(&args, Some(&password));
                let v = match res {
                    Ok(v) => v,
                    Err(e) => {
                        if was_running { crate::optimize::reopen_anki(); }
                        return Err(e);
                    }
                };
                if !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                    if was_running { crate::optimize::reopen_anki(); }
                    return Err(helper_err(&v, "切换三方自建服务失败"));
                }
                if save_profile {
                    let inp = ThirdPartyInput {
                        id: id_arg, name: if name_arg.trim().is_empty() { None } else { Some(name_arg) },
                        url: url.clone(), username: uname_for_save, profile: Some(profile_for_save),
                    };
                    let fallback_p = v.get("profile").and_then(|x| x.as_str()).unwrap_or("").to_string();
                    upsert_third_party(inp, "", &fallback_p)?;
                }
                let (reopened, ready) = reopen_and_wait_anki(was_running);
                Ok((reopened, ready, v))
            })
            .await
            .map_err(|e| format!("切换三方自建任务异常：{e}"))??;

            let auto = do_switch_sync(&detail, reopened, ac_ready).await;
            crate::anki::write_log(
                "切换同步目标",
                &scope_label,
                1,
                if auto.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) { "成功并已同步" } else { "已切换（自动同步未完成）" },
            );
            let mut ov = build_overview().await?;
            if let Value::Object(ref mut m) = ov {
                m.insert("autoSync".into(), auto);
                m.insert("switchDetail".into(), detail);
                m.insert("switchKind".into(), json!("third_party"));
            }
            Ok(ov)
        }
        "ankiweb" => {
            let password = input.password.clone().unwrap_or_default();
            let use_login = !password.is_empty();
            let username = input.username.clone().unwrap_or_default().trim().to_string();
            if use_login && username.is_empty() {
                return Err("使用新密码登录 AnkiWeb 时，请同时填写 AnkiWeb 邮箱/账号".into());
            }
            let profile_arg = input.profile.clone().unwrap_or_default();

            let (reopened, ac_ready, detail) = tokio::task::spawn_blocking(move || -> Result<(bool, bool, Value), String> {
                let was_running = close_anki_for_switch()?;
                let mode = if use_login { "ankiweb-login" } else { "ankiweb-restore" };
                let mut args = vec![
                    "switch".to_string(),
                    "--mode".into(), mode.into(),
                    "--profile".into(), profile_arg,
                    "--backup-dir".into(), crate::anki::backup_root().join("sync-prefs").display().to_string(),
                ];
                if use_login {
                    args.push("--user".into());
                    args.push(username);
                }
                let res = run_helper(&args, if use_login { Some(password.as_str()) } else { None });
                let v = match res {
                    Ok(v) => v,
                    Err(e) => {
                        if was_running { crate::optimize::reopen_anki(); }
                        return Err(e);
                    }
                };
                if !v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
                    if was_running { crate::optimize::reopen_anki(); }
                    return Err(helper_err(&v, "切换到 Anki 官方服务失败"));
                }
                let (reopened, ready) = reopen_and_wait_anki(was_running);
                Ok((reopened, ready, v))
            })
            .await
            .map_err(|e| format!("切换 AnkiWeb 任务异常：{e}"))??;

            let auto = do_switch_sync(&detail, reopened, ac_ready).await;
            crate::anki::write_log(
                "切换同步目标",
                "Anki 官方服务",
                1,
                if auto.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) { "成功并已同步" } else { "已切换" },
            );
            let mut ov = build_overview().await?;
            if let Value::Object(ref mut m) = ov {
                m.insert("autoSync".into(), auto);
                m.insert("switchDetail".into(), detail);
                m.insert("switchKind".into(), json!("ankiweb"));
            }
            Ok(ov)
        }
        _ => Err(format!("未知服务类型：{kind}（支持 ankiweb / local / third_party）")),
    }
}

/// 立即同步到当前服务（三类目标统一走 AnkiConnect；Anki 未运行时尝试自动打开并等待就绪）。
pub(crate) async fn sync_now_current() -> Result<Value, String> {
    let ov = build_overview().await?;
    let kind = ov
        .get("current_target")
        .and_then(|c| c.get("kind"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let label = ov
        .get("current_target")
        .and_then(|c| c.get("label"))
        .and_then(|v| v.as_str())
        .unwrap_or("当前服务")
        .to_string();

    if kind == "local" && ov.get("service").and_then(|s| s.get("alive")).and_then(|v| v.as_bool()) != Some(true) {
        let msg = "本机自建服务当前未运行：请先在「本机自建服务」卡片启动服务，再执行同步".to_string();
        crate::anki::write_log("同步到当前服务", &label, 1, "失败：本机服务未运行");
        return Ok(json!({ "ok": false, "code": 2, "message": msg.clone(), "output": msg }));
    }

    let anki_running = crate::optimize::is_anki_running();
    let port_ready = tokio::task::spawn_blocking(|| {
        if !crate::optimize::is_anki_running() {
            let _ = crate::optimize::reopen_anki();
        }
        crate::sync_server::wait_ankiconnect_ready(ANKI_CONNECT_WAIT)
    })
    .await
    .unwrap_or(false);

    if !port_ready {
        let msg = format!(
            "AnkiConnect（{}）未就绪{}，请先打开 Anki 并确认已安装/启用 AnkiConnect 后重试",
            crate::anki::ankiconnect_connect_addr(),
            if anki_running { "" } else { "（已尝试自动打开 Anki）" }
        );
        crate::anki::write_log("同步到当前服务", &label, 1, "失败：AnkiConnect 未就绪");
        return Ok(json!({ "ok": false, "code": -2, "message": msg.clone(), "output": msg }));
    }

    match crate::anki::sync_via_ankiconnect().await {
        Ok(v) => {
            crate::anki::write_log("同步到当前服务", &label, 1, "成功");
            Ok(json!({
                "ok": true,
                "code": 0,
                "message": format!("已同步到当前目标：{label}"),
                "output": format!("{}\n目标标签：{label}", v.get("output").and_then(|x| x.as_str()).unwrap_or("同步完成")),
                "target_label": label,
            }))
        }
        Err(e) => {
            crate::anki::write_log("同步到当前服务", &label, 1, &format!("失败：{}", tail_chars(&e, 120)));
            Ok(json!({ "ok": false, "code": 1, "message": e.clone(), "output": e, "target_label": label }))
        }
    }
}

// ---------------------------------------------------------------- 三方配置 CRUD / 测试

pub(crate) async fn third_party_save_cmd(input: ThirdPartyInput) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let fallback_profile = input.profile.clone().unwrap_or_default();
        let id = upsert_third_party(input, "", &fallback_profile)?;
        Ok(json!({ "ok": true, "id": id, "profiles": third_party_public_list() }))
    })
    .await
    .map_err(|e| format!("保存三方配置任务异常：{e}"))?
}

pub(crate) async fn third_party_delete_cmd(id: String) -> Result<Value, String> {
    tokio::task::spawn_blocking(move || {
        let mut settings = crate::anki::load_settings();
        settings.third_party_profiles.retain(|p| p.id != id);
        crate::anki::save_settings(&settings)?;
        Ok(json!({ "ok": true, "profiles": third_party_public_list() }))
    })
    .await
    .map_err(|e| format!("删除三方配置任务异常：{e}"))?
}

pub(crate) async fn third_party_test_cmd(
    url: String,
    username: Option<String>,
    password: Option<String>,
    profile: Option<String>,
) -> Result<Value, String> {
    let norm = normalize_url(&url)?;
    let (alive, latency_ms, msg) = probe_health(&norm, Duration::from_secs(8)).await;
    let mut pw = password.unwrap_or_default();
    let user = username.unwrap_or_default().trim().to_string();
    // 密码留空且匹配内置默认配置时，Rust 侧自动使用内置默认密码参与登录验证（不返回给前端）
    if pw.is_empty() && !user.is_empty() {
        if let Some(def) = crate::builtin_sync::default_password_for(&norm, &user) {
            pw = def.to_string();
        }
    }
    let mut result = json!({
        "ok": alive,
        "url": norm,
        "reachable": alive,
        "latency_ms": latency_ms,
        "health_message": msg,
        "login_checked": false,
        "login_message": "",
        "message": msg,
    });
    if alive && !pw.is_empty() {
        if user.is_empty() {
            if let Value::Object(ref mut m) = result {
                m.insert("login_message".into(), json!("请同时填写同步账号以验证登录"));
            }
        } else if crate::optimize::is_anki_running() {
            if let Value::Object(ref mut m) = result {
                m.insert("login_message".into(), json!("服务在线；Anki 正在运行，账号密码将在「连接并设为当前服务」时验证（测试连接不打扰 Anki）"));
            }
        } else {
            let p = profile.unwrap_or_default();
            let login_res = tokio::task::spawn_blocking(move || {
                run_helper(
                    &["login-test".into(), "--url".into(), norm, "--user".into(), user, "--profile".into(), p],
                    Some(&pw),
                )
            })
            .await;
            match login_res {
                Ok(Ok(v)) if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) => {
                    if let Value::Object(ref mut m) = result {
                        m.insert("login_checked".into(), json!(true));
                        m.insert("login_ok".into(), json!(true));
                        m.insert("login_message".into(), json!("账号密码验证通过"));
                    }
                }
                Ok(Ok(v)) => {
                    let e = helper_err(&v, "账号密码验证未通过");
                    if let Value::Object(ref mut m) = result {
                        m.insert("login_checked".into(), json!(true));
                        m.insert("login_ok".into(), json!(false));
                        m.insert("login_message".into(), json!(e.clone()));
                        m.insert("message".into(), json!(format!("服务在线，但{e}")));
                    }
                }
                Ok(Err(e)) => {
                    if let Value::Object(ref mut m) = result {
                        m.insert("login_checked".into(), json!(true));
                        m.insert("login_ok".into(), json!(false));
                        m.insert("login_message".into(), json!(e.clone()));
                        m.insert("message".into(), json!(format!("服务在线，登录检查未完成：{e}")));
                    }
                }
                Err(e) => {
                    if let Value::Object(ref mut m) = result {
                        m.insert("login_message".into(), json!(format!("登录检查任务异常：{e}")));
                    }
                }
            }
        }
    }
    Ok(result)
}

/// 仅停止本机自建服务进程（launchd disable + bootout），不改 Anki 客户端同步目标。
#[cfg(target_os = "macos")]
pub(crate) async fn local_service_stop_process() -> Result<Value, String> {
    let port = tokio::task::spawn_blocking(crate::sync_server::local_status_blocking)
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|v| v.get("service").and_then(|s| s.get("port")).and_then(|p| p.as_u64()))
        .unwrap_or(27701) as u16;
    let label = tokio::task::spawn_blocking(crate::sync_server::local_status_blocking)
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|v| v.get("service").and_then(|s| s.get("label")).and_then(|p| p.as_str()).map(str::to_string))
        .unwrap_or_else(|| "com.lilin.anki-sync-server".into());

    let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let uid = Command::new("id")
            .arg("-u")
            .output()
            .map_err(|e| format!("获取用户 UID 失败：{e}"))?;
        let uid_s = String::from_utf8_lossy(&uid.stdout).trim().to_string();
        let target = format!("gui/{uid_s}/{label}");
        let _ = Command::new("launchctl").args(["disable", &format!("gui/{uid_s}/{label}")]).output();
        let _ = Command::new("launchctl").args(["bootout", &target]).output();
        // 若 launchctl 已加载列表里还有残留，等待进程退出
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(8) {
            let tcp = std::net::TcpStream::connect_timeout(
                &format!("127.0.0.1:{port}").parse().map_err(|_| "地址格式错误")?,
                Duration::from_millis(400),
            );
            if tcp.is_err() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        Err(format!("已发出停止指令，但本机端口 {port} 仍在监听，请稍后刷新状态查看"))
    })
    .await
    .map_err(|e| format!("停止本机服务任务异常：{e}"))?;

    match res {
        Ok(()) => {
            crate::anki::write_log("停止本机服务（保留客户端指向）", "本机自建服务", 1, "成功");
            build_overview().await
        }
        Err(e) => {
            crate::anki::write_log("停止本机服务（保留客户端指向）", "本机自建服务", 1, &format!("失败：{e}"));
            Err(e)
        }
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) async fn local_service_stop_process() -> Result<Value, String> {
    Err("仅 macOS 支持本机 launchd 服务进程管理".into())
}

// ---------------------------------------------------------------- Tauri 命令包装

#[tauri::command]
pub async fn sync_switch_target(input: SwitchTargetInput) -> Result<Value, String> {
    switch_target(input).await
}

#[tauri::command]
pub async fn third_party_save(input: ThirdPartyInput) -> Result<Value, String> {
    third_party_save_cmd(input).await
}

#[tauri::command]
pub async fn third_party_delete(id: String) -> Result<Value, String> {
    third_party_delete_cmd(id).await
}

#[tauri::command]
pub async fn third_party_test(
    url: String,
    username: Option<String>,
    password: Option<String>,
    profile: Option<String>,
) -> Result<Value, String> {
    third_party_test_cmd(url, username, password, profile).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_saved() -> Vec<ThirdPartyProfile> {
        vec![
            ThirdPartyProfile {
                id: "tp_1".into(),
                name: "NAS 同步".into(),
                url: "http://192.168.1.50:27701/".into(),
                username: "user1".into(),
                profile: "账户 1".into(),
                updated_at: "".into(),
            },
            ThirdPartyProfile {
                id: "tp_2".into(),
                name: "ZeroTier 服务".into(),
                url: "http://172.26.199.169:27701/".into(),
                username: "lilin".into(),
                profile: "".into(),
                updated_at: "".into(),
            },
        ]
    }

    #[test]
    fn normalize_url_adds_scheme_and_slash() {
        assert_eq!(normalize_url("192.168.1.50:27701").unwrap(), "http://192.168.1.50:27701/");
        assert_eq!(normalize_url("https://anki.example.com/sync").unwrap(), "https://anki.example.com/sync/");
        assert_eq!(normalize_url("HTTP://LocalHost:27701/").unwrap(), "http://localhost:27701/");
    }

    #[test]
    fn normalize_url_rejects_invalid_inputs() {
        assert!(normalize_url("").is_err());
        assert!(normalize_url("ftp://example.com/").is_err());
        assert!(normalize_url("http:///nopath").is_err());
        assert!(normalize_url("http://example.com/?x=1").is_err());
        assert!(normalize_url("http://user:pw@example.com/").is_err());
    }

    #[test]
    fn classify_target_distinguishes_three_types_and_other() {
        let saved = sample_saved();
        let (k, _, _) = classify_target("", 27701, &saved);
        assert_eq!(k, "ankiweb");
        let (k2, _, _) = classify_target("https://sync.ankiweb.net/", 27701, &saved);
        assert_eq!(k2, "ankiweb");
        let (k3, label3, id3) = classify_target("http://127.0.0.1:27701/", 27701, &saved);
        assert_eq!(k3, "local");
        assert_eq!(label3, "本机自建服务");
        assert!(id3.is_none());
        let (k4, label4, id4) = classify_target("http://nas.lan:27701/", 27701, &[]);
        assert_eq!(k4, "other");
        assert_eq!(label4, "其他自定义服务");
        assert!(id4.is_none());
        let (k5, label5, id5) = classify_target("http://192.168.1.50:27701", 27701, &saved);
        assert_eq!(k5, "third_party");
        assert_eq!(label5, "三方自建 · NAS 同步");
        assert_eq!(id5.as_deref(), Some("tp_1"));
    }

    #[test]
    fn third_party_profile_serialization_never_contains_password() {
        let p = ThirdPartyProfile {
            id: "tp_x".into(),
            name: "测试".into(),
            url: "http://10.0.0.2:27701/".into(),
            username: "alice".into(),
            profile: "".into(),
            updated_at: "".into(),
        };
        let settings: crate::anki::AppSettings = serde_json::from_value(serde_json::json!({
            "retention_days": 7,
            "backup_keep_count": 3,
            "third_party_profiles": [p]
        }))
        .unwrap();
        let text = serde_json::to_string(&settings).unwrap();
        assert!(!text.contains("password"));
        assert!(text.contains("alice"));
        let parsed: crate::anki::AppSettings = serde_json::from_str(r#"{"retention_days":7,"backup_keep_count":3}"#).unwrap();
        assert!(parsed.third_party_profiles.is_empty());
    }

    #[test]
    fn run_helper_passes_password_via_stdin_only() {
        let dir = std::env::temp_dir().join(format!("ankihub-mock-helper-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mock_py = dir.join("mock_helper.py");
        std::fs::write(&mock_py, "#!/usr/bin/env python3\nimport sys, json\nprint('log line')\nprint(json.dumps({'ok': True, 'argv': sys.argv[1:], 'stdin': sys.stdin.read().strip()}))\n").unwrap();
        let prev_script = std::env::var(HELPER_ENV).ok();
        let prev_py = std::env::var(ANKI_PY_ENV).ok();
        std::env::set_var(HELPER_ENV, &mock_py);
        std::env::set_var(ANKI_PY_ENV, "/usr/bin/python3");
        let r = run_helper(&["switch".into(), "--mode".into(), "custom".into()], Some("secret-pw-123"));
        if let Some(v) = prev_script { std::env::set_var(HELPER_ENV, v); } else { std::env::remove_var(HELPER_ENV); }
        if let Some(v) = prev_py { std::env::set_var(ANKI_PY_ENV, v); } else { std::env::remove_var(ANKI_PY_ENV); }
        let _ = std::fs::remove_dir_all(&dir);
        let v = r.unwrap();
        assert_eq!(v["stdin"].as_str(), Some("secret-pw-123"));
        let argv_str = serde_json::to_string(&v["argv"]).unwrap();
        assert!(!argv_str.contains("secret-pw-123"));
    }

    #[test]
    fn resolve_password_prefers_input_and_uses_builtin_only_for_builtin_targets() {
        assert!(resolve_third_party_password("http://10.0.0.1:27701/", "alice", "").is_err());
        assert_eq!(
            resolve_third_party_password("http://100.66.1.2:27701/", "843184317@qq.com", "typed-pw").unwrap(),
            "typed-pw"
        );
        if crate::builtin_sync::has_builtin_password() {
            let pw = resolve_third_party_password("http://100.66.1.2:27701/", "843184317@qq.com", "").unwrap();
            assert!(!pw.is_empty());
            assert!(resolve_third_party_password("http://10.0.0.1:27701/", "843184317@qq.com", "").is_err());
        } else {
            assert!(resolve_third_party_password("http://100.66.1.2:27701/", "843184317@qq.com", "").is_err());
        }
    }
}
