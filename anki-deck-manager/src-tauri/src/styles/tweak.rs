//! 样式微调：参数白名单 + 规范化（clamp / 颜色校验 / 稀疏存储）+ 确定性覆盖层生成。
//!
//! 原则（与开发方案 v1.2 一致）：
//! 1. 绝不改动内置基础 CSS；微调以“追加覆盖层”的方式拼在基础 CSS 末尾。
//! 2. 参数全部是默认值（稀疏结构为空）时不产生覆盖层，渲染结果与基础资产字节一致，
//!    因此“默认微调 = 原始 v2 资产”，不会把已统一的 237 个类型误判为“需要变更”。
//! 3. 同一份参数在任何机器上生成的覆盖层字节完全相同（固定顺序、固定格式），
//!    写入 Anki 后回读 md5/sha 即可判断“是否已应用”。
//! 4. 夜间模式：基础资产自带更高优先级的 `.nightMode ...` 规则，题卡/答卡底色
//!    自动保持深色；仅页面底色额外补夜间保护色。

use crate::styles::hash;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TweakParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q_font_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_font_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_font_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_font_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q_line_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_line_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_line_height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_padding: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q_card_bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a_card_bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_q_bar: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_answer_badge: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_italic: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options_per_line: Option<bool>,
}

impl TweakParams {
    pub fn is_empty(&self) -> bool {
        *self == TweakParams::default()
    }
}

/// 设置文件中保存的微调文档（按资产 id 存放）。
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TweakDoc {
    #[serde(default)]
    pub params: TweakParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// 从 `settings.json` 的 JSON 值还原微调文档；结构不符时按默认值（无微调）处理。
pub fn doc_from_value(v: &Value) -> TweakDoc {
    serde_json::from_value::<TweakDoc>(v.clone()).unwrap_or_default()
}

/// 把微调文档序列化为 JSON 值写入设置。
pub fn doc_to_value(d: &TweakDoc) -> Value {
    serde_json::to_value(d).unwrap_or(Value::Null)
}

/// 参数默认值（与基础资产 paper-sheet v2 的生效值对齐；默认值不会写入覆盖层）。
pub const DEFAULT_Q_FONT_PX: f64 = 19.0;
pub const DEFAULT_A_FONT_PX: f64 = 17.0;
pub const DEFAULT_CODE_FONT_PX: f64 = 13.0;
pub const DEFAULT_META_FONT_PX: f64 = 12.0;
pub const DEFAULT_Q_LINE_HEIGHT: f64 = 1.5;
pub const DEFAULT_A_LINE_HEIGHT: f64 = 1.68;
pub const DEFAULT_CODE_LINE_HEIGHT: f64 = 1.58;
pub const DEFAULT_CARD_RADIUS: f64 = 12.0;
pub const DEFAULT_CARD_PADDING: f64 = 15.0;
pub const DEFAULT_Q_CARD_BG: &str = "#fdf3dd";
pub const DEFAULT_A_CARD_BG: &str = "#fffefb";
pub const DEFAULT_PAGE_BG: &str = "#f6f3ea";
pub const DEFAULT_ACCENT: &str = "#c8923f";

fn clamp_num(v: f64, min: f64, max: f64, digits: i32) -> f64 {
    let p = 10f64.powi(digits);
    let x = v.clamp(min, max);
    (x * p).round() / p
}

fn opt_px(v: f64, min: f64, max: f64) -> Option<f64> {
    let x = clamp_num(v, min, max, 1);
    Some(x)
}

fn opt_lh(v: f64, min: f64, max: f64) -> Option<f64> {
    let x = clamp_num(v, min, max, 2);
    Some(x)
}

fn opt_int(v: f64, min: f64, max: f64) -> Option<f64> {
    let x = clamp_num(v, min, max, 0);
    Some(x)
}

fn opt_bool(v: bool, default: bool) -> Option<bool> {
    if v == default {
        None
    } else {
        Some(v)
    }
}

pub fn normalize_color(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() == 7 && b[0] == b'#' && b[1..].iter().all(|c| c.is_ascii_hexdigit()) {
        Ok(s.to_ascii_lowercase())
    } else {
        Err(format!("颜色必须是 #RRGGBB 格式：{raw}"))
    }
}

fn opt_color(raw: &str, default: &str) -> Result<Option<String>, String> {
    let c = normalize_color(raw)?;
    if c == default {
        Ok(None)
    } else {
        Ok(Some(c))
    }
}

fn as_f64(v: &Value, key: &str) -> Result<f64, String> {
    match v {
        Value::Number(n) => n
            .as_f64()
            .ok_or_else(|| format!("参数 {key} 不是合法数字")),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("参数 {key} 不是合法数字：{s}")),
        _ => Err(format!("参数 {key} 必须是数字")),
    }
}

fn as_bool(v: &Value, key: &str) -> Result<bool, String> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "on" => Ok(true),
            "false" | "0" | "off" => Ok(false),
            _ => Err(format!("参数 {key} 必须是布尔值")),
        },
        _ => Err(format!("参数 {key} 必须是布尔值")),
    }
}

fn as_str(v: &Value, key: &str) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        _ => Err(format!("参数 {key} 必须是字符串（#RRGGBB）")),
    }
}

/// 把前端/JSON 传来的任意参数对象按白名单规范化：
/// - 未在白名单中的键直接报错（不静默忽略，避免“以为生效了”）；
/// - 数值 clamp 到安全范围并四舍五入；
/// - 颜色必须是 #RRGGBB；
/// - 与默认值相同的参数折叠为 None（稀疏存储）。
pub fn normalize(raw: &Value) -> Result<TweakParams, String> {
    let obj = match raw {
        Value::Null => return Ok(TweakParams::default()),
        Value::Object(m) => m,
        _ => return Err("微调参数必须是 JSON 对象".into()),
    };
    let mut p = TweakParams::default();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        match k.as_str() {
            "qFontPx" => p.q_font_px = opt_px(as_f64(v, k)?, 16.0, 26.0),
            "aFontPx" => p.a_font_px = opt_px(as_f64(v, k)?, 14.0, 24.0),
            "codeFontPx" => p.code_font_px = opt_px(as_f64(v, k)?, 11.0, 15.0),
            "metaFontPx" => p.meta_font_px = opt_px(as_f64(v, k)?, 10.0, 14.0),
            "qLineHeight" => p.q_line_height = opt_lh(as_f64(v, k)?, 1.25, 1.8),
            "aLineHeight" => p.a_line_height = opt_lh(as_f64(v, k)?, 1.4, 2.0),
            "codeLineHeight" => p.code_line_height = opt_lh(as_f64(v, k)?, 1.4, 1.9),
            "cardRadius" => p.card_radius = opt_int(as_f64(v, k)?, 0.0, 20.0),
            "cardPadding" => p.card_padding = opt_int(as_f64(v, k)?, 12.0, 28.0),
            "qCardBg" => p.q_card_bg = opt_color(&as_str(v, k)?, DEFAULT_Q_CARD_BG)?,
            "aCardBg" => p.a_card_bg = opt_color(&as_str(v, k)?, DEFAULT_A_CARD_BG)?,
            "pageBg" => p.page_bg = opt_color(&as_str(v, k)?, DEFAULT_PAGE_BG)?,
            "accent" => p.accent = opt_color(&as_str(v, k)?, DEFAULT_ACCENT)?,
            "showQBar" => p.show_q_bar = opt_bool(as_bool(v, k)?, true),
            "showAnswerBadge" => p.show_answer_badge = opt_bool(as_bool(v, k)?, true),
            "metaItalic" => p.meta_italic = opt_bool(as_bool(v, k)?, true),
            "optionsPerLine" => p.options_per_line = opt_bool(as_bool(v, k)?, true),
            other => return Err(format!("不支持的微调参数：{other}")),
        }
    }
    // 折叠与默认值相同的项（例如显式传入 qFontPx=19）
    if p.q_font_px == Some(DEFAULT_Q_FONT_PX) {
        p.q_font_px = None;
    }
    if p.a_font_px == Some(DEFAULT_A_FONT_PX) {
        p.a_font_px = None;
    }
    if p.code_font_px == Some(DEFAULT_CODE_FONT_PX) {
        p.code_font_px = None;
    }
    if p.meta_font_px == Some(DEFAULT_META_FONT_PX) {
        p.meta_font_px = None;
    }
    if p.q_line_height == Some(DEFAULT_Q_LINE_HEIGHT) {
        p.q_line_height = None;
    }
    if p.a_line_height == Some(DEFAULT_A_LINE_HEIGHT) {
        p.a_line_height = None;
    }
    if p.code_line_height == Some(DEFAULT_CODE_LINE_HEIGHT) {
        p.code_line_height = None;
    }
    if p.card_radius == Some(DEFAULT_CARD_RADIUS) {
        p.card_radius = None;
    }
    if p.card_padding == Some(DEFAULT_CARD_PADDING) {
        p.card_padding = None;
    }
    Ok(p)
}

/// 全部参数的默认值（供前端渲染滑杆/色块）。
pub fn defaults_json() -> Value {
    serde_json::json!({
        "qFontPx": DEFAULT_Q_FONT_PX,
        "aFontPx": DEFAULT_A_FONT_PX,
        "codeFontPx": DEFAULT_CODE_FONT_PX,
        "metaFontPx": DEFAULT_META_FONT_PX,
        "qLineHeight": DEFAULT_Q_LINE_HEIGHT,
        "aLineHeight": DEFAULT_A_LINE_HEIGHT,
        "codeLineHeight": DEFAULT_CODE_LINE_HEIGHT,
        "cardRadius": DEFAULT_CARD_RADIUS,
        "cardPadding": DEFAULT_CARD_PADDING,
        "qCardBg": DEFAULT_Q_CARD_BG,
        "aCardBg": DEFAULT_A_CARD_BG,
        "pageBg": DEFAULT_PAGE_BG,
        "accent": DEFAULT_ACCENT,
        "showQBar": true,
        "showAnswerBadge": true,
        "metaItalic": true,
        "optionsPerLine": true,
    })
}

/// 数值格式化：去掉多余的 0（19.0 → "19"，1.5 → "1.5"，1.68 → "1.68"）。
pub fn fmt_num(v: f64) -> String {
    let s = format!("{:.2}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

/// 根据颜色亮度选择可读的文字色（用于答案胶囊在自定义强调色上的文字）。
pub fn contrast_text(hex: &str) -> &'static str {
    let parse = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0) as f64 / 255.0;
    let lin = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * lin(parse(1)) + 0.7152 * lin(parse(3)) + 0.0722 * lin(parse(5));
    if lum > 0.45 {
        "#1b1f24"
    } else {
        "#ffffff"
    }
}

/// 生成微调覆盖层（参数全为默认时返回空串）。
/// 输出严格确定：同样的参数 → 字节完全相同的 CSS。
pub fn override_css(asset_id: &str, params: &TweakParams) -> String {
    if params.is_empty() {
        return String::new();
    }
    let mut rules: Vec<String> = Vec::new();

    if let Some(v) = params.q_font_px {
        rules.push(format!(
            ".q, .front, .question, .stem {{ font-size: {}px; }}",
            fmt_num(v)
        ));
    }
    if let Some(v) = params.q_line_height {
        rules.push(format!(
            ".q, .front, .question, .stem {{ line-height: {}; }}",
            fmt_num(v)
        ));
    }
    if let Some(v) = params.a_font_px {
        rules.push(format!(
            ".a, .back, .answer {{ font-size: {}px; }}",
            fmt_num(v)
        ));
    }
    if let Some(v) = params.a_line_height {
        rules.push(format!(
            ".a, .back, .answer {{ line-height: {}; }}",
            fmt_num(v)
        ));
    }
    if let Some(v) = params.code_font_px {
        rules.push(format!("pre.code {{ font-size: {}px; }}", fmt_num(v)));
    }
    if let Some(v) = params.code_line_height {
        rules.push(format!("pre.code {{ line-height: {}; }}", fmt_num(v)));
    }
    if let Some(v) = params.meta_font_px {
        rules.push(format!(
            ".footer, .meta, .b, .src, .source, .foot, .dsh-meta {{ font-size: {}px; }}",
            fmt_num(v)
        ));
    }
    if params.meta_italic == Some(false) {
        rules.push(".footer, .meta, .b, .src, .source, .foot, .dsh-meta { font-style: normal; }".into());
        rules.push(".footer, .meta, .b { font-style: normal; }".into());
    }
    if params.options_per_line == Some(false) {
        // 关闭“选项逐行”：题干按普通空白折叠（A/B/C/D 会连排），题干内手动换行也不再保留。
        rules.push(".q, .front, .question, .stem { white-space: normal; }".into());
    }
    if let Some(v) = params.card_radius {
        rules.push(format!(
            ".sheet, .sheet:first-of-type, .sheet ~ .sheet {{ border-radius: {}px; }}",
            fmt_num(v)
        ));
    }
    if let Some(v) = params.card_padding {
        rules.push(format!(
            ".sheet, .sheet:first-of-type, .sheet ~ .sheet {{ padding: {}px; }}",
            fmt_num(v)
        ));
    }
    if let Some(c) = params.q_card_bg.as_deref() {
        // 仅浅色模式：夜间模式 `.nightMode .sheet:first-of-type` 特异性更高，自动保持深色
        rules.push(format!(".sheet:first-of-type {{ background: {c}; }}"));
    }
    if let Some(c) = params.a_card_bg.as_deref() {
        rules.push(format!(".sheet ~ .sheet {{ background: {c}; }}"));
    }
    if let Some(c) = params.page_bg.as_deref() {
        rules.push(format!(".card {{ background: {c}; }}"));
        rules.push(".nightMode .card, .night_mode .card { background: #23272b; }".into());
    }
    if let Some(c) = params.accent.as_deref() {
        let fg = contrast_text(c);
        rules.push(format!(
            ".sheet:first-of-type {{ border-left-color: {c}; }}"
        ));
        rules.push(format!(
            ".sheet ~ .sheet::before {{ background: {c}; color: {fg}; }}"
        ));
        rules.push(format!(
            ".nightMode .sheet:first-of-type {{ border-left-color: {c}; }}"
        ));
        rules.push(format!(
            ".nightMode .sheet ~ .sheet::before {{ background: {c}; color: {fg}; }}"
        ));
    }
    if params.show_q_bar == Some(false) {
        rules.push(".sheet:first-of-type { border-left: 1px solid #e5ddcc; }".into());
        rules.push(".nightMode .sheet:first-of-type { border-left: 1px solid #3b434c; }".into());
    }
    if params.show_answer_badge == Some(false) {
        rules.push(".sheet ~ .sheet::before { content: none; display: none; }".into());
        rules.push(
            "@media (max-width: 480px) { .sheet ~ .sheet .divider { display: block; } }".into(),
        );
    }

    let params_json = serde_json::to_string(params).unwrap_or_else(|_| "{}".into());
    let header = format!(
        "/* ===== AnkiHub 样式微调层（自动生成，请勿手改） · asset: {asset_id} ===== */\n/* params: {params_json} */"
    );
    format!("{header}\n{}", rules.join("\n"))
}

/// 渲染结果（基础 CSS + 覆盖层）及摘要。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedCss {
    pub css: String,
    pub override_css: String,
    pub overridden: bool,
    pub override_chars: usize,
    pub chars: usize,
    pub bytes: usize,
    pub md5: String,
    #[serde(rename = "sha1_8")]
    pub sha1_8: String,
}

pub fn render(asset_id: &str, base: &str, params: &TweakParams) -> RenderedCss {
    let ov = override_css(asset_id, params);
    let css = if ov.is_empty() {
        base.to_string()
    } else {
        format!("{}\n\n{}\n", base.trim_end(), ov)
    };
    let (chars, bytes) = hash::size_info(&css);
    RenderedCss {
        md5: hash::md5_hex(css.as_bytes()),
        sha1_8: hash::sha1_8(css.as_bytes()),
        overridden: !ov.is_empty(),
        override_chars: ov.chars().count(),
        override_css: ov,
        css,
        chars,
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_params_keep_base_untouched() {
        let base = "/* paper-sheet */ .card { }";
        let r = render("paper-sheet-v2", base, &TweakParams::default());
        assert_eq!(r.css, base);
        assert!(!r.overridden);
        assert_eq!(r.md5, hash::md5_hex(base.as_bytes()));
    }

    #[test]
    fn normalize_clamps_and_is_sparse() {
        let raw = serde_json::json!({
            "qFontPx": 99, "aFontPx": "17", "cardRadius": 12, "cardPadding": 30,
            "qLineHeight": 1.0, "codeFontPx": 13.0, "accent": "#C8923F",
            "showQBar": true, "metaItalic": false, "qCardBg": "#FDF3DD"
        });
        let p = normalize(&raw).unwrap();
        assert_eq!(p.q_font_px, Some(26.0));
        assert_eq!(p.a_font_px, None); // 默认值折叠
        assert_eq!(p.card_radius, None);
        assert_eq!(p.card_padding, Some(28.0));
        assert_eq!(p.q_line_height, Some(1.25));
        assert_eq!(p.code_font_px, None);
        assert_eq!(p.accent, None);
        assert_eq!(p.show_q_bar, None);
        assert_eq!(p.meta_italic, Some(false));
        assert_eq!(p.q_card_bg, None);
    }

    #[test]
    fn normalize_rejects_unknown_and_bad_color() {
        let e = normalize(&serde_json::json!({"evil": "x"})).unwrap_err();
        assert!(e.contains("不支持的微调参数"));
        let e = normalize(&serde_json::json!({"accent": "red"})).unwrap_err();
        assert!(e.contains("#RRGGBB"));
        let e = normalize(&serde_json::json!({"accent": "#fff; } body{display:none"})).unwrap_err();
        assert!(e.contains("#RRGGBB"));
        let e = normalize(&serde_json::json!({"qFontPx": "abc"})).unwrap_err();
        assert!(e.contains("不是合法数字"));
    }

    #[test]
    fn override_is_deterministic_and_ordered() {
        let a = normalize(&serde_json::json!({
            "qFontPx": 21, "aFontPx": 18.5, "accent": "#2e6f5e",
            "showAnswerBadge": false, "metaItalic": false, "optionsPerLine": false
        }))
        .unwrap();
        let b = normalize(&serde_json::json!({
            "optionsPerLine": false, "metaItalic": false, "accent": "#2e6f5e",
            "showAnswerBadge": false, "aFontPx": 18.5, "qFontPx": 21
        }))
        .unwrap();
        let ca = override_css("paper-sheet-v2", &a);
        let cb = override_css("paper-sheet-v2", &b);
        assert_eq!(ca, cb);
        assert!(ca.contains(".q, .front, .question, .stem { font-size: 21px; }"));
        assert!(ca.contains(".a, .back, .answer { font-size: 18.5px; }"));
        assert!(ca.contains(".sheet ~ .sheet::before { background: #2e6f5e; color: #ffffff; }"));
        assert!(ca.contains(".sheet ~ .sheet::before { content: none; display: none; }"));
        assert!(ca.contains(".footer, .meta, .b, .src, .source, .foot, .dsh-meta { font-style: normal; }"));
        assert!(ca.contains("white-space: normal;"));
        // 展示顺序：关闭答案胶囊规则在 accent 之后
        let p_acc = ca.find("background: #2e6f5e").unwrap();
        let p_hide = ca.find("content: none").unwrap();
        assert!(p_acc < p_hide);
    }

    #[test]
    fn page_bg_guards_night_mode() {
        let p = normalize(&serde_json::json!({"pageBg": "#f0ece0"})).unwrap();
        let css = override_css("paper-sheet-v2", &p);
        assert!(css.contains(".card { background: #f0ece0; }"));
        assert!(css.contains(".nightMode .card, .night_mode .card { background: #23272b; }"));
    }

    #[test]
    fn contrast_picks_dark_text_on_light_accent() {
        assert_eq!(contrast_text("#f5d76e"), "#1b1f24");
        assert_eq!(contrast_text("#8f5e1c"), "#ffffff");
        assert_eq!(contrast_text("#c8923f"), "#ffffff");
    }
}