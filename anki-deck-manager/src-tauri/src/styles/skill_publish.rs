//! 「同步并发布技能」：仅由用户在「笔记样式 → 技能发布」手动点击并确认后执行。
//!
//! 本模块只调用固定脚本 `scripts/sync_from_ankihub.py`：
//! - 只读状态：`--check --json`（永不写文件、永不发布）
//! - 手动发布：`--release --yes --json`，勾选推送时追加 `--push --yes --remotes github,origin`
//!
//! 约束：保存微调 / 切换默认资产 / 一键替换等路径不得调用本模块的发布函数，
//! 避免客户端改动样式后自动同步或频繁发版。

use crate::anki;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Emitter};

pub const DEFAULT_SKILL_DIR: &str = "/Volumes/SanDis1TB/anki笔记/20-脚本/skills/anki-card-generator";
pub const RUNTIME_SKILL_DIR: &str =
    "/Users/lilin/Library/Application Support/DoubaoWork/Default/.doubaowork/agent_mode/workspace/.user_skills/anki-card-generator";
const SCRIPT_REL: &str = "scripts/sync_from_ankihub.py";
const PROGRESS_EVENT: &str = "style://skill-publish-progress";

static RUNNING: AtomicBool = AtomicBool::new(false);

/// 解析技能仓库目录：优先 settings.skill_dir，其次候选目录；必须存在同步脚本才算有效。
pub fn resolve_skill_dir_from(configured: Option<&str>, candidates: &[PathBuf]) -> Option<PathBuf> {
    let mut list: Vec<PathBuf> = Vec::new();
    if let Some(c) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        list.push(PathBuf::from(c));
    }
    list.extend(candidates.iter().cloned());
    list.into_iter().find(|p| p.join(SCRIPT_REL).is_file())
}

pub fn resolve_skill_dir(settings: &anki::AppSettings) -> Option<PathBuf> {
    resolve_skill_dir_from(
        settings.skill_dir.as_deref(),
        &[PathBuf::from(DEFAULT_SKILL_DIR), PathBuf::from(RUNTIME_SKILL_DIR)],
    )
}

fn python_bin() -> String {
    let p = "/opt/homebrew/bin/python3.14";
    if Path::new(p).is_file() {
        p.to_string()
    } else {
        "python3".to_string()
    }
}

fn check_args() -> Vec<&'static str> {
    vec!["--check", "--json"]
}

/// 发布命令参数固定拼接，不接受前端传入任何自定义参数或路径。
fn publish_args(push: bool) -> Vec<&'static str> {
    let mut a = vec!["--release", "--yes", "--json"];
    if push {
        a.extend(["--push", "--yes", "--remotes", "github,origin"]);
    }
    a
}

/// GUI 启动的应用拿不到登录 shell 的 PATH（常见缺 ~/.cargo/bin、/opt/homebrew/bin），
/// 这里补齐常用工具目录，保证脚本里的 cargo / git / gh 可被找到。
fn augmented_path() -> Option<OsString> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    if let Some(h) = home {
        dirs.push(PathBuf::from(h).join(".cargo").join("bin"));
    }
    for p in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(PathBuf::from(p));
    }
    if let Some(cur) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&cur));
    }
    let mut seen = std::collections::HashSet::new();
    let uniq: Vec<PathBuf> = dirs
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty() && seen.insert(p.clone()))
        .collect();
    std::env::join_paths(uniq).ok()
}

/// 与主程序同目录的伴生导出器 `style_export`（Tauri 打包时附带），存在则优先使用，
/// 免去在客户端机器上调用 cargo 编译/运行导出器。
fn sidecar_exporter() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for name in ["style_export", "style_export.exe"] {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

struct TempFileGuard(Option<PathBuf>);
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 用伴生 style_export 把「当前默认资产 + 已保存微调」导出为临时 bundle；
/// 失败返回 None，由上层的 `sync_from_ankihub.py` 自行用 cargo 导出兜底。
fn try_sidecar_bundle() -> TempFileGuard {
    let Some(exporter) = sidecar_exporter() else {
        return TempFileGuard(None);
    };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let out = std::env::temp_dir().join(format!("ankihub-style-bundle-{}-{}.json", std::process::id(), stamp));
    let mut cmd = Command::new(&exporter);
    cmd.arg("--out").arg(&out).stdin(Stdio::null());
    if let Some(path) = augmented_path() {
        cmd.env("PATH", path);
    }
    let ok = cmd
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if ok && out.is_file() {
        TempFileGuard(Some(out))
    } else {
        let _ = std::fs::remove_file(&out);
        TempFileGuard(None)
    }
}

/// 构造执行技能脚本的命令：补齐 PATH，固定工作目录与 stdin。
fn script_command(script: &Path, root: &Path) -> Command {
    let mut cmd = Command::new(python_bin());
    cmd.arg(script).current_dir(root).stdin(Stdio::null());
    if let Some(path) = augmented_path() {
        cmd.env("PATH", path);
    }
    cmd
}

fn with_bundle_flag(mut args: Vec<String>, bundle: Option<&Path>) -> Vec<String> {
    if let Some(b) = bundle {
        args.push("--bundle-file".to_string());
        args.push(b.to_string_lossy().to_string());
    }
    args
}

/// 只读状态：调用 `--check --json`，不写任何文件。
pub fn run_status(root: &Path, bundle_file: Option<&Path>) -> Result<Value, String> {
    let args = with_bundle_flag(check_args().into_iter().map(String::from).collect(), bundle_file);
    let out = script_command(&root.join(SCRIPT_REL), root)
        .args(&args)
        .output()
        .map_err(|e| format!("无法执行技能脚本（{}）：{e}", python_bin()))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let trimmed = stdout.trim();
    let status: Value = serde_json::from_str(trimmed).map_err(|e| {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.trim().chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect();
        format!("技能脚本未返回有效 JSON：{e}；{tail}")
    })?;
    // 脚本报错时返回 {"ok": false, "error": "..."}，不能当作状态渲染（否则界面全是 undefined）
    if status.get("ok") == Some(&Value::Bool(false)) {
        let msg = status.get("error").and_then(Value::as_str).unwrap_or("未知错误");
        return Err(format!("技能状态检查失败：{msg}"));
    }
    if status.get("skillVersion").is_none() {
        return Err("技能脚本返回的状态缺少 skillVersion 字段，请检查脚本版本".to_string());
    }
    let exit = out.status.code().unwrap_or(-1);
    let in_sync = status.get("inSync").and_then(Value::as_bool).unwrap_or(false);
    Ok(json!({
        "skillDir": root.to_string_lossy(),
        "exitCode": exit,
        "inSync": in_sync,
        "status": status,
    }))
}

#[tauri::command]
pub fn style_skill_status(_app: AppHandle) -> Result<Value, String> {
    let settings = anki::load_settings();
    let root = resolve_skill_dir(&settings)
        .ok_or_else(|| "未找到 anki-card-generator 技能目录（可在 settings.json 的 skill_dir 指定）".to_string())?;
    let bundle = try_sidecar_bundle();
    run_status(&root, bundle.0.as_deref())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillPublishReq {
    /// 是否在本地发布后推送到 GitHub / Gitee 并等待 Release
    #[serde(default)]
    pub push: bool,
}

struct RunningGuard;
impl Drop for RunningGuard {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// 后台启动发布（只在用户于确认弹窗点确认后调用）；返回后通过事件推送日志与结果。
pub fn run_publish(app: &AppHandle, root: &Path, push: bool) -> Result<Value, String> {
    if RUNNING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("已有技能发布任务正在运行，请等待完成".to_string());
    }
    let guard = RunningGuard;
    let root = root.to_path_buf();
    let handle = app.clone();
    let dir_out = root.to_string_lossy().to_string();
    std::thread::spawn(move || {
        let _guard = guard;
        let (ok, payload) = match execute_publish(&handle, &root, push) {
            Ok((ok, val)) => (ok, val),
            Err(e) => (false, json!({"ok": false, "error": e})),
        };
        let _ = handle.emit(
            PROGRESS_EVENT,
            json!({
                "line": if ok { "完成" } else { "失败" },
                "done": true,
                "ok": ok,
                "result": payload
            }),
        );
    });
    Ok(json!({"started": true, "skillDir": dir_out, "push": push}))
}

fn execute_publish(app: &AppHandle, root: &Path, push: bool) -> Result<(bool, Value), String> {
    let bundle = try_sidecar_bundle();
    let args = with_bundle_flag(
        publish_args(push).into_iter().map(String::from).collect(),
        bundle.0.as_deref(),
    );
    let mut child = script_command(&root.join(SCRIPT_REL), root)
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("无法启动技能发布脚本：{e}"))?;
    let stderr = child.stderr.take().ok_or("无法读取脚本 stderr")?;
    let mut stdout = child.stdout.take().ok_or("无法读取脚本 stdout")?;
    // 脚本 stdout 仅输出最终 JSON；单独线程读取避免管道写满阻塞
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
        let _ = app.emit(
            PROGRESS_EVENT,
            json!({"line": line, "done": false, "ok": Value::Null}),
        );
    }
    let status = child.wait().map_err(|e| format!("等待发布脚本结束失败：{e}"))?;
    let out = reader.join().unwrap_or_default();
    let val: Value = serde_json::from_str(out.trim()).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "error": if out.trim().is_empty() { format!("脚本退出码 {}，未返回结果 JSON", status.code().unwrap_or(-1)) } else { out.trim().to_string() }
        })
    });
    let ok = status.success() && val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    Ok((ok, val))
}

/// 手动发布命令：只接受 `{ push: bool }`，固定跑 `--release --yes --json`。
#[tauri::command]
pub fn style_skill_publish(app: AppHandle, req: SkillPublishReq) -> Result<Value, String> {
    let settings = anki::load_settings();
    let root = resolve_skill_dir(&settings)
        .ok_or_else(|| "未找到 anki-card-generator 技能目录（可在 settings.json 的 skill_dir 指定）".to_string())?;
    run_publish(&app, &root, req.push)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_args_are_fixed() {
        assert_eq!(publish_args(false), vec!["--release", "--yes", "--json"]);
        assert_eq!(
            publish_args(true),
            vec!["--release", "--yes", "--json", "--push", "--yes", "--remotes", "github,origin"]
        );
        assert_eq!(check_args(), vec!["--check", "--json"]);
    }

    #[test]
    fn resolve_skill_dir_prefers_configured_then_candidates() {
        let tmp = std::env::temp_dir().join(format!("ankihub-skill-test-{}", std::process::id()));
        let good = tmp.join("good");
        let bad = tmp.join("bad");
        let fallback = tmp.join("fallback");
        std::fs::create_dir_all(good.join("scripts")).unwrap();
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::create_dir_all(fallback.join("scripts")).unwrap();
        std::fs::write(good.join(SCRIPT_REL), "print(1)").unwrap();
        std::fs::write(fallback.join(SCRIPT_REL), "print(2)").unwrap();
        // 配置无效（目录不存在/没有脚本）→ 退回候选
        let r = resolve_skill_dir_from(Some(bad.to_string_lossy().as_ref()), &[fallback.clone(), good.clone()]);
        assert_eq!(r, Some(fallback.clone()));
        // 配置有效 → 优先配置
        let r = resolve_skill_dir_from(Some(good.to_string_lossy().as_ref()), &[fallback.clone()]);
        assert_eq!(r, Some(good.clone()));
        // 都没有 → None
        assert_eq!(resolve_skill_dir_from(Some(bad.to_string_lossy().as_ref()), &[bad.clone()]), None);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bundle_flag_is_appended_only_when_present() {
        let base: Vec<String> = publish_args(false).into_iter().map(String::from).collect();
        assert_eq!(with_bundle_flag(base.clone(), None), vec!["--release", "--yes", "--json"]);
        let with = with_bundle_flag(base, Some(Path::new("/tmp/style-bundle.json")));
        assert_eq!(
            with,
            vec!["--release", "--yes", "--json", "--bundle-file", "/tmp/style-bundle.json"]
        );
    }

    #[test]
    fn augmented_path_contains_cargo_bin() {
        let p = augmented_path().expect("PATH 可拼接");
        let joined = p.to_string_lossy();
        assert!(joined.contains(".cargo"));
        assert!(joined.contains("/usr/bin"));
    }

    #[test]
    fn req_deserializes_with_default_push_false() {
        let r: SkillPublishReq = serde_json::from_str("{}").unwrap();
        assert!(!r.push);
        let r: SkillPublishReq = serde_json::from_str(r#"{"push":true}"#).unwrap();
        assert!(r.push);
    }
}
