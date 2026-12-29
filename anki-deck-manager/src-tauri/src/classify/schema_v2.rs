//! 分类规则 schema v2（离线草案先行，供阶段 1 单源离线评测与后续阶段 2 生产引擎接入共用）。
//!
//! 与 v1（`MatchRule`）的关键差异：
//! - `stem_regex` 作用于 `parse_note_fields_rich` 切出的**题干主干**（去除选项区、题型前缀与尾部元信息），
//!   不会像 v1 `question_regex`（作用于 `question + "\n" + category` 且换行已折叠）那样把选项正文扫进去。
//! - `exclude_stem_regex` 只作用于题干主干，不会因为答案解析里出现某个普通词就一票否决题干命中。
//! - `source_deck_prefixes` / `exclude_deck_prefixes` 用「等于前缀或位于其子树」表达来源牌组约束，复用生产
//!   `is_protected` 的前缀判定，支持把「项目落地/平台操作/工具功能说明」显式排除或限定在特定来源轴。

use super::engine::{is_protected, RichParsedFields};
use super::rules::KEEP_TARGET;
use super::RuleDefaults;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashSet, HashSet as StdHashSet};

pub const SCHEMA_VERSION_V2: u32 = 2;

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct MatchV2 {
    #[serde(default)]
    pub stem_regex: String,
    #[serde(default)]
    pub category_regex: String,
    #[serde(default)]
    pub deck_regex: String,
    #[serde(default)]
    pub text_regex: String,
    #[serde(default)]
    pub note_type_regex: String,
    #[serde(default)]
    pub tags_any: Vec<String>,
    #[serde(default)]
    pub tags_all: Vec<String>,
    /// 排除正则：只作用于题干主干（不含选项与答案）
    #[serde(default)]
    pub exclude_stem_regex: String,
    #[serde(default)]
    pub exclude_category_regex: String,
    #[serde(default)]
    pub exclude_deck_prefixes: Vec<String>,
    /// 若非空：当前笔记所在牌组必须属于这些来源前缀之一
    #[serde(default)]
    pub source_deck_prefixes: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct RuleMetaV2 {
    /// 归属的分类轴：foundation / skill / harness / prompt / agent_core / platform / image / video / writing / project / keep_specific
    #[serde(default)]
    pub axis: String,
    /// 建议投放池：auto（建议自动迁移）或 review（建议人工确认池）；客户端仅作元数据
    #[serde(default)]
    pub pool: String,
    /// 优先级层序说明（数值越小越先匹配；实际顺序仍以 rules 数组顺序为准）
    #[serde(default)]
    pub priority_rank: i64,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RuleV2 {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub target_deck: String,
    #[serde(default, rename = "match")]
    pub match_rule: MatchV2,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub meta: RuleMetaV2,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RuleSetV2 {
    #[serde(default = "default_schema_v2")]
    pub schema_version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub defaults: RuleDefaults,
    #[serde(default)]
    pub rules: Vec<RuleV2>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

fn default_schema_v2() -> u32 {
    SCHEMA_VERSION_V2
}

fn compile_opt(pat: &str, label: &str, rule_id: &str) -> Result<Option<Regex>, String> {
    if pat.trim().is_empty() {
        return Ok(None);
    }
    Regex::new(pat)
        .map(Some)
        .map_err(|e| format!("规则 {} 的 {} 正则无效：{}（Rust 正则不支持环视/反向引用）", rule_id, label, e))
}

pub fn validate_rule_set_v2(rs: &RuleSetV2) -> Result<(), String> {
    if rs.schema_version != SCHEMA_VERSION_V2 {
        return Err(format!("schema v2 草案要求 schema_version=2，当前为 {}", rs.schema_version));
    }
    if rs.name.trim().is_empty() {
        return Err("方案名称不能为空".into());
    }
    let mut seen_ids: StdHashSet<&str> = StdHashSet::new();
    for r in &rs.rules {
        let id = r.id.trim();
        if id.is_empty() {
            return Err("存在空规则 ID".into());
        }
        if !seen_ids.insert(id) {
            return Err(format!("规则 ID 重复：{}", id));
        }
        let m = &r.match_rule;
        for (label, pat) in [
            ("stem_regex", &m.stem_regex),
            ("category_regex", &m.category_regex),
            ("deck_regex", &m.deck_regex),
            ("text_regex", &m.text_regex),
            ("note_type_regex", &m.note_type_regex),
            ("exclude_stem_regex", &m.exclude_stem_regex),
            ("exclude_category_regex", &m.exclude_category_regex),
        ] {
            if !pat.trim().is_empty() {
                compile_opt(pat, label, id)?;
            }
        }
        for t in m.tags_any.iter().chain(m.tags_all.iter()) {
            if t.trim().is_empty() {
                return Err(format!("规则 {} 的标签条件存在空标签", id));
            }
        }
        let has_positive = !m.stem_regex.trim().is_empty()
            || !m.category_regex.trim().is_empty()
            || !m.deck_regex.trim().is_empty()
            || !m.text_regex.trim().is_empty()
            || !m.note_type_regex.trim().is_empty()
            || !m.tags_any.is_empty()
            || !m.tags_all.is_empty();
        if !has_positive {
            return Err(format!("规则 {} 至少需要一个正向条件", id));
        }
        if !r.enabled {
            continue;
        }
        let tgt = r.target_deck.trim();
        if tgt.is_empty() || (tgt != KEEP_TARGET && (tgt.starts_with("::") || tgt.ends_with("::") || tgt.contains("::::"))) {
            return Err(format!("规则 {} 的目标牌组格式无效：{}", id, tgt));
        }
        // 笔记类型名高度复用（如 AGENTS.md规则治理·问答 跨多个根），禁止仅靠 note_type_regex 作为主题迁移依据
        if m.stem_regex.trim().is_empty()
            && m.category_regex.trim().is_empty()
            && m.deck_regex.trim().is_empty()
            && m.text_regex.trim().is_empty()
            && m.tags_any.is_empty()
            && m.tags_all.is_empty()
            && !m.note_type_regex.trim().is_empty()
        {
            return Err(format!("规则 {} 不能只用笔记类型名做迁移条件（类型名跨专题复用严重）", id));
        }
    }
    Ok(())
}

pub(crate) struct CompiledRuleV2 {
    pub rule: RuleV2,
    stem_re: Option<Regex>,
    cat_re: Option<Regex>,
    deck_re: Option<Regex>,
    text_re: Option<Regex>,
    nt_re: Option<Regex>,
    tags_any: Vec<String>,
    tags_all: Vec<String>,
    excl_stem_re: Option<Regex>,
    excl_cat_re: Option<Regex>,
}

impl CompiledRuleV2 {
    pub(crate) fn matches(
        &self,
        rich: &RichParsedFields,
        deck_ui: &str,
        note_type: &str,
        tags_lower: &HashSet<String>,
    ) -> bool {
        let m = &self.rule.match_rule;
        if !m.exclude_deck_prefixes.is_empty() && is_protected(deck_ui, &m.exclude_deck_prefixes) {
            return false;
        }
        if !m.source_deck_prefixes.is_empty() && !is_protected(deck_ui, &m.source_deck_prefixes) {
            return false;
        }
        if let Some(re) = &self.deck_re {
            if !re.is_match(deck_ui) {
                return false;
            }
        }
        if let Some(re) = &self.cat_re {
            if !re.is_match(&rich.clean_category) {
                return false;
            }
        }
        if let Some(re) = &self.stem_re {
            if !re.is_match(&rich.stem) {
                return false;
            }
        }
        if let Some(re) = &self.text_re {
            let full = format!("{}\n{}\n{}", rich.stem, rich.legacy.category, rich.legacy.answer);
            if !re.is_match(&full) {
                return false;
            }
        }
        if let Some(re) = &self.nt_re {
            if !re.is_match(note_type) {
                return false;
            }
        }
        if !self.tags_any.is_empty() && !self.tags_any.iter().any(|t| tags_lower.contains(t)) {
            return false;
        }
        if !self.tags_all.is_empty() && !self.tags_all.iter().all(|t| tags_lower.contains(t)) {
            return false;
        }
        if let Some(re) = &self.excl_stem_re {
            if re.is_match(&rich.stem) {
                return false;
            }
        }
        if let Some(re) = &self.excl_cat_re {
            if re.is_match(&rich.clean_category) {
                return false;
            }
        }
        true
    }
}

pub(crate) fn compile_rules_v2(rs: &RuleSetV2) -> Result<Vec<CompiledRuleV2>, String> {
    validate_rule_set_v2(rs)?;
    let mut out = Vec::new();
    for r in &rs.rules {
        if !r.enabled {
            continue;
        }
        let m = &r.match_rule;
        let id = r.id.as_str();
        out.push(CompiledRuleV2 {
            rule: r.clone(),
            stem_re: compile_opt(&m.stem_regex, "stem_regex", id)?,
            cat_re: compile_opt(&m.category_regex, "category_regex", id)?,
            deck_re: compile_opt(&m.deck_regex, "deck_regex", id)?,
            text_re: compile_opt(&m.text_regex, "text_regex", id)?,
            nt_re: compile_opt(&m.note_type_regex, "note_type_regex", id)?,
            tags_any: m.tags_any.iter().map(|t| t.to_lowercase()).collect(),
            tags_all: m.tags_all.iter().map(|t| t.to_lowercase()).collect(),
            excl_stem_re: compile_opt(&m.exclude_stem_regex, "exclude_stem_regex", id)?,
            excl_cat_re: compile_opt(&m.exclude_category_regex, "exclude_category_regex", id)?,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify::engine::parse_note_fields_rich;

    fn mk_set() -> RuleSetV2 {
        RuleSetV2 {
            schema_version: 2,
            id: "t2".into(),
            name: "t2".into(),
            description: String::new(),
            defaults: RuleDefaults::default(),
            rules: vec![RuleV2 {
                id: "r-stem".into(),
                name: "stem".into(),
                enabled: true,
                target_deck: "AI智能体::04-智能体".into(),
                match_rule: MatchV2 {
                    stem_regex: r"\bAgent\b|智能体".into(),
                    exclude_stem_regex: "User-Agent".into(),
                    ..Default::default()
                },
                note: String::new(),
                meta: RuleMetaV2 { axis: "agent_core".into(), pool: "auto".into(), priority_rank: 10, rationale: String::new() },
            }],
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[test]
    fn stem_regex_ignores_options_and_answer_veto() {
        let rs = mk_set();
        let rules = compile_rules_v2(&rs).unwrap();
        let flds = "单选题 什么是智能体的规划能力？ A. 像 Agent 一样思考 B. User-Agent 协议\x1f答案解析里提到智能体".to_string();
        let rich = parse_note_fields_rich(&flds, &["正面".into(), "背面".into()]);
        assert!(rich.has_options);
        assert!(!rich.stem.contains("User-Agent"));
        let tags: HashSet<String> = HashSet::new();
        assert!(rules[0].matches(&rich, "开发基础", "问答", &tags));
        // 选项里出现 User-Agent 不应否决题干（因为 exclude_stem_regex 只看主干）
        let flds2 = "问答题 如何设计智能体记忆？ A. User-Agent 举例 B. 向量检索".to_string();
        let rich2 = parse_note_fields_rich(&flds2, &["正面".into(), "背面".into()]);
        assert!(rules[0].matches(&rich2, "开发基础", "问答", &tags));
        // 排除词出现在题干主干本身时则不命中
        let flds3 = "HTTP 的 User-Agent 智能体标识如何设置？".to_string();
        let rich3 = parse_note_fields_rich(&flds3, &["正面".into(), "背面".into()]);
        assert!(!rules[0].matches(&rich3, "开发基础", "问答", &tags));
    }

    #[test]
    fn rejects_bare_note_type_topic_and_duplicate_ids() {
        let mut rs = mk_set();
        rs.rules[0].match_rule = MatchV2 { note_type_regex: "AGENTS.md".into(), ..Default::default() };
        assert!(validate_rule_set_v2(&rs).unwrap_err().contains("笔记类型名"));
        let mut rs2 = mk_set();
        rs2.rules.push(rs2.rules[0].clone());
        assert!(validate_rule_set_v2(&rs2).unwrap_err().contains("重复"));
        rs.schema_version = 1;
        assert!(validate_rule_set_v2(&rs).is_err());
    }

    fn v3_artifact(name: &str) -> String {
        let p = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../docs/05-测试/附件-分类规则v3-2026-12-28")
            .join(name);
        std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("读取交付包失败 {}: {e}", p.display()))
    }

    #[test]
    fn v3_envelope_sentinel_rejected_by_v1_rule_set_deserializer() {
        let raw = v3_artifact("分类规则v3-schemaV2草案-信封包装勿导入v1.14.1.json");
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert!(val["rules"].is_string(), "信封外层 rules 必须是防呆字符串");
        // v1.14.1 的 import_rule_set 直接把文件反序列化为 RuleSet；字符串 rules 必须解析失败从而拒绝导入。
        let v1: Result<crate::classify::RuleSet, _> = serde_json::from_str(&raw);
        assert!(v1.is_err(), "v2 信封不得被 v1.14.1 当成普通 RuleSet 导入");
        let v2: RuleSetV2 = serde_json::from_value(val["rule_set"].clone()).unwrap();
        validate_rule_set_v2(&v2).unwrap();
        assert!(compile_rules_v2(&v2).is_ok());
    }

    #[test]
    fn v3_deliverable_v1_package_validates_with_expected_pool_gates() {
        let raw = v3_artifact("分类方案-精准归类v3-可导入v1.14.1.json");
        let rs: crate::classify::RuleSet = serde_json::from_str(&raw).unwrap();
        crate::classify::rules::validate_rule_set(&rs).unwrap();
        assert_eq!(rs.schema_version, 1);
        let ids: HashSet<&str> = rs.rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids.len(), rs.rules.len(), "规则 ID 必须唯一");
        let enabled = rs.rules.iter().filter(|r| r.enabled).count();
        let disabled_review = rs.rules.iter().filter(|r| !r.enabled && r.id.starts_with("v3-rev-")).count();
        assert_eq!(enabled, 11, "auto 规则应为 11 条启用");
        assert_eq!(disabled_review, 6, "review 规则应为 6 条默认停用");
        assert!(rs.rules.iter().all(|r| r.enabled || r.id.starts_with("v3-rev-")));
    }

    #[test]
    fn v3_deliverable_v2_and_v1_rule_ids_align() {
        let v1: crate::classify::RuleSet = serde_json::from_str(&v3_artifact("分类方案-精准归类v3-可导入v1.14.1.json")).unwrap();
        let env: serde_json::Value = serde_json::from_str(&v3_artifact("分类规则v3-schemaV2草案-信封包装勿导入v1.14.1.json")).unwrap();
        let v2: RuleSetV2 = serde_json::from_value(env["rule_set"].clone()).unwrap();
        assert_eq!(v2.schema_version, 2);
        let ids_v1: Vec<&str> = v1.rules.iter().map(|r| r.id.as_str()).collect();
        let ids_v2: Vec<&str> = v2.rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids_v1, ids_v2, "v1 包与 v2 草案规则 ID 与顺序必须一一对应");
        for (a, b) in v1.rules.iter().zip(v2.rules.iter()) {
            assert_eq!(a.enabled, b.enabled, "规则 {} enabled 状态应对齐", a.id);
            assert_eq!(a.target_deck, b.target_deck, "规则 {} 目标牌组应对齐", a.id);
        }
    }
}
