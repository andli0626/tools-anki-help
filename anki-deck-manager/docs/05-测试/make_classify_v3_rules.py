#!/usr/bin/env python3
"""生成「精准归类 v3」候选双包（规则定义单一来源，两包规则一一对应）：

1. 分类方案-精准归类v3-可导入v1.14.1.json
   - 裸 RuleSet，schema_version=1，只用 v1 字段（question_regex/category_regex/exclude_regex 等）。
   - enabled=true 仅自动池（auto）规则；enabled=false 为【确认池·默认停用】规则（用户在 UI 确认后手动勾选）。
   - v1 兼容说明：question_regex 作用于折叠了空白的 question（含选项）+ "\\n" + category，无法完全隔离选项；
     这里用 `\\A[^\\n]{0,120}?` 题干窗口缓解（P99 题干主干长度约 127 字符），但短选项仍可能沾到 A 选项词。

2. 分类规则v3-schemaV2草案-信封包装勿导入v1.14.1.json
   - 外层信封包装：`rule_set` 内为 schema_version=2 的 RuleSetV2（支持 stem_regex / clean_category 上的 category_regex / exclude_stem_regex / meta.pool / meta.axis）。
   - 防呆保护：外层同时放置 `"rules": "SCHEMA_V2_ENVELOPE__DO_NOT_IMPORT_INTO_V1_14_1"`（字符串而非数组），
     使 v1.14.1 的 serde `RuleSet` 反序列化直接报错拒绝导入（避免外层无 name 被自动填名成空方案导入）。

所有目标牌组均为最新快照已存在的既有牌组（D1：不新建、不改名、不删牌组；`__keep__` 为保留原位）。
"""
import json
import pathlib

ROOT = pathlib.Path("/Volumes/SanDis1TB/WK/WK-Tools/tools-anki-help/anki-deck-manager")
OUT_DIR = ROOT / "docs/05-测试/附件-分类规则v3-2026-12-28"
OUT_DIR.mkdir(parents=True, exist_ok=True)

PROTECTED = [
    "AI智能体",
    "管团队::AI工具",
    "管团队::AI Native",
    "管个人::一人公司::AI视频",
    "管个人::一人公司::AI生图",
    "管个人::一人公司::AI写作",
    "管个人::一人公司::AI建模",
    "关注项目",
    "业务专家",
    "解决方案",
    "管个人::NAS",
]

# 每个规则：(id, name, target, pool, axis, stem_v2, cat, excl_stem_v2, rationale, v1_exclude_override)
# stem_v2 直接用于 schema v2 的 stem_regex；v1 用 `\A[^\n]{0,120}?(?:...)` 包在同一正则外（保持模式一致）。
# 第 2 轮校准（基于 S1a/S1b/S3/S4 判读收紧，且以独立留出集验证；第 1 轮基线已备份至 /private/tmp/classify_eval_v3/round1_backup）
SPECS = [
    (
        "v3-keep-basic", "保留：AI 基础名词与通识", "__keep__", "auto", "keep_basic",
        "", "^(AI 基础名词|大模型通识|常用大模型|大模型模态|大模型能力)", "",
        "沿用 v2 的 __keep__ 拦截：AI 基础名词/大模型通识已在专门分类下，不参与跨专题迁移。",
        "",
    ),
    (
        "v3-video", "AI 视频 / 短剧 / 漫剧 / 数字人视频", "管个人::一人公司::AI视频", "auto", "video",
        r"(?:AI\s*视频|视频生成|图生视频|文生视频|首尾帧|AI\s*短剧|微短剧|短剧(?:制作|创作|剧本|分镜|剪辑|生成|解说|出海)|漫剧|分镜|剪映(?:剪辑|字幕|数字人|导出|专业版|做)|Seedance|可灵|Runway|Sora|Veo|数字人(?:视频|口播|直播|形象))",
        "", r"(?:短剧辅助|刷短剧|短剧广告|AI 数字人支撑|Architecture\s*Runway|短剧\s*(?:App|app|平台|应用)[\s\S]{0,16}(?:监听|抓|爬|接口|代码|字段|文件)|(?:Coze|扣子)[\s\S]{0,40}(?:国际版|国内版|插件))",
        "第2轮校准：裸「剪映」收紧为与剪辑/字幕/数字人等共现（避免 Coze 插件列表里的剪映插件名误迁 AI视频，S4a-T510 实证）。",
        "短剧辅助|刷短剧|短剧广告|AI 数字人支撑|Architecture\\s*Runway",
    ),
    (
        "v3-image", "AI 生图 / 文生图 / 生图模型与提示词", "管个人::一人公司::AI生图", "auto", "image",
        r"(?:AI\s*生图|文生图|图生图|Midjourney|Stable\s*Diffusion|SDXL|Nano\s*Banana|Seedream|GPT\s*Image|DALL-?E|ComfyUI|生图提示词|出图提示词|海报提示词|海报配图|生图流水线)",
        "", r"(?:Midjourney\s*(?:这|的)?(?:个)?公司|公司甚至只有|作品集[\s\S]{0,30}(?:布局|排版)|瀑布流|Masonry|Bento\s*Grid|尺寸不统一[\s\S]{0,12}(?:布局|图片)|协同价值链|三工具协同|NotebookLM是什么)",
        "第2轮校准：作品集到布局间隔由10字放宽到30字（原漏掉『作品集等尺寸不统一的图片时，应选哪种布局』S1a/S1b 双中 w）；排除 NotebookLM 三工具协同综述类（S1b-T176/T180 s）。",
        "Midjourney\\s*(?:这|的)?(?:个)?公司|公司甚至只有|AI写作课|瀑布流",
    ),
    (
        "v3-writing", "AI 辅助写作 / 去AI味 / 自媒体写作", "管个人::一人公司::AI写作", "auto", "writing",
        r"(?:AI\s*写作|AI\s*写稿|AI\s*(?:辅助|协同)写作|AI\s*(?:写|改|润色|扩写|缩写)(?:文章|文案|稿|公文|讲话|小说|内容)|去\s*AI\s*味|humanizer(?:-zh)?|AI[\s\S]{0,8}(?:公众号|爆款|小红书|营销)\s*文案|AI\s*(?:公文|述职|讲话稿)|(?:公文|文案)[\s\S]{0,4}AI\s*(?:写作|生成|辅助)|公众号(?:写作|文案|爆文)|网文(?:写作|创作)|小说(?:写作|创作))",
        "", r"(?:AI写作课|小说写作课|文案生成器|skills\.zip|含哪两个\s*Skill)",
        "第2轮校准：删除无 AI 语境的裸「爆款/营销/小红书文案」「述职报告」「讲话稿」「文案生成」词（S1b v3-writing 仅55.6%c/22.2%w）；非AI限定公文/述职/营销文案统一移入默认停用的 v3-rev-gongwen 确认池供拍板。",
        "AI写作课|小说写作课|文案生成器",
    ),
    (
        "v3-dify", "Dify 平台配置 / 工作流 / 模型插件", "AI智能体::04-智能体::三方平台::Dify", "auto", "platform_dify",
        r"(?i)(?:^|[^a-z])dify(?:[^a-z]|$)",
        "", r"(?i)(?:docker[\s\S]{0,25}以\s*(?:部署\s*)?dify\s*为例|以\s*(?:部署\s*)?dify\s*为例)",
        "第2轮校准：裸 Dify 保留但排除『Docker 新建项目/改配置？以部署 dify 为例』类（主旨是 Docker 而非 Dify，S1a/S1b 共4条 s 均由此产生）。",
        "(?i)以\\s*(?:部署\\s*)?dify\\s*为例",
    ),
    (
        "v3-langchain", "LangChain 框架与组件开发", "AI智能体::开发基础::LangChain", "auto", "framework_langchain",
        r"(?:LangChain|RunnableConfig|trim_messages|AIMessageChunk)",
        "", "",
        "现有 AI智能体::开发基础::LangChain（637 直挂）就是 LangChain Python API/组件主题，优先级高于宽泛 04-智能体；路径按最新快照。",
        "",
    ),
    (
        "v3-kb-rag", "知识库检索 / RAG / 文本切片与召回", "AI智能体::04-智能体::知识库", "auto", "kb_rag",
        r"(?i)\A[\s\S]{0,40}?(?:\bRAG\b|检索增强(?:生成)?|混合检索|知识库(?:检索|切片|分段|召回|评测|问答)|(?:文档|文本|知识库)切片|向量检索|向量数据库|rerank|重排(?:模型|算法)|LLMWiki|LLM\s*Wiki)",
        "", r"(?:报价|\d+(?:\.\d+)?\s*[wW万]\s*/\s*年|新设专家方向|职责定位典型能力|面试通常包含|要求工程师掌握|研发规范[\s\S]{0,10}RAG)",
        "第2轮校准：核心词限定在题干主干前40字符内（过滤长句末尾括号顺带举例，如面试题型括号举例 RAG）；排除报价(2.5w/年)、岗位职责表、研发规范要求掌握类；吸收 S3 漏迁实证加入 LLMWiki、重排模型与向量数据库。",
        "\\d+(?:\\.\\d+)?\\s*[wW万]\\s*/\\s*年|报价|新设专家方向|职责定位典型能力|面试通常包含|要求工程师掌握",
    ),
    (
        "v3-skill", "Skills / SKILL.md / 技能包设计", "AI智能体::02-Skills", "auto", "skill",
        r"(?:SOUL\.md|SKILL\.md|(?:Claude|Agent|Codex|Cursor|TRAE|OpenCode)\s*Skills?|技能包(?:[^含括]|$)|技能(?:装配|设计|开发|体系|复用|编排|编写|沉淀|目录)|渐进式披露|Superpowers)",
        "", "",
        "沿用 v2-skill（S1b 抽样10/10全c，S2 优先级冲突全部判c，优先级高于泛 agent-core 合理）。",
        "",
    ),
    (
        "v3-harness", "Harness / 上下文工程与规则记忆加载", "AI智能体::03-Harness", "auto", "harness",
        r"(?:(?i:harness)|上下文工程|Context\s*Engineering|上下文压缩|上下文管理|上下文溢出|提示词缓存|Prompt\s*Cach|context\s*rot|记忆文件|(?:Agent|智能体|模型|会话)[\s\S]{0,10}上下文隔离|上下文隔离[\s\S]{0,10}(?:Agent|智能体|模型|会话)|(?:AGENTS|CLAUDE)\.md[\s\S]{0,24}(?:上下文|规则|记忆|加载|注入|优先级|覆盖|层级|治理)|(?:上下文|记忆文件|规则注入|规则加载)[\s\S]{0,24}(?:AGENTS|CLAUDE)\.md)",
        "", r"(?:工具还是工作台|该选谁|Agent\s*选型|层级任务对象|任务对象复杂度|岗位职责|能力矩阵)",
        "第2轮校准：裸「上下文隔离」收紧为与 Agent/智能体/模型/会话近邻共现（避免插件运行时框架上下文隔离误迁，S1a-T001 w）；排除岗位能力层级表（S1b-T163 w）。",
        "工具还是工作台|该选谁|Agent\\s*选型",
    ),
    (
        "v3-prompt", "提示词工程 / 系统提示词 / 结构化提示", "AI智能体::01-提示词", "auto", "prompt",
        r"(?:提示词工程(?:[^师]|$)|Prompt\s*Engineering|系统提示词|System\s*Prompt|提示词模板|提示词框架|结构化提示词|提示词(?:设计|写法|编写|优化|技巧|公式|注入|攻击|库)|Few-?shot|少样本提示|思维链(?:提示|模板|示例)|(?:角色设定|角色扮演)[\s\S]{0,12}(?:提示词|Prompt)|(?:提示词|Prompt)[\s\S]{0,12}(?:角色设定|角色扮演))",
        "", r"(?:角色设定策略|授权访问|提示词模板\s+[A-Za-z](?:\s|的|生成))",
        "第2轮校准：排除『提示词模板 G/D』这类特定工程模板的字母编号指代（脱离原模板上下文不自含，S1b-T227/T235 s）；吸收 S3 漏迁实证加入『提示词库』。",
        "角色设定策略|授权访问",
    ),
    (
        "v3-agent-core", "智能体核心机制 / 多Agent / MCP / 工具调用", "AI智能体::04-智能体", "auto", "agent_core",
        r"(?:模型上下文协议|(?:^|[^A-Za-z])MCP(?:[^A-Za-z]|$)|工具调用|Tool\s*(?:Calling|Use)|Function\s*Calling|子代理|子智能体|Subagents?|多\s*智能体|多\s*Agent|Multi-?Agent|AutoGen|CrewAI|MetaGPT|OpenHands|ReAct|(?:^|[^A-Za-z0-9])A2A(?:[^A-Za-z0-9]|$)|(?:AI|Agent|LLM|大模型)\s*数字员工|(?:Agent|Agents|智能体)[\s\S]{0,10}(?:循环|记忆|上下文|规划|工具|边界|约束|异常|评测|评估|设计|实现|组成|分工|协同|协作|调度|工作流|通信|协议|编排|策略|架构|机制|原理|执行|状态|沙箱|权限|指令)|(?:循环|记忆|上下文|规划|评测|评估|协同|协作|调度|协议|编排|架构|机制)[\s\S]{0,10}(?:Agent|智能体)|(?:什么是|何谓)\s*(?:AI\s*)?(?:Agent|智能体)|(?:Agent|智能体)(?:由哪|有哪|包括|分为))",
        "", r"(?:(?i:User-?Agent)|JavaAgent|getAllAgent|上市传闻|智能体经济|标准工时|激励|压价|总榜|排行|岗位职责|职责定位|能力矩阵|层级任务|产品经理的专业技能|工作流管理工具|审批(?:流|变迁)|预处理人)",
        "第2轮关键收紧：基线 S1b 中 agent-core（占候选池68%）c=78%/s=22%/w=0%，s 主要来自工具专属、组织激励、商业压价、测试/运维泛语境；现改为『Agent/智能体与机制词12字近邻』或协议/多Agent/工具调用强特征才入 auto，不再用裸智能体全词撒网；题干排除审批流/变迁/预处理人与岗位激励词。泛 Agent 行业话题留原位不迁。",
        "(?i:User-?Agent)|JavaAgent|getAllAgent|上市传闻|智能体经济|标准工时",
    ),
    # ===== 确认池（默认 enabled=false；meta.pool="review"） =====
    (
        "v3-rev-coze-n8n", "【确认池·默认停用】扣子 / Coze / n8n 工作流 → 04-智能体", "AI智能体::04-智能体", "review", "platform_other",
        r"(?:扣子(?:平台|空间|智能体|工作流|Bot|bot|开发)|Coze|n8n)",
        "", "",
        "当前库内无现存 Coze/扣子/n8n 子牌组（D1 不新建）；扣子必须带平台/工作流等语境词，杜绝『缝扣子』误伤。归属 04-智能体 还是保留原位请用户拍板，故默认停用。",
        "",
    ),
    (
        "v3-rev-gongwen", "【确认池·默认停用】非AI限定公文/述职/营销文案 → AI写作", "管个人::一人公司::AI写作", "review", "writing_gongwen",
        r"(?:公文(?:写作|起草|生成|格式|模板)|述职报告(?:怎么写|写作|结构|模板)?|讲话稿(?:怎么写|写作|结构|模板)?|(?:爆款|营销|小红书)\s*文案|文案(?:写作|生成|改写))",
        "", r"(?:文案生成器|营销效果|小程序)",
        "第2轮扩充：汇总 v3-writing 剔除出来的无 AI 语境公文/述职/讲话稿/营销文案词，默认停用；是否允许非AI写作与营销文案进 AI写作 牌组请用户拍板。",
        "文案生成器|营销效果",
    ),
    (
        "v3-rev-local-llm", "【确认池·默认停用】本地模型推理部署 → 本地模型", "AI智能体::本地模型", "review", "local_llm",
        r"(?i:Ollama|vLLM|llama\.cpp|LM\s*Studio|LMStudio|GGUF|本地大模型部署|量化推理)",
        "", "",
        "现有 AI智能体::本地模型 牌组近期卡片混有杰文斯悖论/AI 算力成本趋势内容，语义未完全收敛，本地部署推理题默认进确认池，待拍板后开启。",
        "",
    ),
    (
        "v3-rev-claudecode", "【确认池·默认停用】外部 Claude Code 题 → ClaudeCode", "管团队::AI工具::ClaudeCode", "review", "tool_claude",
        r"(?i:Claude\s*Code|ClaudeCode)",
        "", "",
        "目标管团队::AI工具::ClaudeCode 存在；schema v2 额外排除 AI充值 来源牌组（避免充值界面题误入工具牌组）。是否允许外部来源迁入工具牌组待拍板，默认停用。",
        "",
    ),
    (
        "v3-rev-codex", "【确认池·默认停用】外部 Codex 题 → Codex", "管团队::AI工具::Codex", "review", "tool_codex",
        r"(?:^|[^A-Za-z])Codex(?:[^A-Za-z]|$)",
        "", "",
        "与 Claude Code 同理：外部非保护来源里的 Codex 工具题建议归 Codex 牌组；schema v2 排除 AI充值 牌组，排除灰色破解语境由用户甄别，默认停用。",
        "",
    ),
    (
        "v3-rev-langgraph", "【确认池·默认停用】LangGraph 图编排 → LangChain 牌组", "AI智能体::开发基础::LangChain", "review", "framework_langgraph",
        r"LangGraph",
        "", "",
        "LangChain 牌组现有题多为 LangChain Python API 细节，LangGraph 图编排归属该牌组还是 04-智能体 待拍板，默认停用。",
        "",
    ),
]


def build_match_v2(spec):
    rid, _, _, _, _, stem, cat, excl_stem, _, _ = spec
    excl_decks = ["管个人::一人公司::AI充值"] if rid in ("v3-rev-codex", "v3-rev-claudecode") else []
    return {
        "stem_regex": stem,
        "category_regex": cat,
        "deck_regex": "",
        "text_regex": "",
        "note_type_regex": "",
        "tags_any": [],
        "tags_all": [],
        "exclude_stem_regex": excl_stem,
        "exclude_category_regex": "",
        "exclude_deck_prefixes": excl_decks,
        "source_deck_prefixes": [],
    }


def build_match_v1(spec):
    _, _, _, _, _, stem, cat, _, _, excl_v1 = spec
    if stem:
        unmoded = stem[4:] if stem.startswith("(?i)") else stem
        q = stem if (unmoded.startswith("\\A") or unmoded.startswith("^")) else (r"\A[^\n]{0,120}?(?:" + stem + r")")
    else:
        q = ""
    return {
        "deck_regex": "",
        "category_regex": cat,
        "question_regex": q,
        "text_regex": "",
        "exclude_regex": excl_v1 if stem else "",
        "note_type_regex": "",
        "tags_any": [],
        "tags_all": [],
    }


def main():
    now = "2026-12-28 21:00:00"
    # schema v1 包：全部规则写入，auto enabled=true、review enabled=false
    rules_v1 = []
    for i, spec in enumerate(SPECS, 1):
        rid, name, target, pool, axis, *_ , rationale, _ = spec
        note = f"[{pool.upper()}自动池]" if pool == "auto" else "[REVIEW确认池-默认停用，需在UI手动勾选启用]"
        note += f" 规则ID={rid}；轴={axis}；理由：{rationale}"
        rules_v1.append({
            "id": rid,
            "name": name,
            "enabled": pool == "auto",
            "target_deck": target,
            "match": build_match_v1(spec),
            "note": note,
        })
    rs_v1 = {
        "schema_version": 1,
        "id": "v3-candidate-20261228",
        "name": "精准归类 v3（候选校准版）",
        "description": (
            "v3 候选规则（自动池 enabled=true 共 11 条；确认池 enabled=false 共 6 条）。"
            "D1：仅迁移至既有牌组或 __keep__，不新建/改名/删除牌组。默认沿用 v2 保护前缀。"
            "注意：v1.14.1 的 question_regex 作用于含选项的折叠题干，120 字符窗口仅为缓解，未根治选项污染；"
            "exclude_regex 作用于全文（含答案）。schema v2 接入后将自动使用题干主干 stem_regex。"
        ),
        "defaults": {"protected_deck_prefixes": PROTECTED, "keep_unmatched": False},
        "rules": rules_v1,
        "created_at": now,
        "updated_at": now,
    }

    # schema v2 草案 RuleSetV2
    rules_v2 = []
    for rank, spec in enumerate(SPECS, 1):
        rid, name, target, pool, axis, *_ , rationale, _ = spec
        rules_v2.append({
            "id": rid,
            "name": name.replace("【确认池·默认停用】", ""),
            "enabled": pool == "auto",
            "target_deck": target,
            "match": build_match_v2(spec),
            "note": rationale,
            "meta": {
                "axis": axis,
                "pool": pool,
                "priority_rank": rank * 10,
                "rationale": rationale,
            },
        })
    rs_v2 = {
        "schema_version": 2,
        "id": "v3-schema2-draft-20261228",
        "name": "精准归类 v3（schema v2 草案）",
        "description": "供阶段2 schema_v2 引擎接入使用的草案：stem_regex 只匹配题干主干、category_regex 用干净分类、exclude_stem_regex 只排题干、meta 区分 auto/review 池与分类轴。",
        "defaults": {"protected_deck_prefixes": PROTECTED, "keep_unmatched": False},
        "rules": rules_v2,
        "created_at": now,
        "updated_at": now,
    }
    envelope = {
        "format": "ankihub-classify-schema-v2-envelope",
        "envelope_version": 1,
        "warning": "严禁导入 v1.14.1 及更早客户端（本信封 rules 字段为防呆字符串，v1 导入会立即报 JSON 解析失败）。仅由阶段2 schema_v2 引擎或离线评测工具读取 rule_set 字段。",
        "rule_set": rs_v2,
        "rules": "SCHEMA_V2_ENVELOPE__DO_NOT_IMPORT_INTO_V1_14_1",
    }

    p1 = OUT_DIR / "分类方案-精准归类v3-可导入v1.14.1.json"
    p2 = OUT_DIR / "分类规则v3-schemaV2草案-信封包装勿导入v1.14.1.json"
    p1.write_text(json.dumps(rs_v1, ensure_ascii=False, indent=2), encoding="utf-8")
    p2.write_text(json.dumps(envelope, ensure_ascii=False, indent=2), encoding="utf-8")

    # 仅供离线评测临时使用：把 review 规则也置 enabled=true，测确认池命中规模与抽样候选（不放入交付目录）
    tmp_all = json.loads(json.dumps(envelope, ensure_ascii=False))
    for r in tmp_all["rule_set"]["rules"]:
        r["enabled"] = True
    tmp_path = pathlib.Path("/private/tmp/classify_eval_v3/v3_v2_all_enabled_temp.json")
    tmp_path.parent.mkdir(parents=True, exist_ok=True)
    tmp_path.write_text(json.dumps(tmp_all, ensure_ascii=False, indent=2), encoding="utf-8")

    # v3-v1 在 pre 快照离线评估时的包（与交付 p1 相同，仅复制引用无需重写）
    print(f"WROTE {p1} ({p1.stat().st_size} bytes)")
    print(f"WROTE {p2} ({p2.stat().st_size} bytes)")
    print(f"AUTO rules={sum(1 for s in SPECS if s[3]=='auto')} REVIEW rules={sum(1 for s in SPECS if s[3]=='review')}")


if __name__ == "__main__":
    main()
