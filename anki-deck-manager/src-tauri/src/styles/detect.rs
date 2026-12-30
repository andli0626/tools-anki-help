//! 笔记类型识别：paper-sheet 家族判定、CSS 指纹分类、模板兼容性判定。
//!
//! 口径修正（2026-12-27 实测本机库）：本机笔记类型按主题命名（如「交付规范·问答」），
//! 并不带 `paper-sheet` 前缀；是否属于 paper-sheet 家族只能由“模板是否使用
//! `<div class="sheet">` 双卡容器”判定（本机 281 个有笔记类型中 219 个命中）。
//! 名称仅作为辅助：极少数名称带 `paper-sheet` 字样的类型也按家族处理。
//!
//! 2026-12-28 修正：微调生效后，库内 CSS = 基础资产 + 微调覆盖层，md5 不再等于资产 md5；
//! 新增 [`css_profile`] 识别「含微调层」的 CSS，盘点口径改为以当前目标（默认资产 + 已保存微调）
//! 为准；模板判定改为解析 `templates.config` protobuf 的 qfmt/afmt 字段并识别 `class="sheet"`。

use crate::optimize::pb;
use crate::styles::{assets, hash};
use regex::Regex;

/// 微调覆盖层起始注释（由 `tweak::override_css` 生成，字节固定）。
pub const TWEAK_BANNER_PREFIX: &str = "/* ===== AnkiHub 样式微调层";
/// 单题型覆盖层起始注释（由 `tweak::kind_override_css` 生成；追加在全局微调层之后）。
pub const KIND_BANNER_PREFIX: &str = "/* ===== AnkiHub 题型微调层";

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

/// CSS 归类变体。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CssVariant {
    /// 与基础资产逐字节一致（未微调）
    Base,
    /// 基础资产 + 微调覆盖层（可解析出资产 id）
    Tweak,
    /// 不认识的基础 CSS 但带微调覆盖层（旧版资产 + 旧微调，如旧 v2.1）
    LegacyTweak,
    /// 其它（未知/自定义/旧版未微调 CSS）
    Other,
}

impl CssVariant {
    pub fn as_str(&self) -> &'static str {
        match self {
            CssVariant::Base => "base",
            CssVariant::Tweak => "tweak",
            CssVariant::LegacyTweak => "legacyTweak",
            CssVariant::Other => "other",
        }
    }
}

/// 一份 CSS 的归类结果。
#[derive(Clone, Debug)]
pub struct CssProfile {
    /// 命中的内置资产 id（Base / Tweak 时必有；LegacyTweak 解析注释里的 asset 名，可能不在当前清单）
    pub asset: Option<String>,
    pub variant: CssVariant,
}

/// 从微调覆盖层注释里解析 `asset: xxx`。
fn banner_asset(css: &str) -> Option<String> {
    let idx = css.rfind(TWEAK_BANNER_PREFIX)?;
    let line_end = css[idx..].find('\n').map(|p| idx + p).unwrap_or(css.len());
    let line = &css[idx..line_end];
    let pos = line.find("asset:")?;
    let rest = line[pos + "asset:".len()..].trim();
    let id: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if id.is_empty() {
        None
    } else {
        Some(id)
    }
}

/// 识别 CSS 属于哪套内置资产、是否带微调层。
///
/// 顺序：① 基础 md5 精确匹配 → `Base`；② 截去末尾微调层之前的前缀 md5 匹配 → `Tweak`；
/// ③ 带微调层但前缀不认识 → `LegacyTweak`；④ 其余 → `Other`。
pub fn css_profile(css: &str) -> CssProfile {
    if css.is_empty() {
        return CssProfile { asset: None, variant: CssVariant::Other };
    }
    let md5 = hash::md5_hex(css.as_bytes());
    for a in &assets::manifest().assets {
        if a.md5 == md5 {
            return CssProfile { asset: Some(a.id.clone()), variant: CssVariant::Base };
        }
    }
    let banner_idx = match (css.find(TWEAK_BANNER_PREFIX), css.find(KIND_BANNER_PREFIX)) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    if let Some(idx) = banner_idx {
        let prefix = css[..idx].trim_end();
        let prefix_md5 = hash::md5_hex(prefix.as_bytes());
        for a in &assets::manifest().assets {
            if a.md5 == prefix_md5 {
                return CssProfile { asset: Some(a.id.clone()), variant: CssVariant::Tweak };
            }
            if let Ok(base) = assets::base_css(&a.id) {
                if base.trim_end() == prefix {
                    return CssProfile { asset: Some(a.id.clone()), variant: CssVariant::Tweak };
                }
            }
        }
        return CssProfile { asset: banner_asset(css), variant: CssVariant::LegacyTweak };
    }
    CssProfile { asset: None, variant: CssVariant::Other }
}

/// 由 CSS 内容反推它属于哪套内置资产（按 md5 精确匹配；含微调层时返回其基础资产；都不匹配返回 "other"）。
pub fn css_fingerprint(css: &str) -> &'static str {
    let p = css_profile(css);
    match p.variant {
        CssVariant::Base | CssVariant::Tweak => {
            for a in &assets::manifest().assets {
                if Some(a.id.as_str()) == p.asset.as_deref() {
                    return a.id.as_str();
                }
            }
            "other"
        }
        _ => "other",
    }
}

fn sheet_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)class\s*=\s*["']([^"']*)["']"#).unwrap())
}

fn mustache_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\{\{([^}]+)\}\}").unwrap())
}

/// 从 `templates.config` protobuf 取出 qfmt（字段 1）与 afmt（字段 2）。
/// 返回 (qfmt, afmt, parsed)：`parsed=false` 表示没解析到两个 format 字段（可能不是标准 protobuf）。
pub fn template_formats(config: &[u8]) -> (String, String, bool) {
    let mut q: Option<&[u8]> = None;
    let mut a: Option<&[u8]> = None;
    for (f, v) in pb::fields(config) {
        match f {
            1 if q.is_none() => q = Some(v),
            2 if a.is_none() => a = Some(v),
            _ => {}
        }
    }
    let parsed = q.is_some() || a.is_some();
    (
        q.map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default(),
        a.map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default(),
        parsed,
    )
}

fn sheet_sides_from(q: &str, a: &str, parsed: bool, config: &[u8]) -> (bool, bool) {
    if parsed && (q.contains("{{") || a.contains("{{")) {
        return (html_has_sheet(q), html_has_sheet(a));
    }
    // 非 protobuf（旧版 JSON 文本等）：反转义引号后再判断
    let text = String::from_utf8_lossy(config).replace("\\\"", "\"");
    let loose = html_has_sheet(&text);
    (loose, loose)
}

/// 一次解析 protobuf 同时返回 (qfmt, afmt, q_sheet, a_sheet)，供批量加载类型信息时避免二次解析。
pub fn parse_template_full(config: &[u8]) -> (String, String, bool, bool) {
    let (q, a, parsed) = template_formats(config);
    let (qs, as_) = sheet_sides_from(&q, &a, parsed, config);
    (q, a, qs, as_)
}

/// 模板 HTML 是否用 `<div class="sheet">` 双卡容器。
pub fn html_has_sheet(html: &str) -> bool {
    if !html.to_lowercase().contains("sheet") {
        return false;
    }
    // 逐 class= 值判断是否包含独立单词 sheet（不把正文里的 “sheet” 字样算作容器）
    for cap in sheet_re().captures_iter(html) {
        if cap[1].split_whitespace().any(|t| t.eq_ignore_ascii_case("sheet")) {
            return true;
        }
    }
    false
}

/// 解析模板 config，返回 (题面是否含 sheet, 答案是否含 sheet)。
/// 无法解析 protobuf（旧数据/非标准）时退回「整个 config 字节含独立单词 sheet」的宽松兜底，两侧都取同一结果。
pub fn template_sheet_sides(config: &[u8]) -> (bool, bool) {
    let (q, a, parsed) = template_formats(config);
    sheet_sides_from(&q, &a, parsed, config)
}

/// 兼容旧接口：模板是否含 `sheet` 容器（题面或答案任一侧）。
pub fn template_config_has_sheet(config: &[u8]) -> bool {
    let (q, a) = template_sheet_sides(config);
    q || a
}

fn missing_fields_in_texts<'a, I>(texts: I, fields: &[String]) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    use std::collections::HashSet;
    let re = mustache_re();
    let field_set: HashSet<&str> = fields.iter().map(|f| f.as_str()).collect();
    let mut out: Vec<String> = Vec::new();
    let mut seen_out: HashSet<String> = HashSet::new();
    let builtin = ["frontside", "tags", "subset", "card", "type", "deck", "c", "nc"];
    for text in texts {
        for cap in re.captures_iter(text) {
            let raw = cap[1].trim();
            let raw = raw.trim_start_matches(|c| c == '#' || c == '^' || c == '/').trim();
            if raw.starts_with('=') || raw.starts_with('!') {
                continue;
            }
            let field = match raw.split_once(':') {
                Some((_, rest)) => rest.trim(),
                None => raw,
            };
            if field.is_empty() || field.contains(' ') {
                continue;
            }
            if builtin.iter().any(|b| b.eq_ignore_ascii_case(field)) {
                continue;
            }
            if !field_set.contains(field) && !seen_out.contains(field) {
                seen_out.insert(field.to_string());
                out.push(field.to_string());
            }
        }
    }
    out
}

/// 模板里引用了、但类型字段列表里不存在的字段（Anki 会渲染为空 → 需要条件块简化或修复）。
pub fn template_missing_fields(templates: &[(String, String)], fields: &[String]) -> Vec<String> {
    missing_fields_in_texts(
        templates.iter().flat_map(|(q, a)| [q.as_str(), a.as_str()]),
        fields,
    )
}

/// 一个笔记类型的静态信息（来自集合快照）。
#[derive(Clone, Debug)]
pub struct TypeInfo {
    pub id: i64,
    pub name: String,
    pub css: String,
    pub has_sheet_template: bool,
    /// 题面模板是否含 sheet 容器
    pub q_sheet: bool,
    /// 答案模板是否含 sheet 容器
    pub a_sheet: bool,
    /// 字段名（按 ord 排序）
    pub fields: Vec<String>,
    /// 卡片模板（ord 升序）：(ord, 名称, qfmt, afmt)
    pub templates: Vec<(i64, String, String, String)>,
}

impl TypeInfo {
    /// 全部模板都不含 sheet（题面/答案都没有）→ 无法呈现双卡版式
    pub fn template_needs_fix(&self) -> bool {
        !(self.q_sheet && self.a_sheet)
    }
    /// 模板引用但类型里不存在的字段
    pub fn missing_template_fields(&self) -> Vec<String> {
        missing_fields_in_texts(
            self.templates.iter().flat_map(|(_, _, q, a)| [q.as_str(), a.as_str()]),
            &self.fields,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::styles::tweak::{self, TweakParams};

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
            assert_eq!(css_profile(css).variant, CssVariant::Base);
        }
        assert_eq!(css_fingerprint(".card { color: red; }"), "other");
        assert_eq!(css_profile(".card { color: red; }").variant, CssVariant::Other);
        assert_eq!(css_profile("").variant, CssVariant::Other);
    }

    #[test]
    fn css_profile_recognizes_tweaked_css() {
        let base = assets::base_css("paper-sheet-v2").unwrap();
        let mut p = TweakParams::default();
        p.q_font_px = Some(19.0);
        p.q_card_bg = Some("#e0edd4".to_string());
        let rendered = tweak::render("paper-sheet-v2", base, &p);
        assert!(rendered.overridden);
        let prof = css_profile(&rendered.css);
        assert_eq!(prof.variant, CssVariant::Tweak);
        assert_eq!(prof.asset.as_deref(), Some("paper-sheet-v2"));
        assert_eq!(css_fingerprint(&rendered.css), "paper-sheet-v2");
        // 同资产换一组参数（旧微调）仍是 Tweak，而不是 other
        let mut p2 = TweakParams::default();
        p2.q_font_px = Some(18.0);
        let old = tweak::render("paper-sheet-v2", base, &p2);
        assert_eq!(css_profile(&old.css).variant, CssVariant::Tweak);
        assert_ne!(old.md5, rendered.md5);
        // 仅有单题型覆盖层（无全局微调层）时同样识别为对应基础资产的 Tweak
        let mut kp = std::collections::BTreeMap::new();
        kp.insert("mcq".to_string(), p2.clone());
        let kind_only = tweak::render_effective_with_kinds("paper-sheet-v2", base, &TweakParams::default(), &kp, false);
        assert!(kind_only.kind_layers == 1);
        assert_eq!(css_profile(&kind_only.css).variant, CssVariant::Tweak);
        assert_eq!(css_profile(&kind_only.css).asset.as_deref(), Some("paper-sheet-v2"));
    }

    #[test]
    fn css_profile_legacy_tweak() {
        let legacy = format!(
            "/* 旧版 paper-sheet v2.1 */\n.card {{ color: #222; }}\n\n{}\n/* params: {{}} */\n.q {{ font-size: 18px; }}\n",
            format!("{} · asset: paper-sheet-v2 ===== */", TWEAK_BANNER_PREFIX)
        );
        let prof = css_profile(&legacy);
        assert_eq!(prof.variant, CssVariant::LegacyTweak);
        assert_eq!(prof.asset.as_deref(), Some("paper-sheet-v2"));
        assert_eq!(css_fingerprint(&legacy), "other");
    }

    // 构造 `templates.config` protobuf：字段1=qfmt，字段2=afmt（必要时附加无关字段3）。
    fn pb_cfg(qfmt: &str, afmt: &str) -> Vec<u8> {
        fn put(buf: &mut Vec<u8>, field: u64, data: &[u8]) {
            buf.push(((field << 3) | 2) as u8);
            let mut n = data.len();
            loop {
                let mut b = (n & 0x7f) as u8;
                n >>= 7;
                if n > 0 {
                    b |= 0x80;
                }
                buf.push(b);
                if n == 0 {
                    break;
                }
            }
            buf.extend_from_slice(data);
        }
        let mut v = Vec::new();
        put(&mut v, 1, qfmt.as_bytes());
        put(&mut v, 2, afmt.as_bytes());
        put(&mut v, 3, br#"{"qfmt":"ignore"}"#);
        v
    }

    #[test]
    fn template_sheet_detection() {
        let cfg = pb_cfg(r#"<div class="sheet">{{正面}}</div>"#, "{{FrontSide}}\n<div class=\"sheet\"><div class=\"divider\"><span>答案</span></div>{{背面}}</div>");
        assert!(template_config_has_sheet(&cfg));
        assert_eq!(template_sheet_sides(&cfg), (true, true));

        let cfg2 = pb_cfg(r#"<div class="question">{{Front}}</div>"#, r#"<div class="answer">{{Back}}</div>"#);
        assert!(!template_config_has_sheet(&cfg2));
        assert_eq!(template_sheet_sides(&cfg2), (false, false));

        // 只在题面有 sheet（答案侧缺失）
        let cfg3 = pb_cfg(r#"<div class="sheet">{{Front}}</div>"#, r#"<div class="answer">{{Back}}</div>"#);
        assert_eq!(template_sheet_sides(&cfg3), (true, false));
        assert!(template_config_has_sheet(&cfg3));

        // 正文出现 sheet 字样但没有 class="sheet" → 不算
        let cfg4 = pb_cfg(r#"<div>sheet 表格</div><div class="section sheetx">x</div>"#, r#"<div>no</div>"#);
        assert_eq!(template_sheet_sides(&cfg4), (false, false));

        // 无法解析的旧版 JSON 文本（非 protobuf）→ 宽松兜底
        let legacy = br#"{"qfmt":"<div class=\"sheet\">...</div>"}"#;
        assert!(template_config_has_sheet(legacy));
        assert!(!template_config_has_sheet(br#"{"qfmt":"<div class=\"question\">{{Front}}</div>"}"#));
    }

    #[test]
    fn template_missing_fields_detect() {
        let fields = vec!["Front".to_string(), "Back".to_string()];
        let t = vec![(
            "<div class=\"sheet\">{{Front}} {{#分类}}{{分类}}{{/分类}} {{cloze:Extra}}</div>".to_string(),
            "{{FrontSide}} {{背面}}".to_string(),
        )];
        let miss = template_missing_fields(&t, &fields);
        assert_eq!(miss, vec!["分类".to_string(), "Extra".to_string(), "背面".to_string()]);
    }
}