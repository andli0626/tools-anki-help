//! 内置样式资产（编译进二进制）与清单校验。
//!
//! 资产文件位于 `src-tauri/styles/`：三套 paper-sheet 家族 CSS + `manifest.json`。
//! 清单记录每个资产的 id / 名称 / 版本 / 字符数 / 字节数 / md5 / sha1 前 8 位，
//! 单元测试会逐一核对文件内容与清单一致，防止“资产被改但清单忘更新”。

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Asset {
    pub id: String,
    pub name: String,
    pub short_name: String,
    pub version: String,
    pub updated_at: String,
    pub file: String,
    pub chars: usize,
    pub bytes: usize,
    pub md5: String,
    #[serde(rename = "sha1_8")]
    pub sha1_8: String,
    pub marker: String,
    pub requires_template: String,
    pub source: String,
    pub summary: String,
    #[serde(default)]
    pub changelog: Vec<String>,
    #[serde(default)]
    pub tweakable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylesManifest {
    pub schema: u32,
    pub default_asset_id: String,
    pub assets: Vec<Asset>,
}

const MANIFEST_JSON: &str = include_str!("../../styles/manifest.json");

static MANIFEST: OnceLock<StylesManifest> = OnceLock::new();

pub fn manifest() -> &'static StylesManifest {
    MANIFEST.get_or_init(|| {
        serde_json::from_str::<StylesManifest>(MANIFEST_JSON)
            .unwrap_or_else(|e| panic!("内置 styles/manifest.json 解析失败：{e}"))
    })
}

/// 资产的原始基础 CSS（未加微调覆盖层）。
pub fn base_css(id: &str) -> Result<&'static str, String> {
    match id {
        "paper-sheet-v2" => Ok(include_str!("../../styles/paper_sheet_v2.css")),
        "paper-sheet-compact-v1" => Ok(include_str!("../../styles/paper_sheet_compact_v1.css")),
        "paper-sheet-standard" => Ok(include_str!("../../styles/paper_sheet_standard.css")),
        other => Err(format!("未知的样式资产：{other}")),
    }
}

pub fn get(id: &str) -> Result<&'static Asset, String> {
    manifest()
        .assets
        .iter()
        .find(|a| a.id == id)
        .ok_or_else(|| format!("样式资产不存在：{id}"))
}

pub fn default_id() -> &'static str {
    manifest().default_asset_id.as_str()
}

pub fn exists(id: &str) -> bool {
    manifest().assets.iter().any(|a| a.id == id)
}

/// 清单校验：文件字节的 md5 / 字符数 / 字节数 / sha1_8 必须与 manifest 一致。
pub fn verify_manifest() -> Result<(), String> {
    let m = manifest();
    if m.schema != 2 {
        return Err(format!("样式清单 schema 不支持：{}", m.schema));
    }
    if !m.assets.iter().any(|a| a.id == m.default_asset_id) {
        return Err("样式清单 defaultAssetId 不在资产列表中".into());
    }
    for a in &m.assets {
        let css = base_css(&a.id)?;
        let b = css.as_bytes();
        if css.chars().count() != a.chars || b.len() != a.bytes {
            return Err(format!(
                "样式资产 {} 长度与清单不一致（实际 {} 字符 / {} 字节，清单 {} / {}）",
                a.id,
                css.chars().count(),
                b.len(),
                a.chars,
                a.bytes
            ));
        }
        if super::hash::md5_hex(b) != a.md5 {
            return Err(format!("样式资产 {} 的 md5 与清单不一致", a.id));
        }
        if super::hash::sha1_8(b) != a.sha1_8 {
            return Err(format!("样式资产 {} 的 sha1 与清单不一致", a.id));
        }
        if !css.contains(&a.marker) {
            return Err(format!("样式资产 {} 缺少家族标记 {}", a.id, a.marker));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_matches_embedded_assets() {
        verify_manifest().expect("manifest 与内置 CSS 不一致");
        assert_eq!(manifest().assets.len(), 3);
        assert_eq!(default_id(), "paper-sheet-v2");
        let v2 = get("paper-sheet-v2").unwrap();
        assert_eq!(v2.md5, "38731824546db2e4fd06dac7e7e81b4e");
        assert_eq!(v2.sha1_8, "fdca7e14");
        assert_eq!(v2.chars, 21340);
    }
}