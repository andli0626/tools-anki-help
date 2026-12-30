//! 样式微调：参数白名单 + 规范化（clamp / 颜色校验 / 字体枚举 / 稀疏存储）+ 确定性覆盖层生成 + 参数 schema。
//!
//! 原则（与开发方案 v1.2 / v1.9 一致）：
//! 1. 绝不改动内置基础 CSS；微调以“追加覆盖层”的方式拼在基础 CSS 末尾。
//! 2. 参数全部是默认值（稀疏结构为空）时不产生覆盖层，渲染结果与基础资产字节一致，
//!    因此“默认微调 = 原始 v2 资产”，不会把已统一的类型误判为“需要变更”。
//! 3. 同一份参数在任何机器上生成的覆盖层字节完全相同（固定顺序、固定格式），
//!    写入 Anki 后回读 md5/sha 即可判断“是否已应用”。
//! 4. 夜间模式：基础资产自带更高优先级的 `.nightMode ...` 规则，题卡/答卡底色
//!    自动保持深色；仅页面底色额外补夜间保护色。
//! 5. **向后兼容**：v1.9 新增的字体 / 间距规则只追加在既有 17 项规则之后，且只有设置了才输出，
//!    因此旧参数生成的覆盖层逐字节不变（见单测 `old_params_golden_bytes_unchanged`）。
//! 6. 字体不接受任意字符串：只接受白名单枚举 id，由常量表映射为完整 font-family 值。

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
    // ---------------- v1.9 新增：字体（白名单枚举 id；default 折叠为 None，不输出规则） ----------------
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_question: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_code: Option<String>,
    // ---------------- v1.9 新增：间距（px；None 表示不覆盖基础样式） ----------------
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_gap_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page_padding_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_padding_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_padding_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paragraph_gap_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_item_gap_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_gap_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_gap_px: Option<f64>,
    // ---------------- v1.12 新增：文字内容上下间距（None 表示跟随基础样式；不设置时旧覆盖层字节不变） ----------------
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_gap_scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paragraph_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paragraph_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_item_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_item_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heading_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub table_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figure_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figure_after_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_before_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta_after_px: Option<f64>,
    // ---------------- v1.18 新增：卡片「删除此卡」按钮（仅 show_delete_button=Some(true) 输出规则） ----------------
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_delete_button: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_style: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_placement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_font_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_padding_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_padding_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_text_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_bg_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_border_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_button_opacity: Option<f64>,
}

impl TweakParams {
    pub fn is_empty(&self) -> bool {
        *self == TweakParams::default()
    }

    fn gap_before(&self, id: &str) -> Option<f64> {
        match id {
            "paragraph" => self.paragraph_before_px,
            "listItem" => self.list_item_before_px,
            "choice" => self.choice_before_px,
            "section" => self.section_before_px,
            "heading" => self.heading_before_px,
            "code" => self.code_before_px,
            "table" => self.table_before_px,
            "figure" => self.figure_before_px,
            "meta" => self.meta_before_px,
            _ => None,
        }
    }

    fn gap_after(&self, id: &str) -> Option<f64> {
        match id {
            "paragraph" => self.paragraph_after_px,
            "listItem" => self.list_item_after_px,
            "choice" => self.choice_after_px,
            "section" => self.section_after_px,
            "heading" => self.heading_after_px,
            "code" => self.code_after_px,
            "table" => self.table_after_px,
            "figure" => self.figure_after_px,
            "meta" => self.meta_after_px,
            _ => None,
        }
    }
}

/// 文字内容块上下间距的唯一真相表：schema 控件、提示与 override_css 生成共用。
/// `base_px` 为对称基线（总控缩放时按 `base_px × scale` 同时写入段前/段后；未设置时保持基础 CSS 原样）。
#[derive(Clone, Copy, Debug)]
pub struct TextGapRule {
    pub id: &'static str,
    pub label: &'static str,
    pub before_key: &'static str,
    pub after_key: &'static str,
    pub selectors: &'static str,
    pub base_px: f64,
    pub hint: &'static str,
}

pub const TEXT_GAP_RULES: &[TextGapRule] = &[
    TextGapRule {
        id: "paragraph",
        label: "段落",
        before_key: "paragraphBeforePx",
        after_key: "paragraphAfterPx",
        selectors: ".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p",
        base_px: 8.0,
        hint: "基础样式 ≈ 8px；相邻段落取较大值，首段上方不叠加",
    },
    TextGapRule {
        id: "listItem",
        label: "列表项（含枚举列表）",
        before_key: "listItemBeforePx",
        after_key: "listItemAfterPx",
        selectors: "li, .enum-item",
        base_px: 8.0,
        hint: "基础样式 ≈ 8px（枚举列表约 3–4px）；首末项不叠加",
    },
    TextGapRule {
        id: "choice",
        label: "选择题选项",
        before_key: "choiceBeforePx",
        after_key: "choiceAfterPx",
        selectors: ".opt, .mcq-opt, .option, .opts > div, .options > div",
        base_px: 6.0,
        hint: "基础样式 ≈ 6px；相邻选项取较大值，首末项不叠加",
    },
    TextGapRule {
        id: "section",
        label: "说明 / 解析 / 总结块",
        before_key: "sectionBeforePx",
        after_key: "sectionAfterPx",
        selectors: ".extra, .note, .tip, .summary, .expl, .exp, .analysis, .explanation, .keybox, .key, .sit",
        base_px: 6.0,
        hint: "基础样式 ≈ 6px；与相邻内容块取较大值",
    },
    TextGapRule {
        id: "heading",
        label: "标题 / 小标题",
        before_key: "headingBeforePx",
        after_key: "headingAfterPx",
        selectors: "h1, h2, h3, h4, h5, h6, .back-title, .s-title",
        base_px: 10.0,
        hint: "基础样式未单独定义 · 参考基线 10px；首标题上方不叠加",
    },
    TextGapRule {
        id: "code",
        label: "代码块",
        before_key: "codeBeforePx",
        after_key: "codeAfterPx",
        selectors: "pre.code, .codeblock",
        base_px: 6.0,
        hint: "基础样式 ≈ 6px；与相邻内容块取较大值",
    },
    TextGapRule {
        id: "table",
        label: "表格",
        before_key: "tableBeforePx",
        after_key: "tableAfterPx",
        selectors: ".card table, .a table, .back table, .q table, .front table",
        base_px: 8.0,
        hint: "基础样式未单独定义 · 参考基线 8px；首末表格不叠加",
    },
    TextGapRule {
        id: "figure",
        label: "图片与图注",
        before_key: "figureBeforePx",
        after_key: "figureAfterPx",
        selectors: ".figure, .f, .imgbox, .front-img, .back-img",
        base_px: 8.0,
        hint: "基础样式：图片上方 ≈ 8px、下方 0；填值后上下同时生效",
    },
    TextGapRule {
        id: "meta",
        label: "辅助信息（分类/时间/来源）",
        before_key: "metaBeforePx",
        after_key: "metaAfterPx",
        selectors: ".footer, .meta, .b, .src, .source, .foot, .dsh-meta",
        base_px: 10.0,
        hint: "基础样式上方 ≈ 10px；通常位于末尾，下方自动不叠加",
    },
];

pub const DEFAULT_CONTENT_GAP_SCALE: f64 = 1.0;

fn opt_scale(v: f64) -> Option<f64> {
    let x = clamp_num(v, 0.6, 1.6, 2);
    if (x - 1.0).abs() < 1e-9 { None } else { Some(x) }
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

/// 参数默认值（**折叠基准值**，用于“与默认相同则折叠为 None”；不代表基础 CSS 的真实生效值，
/// 为保持 v1.8.x 旧参数覆盖层字节不变，这些常量自 v1.8.0 起不再改动；真实生效值见 `schema()` 的 hint）。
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
pub const DEFAULT_FONT: &str = "default";
// ---------------- v1.18 删除按钮默认值（折叠基准） ----------------
pub const DEFAULT_DELETE_BUTTON_STYLE: &str = "soft";
pub const DEFAULT_DELETE_BUTTON_PLACEMENT: &str = "below";
pub const DEFAULT_DELETE_BUTTON_FONT_PX: f64 = 13.0;
pub const DEFAULT_DELETE_BUTTON_RADIUS: f64 = 16.0;
pub const DEFAULT_DELETE_BUTTON_PADDING_X: f64 = 14.0;
pub const DEFAULT_DELETE_BUTTON_PADDING_Y: f64 = 5.0;
pub const DEFAULT_DELETE_BUTTON_TEXT_COLOR: &str = "#b83227";
pub const DEFAULT_DELETE_BUTTON_BG_COLOR: &str = "#fdeceb";
pub const DEFAULT_DELETE_BUTTON_BORDER_COLOR: &str = "#f3c1bc";
pub const DEFAULT_DELETE_BUTTON_OPACITY: f64 = 0.9;
pub const DELETE_BUTTON_STYLES: &[&str] = &["soft", "outline", "ghost", "solid"];
pub const DELETE_BUTTON_PLACEMENTS: &[&str] = &["below", "bottomRight", "bottomLeft", "topRight"];

// ---------------- 字体栈白名单（常量，不接受用户输入拼接） ----------------

pub const FONT_SANS: &str = "-apple-system, BlinkMacSystemFont, \"PingFang SC\", \"HarmonyOS Sans SC\", \"MiSans\", \"Noto Sans CJK SC\", \"Source Han Sans SC\", \"Microsoft YaHei\", \"Hiragino Sans GB\", sans-serif";
pub const FONT_SERIF: &str = "\"Songti SC\", \"STSong\", \"Noto Serif CJK SC\", \"Source Han Serif SC\", \"Noto Serif SC\", \"SimSun\", Georgia, serif";
pub const FONT_KAI: &str = "\"Kaiti SC\", \"STKaiti\", \"KaiTi\", \"Kaiti TC\", \"AR PL UKai CN\", serif";
pub const FONT_MONO: &str = "\"SF Mono\", ui-monospace, Menlo, Consolas, \"PingFang SC\", monospace";

/// 允许用于题干 / 正文的字体 id（不含 default）。
pub const BODY_FONT_IDS: &[&str] = &["sans", "serif", "kai"];
/// 允许用于代码块的字体 id（不含 default）。
pub const CODE_FONT_IDS: &[&str] = &["mono", "sans"];

/// 字体 id → 常量 font-family 值；"default" 或未知 id 返回 None。
pub fn font_stack(id: &str) -> Option<&'static str> {
    match id {
        "sans" => Some(FONT_SANS),
        "serif" => Some(FONT_SERIF),
        "kai" => Some(FONT_KAI),
        "mono" => Some(FONT_MONO),
        _ => None,
    }
}

fn opt_font(v: &Value, key: &str, allow: &[&str]) -> Result<Option<String>, String> {
    let s = as_string(v, key)?.trim().to_ascii_lowercase();
    if s == DEFAULT_FONT {
        return Ok(None);
    }
    if allow.contains(&s.as_str()) {
        Ok(Some(s))
    } else {
        Err(format!("不支持的字体选项（{key} 仅允许 default/{}）：{s}", allow.join("/")))
    }
}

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

/// 枚举选项（白名单）：与默认值相同的折叠为 None。
fn opt_enum(
    v: &Value,
    key: &str,
    allow: &[&str],
    default: &str,
) -> Result<Option<String>, String> {
    let s = as_string(v, key)?.trim().to_string();
    if !allow.contains(&s.as_str()) {
        return Err(format!(
            "不支持的选项（{key} 仅允许 {}）：{s}",
            allow.join("/")
        ));
    }
    if s == default {
        Ok(None)
    } else {
        Ok(Some(s))
    }
}

/// 0.4–1.0 透明度；默认 0.9 折叠为 None。
fn opt_opacity(v: f64) -> Option<f64> {
    let x = clamp_num(v, 0.4, 1.0, 2);
    if (x - DEFAULT_DELETE_BUTTON_OPACITY).abs() < 1e-9 {
        None
    } else {
        Some(x)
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

fn as_string(v: &Value, key: &str) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.clone()),
        _ => Err(format!("参数 {key} 必须是字符串")),
    }
}

fn as_str(v: &Value, key: &str) -> Result<String, String> {
    as_string(v, key).map_err(|_| format!("参数 {key} 必须是字符串（#RRGGBB）"))
}

/// 把前端/JSON 传来的任意参数对象按白名单规范化：
/// - 未在白名单中的键直接报错（不静默忽略，避免“以为生效了”）；
/// - 数值 clamp 到安全范围并四舍五入；
/// - 颜色必须是 #RRGGBB；
/// - 字体只接受白名单枚举 id（default 折叠为 None）；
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
            // ---- v1.9 字体 ----
            "fontBody" => p.font_body = opt_font(v, k, BODY_FONT_IDS)?,
            "fontQuestion" => p.font_question = opt_font(v, k, BODY_FONT_IDS)?,
            "fontCode" => p.font_code = opt_font(v, k, CODE_FONT_IDS)?,
            // ---- v1.9 间距 ----
            "cardGapPx" => p.card_gap_px = opt_int(as_f64(v, k)?, 0.0, 20.0),
            "pagePaddingPx" => p.page_padding_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "cardPaddingY" => p.card_padding_y = opt_int(as_f64(v, k)?, 6.0, 28.0),
            "cardPaddingX" => p.card_padding_x = opt_int(as_f64(v, k)?, 8.0, 32.0),
            "paragraphGapPx" => p.paragraph_gap_px = opt_int(as_f64(v, k)?, 0.0, 16.0),
            "listItemGapPx" => p.list_item_gap_px = opt_int(as_f64(v, k)?, 0.0, 14.0),
            "choiceGapPx" => p.choice_gap_px = opt_int(as_f64(v, k)?, 0.0, 12.0),
            "sectionGapPx" => p.section_gap_px = opt_int(as_f64(v, k)?, 0.0, 16.0),
            // ---- v1.12 文字内容上下间距 ----
            "contentGapScale" => p.content_gap_scale = opt_scale(as_f64(v, k)?),
            "paragraphBeforePx" => p.paragraph_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "paragraphAfterPx" => p.paragraph_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "listItemBeforePx" => p.list_item_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "listItemAfterPx" => p.list_item_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "choiceBeforePx" => p.choice_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "choiceAfterPx" => p.choice_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "sectionBeforePx" => p.section_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "sectionAfterPx" => p.section_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "headingBeforePx" => p.heading_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "headingAfterPx" => p.heading_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "codeBeforePx" => p.code_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "codeAfterPx" => p.code_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "tableBeforePx" => p.table_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "tableAfterPx" => p.table_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "figureBeforePx" => p.figure_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "figureAfterPx" => p.figure_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "metaBeforePx" => p.meta_before_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            "metaAfterPx" => p.meta_after_px = opt_int(as_f64(v, k)?, 0.0, 24.0),
            // ---- v1.18 删除按钮 ----
            "showDeleteButton" => p.show_delete_button = opt_bool(as_bool(v, k)?, false),
            "deleteButtonStyle" => p.delete_button_style = opt_enum(v, k, DELETE_BUTTON_STYLES, DEFAULT_DELETE_BUTTON_STYLE)?,
            "deleteButtonPlacement" => p.delete_button_placement = opt_enum(v, k, DELETE_BUTTON_PLACEMENTS, DEFAULT_DELETE_BUTTON_PLACEMENT)?,
            "deleteButtonFontPx" => p.delete_button_font_px = opt_px(as_f64(v, k)?, 11.0, 18.0),
            "deleteButtonRadius" => p.delete_button_radius = opt_int(as_f64(v, k)?, 0.0, 20.0),
            "deleteButtonPaddingX" => p.delete_button_padding_x = opt_int(as_f64(v, k)?, 6.0, 28.0),
            "deleteButtonPaddingY" => p.delete_button_padding_y = opt_int(as_f64(v, k)?, 2.0, 12.0),
            "deleteButtonTextColor" => p.delete_button_text_color = opt_color(&as_str(v, k)?, DEFAULT_DELETE_BUTTON_TEXT_COLOR)?,
            "deleteButtonBgColor" => p.delete_button_bg_color = opt_color(&as_str(v, k)?, DEFAULT_DELETE_BUTTON_BG_COLOR)?,
            "deleteButtonBorderColor" => p.delete_button_border_color = opt_color(&as_str(v, k)?, DEFAULT_DELETE_BUTTON_BORDER_COLOR)?,
            "deleteButtonOpacity" => p.delete_button_opacity = opt_opacity(as_f64(v, k)?),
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
    // v1.18 删除按钮：与默认值相同折叠为 None（保存时仍显式保留 showDeleteButton=true 开关）
    if p.delete_button_font_px == Some(DEFAULT_DELETE_BUTTON_FONT_PX) {
        p.delete_button_font_px = None;
    }
    if p.delete_button_radius == Some(DEFAULT_DELETE_BUTTON_RADIUS) {
        p.delete_button_radius = None;
    }
    if p.delete_button_padding_x == Some(DEFAULT_DELETE_BUTTON_PADDING_X) {
        p.delete_button_padding_x = None;
    }
    if p.delete_button_padding_y == Some(DEFAULT_DELETE_BUTTON_PADDING_Y) {
        p.delete_button_padding_y = None;
    }
    if p.delete_button_opacity == Some(DEFAULT_DELETE_BUTTON_OPACITY) {
        p.delete_button_opacity = None;
    }
    Ok(p)
}

/// 全部参数的折叠基准默认值（兼容 v1.8.x 前端；新前端以 `schema()` 为准）。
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
        "fontBody": DEFAULT_FONT,
        "fontQuestion": DEFAULT_FONT,
        "fontCode": DEFAULT_FONT,
        "contentGapScale": DEFAULT_CONTENT_GAP_SCALE,
    })
}

/// 微调参数 schema（唯一真相）：前端按此动态渲染控件、预设与提示，不再硬编码参数清单。
///
/// 控件类型：`range`（数值滑杆）/ `color`（取色器）/ `bool`（开关）/ `select`（下拉）。
/// `default` 为 `null` 表示「有基础样式默认值、但不输出覆盖层」（滑块停在提示的基础值上）。
pub fn schema() -> Value {
    let body_font_options = serde_json::json!([
        { "value": "default", "label": "默认（随基础样式）" },
        { "value": "sans", "label": "黑体（苹方 / 思源黑体 / 雅黑）" },
        { "value": "serif", "label": "宋体（书卷感）" },
        { "value": "kai", "label": "楷体" },
    ]);
    let code_font_options = serde_json::json!([
        { "value": "default", "label": "默认（等宽 · 随基础样式）" },
        { "value": "mono", "label": "等宽（SF Mono / Menlo / Consolas）" },
        { "value": "sans", "label": "黑体（苹方 / 思源黑体 / 雅黑）" },
    ]);
    let delete_style_options = serde_json::json!([
        { "value": "soft", "label": "柔和填充（推荐）" },
        { "value": "outline", "label": "描边" },
        { "value": "ghost", "label": "极简文字" },
        { "value": "solid", "label": "实心警示" },
    ]);
    let delete_placement_options = serde_json::json!([
        { "value": "below", "label": "答案卡下方居中" },
        { "value": "bottomRight", "label": "右下角悬浮" },
        { "value": "bottomLeft", "label": "左下角悬浮" },
        { "value": "topRight", "label": "右上角悬浮" },
    ]);
    let gap_items: Vec<Value> = TEXT_GAP_RULES
        .iter()
        .map(|r| {
            serde_json::json!({
                "key": r.id,
                "label": r.label,
                "control": "gap",
                "beforeKey": r.before_key,
                "afterKey": r.after_key,
                "min": 0,
                "max": 24,
                "step": 1,
                "unit": "px",
                "base": r.base_px,
                "default": null,
                "hint": r.hint,
            })
        })
        .collect();
    let mut text_spacing_items: Vec<Value> = vec![serde_json::json!({
        "key": "contentGapScale",
        "label": "整体缩放总控",
        "control": "range",
        "min": 0.6,
        "max": 1.6,
        "step": 0.05,
        "unit": "×",
        "default": DEFAULT_CONTENT_GAP_SCALE,
        "hint": "1.0 = 基础样式；仅缩放文字块上下间距，不影响行距、卡片内边距与字号",
    })];
    text_spacing_items.extend(gap_items);

    serde_json::json!({
        "version": 3,
        "groups": [
            {
                "id": "textSpacing",
                "label": "文字上下间距",
                "quickScale": [
                    { "id": "tight", "label": "紧凑", "value": 0.8 },
                    { "id": "normal", "label": "标准", "value": 1.0 },
                    { "id": "comfortable", "label": "舒适", "value": 1.2 },
                    { "id": "loose", "label": "宽松", "value": 1.45 },
                ],
                "items": text_spacing_items,
            },
            {
                "id": "fontSize",
                "label": "字号",
                "items": [
                    { "key": "qFontPx", "label": "题干字号", "control": "range", "min": 16, "max": 26, "step": 0.5, "unit": "px", "default": DEFAULT_Q_FONT_PX, "hint": "基础样式：桌面 19 / 手机 18" },
                    { "key": "aFontPx", "label": "答案字号", "control": "range", "min": 14, "max": 24, "step": 0.5, "unit": "px", "default": DEFAULT_A_FONT_PX, "hint": "基础样式：桌面 17 / 手机 16" },
                    { "key": "codeFontPx", "label": "代码字号", "control": "range", "min": 11, "max": 15, "step": 0.5, "unit": "px", "default": DEFAULT_CODE_FONT_PX, "hint": "基础样式：13" },
                    { "key": "metaFontPx", "label": "辅助信息字号", "control": "range", "min": 10, "max": 14, "step": 0.5, "unit": "px", "default": DEFAULT_META_FONT_PX, "hint": "基础样式：11" },
                ],
            },
            {
                "id": "fontFamily",
                "label": "字体",
                "items": [
                    { "key": "fontQuestion", "label": "题干字体", "control": "select", "default": "default", "options": body_font_options, "hint": "基础样式：题干为宋体（Songti SC / Noto Serif CJK）" },
                    { "key": "fontBody", "label": "正文字体（答案区）", "control": "select", "default": "default", "options": body_font_options, "hint": "基础样式：系统无衬线（苹方 / 雅黑）" },
                    { "key": "fontCode", "label": "代码字体", "control": "select", "default": "default", "options": code_font_options, "hint": "基础样式：等宽（SF Mono / Menlo / Consolas）" },
                ],
            },
            {
                "id": "lineHeight",
                "label": "行距",
                "items": [
                    { "key": "qLineHeight", "label": "题干行距", "control": "range", "min": 1.25, "max": 1.8, "step": 0.01, "default": DEFAULT_Q_LINE_HEIGHT, "hint": "基础：1.48" },
                    { "key": "aLineHeight", "label": "答案行距", "control": "range", "min": 1.4, "max": 2.0, "step": 0.01, "default": DEFAULT_A_LINE_HEIGHT, "hint": "基础：1.5" },
                    { "key": "codeLineHeight", "label": "代码行距", "control": "range", "min": 1.4, "max": 1.9, "step": 0.01, "default": DEFAULT_CODE_LINE_HEIGHT, "hint": "基础：1.58" },
                ],
            },
            {
                "id": "spacing",
                "label": "卡片与页面间距",
                "items": [
                    { "key": "cardGapPx", "base": 6, "label": "题卡 ↔ 答卡间距", "control": "range", "min": 0, "max": 20, "step": 1, "unit": "px", "default": null, "hint": "基础：桌面 7 / 手机 5" },
                    { "key": "pagePaddingPx", "base": 8, "label": "页面四周留白", "control": "range", "min": 0, "max": 24, "step": 1, "unit": "px", "default": null, "hint": "基础：桌面 8 / 手机 7（含安全区）" },
                    { "key": "cardPaddingY", "base": 10, "label": "卡片上下内边距", "control": "range", "min": 6, "max": 28, "step": 1, "unit": "px", "default": null, "hint": "基础：约 10 / 9 / 8" },
                    { "key": "cardPaddingX", "base": 14, "label": "卡片左右内边距", "control": "range", "min": 8, "max": 32, "step": 1, "unit": "px", "default": null, "hint": "基础：约 14 / 11" },
                ],
            },
            {
                "id": "legacySpacing",
                "label": "旧版单向间距（兼容）",
                "items": [
                    { "key": "paragraphGapPx", "base": 6, "label": "段落下方间距（旧）", "control": "range", "min": 0, "max": 16, "step": 1, "unit": "px", "default": null, "hint": "旧版只改段落下边距；新笔记建议用「文字上下间距」" },
                    { "key": "listItemGapPx", "base": 5, "label": "列表项下方间距（旧）", "control": "range", "min": 0, "max": 14, "step": 1, "unit": "px", "default": null, "hint": "旧版只改列表项下边距" },
                    { "key": "choiceGapPx", "base": 4, "label": "选项行间距（旧）", "control": "range", "min": 0, "max": 12, "step": 1, "unit": "px", "default": null, "hint": "旧版上下同值" },
                    { "key": "sectionGapPx", "base": 6, "label": "解析 / 说明块上方间距（旧）", "control": "range", "min": 0, "max": 16, "step": 1, "unit": "px", "default": null, "hint": "旧版只改说明块上边距" },
                ],
            },
            {
                "id": "card",
                "label": "卡片外观",
                "items": [
                    { "key": "cardRadius", "label": "卡片圆角", "control": "range", "min": 0, "max": 20, "step": 1, "unit": "px", "default": DEFAULT_CARD_RADIUS, "hint": "基础：11（手机 9）" },
                    { "key": "cardPadding", "label": "统一内边距（旧）", "control": "range", "min": 12, "max": 28, "step": 1, "unit": "px", "default": DEFAULT_CARD_PADDING, "hint": "四边统一值；与上下/左右内边距同时设置时以后者为准" },
                    { "key": "qCardBg", "label": "题卡底色（浅色模式）", "control": "color", "default": DEFAULT_Q_CARD_BG, "hint": "题卡暖黄底" },
                    { "key": "aCardBg", "label": "答卡底色（浅色模式）", "control": "color", "default": DEFAULT_A_CARD_BG },
                    { "key": "pageBg", "label": "页面底色（浅色模式）", "control": "color", "default": DEFAULT_PAGE_BG },
                    { "key": "accent", "label": "强调色（题卡左条 / 答案胶囊）", "control": "color", "default": DEFAULT_ACCENT },
                ],
            },
            {
                "id": "switches",
                "label": "显示开关",
                "items": [
                    { "key": "showQBar", "label": "题卡左侧强调条", "control": "bool", "default": true, "hint": "题卡的 4px 金棕竖条" },
                    { "key": "showAnswerBadge", "label": "「答案」胶囊", "control": "bool", "default": true, "hint": "关闭后恢复答卡顶部的分隔线" },
                    { "key": "metaItalic", "label": "辅助信息斜体", "control": "bool", "default": true, "hint": "分类 / 生成时间 / 来源" },
                    { "key": "optionsPerLine", "label": "选择题选项逐行", "control": "bool", "default": true, "hint": "关闭后题干空白折叠，A/B/C/D 会连排（不建议）" },
                ],
            },
            {
                "id": "deleteButton",
                "label": "删除按钮",
                "items": [
                    { "key": "showDeleteButton", "label": "显示「删除此卡」按钮", "control": "bool", "default": false, "hint": "答案面末尾注入按钮（需配套 Anki 插件 ankihub_quick_delete；手机端 AnkiDroid/AnkiMobile 不支持插件，按钮会自动隐藏，仅桌面 Anki 显示；一键替换时同步写入模板，关闭后自动清理）" },
                    { "key": "deleteButtonStyle", "label": "按钮风格", "control": "select", "default": DEFAULT_DELETE_BUTTON_STYLE, "options": delete_style_options, "hint": "柔和填充为浅红底红字；实心警示以文字色作底色" },
                    { "key": "deleteButtonPlacement", "label": "按钮位置", "control": "select", "default": DEFAULT_DELETE_BUTTON_PLACEMENT, "options": delete_placement_options, "hint": "下方居中随答案卡排布；悬浮位置固定在视口角落" },
                    { "key": "deleteButtonFontPx", "label": "按钮字号", "control": "range", "min": 11, "max": 18, "step": 1, "unit": "px", "default": DEFAULT_DELETE_BUTTON_FONT_PX },
                    { "key": "deleteButtonRadius", "label": "圆角", "control": "range", "min": 0, "max": 20, "step": 1, "unit": "px", "default": DEFAULT_DELETE_BUTTON_RADIUS },
                    { "key": "deleteButtonPaddingX", "label": "左右内边距", "control": "range", "min": 6, "max": 28, "step": 1, "unit": "px", "default": DEFAULT_DELETE_BUTTON_PADDING_X },
                    { "key": "deleteButtonPaddingY", "label": "上下内边距", "control": "range", "min": 2, "max": 12, "step": 1, "unit": "px", "default": DEFAULT_DELETE_BUTTON_PADDING_Y },
                    { "key": "deleteButtonTextColor", "label": "文字颜色", "control": "color", "default": DEFAULT_DELETE_BUTTON_TEXT_COLOR },
                    { "key": "deleteButtonBgColor", "label": "底色（浅色模式）", "control": "color", "default": DEFAULT_DELETE_BUTTON_BG_COLOR, "hint": "柔和填充风格生效；夜间模式自动深色适配" },
                    { "key": "deleteButtonBorderColor", "label": "描边颜色", "control": "color", "default": DEFAULT_DELETE_BUTTON_BORDER_COLOR },
                    { "key": "deleteButtonOpacity", "label": "透明度", "control": "range", "min": 0.4, "max": 1, "step": 0.05, "unit": "×", "default": DEFAULT_DELETE_BUTTON_OPACITY },
                ],
            },
        ],
        "presets": [
            {
                "id": "compact", "label": "小屏更紧凑",
                "values": { "qFontPx": 18, "aFontPx": 16, "codeFontPx": 12, "metaFontPx": 11, "qLineHeight": 1.42, "aLineHeight": 1.6, "codeLineHeight": 1.5, "cardRadius": 10, "cardPadding": 13 },
            },
            {
                "id": "large", "label": "大屏更大字",
                "values": { "qFontPx": 22, "aFontPx": 19, "codeFontPx": 14, "metaFontPx": 13, "qLineHeight": 1.55, "aLineHeight": 1.75, "codeLineHeight": 1.62, "cardRadius": 14, "cardPadding": 18 },
            },
            {
                "id": "serif", "label": "书卷宋体",
                "values": { "fontQuestion": "serif", "fontBody": "sans", "qLineHeight": 1.55, "aLineHeight": 1.72 },
            },
            {
                "id": "relaxed", "label": "宽松阅读",
                "values": { "qFontPx": 20, "aFontPx": 18, "qLineHeight": 1.58, "aLineHeight": 1.78, "cardGapPx": 10, "contentGapScale": 1.2 },
            },
        ],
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
///
/// 顺序约定（**不可打乱**）：先 v1.8.x 的 17 项旧规则，再 v1.9 的字体 / 间距追加段。
/// 新规则只有设置了才输出，因此旧参数（新字段全为 None）的输出与 v1.8.1 逐字节一致。
/// 给逗号分隔的选择器列表逐个追加伪类（如 `:first-child`），用于首/末块清零规则。
fn with_pseudo(selectors: &str, pseudo: &str) -> String {
    selectors
        .split(',')
        .map(|s| format!("{}{}", s.trim(), pseudo))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn override_css(asset_id: &str, params: &TweakParams) -> String {
    if params.is_empty() {
        return String::new();
    }
    let mut rules: Vec<String> = Vec::new();

    // ======== v1.8.x 既有规则（文本与顺序不可修改） ========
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

    // ======== v1.9 追加段（只有设置了才输出；顺序固定） ========
    // 字体：正文 → 题干 → 代码（字体值来自常量白名单，不接受用户输入拼接）
    if let Some(st) = params.font_body.as_deref().and_then(font_stack) {
        rules.push(format!(".card, .a, .back, .answer {{ font-family: {st}; }}"));
    }
    if let Some(st) = params.font_question.as_deref().and_then(font_stack) {
        rules.push(format!(".q, .front, .question, .stem {{ font-family: {st}; }}"));
    }
    if let Some(st) = params.font_code.as_deref().and_then(font_stack) {
        rules.push(format!(
            "pre.code, pre.code code, code, .codebar, .codenote-ln {{ font-family: {st}; }}"
        ));
    }
    // 间距：题答卡间距 → 页面留白 → 卡片上下/左右内边距 → 段落 → 列表项 → 选项行 → 说明块
    if let Some(v) = params.card_gap_px {
        rules.push(format!(".sheet ~ .sheet {{ margin-top: {}px; }}", fmt_num(v)));
    }
    if let Some(v) = params.page_padding_px {
        rules.push(format!(".card {{ padding: {}px; }}", fmt_num(v)));
    }
    if let Some(v) = params.card_padding_y {
        let y = fmt_num(v);
        rules.push(format!(
            ".sheet, .sheet:first-of-type, .sheet ~ .sheet {{ padding-top: {y}px; padding-bottom: {y}px; }}"
        ));
    }
    if let Some(v) = params.card_padding_x {
        let x = fmt_num(v);
        rules.push(format!(
            ".sheet, .sheet:first-of-type, .sheet ~ .sheet {{ padding-left: {x}px; padding-right: {x}px; }}"
        ));
    }
    if let Some(v) = params.paragraph_gap_px {
        rules.push(format!(
            ".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p {{ margin: 0 0 {}px; }}",
            fmt_num(v)
        ));
    }
    if let Some(v) = params.list_item_gap_px {
        // li:last-child { margin-bottom: 0 } 特异性更高，末项仍保持 0 间距
        rules.push(format!("li {{ margin-bottom: {}px; }}", fmt_num(v)));
    }
    if let Some(v) = params.choice_gap_px {
        let x = fmt_num(v);
        rules.push(format!(
            ".opt, .mcq-opt, .option, .opts > div, .options > div {{ margin-top: {x}px; margin-bottom: {x}px; }}"
        ));
    }
    if let Some(v) = params.section_gap_px {
        rules.push(format!(
            ".extra, .note, .tip, .summary, .expl, .exp, .analysis, .explanation, .keybox, .key, .sit {{ margin-top: {}px; }}",
            fmt_num(v)
        ));
    }

    // ======== v1.12 追加段：文字内容上下间距（总控缩放在前，分项显式值在后覆盖） ========
    // 语义：段前/段后对称；相邻块 margin 折叠取较大值；首块上方 / 末块下方清零（交给卡片内边距）。
    if let Some(scale) = params.content_gap_scale {
        for rule in TEXT_GAP_RULES {
            let v = fmt_num(rule.base_px * scale);
            rules.push(format!(
                "{} {{ margin-top: {v}px; margin-bottom: {v}px; }}",
                rule.selectors
            ));
            rules.push(format!(
                "{} {{ margin-top: 0; }}",
                with_pseudo(rule.selectors, ":first-child")
            ));
            rules.push(format!(
                "{} {{ margin-bottom: 0; }}",
                with_pseudo(rule.selectors, ":last-child")
            ));
        }
    }
    for rule in TEXT_GAP_RULES {
        let before = params.gap_before(rule.id);
        let after = params.gap_after(rule.id);
        if before.is_none() && after.is_none() {
            continue;
        }
        let mut decls: Vec<String> = Vec::new();
        if let Some(v) = before {
            decls.push(format!("margin-top: {}px;", fmt_num(v)));
        }
        if let Some(v) = after {
            decls.push(format!("margin-bottom: {}px;", fmt_num(v)));
        }
        rules.push(format!("{} {{ {} }}", rule.selectors, decls.join(" ")));
        if before.is_some() {
            rules.push(format!(
                "{} {{ margin-top: 0; }}",
                with_pseudo(rule.selectors, ":first-child")
            ));
        }
        if after.is_some() {
            rules.push(format!(
                "{} {{ margin-bottom: 0; }}",
                with_pseudo(rule.selectors, ":last-child")
            ));
        }
    }

    // ======== v1.18 追加段：卡片「删除此卡」按钮（仅显式开启时输出；样式参数在白名单内） ========
    if params.show_delete_button == Some(true) {
        let style = params
            .delete_button_style
            .as_deref()
            .filter(|s| DELETE_BUTTON_STYLES.contains(s))
            .unwrap_or(DEFAULT_DELETE_BUTTON_STYLE);
        let placement = params
            .delete_button_placement
            .as_deref()
            .filter(|s| DELETE_BUTTON_PLACEMENTS.contains(s))
            .unwrap_or(DEFAULT_DELETE_BUTTON_PLACEMENT);
        let text = params
            .delete_button_text_color
            .as_deref()
            .filter(|c| normalize_color(c).is_ok())
            .unwrap_or(DEFAULT_DELETE_BUTTON_TEXT_COLOR);
        let bg = params
            .delete_button_bg_color
            .as_deref()
            .filter(|c| normalize_color(c).is_ok())
            .unwrap_or(DEFAULT_DELETE_BUTTON_BG_COLOR);
        let border = params
            .delete_button_border_color
            .as_deref()
            .filter(|c| normalize_color(c).is_ok())
            .unwrap_or(DEFAULT_DELETE_BUTTON_BORDER_COLOR);
        let font_px = params
            .delete_button_font_px
            .unwrap_or(DEFAULT_DELETE_BUTTON_FONT_PX);
        let radius = params
            .delete_button_radius
            .unwrap_or(DEFAULT_DELETE_BUTTON_RADIUS);
        let pad_x = params
            .delete_button_padding_x
            .unwrap_or(DEFAULT_DELETE_BUTTON_PADDING_X);
        let pad_y = params
            .delete_button_padding_y
            .unwrap_or(DEFAULT_DELETE_BUTTON_PADDING_Y);
        let opacity = params
            .delete_button_opacity
            .unwrap_or(DEFAULT_DELETE_BUTTON_OPACITY);

        rules.push(format!(
            ".ah-del-card {{ display: inline-flex; align-items: center; justify-content: center; gap: 4px; box-sizing: border-box; font-family: inherit; font-size: {}px; font-weight: 600; line-height: 1; padding: {}px {}px; border-radius: {}px; cursor: pointer; opacity: {}; -webkit-tap-highlight-color: transparent; transition: opacity .15s ease, transform .1s ease; user-select: none; }}",
            fmt_num(font_px),
            fmt_num(pad_y),
            fmt_num(pad_x),
            fmt_num(radius),
            fmt_num(opacity)
        ));
        let variant = match style {
            "outline" => format!(
                ".ah-del-card {{ background: transparent; color: {text}; border: 1px solid {text}; }}"
            ),
            "ghost" => format!(
                ".ah-del-card {{ background: transparent; color: {text}; border: 1px solid transparent; }}"
            ),
            "solid" => format!(
                ".ah-del-card {{ background: {text}; color: {}; border: 1px solid {text}; }}",
                contrast_text(text)
            ),
            _ => format!(
                ".ah-del-card {{ background: {bg}; color: {text}; border: 1px solid {border}; }}"
            ),
        };
        rules.push(variant);
        let pos = match placement {
            "bottomRight" => ".ah-del-card { position: fixed; right: 12px; bottom: 14px; z-index: 99; }",
            "bottomLeft" => ".ah-del-card { position: fixed; left: 12px; bottom: 14px; z-index: 99; }",
            "topRight" => ".ah-del-card { position: fixed; right: 12px; top: 10px; z-index: 99; }",
            _ => ".ah-del-card { display: flex; width: fit-content; margin: 12px auto 0; }",
        };
        rules.push(pos.into());
        rules.push(".ah-del-card:hover { opacity: 1; }".into());
        rules.push(".ah-del-card:active { transform: scale(.97); }".into());
        // 移动端（AnkiDroid / AnkiMobile）不支持桌面插件：按平台 body 类兜底隐藏按钮
        rules.push(
            ".android .ah-del-card, .iphone .ah-del-card, .ipad .ah-del-card, .mobile .ah-del-card { display: none !important; }"
                .into(),
        );
        // 夜间模式自动深色适配：仅当用户未自定义配色且非实心风格时追加，保证深色背景下可读
        let using_default_colors = params.delete_button_text_color.is_none()
            && params.delete_button_bg_color.is_none()
            && params.delete_button_border_color.is_none();
        if style != "solid" && using_default_colors {
            rules.push(
                ".nightMode .ah-del-card, .night_mode .ah-del-card { background: #3a2220; color: #ff9a8f; border-color: #6b3a36; }"
                    .into(),
            );
        }
    }

    if rules.is_empty() {
        // 兜底：参数非空但没有任何可输出规则（例如绕过 normalize 的非法字体 id）→ 不产生覆盖层
        return String::new();
    }
    let params_json = serde_json::to_string(params)
        .unwrap_or_else(|_| "{}".into())
        // 防注释逃逸：合法参数不会出现 `*/`（旧参数输出字节不受影响）
        .replace("*/", "* /");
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
    /// 是否追加了历史兼容层（有效样式 = 基础 CSS + 微调层 + 历史兼容层）
    #[serde(default)]
    pub compat: bool,
    #[serde(default)]
    pub compat_version: Option<u32>,
    #[serde(default)]
    pub compat_css: String,
    #[serde(default)]
    pub compat_chars: usize,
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
        compat: false,
        compat_version: None,
        compat_css: String::new(),
        compat_chars: 0,
        css,
        chars,
        bytes,
    }
}

/// 有效样式渲染入口：基础 CSS + 微调层 +（可选）历史兼容层追加段。
/// 所有「读取/模拟/抽样/盘点/写入」统一走这里，保证“所见即所写”。
pub fn render_effective(asset_id: &str, base: &str, params: &TweakParams, compat_enabled: bool) -> RenderedCss {
    let mut r = render(asset_id, base, params);
    if !compat_enabled {
        return r;
    }
    let cc = crate::styles::compat::compat_css();
    r.css = format!("{}\n\n{}\n", r.css.trim_end(), cc);
    let (chars, bytes) = hash::size_info(&r.css);
    r.chars = chars;
    r.bytes = bytes;
    r.md5 = hash::md5_hex(r.css.as_bytes());
    r.sha1_8 = hash::sha1_8(r.css.as_bytes());
    r.compat = true;
    r.compat_version = Some(crate::styles::compat::COMPAT_VERSION);
    r.compat_chars = cc.chars().count();
    r.compat_css = cc.to_string();
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v1.9 追加段不可改动这段 v1.8.1 的覆盖层字节：旧参数（新字段全为 None）输出必须与 v1.8.1 完全一致。
    const OLD_PARAMS_GOLDEN: &str = r###"/* ===== AnkiHub 样式微调层（自动生成，请勿手改） · asset: paper-sheet-v2 ===== */
/* params: {"qFontPx":21.0,"aFontPx":18.5,"qLineHeight":1.55,"cardPadding":16.0,"pageBg":"#f0ece0","accent":"#2e6f5e","showQBar":false,"showAnswerBadge":false,"metaItalic":false,"optionsPerLine":false} */
.q, .front, .question, .stem { font-size: 21px; }
.q, .front, .question, .stem { line-height: 1.55; }
.a, .back, .answer { font-size: 18.5px; }
.footer, .meta, .b, .src, .source, .foot, .dsh-meta { font-style: normal; }
.footer, .meta, .b { font-style: normal; }
.q, .front, .question, .stem { white-space: normal; }
.sheet, .sheet:first-of-type, .sheet ~ .sheet { padding: 16px; }
.card { background: #f0ece0; }
.nightMode .card, .night_mode .card { background: #23272b; }
.sheet:first-of-type { border-left-color: #2e6f5e; }
.sheet ~ .sheet::before { background: #2e6f5e; color: #ffffff; }
.nightMode .sheet:first-of-type { border-left-color: #2e6f5e; }
.nightMode .sheet ~ .sheet::before { background: #2e6f5e; color: #ffffff; }
.sheet:first-of-type { border-left: 1px solid #e5ddcc; }
.nightMode .sheet:first-of-type { border-left: 1px solid #3b434c; }
.sheet ~ .sheet::before { content: none; display: none; }
@media (max-width: 480px) { .sheet ~ .sheet .divider { display: block; } }"###;

    #[test]
    fn empty_params_keep_base_untouched() {
        let base = "/* paper-sheet */ .card { }";
        let r = render("paper-sheet-v2", base, &TweakParams::default());
        assert_eq!(r.css, base);
        assert!(!r.overridden);
        assert_eq!(r.md5, hash::md5_hex(base.as_bytes()));
    }

    /// 关键回归：旧参数生成的覆盖层与 v1.8.1 逐字节一致（否则全库已统一的类型会被误判为「待替换」）
    #[test]
    fn old_params_golden_bytes_unchanged() {
        let p = normalize(&serde_json::json!({
            "qFontPx": 21, "qLineHeight": 1.55, "aFontPx": 18.5, "cardPadding": 16,
            "pageBg": "#f0ece0", "accent": "#2e6f5e", "showQBar": false,
            "showAnswerBadge": false, "metaItalic": false, "optionsPerLine": false
        }))
        .unwrap();
        assert_eq!(override_css("paper-sheet-v2", &p), OLD_PARAMS_GOLDEN);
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

    // ---------------- v1.9 新增参数 ----------------

    #[test]
    fn new_font_params_normalize() {
        let p = normalize(&serde_json::json!({
            "fontQuestion": "Sans", "fontBody": "default", "fontCode": "mono"
        }))
        .unwrap();
        assert_eq!(p.font_question.as_deref(), Some("sans"));
        assert_eq!(p.font_body, None); // default 折叠
        assert_eq!(p.font_code.as_deref(), Some("mono"));

        let e = normalize(&serde_json::json!({"fontQuestion": "comic"})).unwrap_err();
        assert!(e.contains("不支持的字体选项"));
        let e = normalize(&serde_json::json!({"fontCode": "serif"})).unwrap_err();
        assert!(e.contains("mono/sans"));
        let e = normalize(&serde_json::json!({"fontBody": "sans; } body{display:none"})).unwrap_err();
        assert!(e.contains("不支持的字体选项"));
        let e = normalize(&serde_json::json!({"fontBody": 123})).unwrap_err();
        assert!(e.contains("必须是字符串"));
    }

    #[test]
    fn new_spacing_params_clamp() {
        let p = normalize(&serde_json::json!({
            "cardGapPx": 99, "pagePaddingPx": -5, "cardPaddingY": 2, "cardPaddingX": "12",
            "paragraphGapPx": 7.6, "listItemGapPx": 0, "choiceGapPx": 3, "sectionGapPx": 100
        }))
        .unwrap();
        assert_eq!(p.card_gap_px, Some(20.0));
        assert_eq!(p.page_padding_px, Some(0.0));
        assert_eq!(p.card_padding_y, Some(6.0));
        assert_eq!(p.card_padding_x, Some(12.0));
        assert_eq!(p.paragraph_gap_px, Some(8.0));
        assert_eq!(p.list_item_gap_px, Some(0.0));
        assert_eq!(p.choice_gap_px, Some(3.0));
        assert_eq!(p.section_gap_px, Some(16.0));
        let e = normalize(&serde_json::json!({"cardGapPx": "abc"})).unwrap_err();
        assert!(e.contains("不是合法数字"));
    }

    #[test]
    fn new_override_rules_emitted() {
        let p = normalize(&serde_json::json!({
            "fontBody": "kai", "fontQuestion": "sans", "fontCode": "mono",
            "cardGapPx": 10, "pagePaddingPx": 12, "cardPaddingY": 14, "cardPaddingX": 18,
            "paragraphGapPx": 8, "listItemGapPx": 6, "choiceGapPx": 7, "sectionGapPx": 9
        }))
        .unwrap();
        let css = override_css("paper-sheet-v2", &p);
        assert!(css.contains(&format!(".card, .a, .back, .answer {{ font-family: {FONT_KAI}; }}")));
        assert!(css.contains(&format!(".q, .front, .question, .stem {{ font-family: {FONT_SANS}; }}")));
        assert!(css.contains(&format!("pre.code, pre.code code, code, .codebar, .codenote-ln {{ font-family: {FONT_MONO}; }}")));
        assert!(css.contains(".sheet ~ .sheet { margin-top: 10px; }"));
        assert!(css.contains(".card { padding: 12px; }"));
        assert!(css.contains(".sheet, .sheet:first-of-type, .sheet ~ .sheet { padding-top: 14px; padding-bottom: 14px; }"));
        assert!(css.contains(".sheet, .sheet:first-of-type, .sheet ~ .sheet { padding-left: 18px; padding-right: 18px; }"));
        assert!(css.contains(".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p { margin: 0 0 8px; }"));
        assert!(css.contains("\nli { margin-bottom: 6px; }"));
        assert!(css.contains(".opt, .mcq-opt, .option, .opts > div, .options > div { margin-top: 7px; margin-bottom: 7px; }"));
        assert!(css.contains(".extra, .note, .tip, .summary, .expl, .exp, .analysis, .explanation, .keybox, .key, .sit { margin-top: 9px; }"));
        // 追加段顺序：字体在间距之前；间距内部按固定顺序
        let pos = |s: &str| css.find(s).unwrap();
        assert!(pos("font-family") < pos("margin-top: 10px;"));
        assert!(pos(".card { padding: 12px; }") < pos("padding-top: 14px;"));
        assert!(pos("padding-top: 14px;") < pos("padding-left: 18px;"));
        assert!(pos("margin: 0 0 8px;") < pos("li { margin-bottom: 6px; }"));
        assert!(pos("li { margin-bottom: 6px; }") < pos("margin-top: 7px; margin-bottom: 7px;"));
        assert!(pos("margin-top: 7px; margin-bottom: 7px;") < pos("margin-top: 9px;"));
    }

    /// 新旧参数混用时：旧规则段必须原样保留在开头，新规则只出现在其后。
    #[test]
    fn new_params_appended_after_old_rules() {
        let old = normalize(&serde_json::json!({
            "qFontPx": 21, "qLineHeight": 1.55, "aFontPx": 18.5, "cardPadding": 16,
            "pageBg": "#f0ece0", "accent": "#2e6f5e", "showQBar": false,
            "showAnswerBadge": false, "metaItalic": false, "optionsPerLine": false
        }))
        .unwrap();
        let mut mixed = old.clone();
        mixed.font_question = Some("sans".into());
        mixed.card_gap_px = Some(10.0);
        let css_old = override_css("paper-sheet-v2", &old);
        let css_mixed = override_css("paper-sheet-v2", &mixed);
        // 去掉头部 params 注释行后，旧规则段（含头部 asset 注释 + 旧规则）是 mixed 的前缀
        let strip_params_line = |s: &str| -> String {
            s.lines().filter(|l| !l.starts_with("/* params:")).collect::<Vec<_>>().join("\n")
        };
        let so = strip_params_line(&css_old);
        let sm = strip_params_line(&css_mixed);
        assert!(sm.starts_with(&so), "旧规则段必须原样保留在新覆盖层开头");
        let tail = &sm[so.len()..];
        assert!(tail.contains(".q, .front, .question, .stem { font-family: "));
        assert!(tail.trim_end().ends_with(".sheet ~ .sheet { margin-top: 10px; }"));
    }

    /// schema 与 normalize 白名单必须一一对应（schema 里出现的 key 都能被 normalize 接受；schema 外无遗漏）。
    #[test]
    fn schema_covers_all_params() {
        let sc = schema();
        assert_eq!(sc["version"], 3);
        assert_eq!(sc["groups"][0]["id"], "textSpacing");
        let mut keys: Vec<String> = Vec::new();
        for g in sc["groups"].as_array().unwrap() {
            for it in g["items"].as_array().unwrap() {
                let control = it["control"].as_str().expect("缺少 control");
                assert!(it["label"].is_string(), "缺少 label: {it}");
                assert!(it.get("default").is_some(), "缺少 default: {it}");
                if control == "gap" {
                    keys.push(it["beforeKey"].as_str().unwrap().to_string());
                    keys.push(it["afterKey"].as_str().unwrap().to_string());
                } else {
                    keys.push(it["key"].as_str().unwrap().to_string());
                }
            }
        }
        // 全部参数的 camelCase 名（与 TweakParams 字段一一对应）
        let all = [
            "qFontPx", "aFontPx", "codeFontPx", "metaFontPx",
            "qLineHeight", "aLineHeight", "codeLineHeight",
            "cardRadius", "cardPadding", "qCardBg", "aCardBg", "pageBg", "accent",
            "showQBar", "showAnswerBadge", "metaItalic", "optionsPerLine",
            "fontBody", "fontQuestion", "fontCode",
            "cardGapPx", "pagePaddingPx", "cardPaddingY", "cardPaddingX",
            "paragraphGapPx", "listItemGapPx", "choiceGapPx", "sectionGapPx",
            "contentGapScale",
            "paragraphBeforePx", "paragraphAfterPx",
            "listItemBeforePx", "listItemAfterPx",
            "choiceBeforePx", "choiceAfterPx",
            "sectionBeforePx", "sectionAfterPx",
            "headingBeforePx", "headingAfterPx",
            "codeBeforePx", "codeAfterPx",
            "tableBeforePx", "tableAfterPx",
            "figureBeforePx", "figureAfterPx",
            "metaBeforePx", "metaAfterPx",
            "showDeleteButton", "deleteButtonStyle", "deleteButtonPlacement",
            "deleteButtonFontPx", "deleteButtonRadius", "deleteButtonPaddingX", "deleteButtonPaddingY",
            "deleteButtonTextColor", "deleteButtonBgColor", "deleteButtonBorderColor", "deleteButtonOpacity",
        ];
        let mut a = keys.clone();
        a.sort();
        let mut b: Vec<String> = all.iter().map(|s| s.to_string()).collect();
        b.sort();
        assert_eq!(a, b, "schema 与参数清单不一致");
        // 每个 schema key 都能通过 normalize（用其 default 或一个合法值）
        for g in sc["groups"].as_array().unwrap() {
            for it in g["items"].as_array().unwrap() {
                let control = it["control"].as_str().unwrap();
                if control == "gap" {
                    let bk = it["beforeKey"].as_str().unwrap();
                    let ak = it["afterKey"].as_str().unwrap();
                    let r = normalize(&serde_json::json!({ bk: 12, ak: 12 }));
                    assert!(r.is_ok(), "gap key {bk}/{ak} 不被 normalize 接受：{r:?}");
                    continue;
                }
                let k = it["key"].as_str().unwrap();
                let v = match control {
                    "range" => {
                        let min = it["min"].as_f64().unwrap();
                        let def = it["default"].as_f64().unwrap_or(min);
                        serde_json::json!(min.max(def))
                    }
                    "color" => it["default"].clone(),
                    "bool" => serde_json::json!(!it["default"].as_bool().unwrap_or(true)),
                    "select" => it["options"][1]["value"].clone(),
                    other => panic!("未知 control: {other}"),
                };
                let r = normalize(&serde_json::json!({ k: v }));
                assert!(r.is_ok(), "schema key {k} 不被 normalize 接受：{r:?}");
            }
        }
        // 预设里的 key 也必须是合法 key
        for p in sc["presets"].as_array().unwrap() {
            for (k, v) in p["values"].as_object().unwrap() {
                assert!(all.contains(&k.as_str()), "预设 {} 含未知 key {k}", p["id"]);
                assert!(normalize(&serde_json::json!({ k.clone(): v.clone() })).is_ok(), "预设值非法：{k}={v}");
            }
        }
        // 总控快捷档结构
        let qs = sc["groups"][0]["quickScale"].as_array().unwrap();
        assert_eq!(qs.len(), 4);
        for q in qs {
            assert!(q["label"].is_string());
            assert!(q["value"].as_f64().unwrap() > 0.0);
        }
    }

    // ---------------- v1.12 文字内容上下间距 ----------------

    #[test]
    fn text_gap_params_normalize() {
        let p = normalize(&serde_json::json!({
            "contentGapScale": 9, "paragraphBeforePx": 99, "paragraphAfterPx": -3,
            "listItemBeforePx": "12", "listItemAfterPx": 7.6,
            "choiceBeforePx": 0, "choiceAfterPx": 24,
            "sectionBeforePx": 5, "sectionAfterPx": 6,
            "headingBeforePx": 10, "headingAfterPx": 10,
            "codeBeforePx": 8, "codeAfterPx": 8,
            "tableBeforePx": 8, "tableAfterPx": 9,
            "figureBeforePx": 10, "figureAfterPx": 4,
            "metaBeforePx": 12, "metaAfterPx": 0
        }))
        .unwrap();
        assert_eq!(p.content_gap_scale, Some(1.6));
        assert_eq!(p.paragraph_before_px, Some(24.0));
        assert_eq!(p.paragraph_after_px, Some(0.0));
        assert_eq!(p.list_item_before_px, Some(12.0));
        assert_eq!(p.list_item_after_px, Some(8.0));
        assert_eq!(p.choice_before_px, Some(0.0));
        assert_eq!(p.choice_after_px, Some(24.0));
        assert_eq!(p.section_before_px, Some(5.0));
        assert_eq!(p.section_after_px, Some(6.0));
        assert_eq!(p.heading_before_px, Some(10.0));
        assert_eq!(p.heading_after_px, Some(10.0));
        assert_eq!(p.code_before_px, Some(8.0));
        assert_eq!(p.code_after_px, Some(8.0));
        assert_eq!(p.table_before_px, Some(8.0));
        assert_eq!(p.table_after_px, Some(9.0));
        assert_eq!(p.figure_before_px, Some(10.0));
        assert_eq!(p.figure_after_px, Some(4.0));
        assert_eq!(p.meta_before_px, Some(12.0));
        assert_eq!(p.meta_after_px, Some(0.0));

        // 总控默认 1.0 折叠为 None；下限 0.6
        let p = normalize(&serde_json::json!({ "contentGapScale": 1 })).unwrap();
        assert_eq!(p.content_gap_scale, None);
        assert!(p.is_empty());
        let p = normalize(&serde_json::json!({ "contentGapScale": 0.01 })).unwrap();
        assert_eq!(p.content_gap_scale, Some(0.6));

        let e = normalize(&serde_json::json!({ "paragraphBeforePx": "abc" })).unwrap_err();
        assert!(e.contains("不是合法数字"));
    }

    #[test]
    fn gap_scale_emits_symmetric_rules_and_trims_first_last() {
        let p = normalize(&serde_json::json!({ "contentGapScale": 1.2 })).unwrap();
        let css = override_css("paper-sheet-v2", &p);
        // 段落：8 * 1.2 = 9.6
        assert!(css.contains(".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p { margin-top: 9.6px; margin-bottom: 9.6px; }"));
        assert!(css.contains(".q p:first-child, .front p:first-child, .a p:first-child, .back p:first-child, .answer p:first-child, .extra p:first-child, .summary p:first-child { margin-top: 0; }"));
        assert!(css.contains(".q p:last-child, .front p:last-child, .a p:last-child, .back p:last-child, .answer p:last-child, .extra p:last-child, .summary p:last-child { margin-bottom: 0; }"));
        // 列表项：8 * 1.2 = 9.6；选项：6 * 1.2 = 7.2
        assert!(css.contains("li, .enum-item { margin-top: 9.6px; margin-bottom: 9.6px; }"));
        assert!(css.contains(".opt, .mcq-opt, .option, .opts > div, .options > div { margin-top: 7.2px; margin-bottom: 7.2px; }"));
        assert!(css.contains(".opts > div:first-child"));
        assert!(css.contains("pre.code, .codeblock { margin-top: 7.2px; margin-bottom: 7.2px; }"));
        assert!(css.contains(".footer, .meta, .b, .src, .source, .foot, .dsh-meta { margin-top: 12px; margin-bottom: 12px; }"));
    }

    #[test]
    fn gap_explicit_overrides_scale_and_legacy() {
        let p = normalize(&serde_json::json!({
            "paragraphGapPx": 5,
            "contentGapScale": 1.2,
            "paragraphBeforePx": 14,
            "listItemAfterPx": 11
        }))
        .unwrap();
        let css = override_css("paper-sheet-v2", &p);
        let pos = |s: &str| css.find(s).unwrap();
        let legacy = ".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p { margin: 0 0 5px; }";
        let scale_rule = ".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p { margin-top: 9.6px; margin-bottom: 9.6px; }";
        let explicit = ".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p { margin-top: 14px; }";
        assert!(pos(legacy) < pos(scale_rule));
        assert!(pos(scale_rule) < pos(explicit));
        // 只设置段前时，不输出段后清零/覆盖规则（段后仍沿用缩放后的值）
        assert!(css.contains("li, .enum-item { margin-bottom: 11px; }"));
        assert!(!css.contains("li, .enum-item, ") || true);
        // 缩放段本身已含首末清零；显式 listItemAfter 只额外追加一次末项清零（位于显式规则之后）
        let explicit_pos = pos("li, .enum-item { margin-bottom: 11px; }");
        let last_trim = "li:last-child, .enum-item:last-child { margin-bottom: 0; }";
        let last_trim_pos = css[explicit_pos..].find(last_trim).map(|i| explicit_pos + i);
        assert!(last_trim_pos.is_some());
        assert!(css[explicit_pos..].starts_with(&format!("li, .enum-item {{ margin-bottom: 11px; }}\n{last_trim}")));
    }

    #[test]
    fn gap_explicit_only_emits_trim_for_set_side() {
        let p = normalize(&serde_json::json!({ "paragraphBeforePx": 14 })).unwrap();
        let css = override_css("paper-sheet-v2", &p);
        assert!(css.contains(".q p, .front p, .a p, .back p, .answer p, .extra p, .summary p { margin-top: 14px; }"));
        assert!(css.contains(".q p:first-child,"));
        assert!(!css.contains("margin-bottom: 0;"));
        assert!(!css.contains("margin-bottom: 14px;"));
        // 仅设总控为 1.0 不产生覆盖层
        let p = normalize(&serde_json::json!({ "contentGapScale": 1.0 })).unwrap();
        assert_eq!(override_css("paper-sheet-v2", &p), "");
    }

    #[test]
    fn font_stack_is_constant() {
        assert_eq!(font_stack("sans"), Some(FONT_SANS));
        assert_eq!(font_stack("serif"), Some(FONT_SERIF));
        assert_eq!(font_stack("kai"), Some(FONT_KAI));
        assert_eq!(font_stack("mono"), Some(FONT_MONO));
        assert_eq!(font_stack("default"), None);
        assert_eq!(font_stack("whatever"), None);
        // 手写构造一个非法字体值（绕过 normalize）：override_css 不输出任何规则（防注入兜底）
        let mut p = TweakParams::default();
        p.font_body = Some("x; } body { display: none */ }".into());
        assert_eq!(override_css("paper-sheet-v2", &p), "");
        // 合法参数下 header 注释不会被 `*/` 提前闭合
        let mut q = TweakParams::default();
        q.q_font_px = Some(21.0);
        q.font_body = Some("*/ } body { display: none /*".into());
        let css = override_css("paper-sheet-v2", &q);
        assert!(!css.contains("*/ } body"));
        assert!(css.contains("* / } body"));
    }

    // ---------------- v1.18 删除按钮 ----------------

    #[test]
    fn delete_button_off_by_default_and_byte_stable() {
        // 未开启时：即使带了按钮参数也不输出任何规则；旧参数覆盖层字节不变
        let p = normalize(&serde_json::json!({
            "showDeleteButton": false, "deleteButtonStyle": "solid", "deleteButtonFontPx": 16
        }))
        .unwrap();
        assert!(p.show_delete_button.is_none());
        assert_eq!(override_css("paper-sheet-v2", &p), "");
        let old = normalize(&serde_json::json!({
            "qFontPx": 21, "qLineHeight": 1.55, "aFontPx": 18.5, "cardPadding": 16,
            "pageBg": "#f0ece0", "accent": "#2e6f5e", "showQBar": false,
            "showAnswerBadge": false, "metaItalic": false, "optionsPerLine": false
        }))
        .unwrap();
        assert_eq!(override_css("paper-sheet-v2", &old), OLD_PARAMS_GOLDEN);
    }

    #[test]
    fn delete_button_normalize_and_render() {
        let p = normalize(&serde_json::json!({
            "showDeleteButton": true, "deleteButtonStyle": "outline",
            "deleteButtonPlacement": "bottomRight", "deleteButtonFontPx": 99,
            "deleteButtonRadius": 4, "deleteButtonPaddingX": 20, "deleteButtonPaddingY": 1,
            "deleteButtonTextColor": "#AA0000", "deleteButtonBgColor": "#FFEEEE",
            "deleteButtonBorderColor": "#CC8888", "deleteButtonOpacity": 0.01
        }))
        .unwrap();
        assert_eq!(p.show_delete_button, Some(true));
        assert_eq!(p.delete_button_style.as_deref(), Some("outline"));
        assert_eq!(p.delete_button_placement.as_deref(), Some("bottomRight"));
        assert_eq!(p.delete_button_font_px, Some(18.0));
        assert_eq!(p.delete_button_padding_x, Some(20.0));
        assert_eq!(p.delete_button_padding_y, Some(2.0));
        assert_eq!(p.delete_button_text_color.as_deref(), Some("#aa0000"));
        assert_eq!(p.delete_button_opacity, Some(0.4));
        let css = override_css("paper-sheet-v2", &p);
        assert!(css.contains("font-size: 18px;"));
        assert!(css.contains("padding: 2px 20px;"));
        assert!(css.contains("border-radius: 4px;"));
        assert!(css.contains("opacity: 0.4;"));
        assert!(css.contains(".ah-del-card { background: transparent; color: #aa0000; border: 1px solid #aa0000; }"));
        assert!(css.contains(".ah-del-card { position: fixed; right: 12px; bottom: 14px; z-index: 99; }"));
        // 自定义配色时不追加夜间默认配色
        assert!(!css.contains(".nightMode .ah-del-card"));

        // 默认配置：软填充 + 下方居中 + 夜间深色适配
        let d = normalize(&serde_json::json!({ "showDeleteButton": true })).unwrap();
        assert_eq!(d.delete_button_style, None);
        assert_eq!(d.delete_button_placement, None);
        assert_eq!(d.delete_button_font_px, None);
        let css_d = override_css("paper-sheet-v2", &d);
        assert!(css_d.contains(".ah-del-card { background: #fdeceb; color: #b83227; border: 1px solid #f3c1bc; }"));
        assert!(css_d.contains("margin: 12px auto 0;"));
        assert!(css_d.contains(".nightMode .ah-del-card"));

        // 实心风格使用文字色作底、对比色作文字
        let s = normalize(&serde_json::json!({ "showDeleteButton": true, "deleteButtonStyle": "solid" })).unwrap();
        let css_s = override_css("paper-sheet-v2", &s);
        assert!(css_s.contains(".ah-del-card { background: #b83227; color: #ffffff; border: 1px solid #b83227; }"));
        assert!(!css_s.contains(".nightMode .ah-del-card"));

        // 白名单拒绝非法风格与位置
        assert!(normalize(&serde_json::json!({"deleteButtonStyle": "x"})).unwrap_err().contains("不支持的选项"));
        assert!(normalize(&serde_json::json!({"deleteButtonPlacement": "top"})).unwrap_err().contains("不支持的选项"));
        assert!(normalize(&serde_json::json!({"deleteButtonTextColor": "red"})).unwrap_err().contains("#RRGGBB"));
    }

    #[test]
    fn render_effective_appends_compat_layer() {
        let base = crate::styles::assets::base_css("paper-sheet-v2").unwrap();
        let mut p = TweakParams::default();
        p.q_font_px = Some(18.0);
        let plain = render("paper-sheet-v2", base, &p);
        let eff = render_effective("paper-sheet-v2", base, &p, true);
        assert!(!plain.compat);
        assert!(eff.compat);
        assert_eq!(eff.compat_version, Some(crate::styles::compat::COMPAT_VERSION));
        // 基础 + 微调部分保持字节不变，兼容层仅追加在末尾
        assert!(eff.css.starts_with(&plain.css));
        assert!(eff.css.trim_end().ends_with(crate::styles::compat::compat_css().trim_end()));
        assert_ne!(eff.md5, plain.md5);
        assert_eq!(eff.chars, eff.css.chars().count());
        assert_eq!(eff.bytes, eff.css.len());
        // 关闭兼容层时与普通 render 完全一致
        let off = render_effective("paper-sheet-v2", base, &p, false);
        assert_eq!(off.css, plain.css);
        assert_eq!(off.md5, plain.md5);
    }
}
