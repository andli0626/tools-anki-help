//! 笔记类型识别：paper-sheet 家族判定、CSS 指纹分类、模板兼容性判定。
//!
//! 口径修正（2026-12-27 实测本机库）：本机笔记类型按主题命名（如「交付规范·问答」），
//! 并不带 `paper-sheet` 前缀；是否属于 paper-sheet 家族只能由“模板是否使用
//! `<div class="sheet">` 双卡容器”判定（本机 281 个有笔记类型中 219 个命中）。
//! 名称仅作为辅助：极少数名称带 `paper-sheet` 字样的类型也按家族处理。

use crate::styles::{assets, hash};

/// paper-sheet 家族判定：模板含 `sheet` 容器即视为家族成员；
/// 否则名称含 `paper-sheet` 字样的也按家族处理（兼容历史命名约定）。
pub fn is_paper_family(name: &str, has_sheet_template: bool) -> bool {
    has_sheet_template || name.to_lowercase().contains("paper-sheet")
}

/// 非 paper-sheet 家族的已知类型分组（仅用于界面提示“会随替换一并变更”）。
pub fn other_group(name: &str) -> &'static str {
    let lower = name.to_lowercase();
    if lower.contains("zettelkasten") {
        "Zettelkasten"
    } else if lower.contains("marginnote") {
        "MarginNote3"
    } else if lower.contains("xyb") {
        "XYB"
    } else {
        "其他类型"
    }
}

/// 由 CSS 内容反推它属于哪套内置资产（按 md5 精确匹配；都不匹配返回 "other"）。
pub fn css_fingerprint(css: &str) -> &'static str {
    let md5 = hash::md5_hex(css.as_bytes());
    for a in &assets::manifest().assets {
        if a.md5 == md5 {
            return a.id.as_str();
        }
    }
    // 若 CSS 含微调层，以基础部分之外的“开头字节”无法匹配任何资产 md5 → 归为 other
    "other"
}

/// Anki 模板 config（protobuf 中携带 q_format / a_format 的 JSON 片段）是否含 `sheet` 容器。
/// paper-sheet 家族模板使用 `<div class="sheet">`；普通老模板不含，替换 CSS 后不会崩溃，
/// 但版式不会呈现双卡效果，因此需要在确认时提示。
pub fn template_config_has_sheet(config: &[u8]) -> bool {
    let needle = b"sheet";
    config.windows(needle.len()).any(|w| w == needle)
}

/// 一个笔记类型的静态信息（来自集合快照）。
#[derive(Clone, Debug)]
pub struct TypeInfo {
    pub id: i64,
    pub name: String,
    pub css: String,
    pub has_sheet_template: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paper_family_detection() {
        // 模板含 sheet 容器 → 家族成员（与名称无关）
        assert!(is_paper_family("交付规范·问答", true));
        assert!(is_paper_family("Kotlin 学习·填空", true));
        // 模板不含 sheet，但名称带 paper-sheet 约定 → 兼容按家族处理
        assert!(is_paper_family("1_paper-sheet_问答", false));
        // 模板不含 sheet、名称也不带约定 → 非家族
        assert!(!is_paper_family("Zettelkasten-卡片", false));
        assert!(!is_paper_family("MarginNote3New", false));
        assert!(!is_paper_family("云端导办·基础（紧凑paper）", false));
    }

    #[test]
    fn other_groups() {
        assert_eq!(other_group("Zettelkasten-问答"), "Zettelkasten");
        assert_eq!(other_group("MarginNote3 摘录"), "MarginNote3");
        assert_eq!(other_group("XYB 判断"), "XYB");
        assert_eq!(other_group("笔记录入"), "其他类型");
    }

    #[test]
    fn css_fingerprint_matches_assets() {
        for a in &assets::manifest().assets {
            let css = assets::base_css(&a.id).unwrap();
            assert_eq!(css_fingerprint(css), a.id.as_str());
        }
        assert_eq!(css_fingerprint(".card { color: red; }"), "other");
    }

    #[test]
    fn template_sheet_detection() {
        assert!(template_config_has_sheet(br#"{"qfmt":"<div class=\"sheet\">...</div>"}"#));
        assert!(!template_config_has_sheet(br#"{"qfmt":"<div class=\"question\">{{Front}}</div>"}"#));
    }
}