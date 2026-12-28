//! 历史类型模板统一（B 桶 / E 桶）：把不含 `<div class="sheet">` 的历史模板适配为 paper-sheet 双卡结构。
//!
//! 口径（2026-12-28 方案 v2）：
//! - 目标：所有笔记（含历史 / 缺字段）都呈现「配置后的默认样式」= .sheet 双白卡 + 答案胶囊；
//! - 缺失字段用 `{{#字段}}…{{/字段}}` 条件块简化（字段不存在于类型时直接不生成该块）；
//! - 只改模板（qfmt/afmt），不改字段、不改笔记内容、不改卡片数量与模板名；
//! - 适配结果先干跑（dry-run）预览，用户确认后再写入。

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldMapping {
    pub front: String,
    pub back: String,
    pub front_fallbacks: Vec<String>,
    pub back_fallbacks: Vec<String>,
    pub typetag: Option<String>,
    pub image: Option<String>,
    pub extras: Vec<String>,
    pub metas: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdaptedTemplate {
    pub ord: i64,
    pub name: String,
    pub before_qfmt: String,
    pub before_afmt: String,
    pub after_qfmt: String,
    pub after_afmt: String,
    pub changed: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplatePlan {
    pub mapping: FieldMapping,
    pub templates: Vec<AdaptedTemplate>,
    pub is_cloze: bool,
    pub needs_confirm: bool,
    pub note: String,
    pub action: &'static str,
}

const FRONT_CANDIDATES: &[&str] = &[
    "正面", "问题", "题干", "题目", "Question", "Front", "Text", "摘录", "文本", "原文", "标题", "问",
    "word", "Word",
];
const BACK_CANDIDATES: &[&str] = &[
    "背面", "答案", "Answer", "Back", "解析", "内容", "Extra", "备注",
];
const TYPETAG_CANDIDATES: &[&str] = &["题型", "类型", "Type", "Category"];
const IMAGE_CANDIDATES: &[&str] = &["配图", "图片", "图", "Image"];
const EXTRA_CANDIDATES: &[&str] = &["解析", "说明", "备注", "笔记", "Remarks", "Notes", "Extra", "Note", "解释"];
const META_CANDIDATES: &[&str] = &[
    "分类", "章节", "Chapter", "生成时间", "生成", "日期", "来源", "出处", "Source", "页码", "定位", "Page",
    "MNLink", "MNMindMap", "标签", "Tags",
];

fn find_first(fields: &[String], cands: &[&str], exclude: &[String]) -> Option<String> {
    for c in cands {
        for f in fields {
            if exclude.iter().any(|e| e == f) {
                continue;
            }
            if f.eq_ignore_ascii_case(c) || f == c {
                return Some(f.clone());
            }
        }
    }
    None
}

/// 按字段 schema 识别映射关系。
pub fn map_fields(fields: &[String]) -> (FieldMapping, bool) {
    let mut uncertain = false;
    let front = match find_first(fields, FRONT_CANDIDATES, &[]) {
        Some(f) => f,
        None => {
            uncertain = true;
            fields.first().cloned().unwrap_or_default()
        }
    };
    let back = match find_first(fields, BACK_CANDIDATES, &[front.clone()]) {
        Some(f) => f,
        None => {
            uncertain = true;
            fields.iter().find(|f| **f != front).cloned().unwrap_or_default()
        }
    };

    // MarginNote 等历史类型：ClozeFront / TextFront 与 ClozeBack / TextBack 作为题/答兜底
    let mut front_fallbacks = Vec::new();
    let mut back_fallbacks = Vec::new();
    for suffix in ["Cloze", "Text"] {
        for (base, out) in [(&front, &mut front_fallbacks), (&back, &mut back_fallbacks)] {
            if base.is_empty() {
                continue;
            }
            let cand = format!("{suffix}{base}");
            if cand != *base && fields.iter().any(|f| f == &cand) && !out.contains(&cand) {
                out.push(cand);
            }
        }
    }

    let used = |f: &str| f == front || f == back;
    let typetag = find_first(fields, TYPETAG_CANDIDATES, &[front.clone(), back.clone()]);
    let image = find_first(fields, IMAGE_CANDIDATES, &[front.clone(), back.clone()]);
    let mut used_names: Vec<String> = vec![front.clone(), back.clone()];
    used_names.extend(front_fallbacks.iter().cloned());
    used_names.extend(back_fallbacks.iter().cloned());
    if let Some(t) = &typetag {
        used_names.push(t.clone());
    }
    if let Some(i) = &image {
        used_names.push(i.clone());
    }
    let mut extras = Vec::new();
    let mut metas = Vec::new();
    for f in fields {
        if used(f) || used_names.iter().any(|u| u == f) {
            continue;
        }
        if EXTRA_CANDIDATES.iter().any(|c| f.eq_ignore_ascii_case(c)) {
            extras.push(f.clone());
        } else if META_CANDIDATES.iter().any(|c| f.eq_ignore_ascii_case(c)) {
            metas.push(f.clone());
        }
    }

    let mapping = FieldMapping {
        front,
        back,
        front_fallbacks,
        back_fallbacks,
        typetag,
        image,
        extras,
        metas,
    };
    (mapping, uncertain)
}

fn is_cloze(fields: &[String], templates: &[(i64, String, String, String)]) -> bool {
    let any_cloze_tpl = templates
        .iter()
        .any(|(_, _, q, a)| q.to_lowercase().contains("cloze:") || a.to_lowercase().contains("cloze:"));
    let any_cloze_field = fields.iter().any(|f| f.to_lowercase().starts_with("cloze"));
    any_cloze_tpl || any_cloze_field
}

/// 字段引用表达式；`cloze_names` 中的字段用 `{{cloze:字段}}`。
fn ref_expr(name: &str, cloze_names: &[String]) -> String {
    if cloze_names.iter().any(|c| c == name) {
        format!("{{{{cloze:{name}}}}}")
    } else {
        format!("{{{{{name}}}}}")
    }
}

/// 主字段 + 兜底字段的条件链表达式：有主字段取主字段，否则依次取兜底字段。
fn fallback_expr(primary: &str, fallbacks: &[String], cloze_names: &[String]) -> String {
    if primary.is_empty() {
        return String::new();
    }
    if fallbacks.is_empty() {
        return ref_expr(primary, cloze_names);
    }
    let mut tail = ref_expr(fallbacks.last().unwrap(), cloze_names);
    for fb in fallbacks.iter().rev().skip(1) {
        tail = format!("{{{{#{fb}}}}}{}{{{{/{fb}}}}}{{{{^{fb}}}}}{tail}{{{{/{fb}}}}}", ref_expr(fb, cloze_names));
    }
    format!(
        "{{{{#{primary}}}}}{}{{{{/{primary}}}}}{{{{^{primary}}}}}{tail}{{{{/{primary}}}}}",
        ref_expr(primary, cloze_names)
    )
}

/// 生成适配后的模板列表（保留每个模板的 ord 与名称）。
pub fn adapt_templates(
    name: &str,
    fields: &[String],
    templates: &[(i64, String, String, String)],
) -> TemplatePlan {
    let (mapping, uncertain) = map_fields(fields);
    let cloze = is_cloze(fields, templates);
    // 含 Cloze 字样的字段 + 现有模板里用 {{cloze:X}} 引用的字段 → 按 cloze 滤镜渲染
    let mut cloze_names: Vec<String> = fields
        .iter()
        .filter(|f| f.to_lowercase().starts_with("cloze"))
        .cloned()
        .collect();
    if let Ok(re) = regex::Regex::new(r"\{\{cloze:([^}]+)\}\}") {
        for (_, _, q, a) in templates {
            for text in [q, a] {
                for cap in re.captures_iter(text) {
                    let f = cap[1].trim().to_string();
                    if fields.iter().any(|x| *x == f) && !cloze_names.contains(&f) {
                        cloze_names.push(f);
                    }
                }
            }
        }
    }
    let mut front_fb = mapping.front_fallbacks.clone();
    let mut back_fb = mapping.back_fallbacks.clone();
    // cloze 字段优先排前面（MargineNote：ClozeFront 在 TextFront 之前）
    front_fb.sort_by_key(|f| if cloze_names.contains(f) { 0 } else { 1 });
    back_fb.sort_by_key(|f| if cloze_names.contains(f) { 0 } else { 1 });
    let front_expr = fallback_expr(&mapping.front, &front_fb, &cloze_names);
    let back_expr = fallback_expr(&mapping.back, &back_fb, &cloze_names);

    // 按「题面字段 / 答案字段」生成双卡内层；reversed 模板（题面用背面字段）交换两侧
    let build_sides = |fe: &str, be: &str, reversed: bool| -> (String, String) {
        let (q_field, a_field) = if reversed { (be, fe) } else { (fe, be) };
        let mut q_inner = String::new();
        if let Some(t) = &mapping.typetag {
            q_inner.push_str(&format!("{{{{#{t}}}}}<div class=\"typetag\">{{{{{t}}}}}</div>{{{{/{t}}}}}"));
        }
        if !q_field.is_empty() {
            q_inner.push_str(&format!("<div class=\"q\">{q_field}</div>"));
        }
        if let Some(img) = &mapping.image {
            q_inner.push_str(&format!("{{{{#{img}}}}}<div class=\"figure\">{{{{{img}}}}}</div>{{{{/{img}}}}}"));
        }

        let mut a_inner = String::new();
        let cloze_front = cloze && cloze_names.iter().any(|c| *c == mapping.front);
        let mut extra_fields: Vec<String> = Vec::new();
        if cloze_front && !reversed {
            // 填空类型：答案侧先复现题干 cloze 字段（显示挖空答案），再把「背面/额外」按补充块条件显示
            if !fe.is_empty() {
                a_inner.push_str(&format!("<div class=\"a\">{fe}</div>"));
            }
            if !mapping.back.is_empty() && !cloze_names.iter().any(|c| *c == mapping.back) {
                extra_fields.push(mapping.back.clone());
            }
        } else if !a_field.is_empty() {
            a_inner.push_str(&format!("<div class=\"a\">{a_field}</div>"));
        }
        for ex in &mapping.extras {
            if !extra_fields.contains(ex) {
                extra_fields.push(ex.clone());
            }
        }
        for ex in &extra_fields {
            a_inner.push_str(&format!("{{{{#{ex}}}}}<div class=\"extra\">{{{{{ex}}}}}</div>{{{{/{ex}}}}}"));
        }
        for m in &mapping.metas {
            let cls = if m.eq_ignore_ascii_case("MNLink") { "src" } else { "m" };
            a_inner.push_str(&format!(
                "{{{{#{m}}}}}<div class=\"meta\"><span class=\"{cls}\">{{{{{m}}}}}</span></div>{{{{/{m}}}}}"
            ));
        }
        let after_q = format!("<div class=\"sheet\">{q_inner}</div>");
        let after_a = format!(
            "{{{{FrontSide}}}}\n<div class=\"sheet\"><div class=\"divider\"><span>答案</span></div>{a_inner}</div>"
        );
        (after_q, after_a)
    };

    let mut out = Vec::new();
    let mut seen: Vec<(String, String)> = Vec::new();
    let mut duplicate_conflict = false;
    for (ord, tname, q, a) in templates {
        let missing_in_tpl = !crate::styles::detect::template_missing_fields(
            &[(q.clone(), a.clone())],
            fields,
        )
        .is_empty();
        if !missing_in_tpl
            && crate::styles::detect::html_has_sheet(q)
            && crate::styles::detect::html_has_sheet(a)
        {
            out.push(AdaptedTemplate {
                ord: *ord,
                name: tname.clone(),
                before_qfmt: q.clone(),
                before_afmt: a.clone(),
                after_qfmt: q.clone(),
                after_afmt: a.clone(),
                changed: false,
            });
            continue;
        }
        // 双向模板：若原题面引用的正是背面字段而非题面字段 → 判为反向模板，交换两侧
        let back_mentioned = !mapping.back.is_empty()
            && (q.contains(&format!("{{{{{}}}}}", mapping.back))
                || q.contains(&format!("{{{{cloze:{}}}}}", mapping.back)));
        let front_mentioned = !mapping.front.is_empty()
            && (q.contains(&format!("{{{{{}}}}}", mapping.front))
                || q.contains(&format!("{{{{cloze:{}}}}}", mapping.front)));
        let reversed = back_mentioned && !front_mentioned;
        let (mut after_q, mut after_a) = build_sides(&front_expr, &back_expr, reversed);
        // Anki 要求各模板题面互不相同：若生成结果与之前模板重复，则改用反向结构
        if seen.iter().any(|(x, y)| x == &after_q && y == &after_a) {
            let (rq, ra) = build_sides(&front_expr, &back_expr, !reversed);
            if !seen.iter().any(|(x, y)| x == &rq && y == &ra) {
                after_q = rq;
                after_a = ra;
            } else {
                duplicate_conflict = true;
            }
        }
        seen.push((after_q.clone(), after_a.clone()));
        let changed = *q != after_q || *a != after_a;
        out.push(AdaptedTemplate {
            ord: *ord,
            name: tname.clone(),
            before_qfmt: q.clone(),
            before_afmt: a.clone(),
            after_qfmt: after_q,
            after_afmt: after_a,
            changed,
        });
    }
    // 若类型当前模板已两侧含 sheet，则不需要改
    let any_changed = out.iter().any(|t| t.changed);

    let mut notes: Vec<String> = Vec::new();
    if uncertain {
        notes.push("字段名未命中已知别名，已按字段顺序取第 1/2 个字段为题面/答案，请确认".to_string());
    }
    if mapping.front.is_empty() || mapping.back.is_empty() {
        notes.push("缺少可用的题面或答案字段".to_string());
    }
    if cloze {
        notes.push("检测到 cloze 字段：题面用 {{cloze:…}}，答案复用同字段".to_string());
    }
    if mapping.extras.is_empty() && mapping.metas.is_empty() {
        notes.push("无辅助字段：仅渲染题干与答案双卡".to_string());
    } else {
        notes.push(format!(
            "辅助字段按条件块简化：补充 {}，信息条 {}",
            if mapping.extras.is_empty() { "—".into() } else { mapping.extras.join("、") },
            if mapping.metas.is_empty() { "—".into() } else { mapping.metas.join("、") },
        ));
    }
    if !any_changed {
        notes.push("现有模板已是目标双卡结构，无需修改".to_string());
    }
    let _ = name;

    if duplicate_conflict {
        notes.push("多个模板题面结构相同（Anki 校验会拒绝），需人工调整".to_string());
    }
    let needs_confirm = uncertain || mapping.front.is_empty() || mapping.back.is_empty() || duplicate_conflict;
    TemplatePlan {
        mapping,
        templates: out,
        is_cloze: cloze,
        needs_confirm,
        note: notes.join("；"),
        action: if any_changed { "adapt-template" } else { "none" },
    }
}

// ---------------------------------------------------------------- 干跑预览（简化渲染）

fn render_node(text: &str, field: &str, values: &[(String, String)], cloze: bool) -> String {
    let v = values
        .iter()
        .find(|(k, _)| k == field)
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let present = !v.trim().is_empty();
    let mut out = String::new();
    let mut rest = text;
    loop {
        let open_hash = format!("{{{{#{field}}}}}");
        let open_caret = format!("{{{{^{field}}}}}");
        let close = format!("{{{{/{field}}}}}");
        let (pos, positive) = match (rest.find(&open_hash), rest.find(&open_caret)) {
            (Some(a), Some(b)) => {
                if a <= b {
                    (a, true)
                } else {
                    (b, false)
                }
            }
            (Some(a), None) => (a, true),
            (None, Some(b)) => (b, false),
            (None, None) => (rest.len(), true),
        };
        if pos == rest.len() {
            out.push_str(rest);
            break;
        }
        out.push_str(&rest[..pos]);
        let open = if positive { &open_hash } else { &open_caret };
        let after_open = &rest[pos + open.len()..];
        if let Some(rel_end) = after_open.find(&close) {
            let inner = &after_open[..rel_end];
            if present == positive {
                out.push_str(&render_node(inner, field, values, cloze));
            }
            rest = &after_open[rel_end + close.len()..];
        } else {
            rest = after_open;
        }
    }
    let _ = cloze;
    out
}

fn replace_fields(text: &str, values: &[(String, String)], cloze_names: &[String]) -> String {
    let mut s = text.to_string();
    // 先把带 #/^ 的条件块按字段展开（反复多轮以处理嵌套）
    for _ in 0..6 {
        let mut changed = false;
        for (k, _) in values {
            let before = s.clone();
            s = render_node(&s, k, values, cloze_names.iter().any(|c| c == k));
            if s != before {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for (k, v) in values {
        if cloze_names.iter().any(|c| c == k) {
            let re = regex::Regex::new(r"\{\{c\d+::([^{}]+?)(::[^{}]*)?\}\}").unwrap();
            let mut out = String::new();
            let mut last = 0;
            for cap in re.captures_iter(v) {
                let m = cap.get(0).unwrap();
                out.push_str(&v[last..m.start()]);
                out.push_str(&format!("<span class=\"cloze\">{}</span>", &cap[1]));
                last = m.end();
            }
            out.push_str(&v[last..]);
            s = s.replace(&format!("{{{{cloze:{k}}}}}"), &out);
        }
        s = s.replace(&format!("{{{{{k}}}}}"), v);
    }
    s
}

/// 去掉引用了「类型里不存在的字段」的条件块：`{{#X}}…{{/X}}` 整块消失，`{{^X}}…{{/X}}` 保留内容。
fn strip_unknown_conditionals(text: &str, known: &[String]) -> String {
    let re = regex::Regex::new(r"\{\{([#^])([^{}]+)\}\}([\s\S]*?)\{\{/([^{}]+)\}\}").unwrap();
    let mut cur = text.to_string();
    for _ in 0..8 {
        let mut changed = false;
        let mut out = String::with_capacity(cur.len());
        let mut last = 0usize;
        for cap in re.captures_iter(&cur) {
            let m = cap.get(0).unwrap();
            let field = cap[2].trim();
            if field != cap[4].trim() || known.iter().any(|k| k == field) {
                continue;
            }
            changed = true;
            out.push_str(&cur[last..m.start()]);
            if &cap[1] == "^" {
                out.push_str(&cap[3]);
            }
            last = m.end();
        }
        if !changed {
            return cur;
        }
        out.push_str(&cur[last..]);
        cur = out;
    }
    cur
}

/// 简化渲染预览：把模板套上样本字段值，返回 (题面 HTML, 答案 HTML)。
pub fn preview_render(
    qfmt: &str,
    afmt: &str,
    fields: &[String],
    values: &[String],
) -> (String, String) {
    let pairs: Vec<(String, String)> = fields
        .iter()
        .cloned()
        .zip(values.iter().cloned())
        .collect();
    let cloze_names: Vec<String> = fields
        .iter()
        .filter(|f| f.to_lowercase().starts_with("cloze"))
        .cloned()
        .collect();
    let mut q = replace_fields(qfmt, &pairs, &cloze_names);
    let mut a = replace_fields(&afmt.replace("{{FrontSide}}", &q), &pairs, &cloze_names);
    q = strip_unknown_conditionals(&q, fields);
    a = strip_unknown_conditionals(&a, fields);
    // 去掉残留未渲染的占位符（对应类型不存在的字段）
    let leftover = regex::Regex::new(r"\{\{[^{}]*\}\}").unwrap();
    (leftover.replace_all(&q, "").into_owned(), leftover.replace_all(&a, "").into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }
    fn tpl(q: &str, a: &str) -> Vec<(i64, String, String, String)> {
        vec![(0, "卡片1".to_string(), q.to_string(), a.to_string())]
    }

    #[test]
    fn two_field_front_back() {
        let f = s(&["正面", "背面"]);
        let t = tpl("<div class=\"old\">{{正面}}</div>", "{{FrontSide}}<hr id=answer>{{背面}}");
        let plan = adapt_templates("测试·问答", &f, &t);
        assert_eq!(plan.action, "adapt-template");
        assert!(!plan.needs_confirm);
        assert_eq!(plan.mapping.front, "正面");
        assert_eq!(plan.mapping.back, "背面");
        assert!(plan.templates[0].after_qfmt.contains("<div class=\"sheet\">"));
        assert!(plan.templates[0].after_qfmt.contains("<div class=\"q\">{{正面}}</div>"));
        assert!(plan.templates[0].after_afmt.contains("<div class=\"sheet\"><div class=\"divider\"><span>答案</span></div><div class=\"a\">{{背面}}</div></div>"));
        assert!(plan.templates[0].after_afmt.starts_with("{{FrontSide}}"));
    }

    #[test]
    fn three_field_with_extra() {
        let f = s(&["问题", "答案", "解析"]);
        let t = tpl("{{问题}}", "{{FrontSide}}{{答案}}{{解析}}");
        let plan = adapt_templates("测试", &f, &t);
        assert_eq!(plan.mapping.front, "问题");
        assert_eq!(plan.mapping.back, "答案");
        assert_eq!(plan.mapping.extras, s(&["解析"]));
        assert!(plan.templates[0].after_afmt.contains("{{#解析}}<div class=\"extra\">{{解析}}</div>{{/解析}}"));
    }

    #[test]
    fn paper_five_fields() {
        let f = s(&["Category", "Front", "Back", "Source", "Chapter"]);
        let t = tpl("{{Front}}", "{{FrontSide}}{{Back}}");
        let plan = adapt_templates("x·问答", &f, &t);
        assert_eq!(plan.mapping.front, "Front");
        assert_eq!(plan.mapping.back, "Back");
        assert_eq!(plan.mapping.typetag.as_deref(), Some("Category"));
        assert!(plan.mapping.metas.contains(&"Source".to_string()));
        assert!(plan.mapping.metas.contains(&"Chapter".to_string()));
        let q = &plan.templates[0].after_qfmt;
        assert!(q.contains("{{#Category}}<div class=\"typetag\">{{Category}}</div>{{/Category}}"));
        assert!(q.contains("<div class=\"q\">{{Front}}</div>"));
        let a = &plan.templates[0].after_afmt;
        assert!(a.contains("{{#Source}}<div class=\"meta\"><span class=\"m\">{{Source}}</span></div>{{/Source}}"));
    }

    #[test]
    fn marginnote_new_style_fields() {
        let f = s(&["Front", "ClozeFront", "TextFront", "Back", "ClozeBack", "TextBack", "Remarks", "MNLink", "MNMindMap"]);
        let t = tpl(
            "<div class=\"section\">{{#Front}}<div>{{Front}}</div>{{/Front}}</div>",
            "<div class=\"section\">{{Back}}</div>",
        );
        let plan = adapt_templates("MarginNote3New", &f, &t);
        assert_eq!(plan.action, "adapt-template");
        assert_eq!(plan.mapping.front, "Front");
        assert_eq!(plan.mapping.back, "Back");
        assert!(plan.mapping.front_fallbacks.contains(&"ClozeFront".to_string()));
        assert!(plan.mapping.front_fallbacks.contains(&"TextFront".to_string()));
        assert_eq!(plan.mapping.extras, s(&["Remarks"]));
        assert_eq!(plan.mapping.metas, s(&["MNLink", "MNMindMap"]));
        let q = &plan.templates[0].after_qfmt;
        assert!(q.contains("{{#Front}}{{Front}}{{/Front}}{{^Front}}"));
        assert!(q.contains("{{cloze:ClozeFront}}"));
        let a = &plan.templates[0].after_afmt;
        assert!(a.contains("{{#Back}}{{Back}}{{/Back}}{{^Back}}"));
        assert!(a.contains("{{cloze:ClozeBack}}"));
        assert!(a.contains("{{#Remarks}}<div class=\"extra\">{{Remarks}}</div>{{/Remarks}}"));
        assert!(a.contains("{{#MNLink}}<div class=\"meta\"><span class=\"src\">{{MNLink}}</span></div>{{/MNLink}}"));
        assert!(a.contains("{{#MNMindMap}}<div class=\"meta\"><span class=\"m\">{{MNMindMap}}</span></div>{{/MNMindMap}}"));
    }

    #[test]
    fn marginnote_minimal_fields() {
        let f = s(&["Front", "Back", "MNLink"]);
        let t = tpl(
            "<div class=\"section\"><div class=\"mbooks-highlight-txt\" ></div>{{#Front}}<div>{{Front}}</div>{{/Front}}</div>",
            "<div class=\"section\">{{#Back}}<div>{{Back}}</div>{{/Back}}</div>{{#MNLink}}<div class=\"section\">{{MNLink}}</div>{{/MNLink}}",
        );
        let plan = adapt_templates("MarginNote3（优化）", &f, &t);
        assert_eq!(plan.mapping.front, "Front");
        assert_eq!(plan.mapping.back, "Back");
        assert!(plan.mapping.extras.is_empty());
        assert_eq!(plan.mapping.metas, s(&["MNLink"]));
        let q = &plan.templates[0].after_qfmt;
        assert_eq!(q, "<div class=\"sheet\"><div class=\"q\">{{Front}}</div></div>");
        assert!(plan.templates[0].after_afmt.contains("<div class=\"a\">{{Back}}</div>"));
    }

    #[test]
    fn cloze_type() {
        let f = s(&["Text", "Extra"]);
        let t = tpl("{{cloze:Text}}", "{{cloze:Text}}<br>{{Extra}}");
        let plan = adapt_templates("x·填空", &f, &t);
        assert!(plan.is_cloze);
        let q = &plan.templates[0].after_qfmt;
        assert!(q.contains("{{cloze:Text}}"));
        let a = &plan.templates[0].after_afmt;
        assert!(a.contains("<div class=\"divider\"><span>答案</span></div>"));
        assert!(a.contains("<div class=\"a\">{{cloze:Text}}</div>"));
        assert!(a.contains("{{#Extra}}<div class=\"extra\">{{Extra}}</div>{{/Extra}}"));
    }

    #[test]
    fn multiple_templates_preserved_and_already_sheet_noop() {
        let f = s(&["Front", "Back"]);
        let t = vec![
            (0, "正".to_string(), "{{Front}}".to_string(), "{{FrontSide}}{{Back}}".to_string()),
            (1, "反".to_string(), "{{Back}}".to_string(), "{{FrontSide}}{{Front}}".to_string()),
        ];
        let plan = adapt_templates("双向卡", &f, &t);
        assert_eq!(plan.templates.len(), 2);
        assert_eq!(plan.templates[1].name, "反");
        assert!(plan.templates[1].after_qfmt.contains("{{Back}}"));
        // 已经是 sheet 的模板 → 不改
        let t2 = tpl("<div class=\"sheet\">{{Front}}</div>", "{{FrontSide}}\n<div class=\"sheet\"><div class=\"divider\"><span>答案</span></div>{{Back}}</div>");
        let p2 = adapt_templates("ok", &f, &t2);
        assert_eq!(p2.action, "none");
        assert!(p2.templates.iter().all(|t| !t.changed));
    }

    #[test]
    fn preview_render_hides_missing_blocks() {
        let fields = s(&["Front", "Back"]);
        let (q, a) = preview_render(
            "<div class=\"sheet\">{{#分类}}<div class=\"typetag\">{{分类}}</div>{{/分类}}<div class=\"q\">{{Front}}</div></div>",
            "{{FrontSide}}<div class=\"sheet\"><div class=\"divider\"><span>答案</span></div><div class=\"a\">{{Back}}</div>{{#解析}}<div class=\"extra\">{{解析}}</div>{{/解析}}</div>",
            &fields,
            &s(&["题干内容", "答案内容"]),
        );
        assert!(q.contains("题干内容") && !q.contains("typetag") && !q.contains("{{"));
        assert!(a.contains("答案内容") && !a.contains("extra") && a.matches("class=\"sheet\"").count() == 2);
    }
}