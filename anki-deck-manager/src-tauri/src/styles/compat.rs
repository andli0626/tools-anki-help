//! 历史兼容层：有效样式 = 基础资产 CSS + 微调覆盖层 + 历史兼容层（追加段）。
//!
//! 设计要点：
//! - 不改基础资产文件（`paper_sheet_v2.css` 字节与 manifest 哈希保持不动），兼容层只作为**追加段**拼在有效样式末尾；
//! - 规则版本化（`COMPAT_VERSION`）：后续按真实回归抽检结果补规则时递增版本，`derivedMd5` 随之变化，盘点/漂移检测自动生效；
//! - 开关保存在 `settings.style_compat_layer`（`{ "enabled": bool, "version": u32 }`），旧设置文件缺省为开启；
//! - 仅作用于「当前默认资产」（`effective_default`），切到其它资产预览/替换时不追加。

use crate::anki::AppSettings;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 兼容层规则版本：增删规则必须递增（影响有效样式 md5 与已写入类型的一致性判定）。
pub const COMPAT_VERSION: u32 = 1;

/// 兼容层 CSS 追加段（由 `tweak::render_effective` 拼在基础样式 + 微调层之后）。
/// 规则范围限定在 `.sheet` 内历史形态：`.b` 类名冲突、来源链接、内联字号/夜间底块、旧容器/font、断图折叠。
pub const COMPAT_CSS: &str = r#"/* ===== AnkiHub 历史兼容层 v1（自动生成，请勿手改） ===== */
/* 1) .b 类名冲突：题/答正文里的 .b 还原为正文（MarginNote 等历史字段把正文包在 <div class="b"> 里） */
.sheet .q .b, .sheet .a .b, .sheet .q .a .b, .sheet .a .a .b { display: inline !important; font-size: inherit !important; line-height: inherit !important; color: inherit !important; font-style: normal !important; border: 0 !important; margin: 0 !important; padding: 0 !important; }
.sheet .q .a, .sheet .a .a { font-size: inherit !important; line-height: inherit !important; color: inherit !important; }
/* 2) 来源链接归一（含 marginnote3app:// 与内联 70% 字号） */
.card .sheet a { color: inherit !important; text-decoration: none !important; font-size: inherit !important; border-bottom: 1px dashed rgba(122, 75, 18, .45) !important; }
.card .meta a, .card .meta .src a, .card .source a { color: inherit !important; border: 0 !important; text-decoration: none !important; }
/* 3) 旧容器 / 内联装饰 / 夜间可读性 */
.sheet .section, .sheet [class^="mbooks-"], .sheet [class^="mn-"] { background: none !important; border: 0 !important; border-radius: 0 !important; box-shadow: none !important; padding: 0 !important; margin: 0 !important; font-size: inherit !important; line-height: inherit !important; color: inherit !important; }
.sheet font { color: inherit !important; font-size: inherit !important; }
.sheet [style*="font-size"] { font-size: inherit !important; }
.nightMode .sheet [style*="background"], .night_mode .sheet [style*="background"] { background: transparent !important; }
.nightMode .sheet [style*="color"], .night_mode .sheet [style*="color"] { color: inherit !important; }
/* 4) 断图 / 空占位折叠 */
.sheet img:not([src]), .sheet img[src=""] { display: none !important; }
/* ===== 历史兼容层 v1 结束 ===== */
"#;

/// 返回历史兼容层 CSS 追加段（版本随 `COMPAT_VERSION`）。
pub fn compat_css() -> &'static str {
    COMPAT_CSS
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompatSetting {
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default = "default_version")]
    pub version: u32,
}

fn default_enabled() -> bool {
    true
}

fn default_version() -> u32 {
    COMPAT_VERSION
}

impl Default for CompatSetting {
    fn default() -> Self {
        CompatSetting { enabled: true, version: COMPAT_VERSION }
    }
}

/// 读取兼容层设置（缺省/解析失败 → 默认开启）。
pub fn setting(settings: &AppSettings) -> CompatSetting {
    settings
        .style_compat_layer
        .as_ref()
        .and_then(|v| serde_json::from_value::<CompatSetting>(v.clone()).ok())
        .map(|mut s| {
            s.version = COMPAT_VERSION;
            s
        })
        .unwrap_or_default()
}

/// 写入兼容层开关（返回写入后的设置）。
pub fn set_enabled(settings: &mut AppSettings, enabled: bool) -> CompatSetting {
    let s = CompatSetting { enabled, version: COMPAT_VERSION };
    settings.style_compat_layer = Some(serde_json::to_value(&s).unwrap_or(Value::Null));
    s
}

/// 当前设置下是否全局开启历史兼容层。
pub fn is_enabled(settings: &AppSettings) -> bool {
    setting(settings).enabled
}

/// 某个资产在给定设置下是否应追加历史兼容层：仅当前默认资产。
pub fn applies_to(settings: &AppSettings, asset_id: &str) -> bool {
    if !is_enabled(settings) {
        return false;
    }
    let (eff, _) = crate::styles::commands::effective_default(settings);
    eff == asset_id
}

/// 兼容层 CSS 的 md5（用于界面展示与指纹核对）。
pub fn css_md5() -> String {
    crate::styles::hash::md5_hex(COMPAT_CSS.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compat_css_has_banner_and_key_rules() {
        assert!(COMPAT_CSS.contains("AnkiHub 历史兼容层 v1"));
        assert!(COMPAT_CSS.contains(".sheet .q .b"));
        assert!(COMPAT_CSS.contains(".nightMode .sheet [style*=\"background\"]"));
        assert!(COMPAT_CSS.contains("img:not([src])"));
    }

    #[test]
    fn setting_defaults_to_enabled_when_missing() {
        let c = serde_json::from_value::<CompatSetting>(serde_json::json!({})).unwrap();
        assert!(c.enabled);
        assert_eq!(c.version, COMPAT_VERSION);
        let c2 = serde_json::from_value::<CompatSetting>(serde_json::json!({ "enabled": false })).unwrap();
        assert!(!c2.enabled);
    }
}