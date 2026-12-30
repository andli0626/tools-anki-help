//! 样式同步导出器（给 `anki-card-generator` 技能做「笔记样式 → 技能默认样式」同步用）。
//!
//! 背景：技能默认 `styles/paper/style.css` 必须与 AnkiHub 实际写入 Anki 的 CSS 逐字节一致
//! （基础资产 + 本机微调覆盖层）。为了不在 Python 里二次移植 `tweak.rs` 的规则，
//! 这个独立 bin 用 `#[path]` 直接复用 `styles/{hash,assets,tweak}.rs`，调用
//! `assets::base_css()` + `tweak::render()` 输出一份确定性 bundle JSON。
//!
//! 用法：
//!   cargo run --quiet --bin style_export -- --out /tmp/style-bundle.json
//!   cargo run --quiet --bin style_export -- --asset paper-sheet-v2 --settings <settings.json> --print-md5
//!   cargo run --quiet --bin style_export -- --no-tweak --css-out /tmp/base.css
//!
//! 说明：本文件不改动 AnkiHub 主程序（`main.rs` 的私有 `mod styles;` 保持不动），
//! 也不新增任何 Cargo 依赖；`assets.rs` 里的 `include_str!("../../styles/...")`
//! 按源文件位置解析，不受 `#[path]` 引入方式影响。

#[path = "../styles/hash.rs"]
pub mod hash;
#[path = "../styles/assets.rs"]
pub mod assets;
#[path = "../styles/tweak.rs"]
pub mod tweak;
#[path = "../styles/compat.rs"]
pub mod compat;

/// 兼容层设置读取所需的最小 `AppSettings` 桩（导出器不读写设置、不追加兼容层）。
#[allow(dead_code)]
mod anki {
    #[derive(Clone, Default)]
    pub struct AppSettings {
        #[allow(dead_code)]
        pub(crate) style_compat_layer: Option<serde_json::Value>,
    }
}

/// `tweak.rs` 里写的是 `use crate::styles::hash;`：在 bin crate 根下补一个同名的
/// 转发模块，让它原样编译（不修改 AnkiHub 任何现有源文件）。
#[allow(unused_imports)]
mod styles {
    pub use super::{assets, compat, hash, tweak};

    /// 导出器不涉及「当前默认资产」，预览时按无兼容层处理。
    #[allow(dead_code)]
    pub mod commands {
        pub(crate) fn effective_default(_s: &crate::anki::AppSettings) -> (String, &'static str) {
            (String::new(), super::assets::manifest().default_asset_id.as_str())
        }
    }
}

use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AssetOut {
    id: String,
    name: String,
    short_name: String,
    version: String,
    updated_at: String,
    file: String,
    marker: String,
    requires_template: String,
    source: String,
    summary: String,
    tweakable: bool,
    /// manifest.json 记录的指纹（基础资产文件本身）
    manifest_md5: String,
    #[serde(rename = "manifest_sha1_8")]
    manifest_sha1_8: String,
    manifest_chars: usize,
    manifest_bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DigestOut {
    md5: String,
    #[serde(rename = "sha1_8")]
    sha1_8: String,
    chars: usize,
    bytes: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EffectiveOut {
    css: String,
    md5: String,
    #[serde(rename = "sha1_8")]
    sha1_8: String,
    chars: usize,
    bytes: usize,
    lines: usize,
    overridden: bool,
    override_chars: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BundleOut {
    schema: u32,
    asset_id: String,
    asset: AssetOut,
    asset_source: String,
    settings_path: Option<String>,
    settings_loaded: bool,
    tweak_updated_at: Option<String>,
    tweak_customized: bool,
    tweak_params: tweak::TweakParams,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    kind_params: std::collections::BTreeMap<String, tweak::TweakParams>,
    base: DigestOut,
    effective: EffectiveOut,
}

fn default_settings_path() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("ANKIHUB_SETTINGS_DIR") {
        if !d.trim().is_empty() {
            return Some(PathBuf::from(d).join("settings.json"));
        }
    }
    let home = std::env::var_os("HOME")?;
    let home = PathBuf::from(home);
    #[cfg(target_os = "macos")]
    let dir = home.join("Library").join("Application Support").join("AnkiHub");
    #[cfg(not(target_os = "macos"))]
    let dir = home.join(".config").join("AnkiHub");
    Some(dir.join("settings.json"))
}

struct LoadedSettings {
    path: PathBuf,
    loaded: bool,
    default_asset: Option<String>,
    tweak_params: Option<Value>,
    kind_params: std::collections::BTreeMap<String, tweak::TweakParams>,
    tweak_updated_at: Option<String>,
}

fn load_settings(path_opt: Option<&str>) -> Result<LoadedSettings, String> {
    let explicit = path_opt.is_some();
    let path = match path_opt {
        Some(p) => PathBuf::from(p),
        None => default_settings_path()
            .ok_or_else(|| "无法确定 settings.json 位置，请用 --settings 指定".to_string())?,
    };
    let empty = LoadedSettings {
        path: path.clone(),
        loaded: false,
        default_asset: None,
        tweak_params: None,
        kind_params: std::collections::BTreeMap::new(),
        tweak_updated_at: None,
    };
    if !path.exists() {
        if explicit {
            return Err(format!("settings.json 不存在：{}", path.display()));
        }
        return Ok(empty);
    }
    let text = fs::read_to_string(&path)
        .map_err(|e| format!("读取 settings.json 失败（{}）：{e}", path.display()))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析 settings.json 失败（{}）：{e}", path.display()))?;
    Ok(LoadedSettings {
        path,
        loaded: true,
        default_asset: v
            .get("default_style_asset_id")
            .and_then(Value::as_str)
            .map(str::to_string),
        tweak_params: None,
        kind_params: std::collections::BTreeMap::new(),
        tweak_updated_at: None,
    })
}

/// 按 AnkiHub `commands::saved_params` 同口径读取某资产的已保存微调文档。
fn read_tweak(settings: &mut LoadedSettings, asset_id: &str) -> Result<(), String> {
    if !settings.loaded {
        return Ok(());
    }
    let text = fs::read_to_string(&settings.path)
        .map_err(|e| format!("读取 settings.json 失败（{}）：{e}", settings.path.display()))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|e| format!("解析 settings.json 失败（{}）：{e}", settings.path.display()))?;
    if let Some(doc_val) = v.get("style_tweaks").and_then(|t| t.get(asset_id)) {
        let doc = tweak::doc_from_value(doc_val);
        settings.tweak_updated_at = doc.updated_at;
        settings.kind_params = doc.kind_params;
        // 用规范化后的稀疏参数（与界面保存/渲染同口径）
        if let Ok(normalized) = serde_json::to_value(&doc.params) {
            settings.tweak_params = Some(normalized);
        }
    }
    Ok(())
}

fn resolve_asset_id(cli_asset: Option<&str>, settings: &LoadedSettings) -> (String, &'static str) {
    if let Some(id) = cli_asset {
        return (id.to_string(), "cli");
    }
    if let Some(id) = settings.default_asset.as_deref() {
        if assets::exists(id) {
            return (id.to_string(), "settings");
        }
    }
    (assets::default_id().to_string(), "manifest")
}

fn build_bundle(asset_id: &str, settings: &mut LoadedSettings, no_tweak: bool, compat: bool) -> Result<BundleOut, String> {
    assets::verify_manifest()?;
    let a = assets::get(asset_id)?;
    let base_css = assets::base_css(asset_id)?;
    if !no_tweak {
        read_tweak(settings, asset_id)?;
    }
    let params = match &settings.tweak_params {
        Some(v) if !no_tweak => tweak::normalize(v)
            .unwrap_or_else(|_| tweak::doc_from_value(v).params),
        _ => tweak::TweakParams::default(),
    };
    // `--compat`：追加历史兼容层（有效样式 = 基础 + 微调 + 历史兼容层），供历史笔记回归脚本取“一键替换将写入的 CSS”
    let kind_params = if no_tweak { std::collections::BTreeMap::new() } else { settings.kind_params.clone() };
    let rendered = tweak::render_effective_with_kinds(asset_id, base_css, &params, &kind_params, compat);
    let (base_chars, base_bytes) = hash::size_info(base_css);
    let tweak_customized = !no_tweak && (params != tweak::TweakParams::default() || !kind_params.is_empty());
    Ok(BundleOut {
        schema: 1,
        asset_id: asset_id.to_string(),
        asset: AssetOut {
            id: a.id.clone(),
            name: a.name.clone(),
            short_name: a.short_name.clone(),
            version: a.version.clone(),
            updated_at: a.updated_at.clone(),
            file: a.file.clone(),
            marker: a.marker.clone(),
            requires_template: a.requires_template.clone(),
            source: a.source.clone(),
            summary: a.summary.clone(),
            tweakable: a.tweakable,
            manifest_md5: a.md5.clone(),
            manifest_sha1_8: a.sha1_8.clone(),
            manifest_chars: a.chars,
            manifest_bytes: a.bytes,
        },
        asset_source: String::new(),
        settings_path: if settings.loaded {
            Some(settings.path.display().to_string())
        } else {
            None
        },
        settings_loaded: settings.loaded,
        tweak_updated_at: if no_tweak {
            None
        } else {
            settings.tweak_updated_at.clone()
        },
        tweak_customized,
        tweak_params: params,
        kind_params,
        base: DigestOut {
            md5: hash::md5_hex(base_css.as_bytes()),
            sha1_8: hash::sha1_8(base_css.as_bytes()),
            chars: base_chars,
            bytes: base_bytes,
        },
        effective: EffectiveOut {
            css: rendered.css.clone(),
            md5: rendered.md5.clone(),
            sha1_8: rendered.sha1_8.clone(),
            chars: rendered.chars,
            bytes: rendered.bytes,
            lines: rendered.css.lines().count(),
            overridden: rendered.overridden,
            override_chars: rendered.override_chars,
        },
    })
}

struct Args {
    asset: Option<String>,
    settings: Option<String>,
    no_tweak: bool,
    compat: bool,
    out: Option<String>,
    css_out: Option<String>,
    print_md5: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut a = Args {
        asset: None,
        settings: None,
        no_tweak: false,
        compat: false,
        out: None,
        css_out: None,
        print_md5: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--asset" => a.asset = Some(it.next().ok_or("--asset 需要参数")?),
            "--settings" => a.settings = Some(it.next().ok_or("--settings 需要参数")?),
            "--out" => a.out = Some(it.next().ok_or("--out 需要参数")?),
            "--css-out" => a.css_out = Some(it.next().ok_or("--css-out 需要参数")?),
            "--no-tweak" => a.no_tweak = true,
            "--compat" => a.compat = true,
            "--print-md5" => a.print_md5 = true,
            "-h" | "--help" => {
                println!(
                    "style_export —— 导出 AnkiHub 样式同步 bundle\n\
                     \n用法：\n  style_export [--asset <id>] [--settings <settings.json>] [--no-tweak]\n\
                     \x20              [--out <bundle.json>] [--css-out <file>] [--print-md5]\n\
                     \n缺省：asset = settings.default_style_asset_id 或 manifest.defaultAssetId；\n\
                     settings = ~/Library/Application Support/AnkiHub/settings.json（存在才读）。\n\
                     不传 --out / --css-out / --print-md5 时把 bundle JSON 打到标准输出。"
                );
                std::process::exit(0);
            }
            other => return Err(format!("未知参数：{other}（--help 查看用法）")),
        }
    }
    Ok(a)
}

fn write_text(path: &str, content: &str) -> Result<(), String> {
    if let Some(parent) = Path::new(path).parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录失败（{}）：{e}", parent.display()))?;
        }
    }
    fs::write(path, content).map_err(|e| format!("写入失败（{path}）：{e}"))
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let mut settings = load_settings(args.settings.as_deref())?;
    let (asset_id, asset_source) = resolve_asset_id(args.asset.as_deref(), &settings);
    let mut bundle = build_bundle(&asset_id, &mut settings, args.no_tweak, args.compat)?;
    bundle.asset_source = asset_source.to_string();

    let json_text = serde_json::to_string_pretty(&bundle)
        .map_err(|e| format!("序列化 bundle 失败：{e}"))?;

    if let Some(out) = &args.out {
        write_text(out, &(json_text.clone() + "\n"))?;
    }
    if let Some(css_out) = &args.css_out {
        write_text(css_out, &bundle.effective.css)?;
    }
    if args.print_md5 {
        println!("{}", bundle.effective.md5);
    }
    if args.out.is_none() && args.css_out.is_none() && !args.print_md5 {
        println!("{json_text}");
    }
    if args.out.is_some() || args.css_out.is_some() {
        eprintln!(
            "style_export ok: asset={} source={} tweak={} effective md5={} sha1={} chars={} bytes={} lines={}",
            bundle.asset_id,
            bundle.asset_source,
            if bundle.tweak_customized { "saved" } else { "none" },
            bundle.effective.md5,
            bundle.effective.sha1_8,
            bundle.effective.chars,
            bundle.effective.bytes,
            bundle.effective.lines
        );
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("style_export 错误：{e}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_settings(json: &str, name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("ankihub-style-export-test-{}-{}.json", name, std::process::id()));
        fs::write(&p, json).unwrap();
        p
    }

    #[test]
    fn default_export_equals_base_css() {
        let p = tmp_settings("{}", "empty");
        let mut s = load_settings(Some(p.to_str().unwrap())).unwrap();
        let b = build_bundle("paper-sheet-v2", &mut s, false, false).unwrap();
        assert_eq!(b.effective.css, assets::base_css("paper-sheet-v2").unwrap());
        assert!(!b.effective.overridden);
        assert_eq!(b.effective.md5, b.base.md5);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn saved_tweak_export_matches_tweak_render() {
        let p = tmp_settings(
            r#"{"default_style_asset_id":"paper-sheet-v2","style_tweaks":{"paper-sheet-v2":{"params":{"aLineHeight":1.64,"cardRadius":0.0,"fontQuestion":"serif"},"updatedAt":"2026-12-27 19:30:50"}}}"#,
            "tweak",
        );
        let mut s = load_settings(Some(p.to_str().unwrap())).unwrap();
        assert_eq!(resolve_asset_id(None, &s), ("paper-sheet-v2".to_string(), "settings"));
        let b = build_bundle("paper-sheet-v2", &mut s, false, false).unwrap();
        let params = tweak::normalize(&s.tweak_params.clone().unwrap()).unwrap();
        let r = tweak::render("paper-sheet-v2", assets::base_css("paper-sheet-v2").unwrap(), &params);
        assert_eq!(b.effective.css, r.css);
        assert_eq!(b.effective.md5, r.md5);
        assert_eq!(b.effective.sha1_8, r.sha1_8);
        assert_eq!(b.tweak_updated_at.as_deref(), Some("2026-12-27 19:30:50"));
        assert!(b.tweak_customized);
        assert!(b.effective.overridden);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn compat_flag_appends_history_compat_layer() {
        let p = tmp_settings("{}", "compat");
        let mut s = load_settings(Some(p.to_str().unwrap())).unwrap();
        let b = build_bundle("paper-sheet-v2", &mut s, false, true).unwrap();
        assert!(b.effective.css.contains("AnkiHub 历史兼容层"));
        assert_ne!(b.effective.md5, b.base.md5);
        let _ = fs::remove_file(p);
    }

    #[test]
    fn no_tweak_ignores_saved_params() {
        let p = tmp_settings(
            r#"{"style_tweaks":{"paper-sheet-v2":{"params":{"aLineHeight":1.64}}}}"#,
            "notweak",
        );
        let mut s = load_settings(Some(p.to_str().unwrap())).unwrap();
        let b = build_bundle("paper-sheet-v2", &mut s, true, false).unwrap();
        assert_eq!(b.effective.css, assets::base_css("paper-sheet-v2").unwrap());
        assert!(!b.tweak_customized);
        assert_eq!(b.tweak_params, tweak::TweakParams::default());
        let _ = fs::remove_file(p);
    }

    #[test]
    fn unknown_asset_and_missing_explicit_settings_error() {
        let mut s = load_settings(None).unwrap_or_else(|_| LoadedSettings {
            path: PathBuf::new(),
            loaded: false,
            default_asset: None,
            tweak_params: None,
            kind_params: std::collections::BTreeMap::new(),
            tweak_updated_at: None,
        });
        assert!(build_bundle("no-such-asset", &mut s, false, false).is_err());
        assert!(load_settings(Some("/tmp/ankihub-definitely-missing-settings.json")).is_err());
    }
}