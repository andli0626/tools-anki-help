//! 自建同步服务（本机 anki-sync-server）开关。
//!
//! 具体逻辑在运行时脚本 `~/AnkiSyncServer/bin/anki-sync-toggle.sh`
//! （`on | off | status | restart`，加 `--json` 输出一行 JSON），这里只做：
//!   - 定位运行时目录与脚本；
//!   - 调用脚本并解析 JSON；
//!   - 开启 / 关闭前自动正常退出 Anki（macOS），完成后重新打开；
//!   - 读日志尾部、打开运行目录、一键同步。
//!
//! 运行时目录默认 `~/AnkiSyncServer`，可用环境变量 `ANKIHUB_SYNC_SERVER_DIR` 覆盖（测试用）。

use serde_json::{json, Value};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const RUNTIME_DIR_ENV: &str = "ANKIHUB_SYNC_SERVER_DIR";
const TOGGLE_REL: &str = "bin/anki-sync-toggle.sh";
const ONE_CLICK_REL: &str = "bin/anki-oneclick-sync.sh";
const LOG_REL: &str = "logs/server.log";
const DATA_REL: &str = "data";
/// 等 AnkiConnect 就绪的上限（Anki 冷启动 + 插件加载实测数秒到十几秒）。
pub(crate) const ANKI_CONNECT_WAIT: Duration = Duration::from_secs(45);
const ANKI_CONNECT_POLL: Duration = Duration::from_millis(500);

/// 运行时目录：默认 `~/AnkiSyncServer`，可用环境变量覆盖。
pub fn runtime_dir() -> PathBuf {
    if let Ok(v) = std::env::var(RUNTIME_DIR_ENV) {
        let s = v.trim();
        if !s.is_empty() {
            return PathBuf::from(s);
        }
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("AnkiSyncServer")
}

fn toggle_script(dir: &Path) -> PathBuf {
    dir.join(TOGGLE_REL)
}

/// 未检测到开关脚本时的状态载荷（页面仍能展示缺失路径与部署提示）。
fn undeployed_payload(dir: &Path, missing: &Path) -> Value {
    json!({
        "ok": true,
        "installed": false,
        "state": "undeployed",
        "code": null,
        "error": null,
        "message": format!("未检测到本机自建同步服务（缺少 {}）", missing.display()),
        "service": {
            "label": "com.lilin.anki-sync-server",
            "alive": false,
            "loaded": false,
            "launchd_disabled": false,
            "binary": dir.join("bin/anki-sync-server").display().to_string(),
            "binary_exists": false,
            "env_file": dir.join("config/server.env").display().to_string(),
            "env_exists": false,
            "plist": "",
            "plist_exists": false,
            "url": "http://127.0.0.1:27701/",
            "host": "127.0.0.1",
            "port": 27701,
            "data_dir": dir.join(DATA_REL).display().to_string(),
            "data_bytes": 0,
            "log_path": dir.join(LOG_REL).display().to_string(),
            "log_bytes": 0,
            "runtime_dir": dir.display().to_string(),
            "script": toggle_script(dir).display().to_string(),
        },
        "client": {
            "available": false,
            "profile": "",
            "target": "unknown",
            "custom_sync_url": "",
            "current_sync_url": "",
            "sync_user": "",
            "has_sync_key": false,
            "sync_media": false,
            "auto_sync": false,
            "ankiweb_state_saved": false,
            "prefs_path": "",
            "restored_source": "",
        },
        "anki_running": crate::optimize::is_anki_running(),
        "detail": null,
    })
}

/// 调用开关脚本，返回解析后的 JSON（脚本以非 0 退出但输出了合法 JSON 时也会返回它，由调用方看 `ok`）。
fn run_toggle(dir: &Path, arg: &str) -> Result<Value, String> {
    let script = toggle_script(dir);
    if !script.is_file() {
        return Ok(undeployed_payload(dir, &script));
    }
    let out = Command::new("/bin/bash")
        .arg(&script)
        .arg(arg)
        .arg("--json")
        .output()
        .map_err(|e| format!("无法执行同步服务开关脚本：{e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    match parse_toggle_output(&stdout) {
        Some(v) => Ok(v),
        None => {
            let detail = if stderr.trim().is_empty() {
                stdout.trim().to_string()
            } else {
                stderr.trim().to_string()
            };
            Err(format!(
                "同步服务开关脚本输出无法解析：{}",
                truncate(detail.trim(), 300)
            ))
        }
    }
}

/// 从脚本 stdout 里取最后一行 JSON（容忍前面混入的日志行）。
fn parse_toggle_output(stdout: &str) -> Option<Value> {
    for line in stdout.lines().rev() {
        let t = line.trim();
        if t.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<Value>(t) {
                return Some(v);
            }
        }
    }
    let all = stdout.trim();
    if all.is_empty() {
        None
    } else {
        serde_json::from_str::<Value>(all).ok()
    }
}

/// 用 AnkiHub 侧的实时检测覆盖 `anki_running`（与体检压缩页口径一致），
/// 并补充服务地址列表（本机 / 局域网 / ZeroTier）与是否对外监听。
fn finish(mut v: Value) -> Value {
    if let Value::Object(ref mut map) = v {
        map.insert("anki_running".into(), json!(crate::optimize::is_anki_running()));
        let svc = map.get("service").cloned().unwrap_or(Value::Null);
        let host = svc.get("host").and_then(|x| x.as_str()).unwrap_or("127.0.0.1");
        let port = svc.get("port").and_then(|x| x.as_u64()).unwrap_or(27701) as u16;
        let expose = is_external_host(host);
        let mut url = normalize_service_url(
            svc.get("url").and_then(|x| x.as_str()).unwrap_or(""),
            port,
        );
        if let Some(Value::Object(ref mut s)) = map.get_mut("service") {
            s.insert("url".into(), json!(url));
            s.insert("addresses".into(), collect_service_addresses(port));
            s.insert("expose".into(), json!(expose));
        }
    }
    v
}

/// 对外监听（0.0.0.0 / ::）时脚本会把 url 拼成监听地址；界面统一展示为本机访问地址。
fn normalize_service_url(url: &str, port: u16) -> String {
    if url.is_empty() || url.contains("0.0.0.0") || url.contains("[::]") || url.contains("://::") {
        format!("http://127.0.0.1:{port}/")
    } else {
        url.to_string()
    }
}

/// 监听地址是否对外（0.0.0.0 / :: / 具体非回环网卡地址）而非仅本机回环。
fn is_external_host(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    if h.is_empty() || h.eq_ignore_ascii_case("localhost") {
        return false;
    }
    match h.parse::<IpAddr>() {
        Ok(ip) => !ip.is_loopback(),
        Err(_) => true,
    }
}

/// 解析 `ifconfig -a` 输出：返回 (网卡名, IPv4 地址) 列表（含 lo0 等，调用方自行筛选）。
fn parse_ifconfig_ipv4(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        if !line.starts_with(char::is_whitespace) && line.contains(": flags=") {
            current = line.split(':').next().unwrap_or("").trim().to_string();
            continue;
        }
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("inet ") {
            let ip = rest.split_whitespace().next().unwrap_or("");
            if !current.is_empty() && ip.parse::<Ipv4Addr>().is_ok() {
                out.push((current.clone(), ip.to_string()));
            }
        }
    }
    out
}

/// 是否算作「局域网地址」：en* 物理网卡、合法 IPv4、排除 169.254 链路本地地址。
fn is_lan_iface(iface: &str, ip: &str) -> bool {
    iface.starts_with("en")
        && !ip.starts_with("169.254.")
        && !ip.starts_with("127.")
        && ip.parse::<Ipv4Addr>().is_ok()
}

/// 解析 `route -n get default` 输出中的默认出口网卡名。
fn parse_default_route_iface(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("interface:") {
            let name = rest.trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// 解析 `zerotier-cli -j listnetworks` 输出：返回 (网卡, 网络名, IPv4, CIDR) 列表，只取状态 OK 的网络。
fn parse_zerotier_json(text: &str) -> Vec<(String, String, String, String)> {
    let mut out = Vec::new();
    let v: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(_) => return out,
    };
    let arr = match v.as_array() {
        Some(a) => a,
        None => return out,
    };
    for n in arr {
        let status = n.get("status").and_then(|s| s.as_str()).unwrap_or("OK");
        if !status.eq_ignore_ascii_case("OK") {
            continue;
        }
        let iface = n
            .get("portDeviceName")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .to_string();
        let name = n
            .get("name")
            .and_then(|s| s.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| n.get("nwid").and_then(|s| s.as_str()))
            .unwrap_or("ZeroTier")
            .to_string();
        if let Some(addrs) = n.get("assignedAddresses").and_then(|a| a.as_array()) {
            for a in addrs {
                if let Some(s) = a.as_str() {
                    let ip = s.split('/').next().unwrap_or(s);
                    if ip.parse::<Ipv4Addr>().is_ok() && !ip.starts_with("169.254.") {
                        out.push((iface.clone(), name.clone(), ip.to_string(), s.to_string()));
                    }
                }
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn lan_interfaces() -> Vec<(String, String)> {
    let output = match Command::new("/sbin/ifconfig").arg("-a").output() {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let mut list: Vec<(String, String)> = parse_ifconfig_ipv4(&text)
        .into_iter()
        .filter(|(iface, ip)| is_lan_iface(iface, ip))
        .collect();
    let primary = Command::new("/sbin/route")
        .args(["get", "default"])
        .output()
        .ok()
        .and_then(|o| parse_default_route_iface(&String::from_utf8_lossy(&o.stdout)));
    if let Some(p) = primary {
        list.sort_by_key(|(iface, _)| if *iface == p { 0 } else { 1 });
    }
    list
}

#[cfg(not(target_os = "macos"))]
fn lan_interfaces() -> Vec<(String, String)> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn zerotier_addresses() -> Vec<(String, String, String, String)> {
    let candidates = [
        "/usr/local/bin/zerotier-cli",
        "/Library/Application Support/ZeroTier/One/zerotier-cli",
    ];
    for bin in candidates {
        if !Path::new(bin).is_file() {
            continue;
        }
        if let Ok(o) = Command::new(bin).args(["-j", "listnetworks"]).output() {
            if o.status.success() {
                let list = parse_zerotier_json(&String::from_utf8_lossy(&o.stdout));
                if !list.is_empty() {
                    return list;
                }
            }
        }
    }
    // 兜底：ZeroTier 已建好 feth* 网卡但 CLI 不可用时，直接从网卡读取地址。
    let output = match Command::new("/sbin/ifconfig").arg("-a").output() {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    parse_ifconfig_ipv4(&String::from_utf8_lossy(&output.stdout))
        .into_iter()
        .filter(|(iface, ip)| iface.starts_with("feth") && ip.parse::<Ipv4Addr>().is_ok() && !ip.starts_with("169.254."))
        .map(|(iface, ip)| (iface, String::new(), ip, String::new()))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn zerotier_addresses() -> Vec<(String, String, String, String)> {
    Vec::new()
}

/// 组装服务地址列表：本机地址始终在首位，其后是局域网地址、ZeroTier 地址。
fn collect_service_addresses(port: u16) -> Value {
    let mut list = vec![json!({
        "kind": "local",
        "key": "local",
        "label": "本机地址",
        "ip": "127.0.0.1",
        "iface": "",
        "network": "",
        "cidr": "",
        "url": format!("http://127.0.0.1:{port}/"),
    })];
    for (iface, ip) in lan_interfaces() {
        list.push(json!({
            "kind": "lan",
            "key": format!("lan:{ip}"),
            "label": "局域网地址",
            "ip": ip,
            "iface": iface,
            "network": "",
            "cidr": "",
            "url": format!("http://{ip}:{port}/"),
        }));
    }
    for (iface, network, ip, cidr) in zerotier_addresses() {
        list.push(json!({
            "kind": "zerotier",
            "key": format!("zerotier:{ip}"),
            "label": "ZeroTier 地址",
            "ip": ip,
            "iface": iface,
            "network": network,
            "cidr": cidr,
            "url": format!("http://{ip}:{port}/"),
        }));
    }
    Value::Array(list)
}

/// 修改 env 文本中某个 KEY=VALUE 行（不存在则追加），保留其余行与末尾换行。
fn set_env_value(text: &str, key: &str, value: &str) -> String {
    let prefix = format!("{key}=");
    let mut found = false;
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if !found && trimmed.starts_with(&prefix) && !trimmed.starts_with('#') {
            found = true;
            lines.push(format!("{key}={value}"));
        } else {
            lines.push(line.to_string());
        }
    }
    if !found {
        lines.push(format!("{key}={value}"));
    }
    let mut out = lines.join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn error_text(v: &Value, fallback: &str) -> String {
    v.get("error")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| v.get("message").and_then(|x| x.as_str()).filter(|s| !s.trim().is_empty()))
        .unwrap_or(fallback)
        .to_string()
}

/// 开启 / 关闭：Anki 在运行就先正常退出（macOS 自动退出，其他平台会报错要求手动退出），结束后重新打开。
fn toggle_with_anki(arg: &str, log_action: &str) -> Result<Value, String> {
    let dir = runtime_dir();
    let script = toggle_script(&dir);
    if !script.is_file() {
        return Err(format!(
            "未检测到本机自建同步服务（缺少 {}）。请先按 99-工具/anki-sync-server/README.md 完成部署。",
            script.display()
        ));
    }
    let was_running = crate::optimize::is_anki_running();
    if was_running {
        crate::optimize::close_anki()?;
        if crate::optimize::is_anki_running() {
            return Err("Anki 没有在预期时间内退出，已取消操作".into());
        }
    }
    let res = run_toggle(&dir, arg);
    let reopened = if was_running { crate::optimize::reopen_anki() } else { false };
    match res {
        Ok(v) => {
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
            if ok {
                crate::anki::write_log(log_action, "自建同步", 1, "成功");
                let mut out = finish(v);
                if let Value::Object(ref mut m) = out {
                    m.insert("ankiReopened".into(), json!(reopened));
                }
                Ok(out)
            } else {
                let msg = error_text(&v, "操作失败");
                crate::anki::write_log(log_action, "自建同步", 1, &format!("失败：{}", truncate(&msg, 120)));
                Err(msg)
            }
        }
        Err(e) => {
            crate::anki::write_log(log_action, "自建同步", 1, &format!("失败：{}", truncate(&e, 120)));
            Err(e)
        }
    }
}

#[tauri::command]
pub async fn sync_server_status() -> Result<Value, String> {
    crate::sync_targets::build_overview().await
}

/// 本机服务脚本状态（同步、在后台线程调用），供统一状态汇总使用。
pub(crate) fn local_status_blocking() -> Result<Value, String> {
    let dir = runtime_dir();
    let v = run_toggle(&dir, "status")?;
    Ok(finish(v))
}

/// 目标地址能否建立 TCP 连接（用于判断 AnkiConnect 端口是否已开放）。
fn port_open_addr(addr: &str) -> bool {
    addr.parse::<SocketAddr>()
        .ok()
        .and_then(|a| TcpStream::connect_timeout(&a, Duration::from_millis(400)).ok())
        .is_some()
}

/// 轮询等待某地址可连接；`timeout` 为 0 时只探测一次。
fn wait_port(addr: &str, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if port_open_addr(addr) {
            return true;
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return false;
        }
        let remaining = timeout - elapsed;
        std::thread::sleep(ANKI_CONNECT_POLL.min(remaining));
    }
}

pub(crate) fn wait_ankiconnect_ready(timeout: Duration) -> bool {
    // 按 AnkiConnect 插件配置的地址/端口探测（用户可改端口，不能写死 8765）
    wait_port(&crate::anki::ankiconnect_connect_addr(), timeout)
}

/// 执行一次一键同步脚本，返回 `(是否成功, 退出码, 去掉终端颜色码后的输出尾部)`。
fn run_oneclick(dir: &Path) -> Result<(bool, i32, String), String> {
    let script = dir.join(ONE_CLICK_REL);
    if !script.is_file() {
        return Err(format!("未找到一键同步脚本：{}", script.display()));
    }
    let out = Command::new("/bin/bash")
        .arg(&script)
        .output()
        .map_err(|e| format!("无法执行一键同步：{e}"))?;
    let code = out.status.code().unwrap_or(-1);
    let mut text = String::from_utf8_lossy(&out.stdout).to_string();
    let err = String::from_utf8_lossy(&out.stderr);
    if !err.trim().is_empty() {
        text.push('\n');
        text.push_str(&err);
    }
    Ok((code == 0, code, tail_text(&strip_ansi(&text).replace('\r', "\n"), 4000)))
}

/// 开启自建同步：Anki 在运行先正常退出 → 脚本 `on` → 无论 Anki 原本是否在运行都打开 Anki →
/// 等 AnkiConnect 就绪 → 自动执行一次一键同步。
///
/// 自动同步失败不影响开启结果（服务与客户端配置已是开启态），原因写进返回值的 `autoSync`。
fn enable_with_auto_sync() -> Result<Value, String> {
    let dir = runtime_dir();
    let script = toggle_script(&dir);
    if !script.is_file() {
        return Err(format!(
            "未检测到本机自建同步服务（缺少 {}）。请先按 99-工具/anki-sync-server/README.md 完成部署。",
            script.display()
        ));
    }
    let was_running = crate::optimize::is_anki_running();
    if was_running {
        crate::optimize::close_anki()?;
        if crate::optimize::is_anki_running() {
            return Err("Anki 没有在预期时间内退出，已取消操作".into());
        }
    }
    let v = match run_toggle(&dir, "on") {
        Ok(v) if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) => v,
        Ok(v) => {
            if was_running {
                crate::optimize::reopen_anki();
            }
            let msg = error_text(&v, "开启失败");
            crate::anki::write_log("开启自建同步", "自建同步", 1, &format!("失败：{}", truncate(&msg, 120)));
            return Err(msg);
        }
        Err(e) => {
            if was_running {
                crate::optimize::reopen_anki();
            }
            crate::anki::write_log("开启自建同步", "自建同步", 1, &format!("失败：{}", truncate(&e, 120)));
            return Err(e);
        }
    };
    crate::anki::write_log("开启自建同步", "自建同步", 1, "成功");

    // 开启后总是打开 Anki：原本在运行 = 重开，原本没运行 = 新开
    let launched = crate::optimize::reopen_anki();
    let auto_sync = if !launched {
        json!({
            "ok": false,
            "code": -1,
            "skipped": true,
            "message": "无法自动打开 Anki（仅 macOS 支持），请手动打开 Anki 后点「立即同步」",
            "output": "",
        })
    } else if !wait_ankiconnect_ready(ANKI_CONNECT_WAIT) {
        let msg = format!(
            "Anki 已打开，但 {} 秒内 AnkiConnect（{}）未就绪，请稍后点「立即同步」",
            ANKI_CONNECT_WAIT.as_secs(),
            crate::anki::ankiconnect_connect_addr()
        );
        crate::anki::write_log("一键同步", "自建同步", 1, &format!("失败：{}", truncate(&msg, 120)));
        json!({
            "ok": false,
            "code": -2,
            "skipped": true,
            "message": msg,
            "output": "",
        })
    } else {
        match run_oneclick(&dir) {
            Ok((ok, code, output)) => {
                crate::anki::write_log("一键同步", "自建同步", 1, if ok { "成功" } else { "失败" });
                let message = if ok {
                    "已自动同步一次".to_string()
                } else {
                    format!("一键同步未完成（退出码 {code}）")
                };
                json!({
                    "ok": ok,
                    "code": code,
                    "skipped": false,
                    "message": message,
                    "output": output,
                })
            }
            Err(e) => {
                crate::anki::write_log("一键同步", "自建同步", 1, &format!("失败：{}", truncate(&e, 120)));
                json!({
                    "ok": false,
                    "code": -3,
                    "skipped": true,
                    "message": e,
                    "output": "",
                })
            }
        }
    };

    let mut out = finish(v);
    if let Value::Object(ref mut m) = out {
        m.insert("ankiReopened".into(), json!(launched));
        m.insert("autoSync".into(), auto_sync);
    }
    Ok(out)
}

// 注意：开启 / 关闭 / 重启 / 切换监听都会等待 Anki 退出重开、等待 AnkiConnect 或跑一键同步（数秒到几十秒），
// 必须用 async + spawn_blocking 放到后台线程，否则会卡住主线程导致窗口无响应、弹层无法关闭。
pub(crate) async fn enable_local_command() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(enable_with_auto_sync)
        .await
        .map_err(|e| format!("开启自建同步任务异常：{e}"))?
}

#[tauri::command]
pub async fn sync_server_enable() -> Result<Value, String> {
    enable_local_command().await
}

pub(crate) async fn disable_local_command() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(|| toggle_with_anki("off", "关闭本机自建服务"))
        .await
        .map_err(|e| format!("关闭自建同步任务异常：{e}"))?
}

#[tauri::command]
pub async fn sync_server_disable() -> Result<Value, String> {
    disable_local_command().await
}

/// 停止本机自建服务：switch_client_to_ankiweb=true 时同时把客户端切回 AnkiWeb（默认，兼容旧行为）；
/// false 时仅停本机服务进程，不改客户端当前同步目标。
#[tauri::command]
pub async fn local_service_stop(switch_client_to_ankiweb: Option<bool>) -> Result<Value, String> {
    if switch_client_to_ankiweb.unwrap_or(true) {
        let mut r = disable_local_command().await?;
        let ov = crate::sync_targets::build_overview().await?;
        if let Value::Object(ref mut m) = r {
            if let Value::Object(om) = ov {
                for (k, v) in om {
                    m.insert(k, v);
                }
            }
        }
        Ok(r)
    } else {
        crate::sync_targets::local_service_stop_process().await
    }
}

fn restart_impl() -> Result<Value, String> {
    let dir = runtime_dir();
    let script = toggle_script(&dir);
    if !script.is_file() {
        return Err(format!("未检测到本机自建同步服务（缺少 {}）", script.display()));
    }
    let v = run_toggle(&dir, "restart")?;
    if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) {
        crate::anki::write_log("重启自建同步服务", "自建同步", 1, "成功");
        Ok(finish(v))
    } else {
        let msg = error_text(&v, "重启服务失败");
        crate::anki::write_log("重启自建同步服务", "自建同步", 1, &format!("失败：{}", truncate(&msg, 120)));
        Err(msg)
    }
}

#[tauri::command]
pub async fn sync_server_restart() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(restart_impl)
        .await
        .map_err(|e| format!("重启自建同步任务异常：{e}"))?
}

/// 切换监听范围：enable=true 把 `server.env` 的 `SYNC_HOST` 改为 `0.0.0.0`（局域网 / ZeroTier 可访问），
/// false 改回 `127.0.0.1`（仅本机）；保存后重启服务使配置生效。不改 Anki 客户端配置。
fn set_expose_impl(enable: bool) -> Result<Value, String> {
    let dir = runtime_dir();
    let env_file = dir.join("config/server.env");
    if !env_file.is_file() {
        return Err(format!("未找到服务配置文件：{}", env_file.display()));
    }
    let raw = std::fs::read_to_string(&env_file)
        .map_err(|e| format!("读取服务配置失败：{e}"))?;
    let host = if enable { "0.0.0.0" } else { "127.0.0.1" };
    let next = set_env_value(&raw, "SYNC_HOST", host);
    if next != raw {
        std::fs::write(&env_file, &next).map_err(|e| format!("写入服务配置失败：{e}"))?;
    }
    let action = if enable { "允许外部访问" } else { "仅本机监听" };
    match run_toggle(&dir, "restart") {
        Ok(v) if v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) => {
            crate::anki::write_log(action, "自建同步", 1, "成功");
            Ok(finish(v))
        }
        Ok(v) => {
            let msg = error_text(&v, "服务重启失败");
            crate::anki::write_log(action, "自建同步", 1, &format!("失败：{}", truncate(&msg, 120)));
            Err(format!("监听设置已保存，但服务重启失败：{msg}"))
        }
        Err(e) => {
            crate::anki::write_log(action, "自建同步", 1, &format!("失败：{}", truncate(&e, 120)));
            Err(format!("监听设置已保存，但服务重启失败：{e}"))
        }
    }
}

#[tauri::command]
pub async fn sync_server_set_expose(enable: bool) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || set_expose_impl(enable))
        .await
        .map_err(|e| format!("切换监听范围任务异常：{e}"))?
}

/// 同时更新 `SYNC_PORT` 与本机回环 `ANKI_SYNC_URL`（脚本优先读 `ANKI_SYNC_URL`，不同步更新会导致客户端仍连旧端口）。
fn update_port_env(raw: &str, new_port: u16) -> (String, u16) {
    let old_port = raw
        .lines()
        .map(str::trim_start)
        .find(|l| !l.starts_with('#') && l.starts_with("SYNC_PORT="))
        .and_then(|l| l["SYNC_PORT=".len()..].trim().parse::<u16>().ok())
        .unwrap_or(27701);
    let mut next = set_env_value(raw, "SYNC_PORT", &new_port.to_string());
    for line in raw.lines() {
        let t = line.trim_start();
        if !t.starts_with('#') && t.starts_with("ANKI_SYNC_URL=") {
            let v = t["ANKI_SYNC_URL=".len()..].trim().trim_matches('"').trim_matches('\'');
            let lv = v.to_ascii_lowercase();
            if lv.starts_with("http://127.0.0.1:") || lv.starts_with("http://localhost:") {
                let url = format!("http://127.0.0.1:{new_port}/");
                next = set_env_value(&next, "ANKI_SYNC_URL", &url);
            }
        }
    }
    (next, old_port)
}

#[tauri::command]
pub async fn sync_server_set_port(port: u16) -> Result<Value, String> {
    if !(1024..=65535).contains(&port) {
        return Err("端口应为 1024–65535 之间的整数".into());
    }
    let was_local = {
        let ov = crate::sync_targets::build_overview().await?;
        ov.get("current_target").and_then(|c| c.get("kind")).and_then(|k| k.as_str()) == Some("local")
    };
    let dir = runtime_dir();
    let dir_for_write = dir.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        let env_file = dir_for_write.join("config/server.env");
        if !env_file.is_file() {
            return Err(format!("未找到服务配置文件：{}", env_file.display()));
        }
        let raw = std::fs::read_to_string(&env_file).map_err(|e| format!("读取服务配置失败：{e}"))?;
        let (next, old_port) = update_port_env(&raw, port);
        if next == raw || old_port == port {
            return Ok(());
        }
        let backups = dir_for_write.join("backups");
        std::fs::create_dir_all(&backups).map_err(|e| format!("创建配置备份目录失败：{e}"))?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let bak = backups.join(format!("server.env.before-port-{stamp}"));
        std::fs::write(&bak, &raw).map_err(|e| format!("备份 server.env 失败：{e}"))?;
        std::fs::write(&env_file, &next).map_err(|e| format!("写入服务配置失败：{e}"))?;
        crate::anki::write_log("修改服务端口", &format!("{old_port}→{port}"), 1, "已写入 server.env");
        Ok(())
    })
    .await
    .map_err(|e| format!("修改端口任务异常：{e}"))??;

    restart_impl()?;
    if was_local {
        // 客户端原本指向本机服务时，重跑本机开启流程把客户端同步地址更新到新端口并自动同步。
        let r = enable_local_command().await?;
        return Ok(r);
    }
    crate::sync_targets::build_overview().await
}

/// 立即同步到当前同步目标（Anki 官方 / 本机自建 / 三方自建通用）。
#[tauri::command]
pub async fn sync_server_sync_now() -> Result<Value, String> {
    crate::sync_targets::sync_now_current().await
}

/// 读取服务日志尾部若干行（去掉终端颜色码）。
#[tauri::command]
pub fn sync_server_logs(lines: Option<u32>) -> Result<Value, String> {
    let dir = runtime_dir();
    let n = lines.unwrap_or(120).clamp(1, 2000) as usize;
    let path = dir.join(LOG_REL);
    if !path.is_file() {
        return Ok(json!({
            "ok": true,
            "exists": false,
            "path": path.display().to_string(),
            "lines": [],
        }));
    }
    let raw = tail_bytes(&path, 512 * 1024).unwrap_or_default();
    let clean = strip_ansi(&raw).replace('\r', "\n");
    let all: Vec<&str> = clean.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = all.len().saturating_sub(n);
    let tail: Vec<String> = all[start..].iter().map(|s| s.to_string()).collect();
    Ok(json!({
        "ok": true,
        "exists": true,
        "path": path.display().to_string(),
        "lines": tail,
    }))
}

/// 在访达 / 资源管理器中打开运行时目录。
#[tauri::command]
pub fn sync_server_open_dir() -> Result<(), String> {
    let dir = runtime_dir();
    if !dir.is_dir() {
        return Err(format!("运行目录不存在：{}", dir.display()));
    }
    crate::optimize::open_in_file_manager(&dir)
}

fn tail_bytes(path: &Path, max_bytes: u64) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        let n = f.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// 去掉 ESC [ ... 字母 形式的 ANSI 终端控制序列（颜色、清行等）。
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && matches!(chars.peek(), Some('[')) {
            chars.next();
            while let Some(n) = chars.next() {
                if n.is_ascii_alphabetic() {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// 保留字符串末尾至多 `max_chars` 个字符。
fn tail_text(s: &str, max_chars: usize) -> String {
    let n = s.chars().count();
    if n <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(n - max_chars).collect()
    }
}

fn truncate(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_toggle_output_takes_last_json_line() {
        let out = "some noise\n{\"state\":\"partial\"}\n{\"ok\":true,\"state\":\"on\",\"service\":{\"alive\":true}}\n";
        let v = parse_toggle_output(out).expect("should parse");
        assert_eq!(v["ok"], true);
        assert_eq!(v["state"], "on");
        assert_eq!(v["service"]["alive"], true);
    }

    #[test]
    fn parse_toggle_output_rejects_garbage() {
        assert!(parse_toggle_output("").is_none());
        assert!(parse_toggle_output("not json at all").is_none());
        assert!(parse_toggle_output("Traceback (most recent call last):\n  File ...").is_none());
    }

    #[test]
    fn parse_toggle_output_error_payload_is_ok_to_parse() {
        let out = "{\"ok\":false,\"code\":\"anki_running\",\"error\":\"Anki 正在运行\"}\n";
        let v = parse_toggle_output(out).unwrap();
        assert_eq!(v["ok"], false);
        assert_eq!(v["code"], "anki_running");
    }

    #[test]
    fn strip_ansi_removes_color_and_keeps_text() {
        let s = "\u{1b}[32mINFO\u{1b}[0m request uri=\"/health\" \u{1b}[1;31merror\u{1b}[0m 中文";
        assert_eq!(strip_ansi(s), "INFO request uri=\"/health\" error 中文");
    }

    #[test]
    fn tail_and_truncate_respect_multibyte_chars() {
        assert_eq!(tail_text("一二三四五", 3), "三四五");
        assert_eq!(tail_text("abc", 10), "abc");
        assert_eq!(truncate("  一二三四五  ", 3), "一二三…");
        assert_eq!(truncate("短", 3), "短");
    }

    #[test]
    fn undeployed_payload_reports_missing_paths() {
        let dir = Path::new("/tmp/AnkiSyncServer-test");
        let missing = dir.join("bin/anki-sync-toggle.sh");
        let v = undeployed_payload(dir, &missing);
        assert_eq!(v["installed"], false);
        assert_eq!(v["state"], "undeployed");
        assert_eq!(v["service"]["runtime_dir"], "/tmp/AnkiSyncServer-test");
        assert!(v["service"]["log_path"].as_str().unwrap().ends_with("logs/server.log"));
    }

    #[test]
    fn tail_bytes_reads_last_part_of_file() {
        let p = std::env::temp_dir().join(format!("ankihub-sync-log-test-{}.log", std::process::id()));
        let body = "line1\nline2\nline3\n";
        std::fs::write(&p, body).unwrap();
        let got = tail_bytes(&p, 6).unwrap();
        assert_eq!(got, "line3\n");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn wait_port_zero_timeout_only_probes_once() {
        // 端口 1 在本机不会开放：超时为 0 时立即返回 false（不等）
        let t0 = Instant::now();
        assert!(!wait_port("127.0.0.1:1", Duration::ZERO));
        assert!(t0.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn wait_port_returns_false_on_unreachable_with_short_timeout() {
        let t0 = Instant::now();
        assert!(!wait_port("127.0.0.1:1", Duration::from_millis(700)));
        let elapsed = t0.elapsed();
        assert!(elapsed >= Duration::from_millis(600), "应至少等待接近超时时长：{elapsed:?}");
        assert!(elapsed < Duration::from_secs(4), "不应无限等待：{elapsed:?}");
    }

    #[test]
    fn run_oneclick_reports_missing_script() {
        let dir = Path::new("/tmp/AnkiSyncServer-test-nonexistent");
        let err = run_oneclick(dir).unwrap_err();
        assert!(err.contains("未找到一键同步脚本"), "{err}");
    }

    #[test]
    fn external_host_detection() {
        assert!(!is_external_host("127.0.0.1"));
        assert!(!is_external_host("localhost"));
        assert!(!is_external_host("::1"));
        assert!(!is_external_host(""));
        assert!(is_external_host("0.0.0.0"));
        assert!(is_external_host("::"));
        assert!(is_external_host("172.20.246.65"));
    }

    #[test]
    fn parse_ifconfig_ipv4_extracts_inet_only() {
        let sample = "lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384\n\tinet 127.0.0.1 netmask 0xff000000\n\tinet6 ::1 prefixlen 128\nfeth1329: flags=8843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> mtu 2800\n\tinet 172.26.199.169 netmask 0xffff0000 broadcast 172.26.255.255\nen0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n\tinet 172.20.246.65 netmask 0xfffff000 broadcast 172.20.255.255\n\tinet6 fe80::1%en0 prefixlen 64\nen1: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500\n";
        let got = parse_ifconfig_ipv4(sample);
        assert_eq!(
            got,
            vec![
                ("lo0".to_string(), "127.0.0.1".to_string()),
                ("feth1329".to_string(), "172.26.199.169".to_string()),
                ("en0".to_string(), "172.20.246.65".to_string()),
            ]
        );
    }

    #[test]
    fn lan_iface_filter_skips_loopback_linklocal_and_others() {
        assert!(is_lan_iface("en0", "172.20.246.65"));
        assert!(is_lan_iface("en5", "192.168.1.8"));
        assert!(!is_lan_iface("en0", "169.254.3.4"));
        assert!(!is_lan_iface("en0", "127.0.0.1"));
        assert!(!is_lan_iface("feth1329", "172.26.199.169"));
        assert!(!is_lan_iface("lo0", "127.0.0.1"));
        assert!(!is_lan_iface("utun4", "10.8.0.2"));
        assert!(!is_lan_iface("en0", "not-an-ip"));
    }

    #[test]
    fn parse_default_route_iface_reads_interface_line() {
        let sample = "   route to: default\ndestination: default\n       mask: default\n    gateway: 172.20.240.1\n  interface: en0\n      flags: <UP,GATEWAY,DONE,STATIC,PRCLONING,GLOBAL>\n";
        assert_eq!(parse_default_route_iface(sample).as_deref(), Some("en0"));
        assert_eq!(parse_default_route_iface("no route here"), None);
    }

    #[test]
    fn parse_zerotier_json_takes_ok_ipv4_networks() {
        let sample = r#"[
          {"name":"net0726","nwid":"d5e5fb6537e04f09","status":"OK","portDeviceName":"feth1329",
           "assignedAddresses":["172.26.199.169/16","fd07:b51a:cc66::1/88"]},
          {"name":"down","nwid":"aaaaaaaaaaaaaaaa","status":"REQUESTING_CONFIGURATION","portDeviceName":"feth9999",
           "assignedAddresses":["10.147.0.2/24"]}
        ]"#;
        let got = parse_zerotier_json(sample);
        assert_eq!(
            got,
            vec![(
                "feth1329".to_string(),
                "net0726".to_string(),
                "172.26.199.169".to_string(),
                "172.26.199.169/16".to_string()
            )]
        );
        assert!(parse_zerotier_json("not json").is_empty());
        assert!(parse_zerotier_json("{}").is_empty());
    }

    #[test]
    fn set_env_value_replaces_or_appends_without_touching_other_lines() {
        let src = "# 注释\nSYNC_HOST=127.0.0.1\nSYNC_PORT=27701\nSYNC_USER1=lilin:pw\n";
        let next = set_env_value(src, "SYNC_HOST", "0.0.0.0");
        assert_eq!(next, "# 注释\nSYNC_HOST=0.0.0.0\nSYNC_PORT=27701\nSYNC_USER1=lilin:pw\n");
        let back = set_env_value(&next, "SYNC_HOST", "127.0.0.1");
        assert_eq!(back, src);

        let missing = "SYNC_PORT=27701\n";
        assert_eq!(set_env_value(missing, "SYNC_HOST", "0.0.0.0"), "SYNC_PORT=27701\nSYNC_HOST=0.0.0.0\n");

        // 不把注释行当作配置项
        let comment_only = "# SYNC_HOST=127.0.0.1\nSYNC_PORT=27701\n";
        let added = set_env_value(comment_only, "SYNC_HOST", "0.0.0.0");
        assert_eq!(added, "# SYNC_HOST=127.0.0.1\nSYNC_PORT=27701\nSYNC_HOST=0.0.0.0\n");
    }

    #[test]
    fn update_port_env_updates_loopback_anki_sync_url() {
        let src = "SYNC_HOST=0.0.0.0\nSYNC_PORT=27701\nANKI_SYNC_URL=http://127.0.0.1:27701/\n";
        let (next, old_port) = update_port_env(src, 28888);
        assert_eq!(old_port, 27701);
        assert!(next.contains("SYNC_PORT=28888\n"));
        assert!(next.contains("ANKI_SYNC_URL=http://127.0.0.1:28888/\n"));
        let custom = "SYNC_PORT=27701\nANKI_SYNC_URL=http://nas.lan:27701/\n";
        let (next2, _) = update_port_env(custom, 28888);
        assert!(next2.contains("ANKI_SYNC_URL=http://nas.lan:27701/\n"));
    }

    #[test]
    fn normalize_service_url_falls_back_to_loopback() {
        assert_eq!(normalize_service_url("http://0.0.0.0:27701/", 27701), "http://127.0.0.1:27701/");
        assert_eq!(normalize_service_url("http://[::]:27701/", 27701), "http://127.0.0.1:27701/");
        assert_eq!(normalize_service_url("", 27701), "http://127.0.0.1:27701/");
        assert_eq!(normalize_service_url("http://127.0.0.1:27701/", 27701), "http://127.0.0.1:27701/");
    }

    #[test]
    fn collect_service_addresses_starts_with_local_url() {
        let list = collect_service_addresses(27701);
        let arr = list.as_array().expect("array");
        assert!(arr.len() >= 1);
        assert_eq!(arr[0]["kind"], "local");
        assert_eq!(arr[0]["url"], "http://127.0.0.1:27701/");
        assert_eq!(arr[0]["label"], "本机地址");
        for item in arr.iter().skip(1) {
            let ip = item["ip"].as_str().unwrap();
            assert_eq!(item["url"].as_str().unwrap(), format!("http://{ip}:27701/"));
            assert!(item["kind"] == "lan" || item["kind"] == "zerotier");
        }
    }
}