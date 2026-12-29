#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""写入 2026-12-28 S1–S4 逐条判读标签并计算基线指标与 Wilson 95% CI。"""
import collections
import json
import math
import pathlib

WORK = pathlib.Path("/private/tmp/classify_eval_v3/sampling")
OUT_DIR = pathlib.Path("/Volumes/SanDis1TB/WK/WK-Tools/tools-anki-help/anki-deck-manager/docs/05-测试/附件-分类规则v3-2026-12-28")

tasks = json.loads((WORK / "tasks_full.json").read_text(encoding="utf-8"))
tmap = {t["task_id"]: t for t in tasks}

L = {}

def put(id_list, label, note=""):
    for tid in id_list:
        assert tid in tmap, f"unknown {tid}"
        L[tid] = {"label": label, "note": note}

def seq(a, b):
    return [f"T{i:03d}" for i in range(a, b + 1)]

# S1a T001-T080（proposed_target 列即 v2_target 或 v1-only 的目标）
w_s1a = {"T001": "插件上下文隔离非Harness工程", "T002": "小程序大数据营销非AI写作", "T078": "面试题型括号举例RAG误中"}
s_s1a = {"T019": "Docker新建项目以dify为例", "T020": "Docker配置以部署dify为例", "T024": "知识库检索调优报价2.5w/年",
         "T026": "研发规范要求掌握RAG语境", "T041": "AI产品治理综合清单RAG为一项", "T044": "AI功能上线质保RAG为举例",
         "T075": "库表分表设计主旨非RAG知识"}
for t in tmap.values():
    if t["group"] == "S1a":
        tid = t["task_id"]
        if tid in w_s1a:
            L[tid] = {"label": "w", "note": w_s1a[tid], "v1_label": "w" if t["v1_target"] else "not_move", "v2_label": "w" if t["v2_target"] else "not_move"}
        elif tid in s_s1a:
            L[tid] = {"label": "s", "note": s_s1a[tid], "v1_label": "s" if t["v1_target"] else "not_move", "v2_label": "s" if t["v2_target"] else "not_move"}
        else:
            L[tid] = {"label": "c", "note": "", "v1_label": "c" if t["v1_target"] else "not_move", "v2_label": "c" if t["v2_target"] else "not_move"}

# S1b agent-core T081-T130
s_agent = {
    "T092": "智能体组织激励赋能偏组织管理语境", "T097": "AI运维技术栈分层Agent编排仅一层",
    "T101": "AI Coding研发瓶颈转移趋势论述", "T102": "ECC(ClaudeCode生态)鸿蒙套件更贴ClaudeCode",
    "T104": "Agent成为操作者后产品压价商业趋势", "T115": "非功能/安全测试方法中引入测试智能体",
    "T118": "Horizon与Agent-Reach个人选题工具分工", "T119": "低代码平台Agent策略文件节点参考",
    "T123": "baoyu-design技能里编辑器协作链接功能", "T124": "Codex在Coding Agent Index排名更贴Codex",
    "T130": "用Agent配图的工作流方法偏生图语境",
}
for tid in seq(81, 130):
    if tid in s_agent:
        L[tid] = {"label": "s", "note": s_agent[tid]}
    else:
        L[tid] = {"label": "c", "note": ""}

# S1b dify T131-T155
for tid in seq(131, 155):
    if tid in ("T146", "T152"):
        L[tid] = {"label": "s", "note": "Docker配置/新建项目以dify为例主旨偏Docker"}
    else:
        L[tid] = {"label": "c", "note": ""}

# S1b harness T156-T175
for tid in seq(156, 175):
    L[tid] = {"label": "w" if tid == "T163" else "c", "note": "岗位能力层级表混入上下文工程字样" if tid == "T163" else ""}

# S1b image T176-T190
for tid in seq(176, 190):
    if tid == "T177":
        L[tid] = {"label": "w", "note": "AI生图作品集展示布局是前端UI瀑布流布局题"}
    elif tid in ("T176", "T180"):
        L[tid] = {"label": "s", "note": "NotebookLM与Gemini/Nano Banana三工具协同价值链非纯生图"}
    else:
        L[tid] = {"label": "c", "note": ""}

# S1b kb-rag T191-T215
for tid in seq(191, 215):
    if tid == "T212":
        L[tid] = {"label": "w", "note": "新设专家岗位职责定位表误中RAG"}
    elif tid == "T201":
        L[tid] = {"label": "s", "note": "用RAG和智能体做需求收集与竞品分析偏业务方法"}
    elif tid == "T209":
        L[tid] = {"label": "s", "note": "知识库切片与对话消息物理分表偏库表设计"}
    elif tid == "T213":
        L[tid] = {"label": "s", "note": "AI技术架构11层总线全景RAG仅一层"}
    else:
        L[tid] = {"label": "c", "note": ""}

# S1b prompt T216-T235
for tid in seq(216, 235):
    if tid in ("T227", "T235"):
        L[tid] = {"label": "s", "note": "特定工程提示词模板字母编号G/D指代强依赖原模板语境"}
    elif tid == "T233":
        L[tid] = {"label": "s", "note": "外部文章推荐Codex提示词八项任务清单强工具语境"}
    else:
        L[tid] = {"label": "c", "note": ""}

# S1b skill T236-T245: all c
for tid in seq(236, 245):
    L[tid] = {"label": "c", "note": ""}

# S1b video T246-T255
for tid in seq(246, 255):
    L[tid] = {"label": "s" if tid == "T247" else "c", "note": "Sora与o1缩短AGI时间属趋势预言非视频制作" if tid == "T247" else ""}

# S1b writing T256-T264
w_writ = {"T260": "述职报告怎么写纯职场公文无AI语境", "T264": "小程序营销文案非AI写作"}
s_writ = {"T259": "营销文案生成器软件MVP交互设计非写作技巧", "T263": "公众号写作skills.zip含哪两个Skill问Skill包结构"}
for tid in seq(256, 264):
    if tid in w_writ:
        L[tid] = {"label": "w", "note": w_writ[tid]}
    elif tid in s_writ:
        L[tid] = {"label": "s", "note": s_writ[tid]}
    else:
        L[tid] = {"label": "c", "note": ""}

# S2 T265-T287 (判读当前规则优先级赢家归属是否合理；独立于精度统计)
s2_map = {
    "T273": ("w", "岗位表误中kb-rag"),
    "T275": ("s", "RAG与Agent每月共享调用额度属配额规则"),
    "T276": ("s", "作者看好三个行业方向关键词枚举RAG仅其一"),
    "T277": ("s", "用RAG和智能体做需求收集竞品分析偏业务方法"),
}
for tid in seq(265, 287):
    lab, note = s2_map.get(tid, ("c", "优先级归属合理" if tmap[tid]["group"] == "S2" else ""))
    L[tid] = {"label": lab, "note": note}

# S3_sig T288-T412: keep / miss_auto / miss_review
s3_miss_auto = {
    "T290": ("AI智能体::04-智能体::知识库", "Obsidian在LLMWiki中的角色属知识库LLM Wiki主题"),
    "T307": ("AI智能体::04-智能体::知识库", "LLMWiki是什么属知识库既有LLMWiki主题"),
    "T329": ("AI智能体::04-智能体", "小写agent衡量标准漏配：agent-core未开(?i)"),
    "T372": ("AI智能体::01-提示词", "提示词以后就不重要了：提示词价值判断非设计写法词表"),
    "T392": ("AI智能体::01-提示词", "AI提示词库构建步骤与模板：提示词库未入prompt词表"),
}
s3_miss_rev = {
    "T320": ("管团队::AI工具::ClaudeCode", "Claude Code版本要求属默认停用claudecode确认池"),
    "T364": ("管团队::AI工具::Codex", "codex开启完全访问权限属codex确认池"),
    "T386": ("管团队::AI工具::Codex", "codex重置操作命中裸Codex确认池但内容偏灰色需用户甄别"),
}
for tid in seq(288, 412):
    if tid in s3_miss_auto:
        ideal, note = s3_miss_auto[tid]
        L[tid] = {"label": "miss_auto", "note": note, "ideal_target": ideal}
    elif tid in s3_miss_rev:
        ideal, note = s3_miss_rev[tid]
        L[tid] = {"label": "miss_review", "note": note, "ideal_target": ideal}
    else:
        L[tid] = {"label": "keep", "note": ""}
# S3_nonsig T413-T448: all keep
for tid in seq(413, 448):
    L[tid] = {"label": "keep", "note": ""}

# S4a T449-T516
s_s4a = {
    "T452": "DSH专有子代理方式更贴Harness语境",
    "T467": "8091/8443网络端口与Nexus重启排障非纯Dify功能",
    "T486": "Tortoise ORM与Chroma项目技术栈罗列",
    "T493": "Agent框架选型观点(LangChain/AutoGen并列)非单LangChain",
    "T511": "多模态生成模型分类通识含图片与视频生成",
    "T512": "小红书文案大师智能体四模块产品设计非写作方法",
    "T514": "纯小红书/抖音文案风格对比无AI限定",
    "T515": "小红书文案大师设计思路属Agent应用产品设计",
}
w_s4a = {
    "T510": "Coze国际/国内版插件列表含剪映误中v3-video裸剪映",
    "T513": "电商上新当天拼凑营销文案的运营节奏判断无AI语境",
}
for tid in seq(449, 516):
    if tid in w_s4a:
        L[tid] = {"label": "w", "note": w_s4a[tid]}
    elif tid in s_s4a:
        L[tid] = {"label": "s", "note": s_s4a[tid]}
    else:
        L[tid] = {"label": "c", "note": ""}

# S4b T517-T627: 评估当前已迁入位置 cur_deck 是否合适（c=留现位，s=次优可换更贴牌组，w=误迁宜回原pre_deck）
s4b_w = {
    "T518": "Codex改动范围大任务推进法被搬到提示词，宜回Codex",
    "T523": "产品经理专业技能两类能力被当Agent Skills搬入，宜回产品经理",
    "T529": "效果评估四指标孤立指代无主题支撑，不宜搬离原位",
    "T542": "WorkBuddy供应商能力标记自动写入特定配置被搬泛Agent，宜回WorkBuddy",
    "T553": "RSI/MACD/EMA金融指标注记与智能体无关，属选项/文本污染迁移",
    "T563": "git hotfix分支创建纯git题误迁",
    "T569": "前端构建工作流管理工具属词义误中",
    "T570": "售后运营三种交付方式工作流指代不明误迁04-智能体",
    "T572": "Git安装勾选提醒纯工具题误迁",
    "T574": "成都GA舆情处置动哪套表(原属保护关注项目)误迁04-智能体",
    "T577": "聊天App后台消息工作流程非AI Agent误迁",
    "T580": "本体文件跨平台迁移主旨本体语义互操作宜回05-本体",
    "T581": "Fedora dnf install git命令纯git题误迁",
    "T582": "半年成果只做硬件逆向个人复盘与Agent无关",
    "T585": "高效研发工作流口号非AI Agent误迁",
    "T595": "低代码审批变迁与预处理人配置误中工作流词",
    "T609": "DevDb数据库管理扩展与Agent无关(疑选项污染)",
    "T612": "J2EE构件交互纯Java架构题误迁",
    "T613": "白模参考视频制作原在AI视频被搬到泛04-智能体宜回AI视频",
    "T616": "方寸无忧智能审核公有云部署属产品方案非AI写作且原在保护业务专家",
    "T618": "方寸无忧智能公文能力覆盖环节属方案产品介绍原在保护解决方案宜回原位",
}
s4b_s = {
    "T527": "Nexum Stage Contract专有概念放泛Harness次优",
    "T530": "Prompt Caching/Batch API价格能力属模型API计费通识",
    "T533": "Claude Code上下文管理练习流程原ClaudeCode语境更贴",
    "T535": "批量生成提示词超长与费用更贴提示词/成本语境",
    "T536": "Pi工具归一化层工程边界回Pi更贴",
    "T540": "AI Native开发拆解并行四种角色属AI Native流程语境",
    "T541": "全文结构导图角色小节列结构元信息价值偏索引",
    "T544": "交付模型表现为Skill更贴Skills牌组",
    "T545": "本工作流第一步检索相似度指代不明且更贴检索知识库",
    "T549": "Chroma向量数据库职责更贴知识库/向量检索",
    "T557": "Orca做视频工具切换更贴AI视频工具语境",
    "T564": "AutoWonder研发交付平台提效案例属交付平台语境",
    "T565": "图5.16线索三阶段联系人数值依赖原图上下文",
    "T566": "问题24/25/26编号研发问题集锦MCP仅一问",
    "T571": "Trae里启动Claude Code命令更贴ClaudeCode或Harness",
    "T575": "这套跨主机编排默认条件指代不明",
    "T576": "Trae创建指令与设计系统提示词用法更贴原小程序或提示词语境",
    "T586": "Claude Code管理MCP进程绑特定客户端语境",
    "T591": "no_db_agent实验基准线设置属特定实验配置",
    "T592": "智能体搭建标准工时定额属项目工时参考",
    "T597": "强化学习闭环基础概念放LLM智能体次优",
    "T598": "VS Code Copilot三种聊天模式属编辑器工具功能",
    "T601": "Hermes Web Dashboard公网认证属特定工具运维配置",
    "T602": "24个Skill按7个工作流分组宜回02-Skills",
    "T603": "本体智能为多智能体提供语义规范本体为主宜回05-本体或次优",
    "T605": "是否AI原生看流程围绕人还是Agent属AI原生组织管理判断",
    "T608": "Agent自动总结新Skill愿景更贴Skills牌组",
    "T617": "dyz-gongwen-skills公文skill介绍放AI写作沾边但偏skill资产",
}
for tid in seq(517, 627):
    if tid in s4b_w:
        L[tid] = {"label": "w", "note": s4b_w[tid]}
    elif tid in s4b_s:
        L[tid] = {"label": "s", "note": s4b_s[tid]}
    else:
        L[tid] = {"label": "c", "note": ""}

# 校验完整性
missing = [t["task_id"] for t in tasks if t["task_id"] not in L]
assert not missing, f"missing labels: {missing}"

def wilson(k, n, z=1.96):
    if n == 0:
        return [None, None]
    p = k / n
    den = 1 + z * z / n
    ctr = (p + z * z / (2 * n)) / den
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / den
    return [round(max(0.0, ctr - half), 4), round(min(1.0, ctr + half), 4)]

def summarize_csw(records, field="label"):
    cnt = collections.Counter(r[field] for r in records if r[field] in ("c", "s", "w"))
    n = sum(cnt.values())
    return {
        "n": n,
        "c": cnt["c"], "s": cnt["s"], "w": cnt["w"],
        "c_rate": round(cnt["c"] / n, 4) if n else None,
        "s_rate": round(cnt["s"] / n, 4) if n else None,
        "w_rate": round(cnt["w"] / n, 4) if n else None,
        "c_wilson95": wilson(cnt["c"], n),
        "w_wilson95": wilson(cnt["w"], n),
    }

out = {"labeler": "AI 逐条判读复核（基于题干主干+选项参考+来源牌组+目标牌组真实抽样语义，非用户手工标注）", "date": "2026-12-28", "groups": {}, "s1b_by_rule": {}, "s4b_stratified_weighted": {}}
records = []
for t in tasks:
    r = dict(t)
    r.update(L[t["task_id"]])
    records.append(r)

by_group = collections.defaultdict(list)
for r in records:
    by_group[r["group"]].append(r)

for g in ("S1a", "S1b", "S2", "S4a", "S4b"):
    out["groups"][g] = summarize_csw(by_group[g])
# S1a 分别汇总 v1 与 v2 实际决策
s1a = by_group["S1a"]
cnt_v1 = collections.Counter(r["v1_label"] for r in s1a)
out["groups"]["S1a_v1_decisions"] = {
    "moved": 80, "not_move": cnt_v1["not_move"], "c": cnt_v1["c"], "s": cnt_v1["s"], "w": cnt_v1["w"],
    "c_rate": round(cnt_v1["c"] / 80, 4), "s_rate": round(cnt_v1["s"] / 80, 4), "w_rate": round(cnt_v1["w"] / 80, 4),
    "c_wilson95": wilson(cnt_v1["c"], 80), "w_wilson95": wilson(cnt_v1["w"], 80),
}
cnt_v2 = collections.Counter(r["v2_label"] for r in s1a)
out["groups"]["S1a_v2_decisions"] = {
    "moved": 79, "not_move": cnt_v2["not_move"], "c": cnt_v2["c"], "s": cnt_v2["s"], "w": cnt_v2["w"],
    "c_rate": round(cnt_v2["c"] / 79, 4), "s_rate": round(cnt_v2["s"] / 79, 4), "w_rate": round(cnt_v2["w"] / 79, 4),
    "c_wilson95": wilson(cnt_v2["c"], 79), "w_wilson95": wilson(cnt_v2["w"], 79),
}

# S1b 按规则 + 权重推回 pre Move=1,051 总体
pre_pool_weights = {}
s1b = by_group["S1b"]
rule_ns = collections.Counter(r["rule_id"] for r in s1b)
for rule in sorted(rule_ns):
    sub = [r for r in s1b if r["rule_id"] == rule]
    s_sum = summarize_csw(sub)
    N_stratum = sub[0]["stratum_n"]
    s_sum["stratum_population"] = N_stratum
    out["s1b_by_rule"][rule] = s_sum
# 分层加权总体（每层 N_h 已知，n_h 已知）
total_pop = sum(s["stratum_population"] for s in out["s1b_by_rule"].values())
wc = ws = ww = 0.0
# 简单分层方差近似（加权比例）
var_c = 0.0
for rule, st in out["s1b_by_rule"].items():
    W = st["stratum_population"] / total_pop
    nh = st["n"]
    p = st["c_rate"]
    wc += W * p
    ws += W * st["s_rate"]
    ww += W * st["w_rate"]
    var_c += (W * W) * (1 - nh / st["stratum_population"]) * p * (1 - p) / max(nh - 1, 1)
se_c = math.sqrt(var_c)
z = 1.96
out["s1b_stratified_population_estimate"] = {
    "population_size": total_pop,
    "weighted_c_rate": round(wc, 4), "weighted_s_rate": round(ws, 4), "weighted_w_rate": round(ww, 4),
    "weighted_c_ci95_normal": [round(max(0, wc - z * se_c), 4), round(min(1, wc + z * se_c), 4)],
    "note": "按 winner_rule 分层抽样并按各层总体规模 N_h 加权的总体比例估计（正态近似区间）",
}

# S4b 分牌组加权推回 6,330 存量总体
s4b = by_group["S4b"]
strata_n = {}
strata_pop = {}
for r in s4b:
    strata_n[r["stratum"]] = strata_n.get(r["stratum"], 0) + 1
    strata_pop[r["stratum"]] = r["stratum_n"]
pop_tot = sum(strata_pop.values())
wc_s = ws_s = ww_s = 0.0
var_cs = 0.0
by_deck_s4b = {}
for st_name, N_h in strata_pop.items():
    sub = [r for r in s4b if r["stratum"] == st_name]
    s_sum = summarize_csw(sub)
    s_sum["stratum_population"] = N_h
    by_deck_s4b[st_name] = s_sum
    W = N_h / pop_tot
    p = s_sum["c_rate"]
    wc_s += W * p
    ws_s += W * s_sum["s_rate"]
    ww_s += W * s_sum["w_rate"]
    nh = s_sum["n"]
    var_cs += (W * W) * max(0.0, 1 - nh / N_h) * p * (1 - p) / max(nh - 1, 1)
se_cs = math.sqrt(var_cs)
out["s4b_stratified_weighted"] = {
    "population_size": pop_tot,
    "unweighted_sample": summarize_csw(s4b),
    "weighted_c_rate": round(wc_s, 4), "weighted_s_rate": round(ws_s, 4), "weighted_w_rate": round(ww_s, 4),
    "weighted_c_ci95_normal": [round(max(0, wc_s - z * se_cs), 4), round(min(1, wc_s + z * se_cs), 4)],
    "weighted_w_ci95_normal": None,  # 下方补
    "estimated_counts_in_6330": {"c_keep": round(wc_s * pop_tot), "s_suboptimal": round(ws_s * pop_tot), "w_wrong": round(ww_s * pop_tot)},
    "by_current_deck": by_deck_s4b,
}
# 补 w 的区间方差
var_ws = 0.0
for st_name, N_h in strata_pop.items():
    sub = [r for r in s4b if r["stratum"] == st_name]
    s_sum = by_deck_s4b[st_name]
    W = N_h / pop_tot
    p = s_sum["w_rate"]
    nh = s_sum["n"]
    var_ws += (W * W) * max(0.0, 1 - nh / N_h) * p * (1 - p) / max(nh - 1, 1)
se_ws = math.sqrt(var_ws)
out["s4b_stratified_weighted"]["weighted_w_ci95_normal"] = [round(max(0, ww_s - z * se_ws), 4), round(min(1, ww_s + z * se_ws), 4)]

# S3 分层两阶段召回估计（信号池 4,115 vs 非信号池 176,229）
s3s = by_group["S3_sig"]
s3n = by_group["S3_nonsig"]
N_sig, n_sig = 4115, len(s3s)
N_non, n_non = 176229, len(s3n)
sig_miss = sum(1 for r in s3s if r["label"] == "miss_auto")
non_miss = sum(1 for r in s3n if r["label"] == "miss_auto")
p_sig, p_non = sig_miss / n_sig, non_miss / n_non
est_miss = N_sig * p_sig + N_non * p_non
var_est = N_sig**2 * (1 - n_sig / N_sig) * p_sig * (1 - p_sig) / max(n_sig - 1, 1) + N_non**2 * (1 - n_non / N_non) * p_non * (1 - p_non) / max(n_non - 1, 1)
se_est = math.sqrt(var_est)
out["s3_recall_estimate"] = {
    "population_base_definition": "当前快照非保护、不在7个AI目标子树、未命中v3任何启用规则的笔记（含跨牌组卡按nid计）",
    "signal_pool_N": N_sig, "signal_sample_n": n_sig, "signal_miss_auto": sig_miss, "signal_miss_auto_rate": round(p_sig, 4),
    "signal_miss_review": sum(1 for r in s3s if r["label"] == "miss_review"),
    "nonsignal_pool_N": N_non, "nonsignal_sample_n": n_non, "nonsignal_miss_auto": non_miss,
    "estimated_total_missed_notes_in_180344": round(est_miss),
    "estimated_missed_ci95": [round(max(0, est_miss - z * se_est)), round(est_miss + z * se_est)],
    "relative_to_v3_pre_move_1051": None,
    "note": "信号池仅指 cand_flags 粗信号位命中（含 Cursor 游标/营销/述职等宽噪声），非信号池漏迁率为0；漏迁估计区间较宽，仅作量级参考",
}

(WORK / "labels_v3_baseline.json").write_text(json.dumps(records, ensure_ascii=False, indent=2), encoding="utf-8")
(OUT_DIR / "S1-S4基线分层抽样判读结果.json").write_text(json.dumps(out, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps({k: v for k, v in out.items() if k in ("groups", "s1b_stratified_population_estimate", "s4b_stratified_weighted", "s3_recall_estimate")}, ensure_ascii=False, indent=2))
print("\nS1b by rule:")
for r, st in out["s1b_by_rule"].items():
    print(f"  {r:16s} N={st['stratum_population']:4d} n={st['n']:3d} c={st['c']:3d}({st['c_rate']:.1%}) s={st['s']:2d}({st['s_rate']:.1%}) w={st['w']:2d}({st['w_rate']:.1%}) CI_c={st['c_wilson95']}")
print("S4b by deck top:")
for d, st in sorted(out["s4b_stratified_weighted"]["by_current_deck"].items(), key=lambda kv: -kv[1]["stratum_population"])[:10]:
    print(f"  {d:45s} N={st['stratum_population']:4d} n={st['n']:2d} c={st['c_rate']} s={st['s_rate']} w={st['w_rate']}")
