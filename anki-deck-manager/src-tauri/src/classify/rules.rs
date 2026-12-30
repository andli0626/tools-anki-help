//! 分类调整：规则方案校验、持久化与内置模板。

use super::{ClassifyConfig, MatchRule, Rule, RuleDefaults, RuleMeta, RuleSet};
use crate::anki;
use regex::Regex;
use std::fs;
use std::path::PathBuf;

pub(crate) const KEEP_TARGET: &str = "__keep__";
const SCHEMA_VERSION: u32 = 2;

pub(crate) fn classify_dir() -> PathBuf {
    anki::settings_dir().join("classify")
}

fn rule_sets_path() -> PathBuf {
    classify_dir().join("rule_sets.json")
}

fn config_path() -> PathBuf {
    classify_dir().join("config.json")
}

/// 读取分类调整配置（不存在或损坏时回退默认：不重新分类历史笔记）。
pub(crate) fn load_config() -> Result<ClassifyConfig, String> {
    let p = config_path();
    if !p.exists() {
        return Ok(ClassifyConfig::default());
    }
    let raw = match fs::read_to_string(&p) {
        Ok(s) => s,
        Err(_) => return Ok(ClassifyConfig::default()),
    };
    if raw.trim().is_empty() {
        return Ok(ClassifyConfig::default());
    }
    Ok(serde_json::from_str(&raw).unwrap_or_default())
}

pub(crate) fn save_config(cfg: ClassifyConfig) -> Result<ClassifyConfig, String> {
    let dir = classify_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败：{e}"))?;
    let data = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    let tmp = dir.join("config.json.tmp");
    fs::write(&tmp, data).map_err(|e| format!("写入配置失败：{e}"))?;
    fs::rename(&tmp, config_path()).map_err(|e| format!("保存配置失败：{e}"))?;
    Ok(cfg)
}

pub(crate) const BUILTIN_V2_ID: &str = "builtin-v2";
pub(crate) const BUILTIN_V3_ID: &str = "builtin-v3";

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
    let fields: [(&str, &str); 9] = [
        ("牌组", &m.deck_regex),
        ("分类", &m.category_regex),
        ("题干", &m.question_regex),
        ("题干主干", &m.stem_regex),
        ("正文", &m.text_regex),
        ("排除", &m.exclude_regex),
        ("题干主干排除", &m.exclude_stem_regex),
        ("分类排除", &m.exclude_category_regex),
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
    for t in m.stem_terms_any.iter().chain(m.stem_context_all.iter()).chain(m.exclude_stem_terms.iter()) {
        if t.trim().is_empty() {
            return Err(format!("规则「{}」的关键词条件里存在空关键词", rule_name));
        }
    }
    let scope = m.exclude_regex_scope.trim();
    if !scope.is_empty() && !matches!(scope, "full" | "stem" | "category" | "answer" | "options") {
        return Err(format!("规则「{}」的排除作用域无效：{}（可选 full/stem/category/answer/options）", rule_name, scope));
    }
    let has_positive = !m.deck_regex.trim().is_empty()
        || !m.category_regex.trim().is_empty()
        || !m.question_regex.trim().is_empty()
        || !m.stem_regex.trim().is_empty()
        || !m.text_regex.trim().is_empty()
        || !m.note_type_regex.trim().is_empty()
        || !m.tags_any.is_empty()
        || !m.tags_all.is_empty()
        || !m.stem_terms_any.is_empty()
        || !m.stem_context_all.is_empty();
    if !has_positive {
        return Err(format!("规则「{}」至少需要一个匹配条件（排除正则不算条件）", rule_name));
    }
    // schema v2 结构校验：禁止仅凭笔记类型正向匹配（笔记类型几乎无区分度，易造成大面积误迁）
    let only_note_type = !m.note_type_regex.trim().is_empty()
        && m.deck_regex.trim().is_empty()
        && m.category_regex.trim().is_empty()
        && m.question_regex.trim().is_empty()
        && m.stem_regex.trim().is_empty()
        && m.text_regex.trim().is_empty()
        && m.tags_any.is_empty()
        && m.tags_all.is_empty()
        && m.stem_terms_any.is_empty()
        && m.stem_context_all.is_empty();
    if only_note_type {
        return Err(format!("规则「{}」不能只用「笔记类型」作为唯一正向条件（缺少区分度，易误迁）", rule_name));
    }
    Ok(())
}

pub(crate) fn validate_rule_meta(meta: &RuleMeta, rule_name: &str) -> Result<(), String> {
    let p = meta.pool.trim();
    if !p.is_empty() && p != "auto" && p != "review" {
        return Err(format!("规则「{}」的池标记无效：{}（可选 auto/review）", rule_name, p));
    }
    Ok(())
}

/// 规则包内容摘要（用于 scan_cache 失效判定：规则内容/顺序/启用状态任一变化都会变化）。
pub(crate) fn rule_pack_hash(rs: &RuleSet) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    // 序列化整个方案（含 defaults、规则顺序、enabled、match、meta）
    let v = serde_json::to_vec(rs).unwrap_or_default();
    h.update(&v);
    h.update(super::engine::PARSER_VERSION.as_bytes());
    format!("{:x}", h.finalize())
}

pub(crate) fn rule_set_version(rs: &RuleSet) -> String {
    let h = rule_pack_hash(rs);
    format!("{}:{}", rs.id.chars().take(16).collect::<String>(), &h[..12])
}

pub(crate) fn validate_rule_set(rs: &RuleSet) -> Result<(), String> {
    if rs.schema_version > SCHEMA_VERSION {
        return Err(format!(
            "规则方案 schema_version={} 高于当前客户端支持的版本 {}；为避免新匹配字段被忽略后退化成宽泛匹配，已拒绝加载",
            rs.schema_version, SCHEMA_VERSION
        ));
    }
    if rs.name.trim().is_empty() {
        return Err("方案名称不能为空".into());
    }
    let mut seen_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for r in &rs.rules {
        if !r.id.trim().is_empty() && !seen_ids.insert(r.id.trim()) {
            return Err(format!("规则 ID 重复：{}（规则 ID 必须唯一，否则统计与台账定位会串号）", r.id));
        }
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
        validate_rule_meta(&r.meta, name)?;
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
        meta: RuleMeta::default(),
    }
}

fn sample_match(cat: Option<&str>, q: Option<&str>) -> MatchRule {
    MatchRule {
        category_regex: cat.unwrap_or("").to_string(),
        question_regex: q.unwrap_or("").to_string(),
        ..Default::default()
    }
}

/// 内置「精准归类 v2（抽样校准）」：经 248,927 条历史笔记抽样判读校准，
/// 与示例方案相比：题干行锚定（\A[^\n]*?）、边界约束（Agent/智能体/技能包/扣子/网文等）、
/// 排除项细分、默认保护专题牌组；目标牌组均为用户库内既有牌组，不存在时会被报告为缺失目标而不会新建。
pub(crate) fn builtin_v2_rule_set() -> RuleSet {
    let mut rs = new_rule_set(
        "精准归类 v2（抽样校准）",
        r"经随机抽样校准的归类方案：保护已归属专题牌组；按「视频→生图→写作→Skills→Harness→提示词→智能体」顺序匹配；匹配锚定题干行（\A[^\n]*?）以避开答案正文与「分类/生成/来源」元信息尾部；去掉裸词并加排除项。",
    );
    rs.id = BUILTIN_V2_ID.into();
    rs.schema_version = 1; // 与 docs/04-开发/分类方案-精准归类v2-2026-12-27.json 保持一致（v1 语义）
    rs.created_at = "2026-12-27 22:00:00".into();
    rs.updated_at = "2026-12-27 22:20:00".into();
    rs.defaults = RuleDefaults {
        protected_deck_prefixes: vec![
            "AI 智能工程师".into(),
            "管团队::AI工具".into(),
            "管团队::AI Native".into(),
            "管个人::一人公司::AI视频".into(),
            "管个人::一人公司::AI生图".into(),
            "管个人::一人公司::AI写作".into(),
            "管个人::一人公司::AI建模".into(),
            "关注项目".into(),
            "业务专家".into(),
            "解决方案".into(),
            "管个人::NAS".into(),
        ],
        keep_unmatched: false,
    };
    rs.rules = vec![
        mk_rule(
            "v2-keep-basic",
            "保留：AI 基础名词",
            KEEP_TARGET,
            MatchRule {
                category_regex: r"^(AI 基础名词|大模型通识|常用大模型|大模型模态|大模型能力)".into(),
                ..Default::default()
            },
            "基础概念留在原牌组",
        ),
        mk_rule(
            "v2-video",
            "AI 视频 / 短剧 / 漫剧 / 数字人口播",
            "管个人::一人公司::AI视频",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:AI\s*视频|视频生成|图生视频|文生视频|首尾帧|AI\s*短剧|短剧|漫剧|分镜|剪映|Seedance|可灵|Runway|Sora|Veo|数字人(?:视频|口播|直播|形象))".into(),
                exclude_regex: r"短剧辅助|刷短剧|短剧广告|AI 数字人支撑|Architecture\s*Runway".into(),
                ..Default::default()
            },
            "去掉裸 AI数字人/即梦/TTS/配音/字幕；排除短剧辅助App、刷短剧等非专题语境",
        ),
        mk_rule(
            "v2-image",
            "AI 生图 / 配图 / 海报",
            "管个人::一人公司::AI生图",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:AI\s*生图|文生图|图生图|Midjourney|Stable\s*Diffusion|SDXL|Nano\s*Banana|Seedream|GPT\s*Image|DALL-?E|ComfyUI|生图提示词|出图提示词|海报提示词|海报配图|生图流水线)".into(),
                exclude_regex: r"Midjourney\s*(?:这|的)?(?:个)?公司|公司甚至只有".into(),
                ..Default::default()
            },
            "排除把 Midjourney 当公司规模案例的题",
        ),
        mk_rule(
            "v2-writing",
            "AI 写作 / 公文 / 文案",
            "管个人::一人公司::AI写作",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:AI\s*写作|写作实操|公文写作|公文(?:起草|生成|模板|格式)|去\s*AI\s*味|(?:[^互联内]|^)网文|小说写作|爆款文案|公众号(?:写作|文案|爆文)|文案(?:写作|生成|改写)|讲话稿(?:怎么写|写作|结构|模板)|述职报告(?:怎么|写作|结构|模板))".into(),
                exclude_regex: r"AI写作课|小说写作课".into(),
                ..Default::default()
            },
            "去掉裸 述职报告/讲话稿/小说/润色/扩写，修「内网文档/互联网文化」被 网文 误命中",
        ),
        mk_rule(
            "v2-skill",
            "Skills / 技能包",
            "AI 智能工程师::02-Skills",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:SOUL\.md|SKILL\.md|(?:Claude|Agent|Codex|Cursor|TRAE|OpenCode)\s*Skills?|技能包(?:[^含括]|$)|技能(?:装配|设计|开发|体系|复用|编排|编写|沉淀|目录)|渐进式披露|Superpowers)".into(),
                ..Default::default()
            },
            "技能包 不再命中「技能包含」；新增 按需加载",
        ),
        mk_rule(
            "v2-harness",
            "Harness / 上下文工程",
            "AI 智能工程师::03-Harness",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:(?i:harness)|上下文工程|Context\s*Engineering|上下文压缩|上下文管理|上下文溢出|提示词缓存|Prompt\s*Cach|记忆文件|context\s*rot|CLAUDE\.md|AGENTS\.md)".into(),
                exclude_regex: r"工具还是工作台|该选谁|Agent\s*选型".into(),
                ..Default::default()
            },
            "harness 用局部不区分大小写；去掉裸 上下文窗口（模型规格题不再误入）；补 CLAUDE.md/AGENTS.md",
        ),
        mk_rule(
            "v2-prompt",
            "提示词工程",
            "AI 智能工程师::01-提示词",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:提示词工程(?:[^师]|$)|Prompt\s*Engineering|系统提示词|System\s*Prompt|提示词模板|提示词框架|结构化提示词|提示词(?:设计|写法|编写|优化|技巧|公式)|Few-?shot|少样本提示|思维链(?:提示|模板|示例)|(?:角色设定|角色扮演|人设).{0,10}(?:提示词|Prompt)|(?:提示词|Prompt).{0,10}(?:角色设定|角色扮演|人设))".into(),
                ..Default::default()
            },
            "提示词工程 不再命中「提示词工程师」；角色设定仅在题干出现才算",
        ),
        mk_rule(
            "v2-agent",
            "智能体 / MCP / 多智能体 / Agent 工作流",
            "AI 智能工程师::04-智能体",
            MatchRule {
                question_regex: r"\A[^\n]*?(?:智能体(?:[^系]|$)|(?:^|[^A-Za-z])Agent(?:[^A-Za-z]|$)|MCP|模型上下文协议|多\s*Agent|Subagent|子代理|子智能体|数字员工|工具调用|Tool\s*(?:Calling|Use)|Function\s*Calling|ReAct|ReACT|Dify|Coze|(?:^|[^缝])扣子|n8n|LangChain|LangGraph|AutoGen|CrewAI|MetaGPT|OpenHands|A2A|(?:AI|Agent|LLM|大模型|RAG)[^\n]{0,6}工作流|工作流[^\n]{0,6}(?:Agent|智能体|LLM|大模型|Dify|Coze|n8n|编排))".into(),
                exclude_regex: r"(?i:User-?Agent|UserAgent|getAllAgent|JavaAgent|Agentic\s*Mode|AgentUsers)".into(),
                ..Default::default()
            },
            "去掉裸 工作流 与 Agent 子串；工作流需带 AI 语境",
        ),
    ];
    rs
}

/// 内置「精准归类 v3.1（精度优先校准）」：
/// 依据独立留出集实测精度与当前库牌组树校准——低精度规则（agent-core/video/writing）保持启用扫描
/// 但归入 review 复核池（默认不勾选），auto 仅保留高置信规则并做 LLMWiki/RAG 子牌组分流；
/// 保护当前 AI Native、AI认知、软技能与既有专题子牌组。描述中的计数由规则实时计算，避免口径漂移。
pub(crate) fn builtin_v3_rule_set() -> RuleSet {
    let raw = include_str!("assets/builtin_v3.json");
    let mut rs: RuleSet = serde_json::from_str(raw).expect("内置 v3 规则资产解析失败");
    rs.id = BUILTIN_V3_ID.into();
    rs.name = "精准归类 v3.1（精度优先校准）".into();
    rs.description = builtin_v3_description(&rs);
    rs.schema_version = 2;
    rs
}

fn builtin_v3_description(rs: &RuleSet) -> String {
    let auto_move = rs.rules.iter().filter(|r| r.enabled && r.meta.pool != "review" && r.target_deck != KEEP_TARGET).count();
    let review_on = rs.rules.iter().filter(|r| r.enabled && r.meta.pool == "review").count();
    let review_off = rs.rules.iter().filter(|r| !r.enabled).count();
    format!(
        "精度优先校准（v3.1）：{auto_move} 条高置信规则进 auto 自动池（默认勾选）；{review_on} 条中低置信规则启用扫描但进 review 复核池（默认不勾选）；{review_off} 条边界规则默认停用；保护 {} 个当前专题前缀（含 AI Native、AI认知等）；LLMWiki/RAG 分流至既有子牌组。",
        rs.defaults.protected_deck_prefixes.len()
    )
}

/// 首次启动时写入三套方案：空白方案、精准归类 v2（抽样校准）、示例方案。
fn builtin_rule_sets() -> Vec<RuleSet> {
    let mut blank = new_rule_set("空白方案", "从零编写规则：添加规则后填写匹配条件与目标牌组。");
    blank.id = "builtin-blank".into();

    let mut demo = new_rule_set(
        "示例：按分类前缀与专题关键词归类",
        "示例方案：优先用「分类前缀」匹配，再用题干关键词兜底；目标牌组请按自己的库调整。",
    );
    demo.id = "builtin-example".into();
    demo.schema_version = 1;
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
            "AI 智能工程师::01-提示词",
            sample_match(
                None,
                Some(r"(提示词工程|Prompt\s*Engineering|系统提示词|System\s*Prompt|提示词模板|提示词技巧|结构化提示词|提示词设计|提示词写法|Few-?shot|思维链|角色设定)"),
            ),
            "注意放在生图/视频规则之后，避免抢走专题提示词",
        ),
        mk_rule(
            "ex-skill",
            "Skills / 技能包",
            "AI 智能工程师::02-Skills",
            sample_match(None, Some(r"(SOUL\.md|SKILL\.md|Claude\s*Skills?|Agent\s*Skills?|技能装配|技能设计|技能开发|技能包|技能体系|技能复用|技能编排)")),
            "",
        ),
        mk_rule(
            "ex-harness",
            "Harness / 上下文工程",
            "AI 智能工程师::03-Harness",
            sample_match(None, Some(r"(Harness|上下文工程|Context\s*Engineering|上下文窗口|上下文压缩|上下文管理|提示词缓存|Prompt\s*Cach|上下文溢出|记忆文件)")),
            "",
        ),
        mk_rule(
            "ex-agent",
            "智能体 / 工作流",
            "AI 智能工程师::04-智能体",
            sample_match(None, Some(r"(智能体|Agent|MCP|扣子|Coze|Dify|n8n|多智能体|Subagent|数字员工|工具调用|Tool\s*Calling|工作流)")),
            "",
        ),
    ];
    let mut v2 = builtin_v2_rule_set();
    v2.schema_version = 1;
    vec![blank, v2, builtin_v3_rule_set(), demo]
}

/// 牌组名改名映射：`name` 等于 `old` 或在 `old::` 子树下时，改写为 `new` 对应名称；否则返回 None。
pub(crate) fn remap_deck_prefix(name: &str, old: &str, new: &str) -> Option<String> {
    let name = name.trim();
    let old = old.trim().trim_end_matches("::");
    let new = new.trim().trim_end_matches("::");
    if name.is_empty() || old.is_empty() || new.is_empty() || old == new {
        return None;
    }
    if name == old {
        return Some(new.to_string());
    }
    name.strip_prefix(&format!("{old}::"))
        .map(|suffix| format!("{new}::{suffix}"))
}

/// 把规则方案里引用旧牌组前缀的目标牌组 / 保护前缀 / 来源与排除前缀改写为新名，返回改动处数。
pub(crate) fn apply_deck_rename_to_rule_set(rs: &mut RuleSet, old: &str, new: &str) -> usize {
    let mut changed = 0usize;
    for p in rs.defaults.protected_deck_prefixes.iter_mut() {
        if let Some(n) = remap_deck_prefix(p, old, new) {
            if n != *p {
                *p = n;
                changed += 1;
            }
        }
    }
    for r in rs.rules.iter_mut() {
        let t = r.target_deck.trim();
        if t != KEEP_TARGET {
            if let Some(n) = remap_deck_prefix(t, old, new) {
                if n != t {
                    r.target_deck = n;
                    changed += 1;
                }
            }
        }
        for p in r.match_rule.exclude_deck_prefixes.iter_mut() {
            if let Some(n) = remap_deck_prefix(p, old, new) {
                if n != *p {
                    *p = n;
                    changed += 1;
                }
            }
        }
        for p in r.match_rule.source_deck_prefixes.iter_mut() {
            if let Some(n) = remap_deck_prefix(p, old, new) {
                if n != *p {
                    *p = n;
                    changed += 1;
                }
            }
        }
    }
    changed
}

/// 牌组改名/挂载/整组合并成功后，同步已保存的所有规则方案（内置副本与用户自建方案一并修正），
/// 避免方案里残留旧牌组名导致扫描报「缺失目标牌组」或保护前缀失效。
pub(crate) fn remap_saved_rule_sets(old: &str, new: &str) -> Result<usize, String> {
    let mut list = load_rule_sets()?;
    let mut total = 0usize;
    let now = super::now_iso();
    for rs in list.iter_mut() {
        let n = apply_deck_rename_to_rule_set(rs, old, new);
        if n > 0 {
            rs.updated_at = now.clone();
            total += n;
        }
    }
    if total > 0 {
        save_rule_sets(&list)?;
    }
    Ok(total)
}

/// 官方内置方案里最后一次已知的牌组改名（旧名 → 当前库中的新名）。
/// 用于把用户本地尚未改动过的旧内置副本自动升级为新版官方方案。
const LAST_KNOWN_DECK_RENAME: (&str, &str) = ("AI智能体", "AI 智能工程师");

fn rule_set_content_value(rs: &RuleSet) -> serde_json::Value {
    serde_json::to_value((&rs.defaults, &rs.rules)).unwrap_or(serde_json::Value::Null)
}

/// 12-28 版官方 v3（`AI 智能工程师` 命名）内容，用于识别「未改动过的上一代官方副本」并无损升级。
fn previous_official_v3_rule_set() -> RuleSet {
    let raw = include_str!("assets/builtin_v3_prev_20261228.json");
    let mut rs: RuleSet = serde_json::from_str(raw).expect("上一代内置 v3 规则资产解析失败");
    rs.id = BUILTIN_V3_ID.into();
    rs.name = "精准归类 v3（官方校准版）".into();
    rs.schema_version = 2;
    rs
}

/// 上一代官方 v3 再叠加旧牌组名 `AI智能体` 的变体。
fn legacy_builtin_v3_rule_set() -> RuleSet {
    let mut rs = previous_official_v3_rule_set();
    apply_deck_rename_to_rule_set(&mut rs, LAST_KNOWN_DECK_RENAME.1, LAST_KNOWN_DECK_RENAME.0);
    rs
}

fn legacy_builtin_v2_rule_set() -> RuleSet {
    let mut rs = builtin_v2_rule_set();
    apply_deck_rename_to_rule_set(&mut rs, LAST_KNOWN_DECK_RENAME.1, LAST_KNOWN_DECK_RENAME.0);
    rs
}

/// 内置方案自动升级：本地保存的内置副本若与旧版官方内容完全一致（用户未改动），
/// 则替换为新版官方内容（仅内容，不改用户自建方案）。
fn upgrade_untouched_builtin(list: &mut [RuleSet]) -> bool {
    let mut changed = false;
    for rs in list.iter_mut() {
        if rs.id != BUILTIN_V2_ID && rs.id != BUILTIN_V3_ID {
            continue;
        }
        let official = if rs.id == BUILTIN_V3_ID { builtin_v3_rule_set() } else { builtin_v2_rule_set() };
        let official_val = rule_set_content_value(&official);
        let cur = rule_set_content_value(rs);
        if cur == official_val {
            continue;
        }
        // 所有历史未改动官方副本的判定集合：只升级「内容与已知官方旧版完全一致」的副本，绝不覆盖用户改过的方案。
        let known_untouched: Vec<RuleSet> = if rs.id == BUILTIN_V3_ID {
            vec![previous_official_v3_rule_set(), legacy_builtin_v3_rule_set()]
        } else {
            vec![legacy_builtin_v2_rule_set()]
        };
        if known_untouched.iter().any(|k| rule_set_content_value(k) == cur) {
            let id = rs.id.clone();
            let created = rs.created_at.clone();
            *rs = official;
            rs.id = id;
            rs.created_at = created;
            changed = true;
        }
    }
    changed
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
    let mut changed = false;
    for rs in list.iter_mut() {
        if rs.schema_version == 0 {
            // 旧方案没有 schema_version 字段：按 v1 语义处理，避免悄悄改变既有规则的匹配口径
            rs.schema_version = 1;
            changed = true;
        }
    }
    // 老版本配置里没有内置 v2 / v3 方案时自动补入（保留用户已有方案不动）
    if !list.iter().any(|x| x.id == BUILTIN_V2_ID) {
        let mut v2 = builtin_v2_rule_set();
        v2.schema_version = 1;
        list.push(v2);
        changed = true;
    }
    if !list.iter().any(|x| x.id == BUILTIN_V3_ID) {
        list.push(builtin_v3_rule_set());
        changed = true;
    }
    // 旧版官方内置副本（未改动）自动升级到当前官方版
    if upgrade_untouched_builtin(&mut list) {
        changed = true;
    }
    if changed {
        save_rule_sets(&list)?;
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

/// 恢复指定内置方案为官方校准版（只替换该内置方案，不动用户自建方案）。
pub(crate) fn restore_builtin(id: &str) -> Result<RuleSet, String> {
    let official = match id {
        BUILTIN_V3_ID => builtin_v3_rule_set(),
        BUILTIN_V2_ID => {
            let mut v2 = builtin_v2_rule_set();
            v2.schema_version = 1;
            v2
        }
        _ => return Err(format!("不支持恢复的方案：{id}（仅支持内置 v2 / v3）")),
    };
    let mut list = load_rule_sets()?;
    if let Some(pos) = list.iter().position(|x| x.id == id) {
        list[pos] = official.clone();
    } else {
        list.push(official.clone());
    }
    save_rule_sets(&list)?;
    Ok(official)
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
        m.stem_regex = m.stem_regex.trim().to_string();
        m.exclude_stem_regex = m.exclude_stem_regex.trim().to_string();
        m.exclude_category_regex = m.exclude_category_regex.trim().to_string();
        m.exclude_regex_scope = m.exclude_regex_scope.trim().to_lowercase();
        m.exclude_deck_prefixes = m.exclude_deck_prefixes.iter().map(|s| s.trim().trim_end_matches("::").to_string()).filter(|s| !s.is_empty()).collect();
        m.source_deck_prefixes = m.source_deck_prefixes.iter().map(|s| s.trim().trim_end_matches("::").to_string()).filter(|s| !s.is_empty()).collect();
        m.stem_terms_any = m.stem_terms_any.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        m.stem_context_all = m.stem_context_all.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        m.exclude_stem_terms = m.exclude_stem_terms.iter().map(|s| s.trim().trim_start_matches('-').to_string()).filter(|s| !s.is_empty()).collect();
        r.meta.axis = r.meta.axis.trim().to_string();
        r.meta.pool = r.meta.pool.trim().to_lowercase();
        if r.meta.pool.is_empty() { r.meta.pool = "auto".into(); }
        r.meta.rationale = r.meta.rationale.trim().to_string();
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
    let value: serde_json::Value = serde_json::from_str(json)
        .map_err(|e| format!("规则方案 JSON 解析失败：{e}"))?;
    // 兼容 schema v2 信封包（外层 rules 为哨兵字符串，内层 rule_set 才是方案）；直接 serde 反序列化仍会拒绝信封，防误导入。
    let inner = if value.get("rules").map(|v| v.is_string()).unwrap_or(false)
        && value.get("rule_set").map(|v| v.is_object()).unwrap_or(false)
    {
        value.get("rule_set").cloned().unwrap_or(value)
    } else {
        value
    };
    let raw: RuleSet = serde_json::from_value(inner)
        .map_err(|e| format!("规则方案 JSON 解析失败：{e}"))?;
    let mut rs = raw;
    if rs.schema_version == 0 {
        rs.schema_version = 1;
    }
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

    #[test]
    fn rejects_future_schema_version_and_duplicate_rule_ids() {
        let mut rs = base();
        rs.schema_version = SCHEMA_VERSION + 1;
        assert!(validate_rule_set(&rs).unwrap_err().contains("schema_version"));
        let mut rs2 = base();
        let dup = rs2.rules[0].clone();
        rs2.rules.push(dup);
        assert!(validate_rule_set(&rs2).unwrap_err().contains("规则 ID 重复"));
    }

    #[test]
    fn builtin_v2_is_valid_and_compiles_every_pattern() {
        let v2 = builtin_v2_rule_set();
        assert_eq!(v2.id, BUILTIN_V2_ID);
        assert_eq!(v2.rules.len(), 8);
        assert!(validate_rule_set(&v2).is_ok(), "{:?}", validate_rule_set(&v2));
        for r in &v2.rules {
            let m = &r.match_rule;
            for pat in [&m.deck_regex, &m.category_regex, &m.question_regex, &m.text_regex, &m.exclude_regex, &m.note_type_regex] {
                if !pat.is_empty() {
                    assert!(Regex::new(pat).is_ok(), "{} 正则无法编译：{}", r.id, pat);
                }
            }
        }
        assert_eq!(v2.defaults.protected_deck_prefixes.len(), 11);
        // 与校准 JSON 的 defaults 保持一致（仅元信息，不影响引擎行为）
        assert!(!v2.defaults.keep_unmatched);
        // 内置默认值修正：RuleDefaults::default() 应保持 keep_unmatched = true
        assert!(RuleDefaults::default().keep_unmatched);
    }

    /// 内置 v2 必须与 docs 里的校准方案 JSON 完全一致（除 id 固定为 builtin-v2 外），
    /// 防止两边漂移：改规则时先改 JSON 再用脚本重新生成内置函数。
    #[test]
    fn builtin_v2_matches_calibrated_json_export() {
        let raw = include_str!("../../../docs/04-开发/分类方案-精准归类v2-2026-12-27.json");
        let j: RuleSet = serde_json::from_str(raw).expect("校准 JSON 反序列化失败");
        let b = builtin_v2_rule_set();
        assert_eq!(b.id, BUILTIN_V2_ID);
        assert_eq!(b.schema_version, j.schema_version);
        assert_eq!(b.name, j.name);
        assert_eq!(b.description, j.description);
        assert_eq!(b.created_at, j.created_at);
        assert_eq!(b.updated_at, j.updated_at);
        assert_eq!(b.defaults.protected_deck_prefixes, j.defaults.protected_deck_prefixes);
        assert_eq!(b.defaults.keep_unmatched, j.defaults.keep_unmatched);
        assert_eq!(b.rules.len(), j.rules.len());
        for (x, y) in b.rules.iter().zip(j.rules.iter()) {
            assert_eq!((&x.id, &x.name, x.enabled, &x.target_deck, &x.note), (&y.id, &y.name, y.enabled, &y.target_deck, &y.note));
            let (a, c) = (&x.match_rule, &y.match_rule);
            assert_eq!(
                (&a.deck_regex, &a.category_regex, &a.question_regex, &a.text_regex, &a.exclude_regex, &a.note_type_regex, &a.tags_any, &a.tags_all),
                (&c.deck_regex, &c.category_regex, &c.question_regex, &c.text_regex, &c.exclude_regex, &c.note_type_regex, &c.tags_any, &c.tags_all),
                "规则 {} 与校准 JSON 不一致",
                x.id
            );
        }
    }

    #[test]
    fn old_config_without_v2_gets_builtin_v2_appended() {
        // 已有配置（只有 blank + example）→ 自动补入 builtin-v2，保留原方案不动
        let dir = std::env::temp_dir().join(format!(
            "ankihub-rules-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("classify")).unwrap();
        let mut old = vec![
            new_rule_set("空白方案", ""),
            new_rule_set("示例：按分类前缀与专题关键词归类", ""),
        ];
        old[0].id = "builtin-blank".into();
        old[1].id = "builtin-example".into();
        old[1].rules.push(mk_rule("mine", "用户自己的规则", "某牌组", sample_match(None, Some("x")), ""));
        let raw = serde_json::to_string_pretty(&old).unwrap();
        std::fs::write(dir.join("classify").join("rule_sets.json"), raw).unwrap();

        let _env_guard = crate::classify::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANKIHUB_SETTINGS_DIR").ok();
        std::env::set_var("ANKIHUB_SETTINGS_DIR", &dir);
        let loaded = load_rule_sets().unwrap();
        // 还原环境变量
        match prev {
            Some(v) => std::env::set_var("ANKIHUB_SETTINGS_DIR", v),
            None => std::env::remove_var("ANKIHUB_SETTINGS_DIR"),
        }
        assert_eq!(loaded.len(), 4);
        assert!(loaded.iter().any(|x| x.id == BUILTIN_V2_ID));
        assert!(loaded.iter().any(|x| x.id == BUILTIN_V3_ID));
        // 用户方案内容原样保留
        let mine = loaded.iter().find(|x| x.id == "builtin-example").unwrap();
        assert!(mine.rules.iter().any(|r| r.id == "mine"));
        // 落盘后再读不会重复追加
        let disk: Vec<RuleSet> =
            serde_json::from_str(&std::fs::read_to_string(dir.join("classify").join("rule_sets.json")).unwrap()).unwrap();
        assert_eq!(disk.iter().filter(|x| x.id == BUILTIN_V2_ID).count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn builtin_list_contains_v2_and_templates() {
        let list = builtin_rule_sets();
        assert_eq!(list.len(), 4);
        assert_eq!(list[0].id, "builtin-blank");
        assert_eq!(list[1].id, BUILTIN_V2_ID);
        assert_eq!(list[2].id, BUILTIN_V3_ID);
        assert_eq!(list[3].id, "builtin-example");
    }

    #[test]
    fn v2_rules_hit_expected_and_reject_false_positives() {
        let v2 = builtin_v2_rule_set();
        let re = |id: &str, field: &str| -> Regex {
            let r = v2.rules.iter().find(|x| x.id == id).unwrap();
            let pat = match field {
                "q" => &r.match_rule.question_regex,
                "ex" => &r.match_rule.exclude_regex,
                "c" => &r.match_rule.category_regex,
                _ => unreachable!(),
            };
            Regex::new(pat).unwrap()
        };
        // 命中
        assert!(re("v2-agent", "q").is_match("LangChain 的 Agent 如何工作？"));
        assert!(re("v2-agent", "q").is_match("什么是智能体？"));
        assert!(re("v2-skill", "q").is_match("Claude Skills 怎么用？"));
        assert!(re("v2-harness", "q").is_match("Harness 是什么？"));
        assert!(re("v2-harness", "q").is_match("什么是 HARNESS 工程？"));
        // 误命中防护
        assert!(!re("v2-agent", "q").is_match("getAllAgent 方法怎么实现？"));
        // User-Agent 由边界命中但会被 exclude 拦下（引擎里 exclude 命中即跳过本规则）
        let ua = "HTTP 请求头 User-Agent 怎么设置？";
        assert!(re("v2-agent", "q").is_match(ua) && re("v2-agent", "ex").is_match(ua));
        assert!(!re("v2-agent", "q").is_match("智能体系怎么梳理？"));
        assert!(!re("v2-skill", "q").is_match("技能包含哪些？"));
        assert!(!re("v2-writing", "q").is_match("互联网上的内容怎么写？"));
        assert!(re("v2-agent", "ex").is_match("User-Agent 是什么？"));
        assert!(re("v2-video", "ex").is_match("Architecture Runway 怎么用？"));
        // 题干行锚定：关键词只出现在第二行（答案区）不命中
        assert!(!re("v2-agent", "q").is_match("这个方案怎么写？\n答案里提到 Agent"));
        // 保留规则
        assert!(re("v2-keep-basic", "c").is_match("大模型通识"));
            }

    fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ankihub-rules-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(dir.join("classify")).unwrap();
        dir
    }

    #[test]
    fn builtin_targets_use_current_deck_names() {
        for rs in [builtin_v2_rule_set(), builtin_v3_rule_set()] {
            for p in &rs.defaults.protected_deck_prefixes {
                assert!(!p.contains("AI智能体"), "内置保护前缀仍包含旧牌组名：{p}");
            }
            for r in &rs.rules {
                assert!(!r.target_deck.contains("AI智能体"), "内置规则目标仍包含旧牌组名：{} → {}", r.id, r.target_deck);
            }
            assert!(rs.defaults.protected_deck_prefixes.iter().any(|p| p == "AI 智能工程师"));
        }
    }

    #[test]
    fn remap_deck_prefix_only_touches_exact_or_subtree_names() {
        assert_eq!(remap_deck_prefix("AI智能体", "AI智能体", "AI 智能工程师").as_deref(), Some("AI 智能工程师"));
        assert_eq!(
            remap_deck_prefix("AI智能体::04-智能体::知识库", "AI智能体", "AI 智能工程师").as_deref(),
            Some("AI 智能工程师::04-智能体::知识库")
        );
        assert_eq!(remap_deck_prefix("AI智能体2::x", "AI智能体", "AI 智能工程师"), None);
        assert_eq!(remap_deck_prefix("AI 智能工程师::01-提示词", "AI智能体", "AI 智能工程师"), None);
        assert_eq!(remap_deck_prefix("__keep__", "AI智能体", "AI 智能工程师"), None);
    }

    #[test]
    fn apply_deck_rename_remaps_targets_and_all_prefix_fields() {
        let mut rs = base();
        rs.rules[0].target_deck = "旧体::01-提示词".into();
        rs.rules[0].match_rule.exclude_deck_prefixes = vec!["旧体::排除".into(), "其他".into()];
        rs.rules[0].match_rule.source_deck_prefixes = vec!["旧体".into()];
        rs.rules.push(mk_rule("r2", "保留", KEEP_TARGET, sample_match(None, Some("y")), ""));
        rs.rules.push(mk_rule("r3", "其他目标", "其他::目标", sample_match(None, Some("z")), ""));
        rs.defaults.protected_deck_prefixes = vec!["旧体".into(), "其他".into()];
        let changed = apply_deck_rename_to_rule_set(&mut rs, "旧体", "新体");
        assert_eq!(changed, 4, "目标 1 + exclude 1 + source 1 + 保护前缀 1");
        assert_eq!(rs.rules[0].target_deck, "新体::01-提示词");
        assert_eq!(rs.rules[0].match_rule.exclude_deck_prefixes, vec!["新体::排除".to_string(), "其他".to_string()]);
        assert_eq!(rs.rules[0].match_rule.source_deck_prefixes, vec!["新体".to_string()]);
        assert_eq!(rs.rules[1].target_deck, KEEP_TARGET);
        assert_eq!(rs.rules[2].target_deck, "其他::目标");
        assert_eq!(rs.defaults.protected_deck_prefixes, vec!["新体".to_string(), "其他".to_string()]);
        // 再执行一次不重复改动
        assert_eq!(apply_deck_rename_to_rule_set(&mut rs, "旧体", "新体"), 0);
    }

    #[test]
    fn untouched_builtin_copies_auto_upgrade_but_custom_ones_stay() {
        let mut list = vec![
            legacy_builtin_v3_rule_set(),
            legacy_builtin_v2_rule_set(),
            legacy_builtin_v3_rule_set(),
        ];
        list[2].rules[0].target_deck = "我的自定义牌组".into();
        let changed = upgrade_untouched_builtin(&mut list);
        assert!(changed);
        assert_eq!(rule_set_content_value(&list[0]), rule_set_content_value(&builtin_v3_rule_set()));
        assert_eq!(rule_set_content_value(&list[1]), rule_set_content_value(&builtin_v2_rule_set()));
        assert_eq!(list[2].rules[0].target_deck, "我的自定义牌组", "用户改动过的副本不得被覆盖");
        // 已是最新时不再重复升级
        assert!(!upgrade_untouched_builtin(&mut list));
    }

    #[test]
    fn previous_official_v3_with_current_deck_names_also_upgrades() {
        // 当前用户库中的内置副本：已经是 AI 智能工程师 路径，但规则仍是上一代官方内容 → 必须识别为未改动并升级
        let mut prev_current = previous_official_v3_rule_set();
        prev_current.name = "用户本地保存的名字不影响内容比对".into();
        let mut custom_prev = previous_official_v3_rule_set();
        custom_prev.rules[1].enabled = false;
        let mut list = vec![prev_current, custom_prev];
        assert!(upgrade_untouched_builtin(&mut list));
        assert_eq!(rule_set_content_value(&list[0]), rule_set_content_value(&builtin_v3_rule_set()));
        assert_ne!(rule_set_content_value(&list[1]), rule_set_content_value(&builtin_v3_rule_set()), "改过的副本不覆盖");
    }

    #[test]
    fn builtin_v3_1_pools_protections_and_targets_match_accuracy_policy() {
        let rs = builtin_v3_rule_set();
        assert!(validate_rule_set(&rs).is_ok(), "{:?}", validate_rule_set(&rs));
        assert_eq!(rs.rules.len(), 18);
        assert!(rs.description.contains("8 条高置信"), "描述计数应动态准确：{}", rs.description);
        // 独立留出集低精度规则：启用扫描（出复核候选）但绝不默认勾选
        for id in ["v3-agent-core", "v3-video", "v3-writing"] {
            let r = rs.rules.iter().find(|r| r.id == id).unwrap();
            assert!(r.enabled, "{id} 应保持启用以产出复核候选");
            assert_eq!(r.meta.pool, "review", "{id} 必须留在 review 复核池");
        }
        assert!(rs.defaults.protected_deck_prefixes.iter().any(|p| p == "AI Native"));
        assert!(rs.defaults.protected_deck_prefixes.iter().any(|p| p == "管个人::一人公司::AI认知"));
        assert!(!rs.defaults.protected_deck_prefixes.iter().any(|p| p == "管团队::AI工具"));
        let rag = rs.rules.iter().find(|r| r.id == "v3-kb-rag").unwrap();
        assert_eq!(rag.target_deck, "AI 智能工程师::04-智能体::知识库::RAG");
        let llmwiki = rs.rules.iter().find(|r| r.id == "v3-llmwiki").unwrap();
        assert_eq!(llmwiki.meta.pool, "auto");
        assert!(llmwiki.target_deck.ends_with("::LLMWiKi"));
        let cc = rs.rules.iter().find(|r| r.id == "v3-rev-claudecode").unwrap();
        assert_eq!(cc.target_deck, "AI Native::AI工具::ClaudeCode");
        let cx = rs.rules.iter().find(|r| r.id == "v3-rev-codex").unwrap();
        assert_eq!(cx.target_deck, "AI Native::AI工具::Codex");
    }

    #[test]
    fn load_rule_sets_upgrades_legacy_builtin_on_disk() {
        let dir = unique_tmp_dir("upgrade-v3");
        let legacy = vec![legacy_builtin_v3_rule_set()];
        std::fs::write(
            dir.join("classify").join("rule_sets.json"),
            serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .unwrap();
        let _env_guard = crate::classify::TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("ANKIHUB_SETTINGS_DIR").ok();
        std::env::set_var("ANKIHUB_SETTINGS_DIR", &dir);
        let loaded = load_rule_sets().unwrap();
        match prev {
            Some(v) => std::env::set_var("ANKIHUB_SETTINGS_DIR", v),
            None => std::env::remove_var("ANKIHUB_SETTINGS_DIR"),
        }
        let v3 = loaded.iter().find(|x| x.id == BUILTIN_V3_ID).expect("v3 方案存在");
        assert_eq!(rule_set_content_value(v3), rule_set_content_value(&builtin_v3_rule_set()));
        assert!(v3.rules.iter().all(|r| !r.target_deck.contains("AI智能体")));
        let disk: Vec<RuleSet> =
            serde_json::from_str(&std::fs::read_to_string(dir.join("classify").join("rule_sets.json")).unwrap()).unwrap();
        let disk_v3 = disk.iter().find(|x| x.id == BUILTIN_V3_ID).unwrap();
        assert_eq!(rule_set_content_value(disk_v3), rule_set_content_value(&builtin_v3_rule_set()));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
