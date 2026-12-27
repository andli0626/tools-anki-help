//! 分类调整：规则方案校验、持久化与内置模板。

use super::{MatchRule, Rule, RuleDefaults, RuleSet};
use crate::anki;
use regex::Regex;
use std::fs;
use std::path::PathBuf;

pub(crate) const KEEP_TARGET: &str = "__keep__";
const SCHEMA_VERSION: u32 = 1;

pub(crate) fn classify_dir() -> PathBuf {
    anki::settings_dir().join("classify")
}

fn rule_sets_path() -> PathBuf {
    classify_dir().join("rule_sets.json")
}

fn compile_checked(pattern: &str, label: &str, rule_name: &str) -> Result<(), String> {
    if pattern.trim().is_empty() {
        return Ok(());
    }
    Regex::new(pattern).map(|_| ()).map_err(|e| {
        format!(
            "规则「{}」的{}正则无效：{}（Rust 正则不支持环视/反向引用）",
            rule_name, label, e
        )
    })
}

pub(crate) fn validate_match(m: &MatchRule, rule_name: &str) -> Result<(), String> {
    let fields: [(&str, &str); 6] = [
        ("牌组", &m.deck_regex),
        ("分类", &m.category_regex),
        ("题干", &m.question_regex),
        ("正文", &m.text_regex),
        ("排除", &m.exclude_regex),
        ("笔记类型", &m.note_type_regex),
    ];
    for (label, pat) in fields {
        compile_checked(pat, label, rule_name)?;
    }
    for t in m.tags_any.iter().chain(m.tags_all.iter()) {
        if t.trim().is_empty() {
            return Err(format!("规则「{}」的标签条件里存在空标签", rule_name));
        }
    }
    let has_positive = !m.deck_regex.trim().is_empty()
        || !m.category_regex.trim().is_empty()
        || !m.question_regex.trim().is_empty()
        || !m.text_regex.trim().is_empty()
        || !m.note_type_regex.trim().is_empty()
        || !m.tags_any.is_empty()
        || !m.tags_all.is_empty();
    if !has_positive {
        return Err(format!("规则「{}」至少需要一个匹配条件（排除正则不算条件）", rule_name));
    }
    Ok(())
}

pub(crate) fn validate_rule_set(rs: &RuleSet) -> Result<(), String> {
    if rs.name.trim().is_empty() {
        return Err("方案名称不能为空".into());
    }
    for r in &rs.rules {
        let name = if r.name.trim().is_empty() {
            r.id.as_str()
        } else {
            r.name.as_str()
        };
        if name.trim().is_empty() {
            return Err("存在未命名的规则".into());
        }
        let tgt = r.target_deck.trim();
        if tgt.is_empty() {
            return Err(format!("规则「{}」未填写目标牌组", name));
        }
        if tgt != KEEP_TARGET && (tgt.starts_with("::") || tgt.ends_with("::") || tgt.contains("::::")) {
            return Err(format!("规则「{}」的目标牌组格式无效：{}", name, tgt));
        }
        validate_match(&r.match_rule, name)?;
    }
    Ok(())
}

pub(crate) fn new_rule_set(name: &str, description: &str) -> RuleSet {
    RuleSet {
        schema_version: SCHEMA_VERSION,
        id: new_id(),
        name: name.to_string(),
        description: description.to_string(),
        defaults: RuleDefaults::default(),
        rules: Vec::new(),
        created_at: super::now_iso(),
        updated_at: super::now_iso(),
    }
}

pub(crate) fn new_id() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("rs-{ms:x}")
}

fn mk_rule(id: &str, name: &str, target: &str, m: MatchRule, note: &str) -> Rule {
    Rule {
        id: id.to_string(),
        name: name.to_string(),
        enabled: true,
        target_deck: target.to_string(),
        match_rule: m,
        note: note.to_string(),
    }
}

fn sample_match(cat: Option<&str>, q: Option<&str>) -> MatchRule {
    MatchRule {
        category_regex: cat.unwrap_or("").to_string(),
        question_regex: q.unwrap_or("").to_string(),
        ..Default::default()
    }
}

/// 首次启动时写入两套方案：空白方案 + 按领域前缀/关键词归类的示例方案。
fn builtin_rule_sets() -> Vec<RuleSet> {
    let mut blank = new_rule_set("空白方案", "从零编写规则：添加规则后填写匹配条件与目标牌组。");
    blank.id = "builtin-blank".into();

    let mut demo = new_rule_set(
        "示例：按分类前缀与专题关键词归类",
        "示例方案：优先用「分类前缀」匹配，再用题干关键词兜底；目标牌组请按自己的库调整。",
    );
    demo.id = "builtin-example".into();
    demo.rules = vec![
        mk_rule(
            "ex-keep-basic",
            "保留：AI 基础名词",
            KEEP_TARGET,
            sample_match(Some(r"^(AI 基础名词|大模型通识|常用大模型|大模型模态)"), None),
            "基础概念留在原牌组，不往专题牌组里塞",
        ),
        mk_rule(
            "ex-video",
            "AI 视频 / 短剧 / 漫剧",
            "管个人::一人公司::AI视频",
            sample_match(
                Some(r"^(视频|AI视频|短剧|漫剧|分镜)"),
                Some(r"(AI\s*视频|视频生成|图生视频|文生视频|AI\s*短剧|漫剧|分镜|剪映|数字人|Seedance|即梦|可灵|Veo|Sora|Runway|TTS|配音|字幕)"),
            ),
            "分类前缀优先，题干关键词兜底",
        ),
        mk_rule(
            "ex-image",
            "AI 生图 / 设计 / 配图",
            "管个人::一人公司::AI生图",
            sample_match(
                Some(r"^(生图|AI生图|设计|海报|配图|视觉)"),
                Some(r"(AI\s*生图|文生图|图生图|GPT\s*Image|Midjourney|Stable\s*Diffusion|Nano\s*Banana|Seedream|海报提示词|生图提示词|AI\s*配图)"),
            ),
            "",
        ),
        mk_rule(
            "ex-writing",
            "AI 写作 / 公文 / 文案",
            "管个人::一人公司::AI写作",
            sample_match(
                Some(r"^(写作|公文|文案|小说|文风)"),
                Some(r"(AI\s*写作|写作实操|公文写作|公文|讲话稿|工作总结|述职报告|调研报告|会议纪要|润色|扩写|改写|去\s*AI\s*味|小说|网文|文案|公众号)"),
            ),
            "",
        ),
        mk_rule(
            "ex-prompt",
            "提示词工程",
            "AI智能体::01-提示词",
            sample_match(
                None,
                Some(r"(提示词工程|Prompt\s*Engineering|系统提示词|System\s*Prompt|提示词模板|提示词技巧|结构化提示词|提示词设计|提示词写法|Few-?shot|思维链|角色设定)"),
            ),
            "注意放在生图/视频规则之后，避免抢走专题提示词",
        ),
        mk_rule(
            "ex-skill",
            "Skills / 技能包",
            "AI智能体::02-Skills",
            sample_match(None, Some(r"(SOUL\.md|SKILL\.md|Claude\s*Skills?|Agent\s*Skills?|技能装配|技能设计|技能开发|技能包|技能体系|技能复用|技能编排)")),
            "",
        ),
        mk_rule(
            "ex-harness",
            "Harness / 上下文工程",
            "AI智能体::03-Harness",
            sample_match(None, Some(r"(Harness|上下文工程|Context\s*Engineering|上下文窗口|上下文压缩|上下文管理|提示词缓存|Prompt\s*Cach|上下文溢出|记忆文件)")),
            "",
        ),
        mk_rule(
            "ex-agent",
            "智能体 / 工作流",
            "AI智能体::04-智能体",
            sample_match(None, Some(r"(智能体|Agent|MCP|扣子|Coze|Dify|n8n|多智能体|Subagent|数字员工|工具调用|Tool\s*Calling|工作流)")),
            "",
        ),
    ];
    vec![blank, demo]
}

pub(crate) fn load_rule_sets() -> Result<Vec<RuleSet>, String> {
    let path = rule_sets_path();
    if !path.exists() {
        let list = builtin_rule_sets();
        save_rule_sets(&list)?;
        return Ok(list);
    }
    let raw = fs::read_to_string(&path).map_err(|e| format!("读取方案文件失败：{e}"))?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut list: Vec<RuleSet> =
        serde_json::from_str(&raw).map_err(|e| format!("解析方案文件失败：{e}"))?;
    for rs in list.iter_mut() {
        if rs.schema_version == 0 {
            rs.schema_version = SCHEMA_VERSION;
        }
    }
    Ok(list)
}

pub(crate) fn save_rule_sets(list: &[RuleSet]) -> Result<(), String> {
    let dir = classify_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
    let data = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
    let tmp = dir.join("rule_sets.json.tmp");
    fs::write(&tmp, data).map_err(|e| format!("写入方案文件失败：{e}"))?;
    fs::rename(&tmp, rule_sets_path()).map_err(|e| format!("保存方案文件失败：{e}"))?;
    Ok(())
}

pub(crate) fn save_rule_set(mut rs: RuleSet) -> Result<RuleSet, String> {
    rs.name = rs.name.trim().to_string();
    rs.description = rs.description.trim().to_string();
    if rs.schema_version == 0 {
        rs.schema_version = SCHEMA_VERSION;
    }
    if rs.id.trim().is_empty() {
        rs.id = new_id();
    }
    // 清理规则里的空字段与 id
    for (i, r) in rs.rules.iter_mut().enumerate() {
        r.name = r.name.trim().to_string();
        r.target_deck = r.target_deck.trim().to_string();
        r.note = r.note.trim().to_string();
        if r.id.trim().is_empty() {
            r.id = format!("r-{}-{}", i + 1, new_id());
        }
        let m = &mut r.match_rule;
        m.deck_regex = m.deck_regex.trim().to_string();
        m.category_regex = m.category_regex.trim().to_string();
        m.question_regex = m.question_regex.trim().to_string();
        m.text_regex = m.text_regex.trim().to_string();
        m.exclude_regex = m.exclude_regex.trim().to_string();
        m.note_type_regex = m.note_type_regex.trim().to_string();
        m.tags_any = m
            .tags_any
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        m.tags_all = m
            .tags_all
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    validate_rule_set(&rs)?;
    let mut list = load_rule_sets()?;
    let now = super::now_iso();
    if let Some(pos) = list.iter().position(|x| x.id == rs.id) {
        rs.created_at = list[pos].created_at.clone();
        rs.updated_at = now;
        list[pos] = rs.clone();
    } else {
        if rs.created_at.is_empty() {
            rs.created_at = now.clone();
        }
        rs.updated_at = now;
        list.push(rs.clone());
    }
    save_rule_sets(&list)?;
    Ok(rs)
}

pub(crate) fn delete_rule_set(id: &str) -> Result<(), String> {
    let mut list = load_rule_sets()?;
    let before = list.len();
    list.retain(|x| x.id != id);
    if list.len() == before {
        return Err("方案不存在".into());
    }
    save_rule_sets(&list)
}

pub(crate) fn import_rule_set(json: &str) -> Result<RuleSet, String> {
    let raw: RuleSet = serde_json::from_str(json)
        .map_err(|e| format!("规则方案 JSON 解析失败：{e}"))?;
    let mut rs = raw;
    rs.id = new_id();
    rs.name = if rs.name.trim().is_empty() {
        "导入的方案".into()
    } else {
        format!("{}", rs.name.trim())
    };
    rs.created_at = super::now_iso();
    rs.updated_at = super::now_iso();
    validate_rule_set(&rs)?;
    let mut list = load_rule_sets()?;
    // 避免同名覆盖
    let base = rs.name.clone();
    let mut n = 2;
    while list.iter().any(|x| x.name == rs.name) {
        rs.name = format!("{} ({})", base, n);
        n += 1;
    }
    list.push(rs.clone());
    save_rule_sets(&list)?;
    Ok(rs)
}

pub(crate) fn export_rule_set(id: &str) -> Result<String, String> {
    let list = load_rule_sets()?;
    let rs = list
        .into_iter()
        .find(|x| x.id == id)
        .ok_or_else(|| "方案不存在".to_string())?;
    serde_json::to_string_pretty(&rs).map_err(|e| e.to_string())
}

pub(crate) fn import_rule_set_file(path: &str) -> Result<RuleSet, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("读取文件失败：{e}"))?;
    import_rule_set(&raw)
}

pub(crate) fn export_rule_set_file(id: &str, path: &str) -> Result<String, String> {
    let data = export_rule_set(id)?;
    fs::write(path, data).map_err(|e| format!("写入导出文件失败：{e}"))?;
    Ok(path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> RuleSet {
        let mut rs = new_rule_set("测试方案", "");
        rs.rules.push(mk_rule(
            "r1",
            "视频",
            "管个人::一人公司::AI视频",
            sample_match(Some(r"^视频"), None),
            "",
        ));
        rs
    }

    #[test]
    fn accepts_valid_rule_set() {
        assert!(validate_rule_set(&base()).is_ok());
    }

    #[test]
    fn rejects_empty_name_and_missing_positive_condition() {
        let mut rs = base();
        rs.name = "  ".into();
        assert!(validate_rule_set(&rs).unwrap_err().contains("方案名称"));
        let mut rs = base();
        rs.rules[0].match_rule = MatchRule { exclude_regex: "x".into(), ..Default::default() };
        assert!(validate_rule_set(&rs).unwrap_err().contains("至少需要一个匹配条件"));
    }

    #[test]
    fn rejects_lookaround_and_bad_target() {
        let mut rs = base();
        rs.rules[0].match_rule.category_regex = "(?=视频)视频".into();
        let err = validate_rule_set(&rs).unwrap_err();
        assert!(err.contains("正则无效") && err.contains("不支持环视/反向引用"));
        let mut rs = base();
        rs.rules[0].target_deck = "::坏牌组".into();
        assert!(validate_rule_set(&rs).unwrap_err().contains("目标牌组格式无效"));
    }

    #[test]
    fn keep_target_is_allowed() {
        let mut rs = base();
        rs.rules[0].target_deck = KEEP_TARGET.into();
        assert!(validate_rule_set(&rs).is_ok());
    }
}
