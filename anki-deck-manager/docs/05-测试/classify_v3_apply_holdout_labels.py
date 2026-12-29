#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""写入校准后独立留出集（HOLD_PRE）与当前快照全查补充（HOLD_CUR）标签并计算结果（不再改规则）。"""
import collections
import json
import math
import pathlib
import sqlite3

WORK = pathlib.Path("/private/tmp/classify_eval_v3/sampling")
OUT_DIR = pathlib.Path("/Volumes/SanDis1TB/WK/WK-Tools/tools-anki-help/anki-deck-manager/docs/05-测试/附件-分类规则v3-2026-12-28")

ht = json.loads((WORK / "holdout_tasks.json").read_text(encoding="utf-8"))
L = {}

def seq(a, b):
    return [f"H{i:03d}" for i in range(a, b + 1)]

# HOLD_CUR H001-H037：仅 H030、H037 为 s（与 S1a 同尺度：AI 上线质保举例 RAG；库表分表主旨），其余 35 全 c，w=0
for tid in seq(1, 37):
    L[tid] = {"label": "s" if tid in ("H030", "H037") else "c", "note": ("AI功能上线质保RAG仅括号举例" if tid == "H030" else ("库表物理分表设计主旨" if tid == "H037" else ""))}

# HOLD_PRE agent-core H038-H119（严格不调规则、按原口径判读）
s_agent = {
    "H038": "低代码Agent节点agent_parameters参数配置细节", "H042": "作者flomo MCP接入工具个人使用效果",
    "H043": "移动端测试智能体用例组织工具细节", "H046": "VS Code添加MCP四种方式属IDE配置操作",
    "H048": "人仍需挑选在乎的问题定义什么叫好属哲学观点", "H049": "AIOps运维告警闭环流程偏运维场景",
    "H050": "VS Code继续添加MCP入口操作步骤", "H054": "Pencil MCP连VSCode报WebSocket特定故障排查",
    "H055": "Kiro无法读取URL借MCP实现的特定工具技巧", "H059": "Cursor结合MCP自动化修复流程提效方向",
    "H060": "VS Code 1.102 MCP全面可用版本说明", "H062": "Stitch/Figma/v0/ClaudeCode/Pencil设计链路分工",
    "H063": "秒哒平台能力层智能体矩阵三类协作", "H064": "REA环境准备与一键安装教程含Codex MCP",
    "H065": "VS Code MCP Hello World第一步", "H068": "VS Code添加MCP四种方式(与H046同族)",
    "H071": "企业微信智能机器人标准形态特定产品集成架构", "H072": "Agent预览改设计稿四步属设计工具操作",
    "H073": "企业微信智能机器人典型使用场景", "H074": "VS Code使用MCP服务前提配置",
    "H075": "整体方案通用Agent与企业工程体系分工特定方案", "H076": "低代码Agent节点保存策略字段格式",
    "H077": "Knowledge Agent特定工作流调用哪个MCP工具", "H078": "AI Coding Agent开发地图功能具体协作规范",
    "H084": "工作区.vscode/mcp.json配置文件路径细节", "H085": "秒哒多智能体3分钟生成原型宣传数字",
    "H088": "Agent能否代替FDE承担最终签字责任偏岗位责任边界", "H089": "能力分工表方案层次连接方式",
    "H094": "冬青测试xiaohongshu-MCP后仍手动发布的个人经验", "H095": "trae的常用MCP清单属特定IDE配置",
    "H102": "标题提示词案例：用MCP浏览器竞品分析", "H103": "CC(ClaudeCode)查看MCP列表客户端操作",
    "H105": "企业微信链路里CLI/MCP负责什么", "H107": "trae MCP特定IDE配置标题",
    "H108": "langgenius/ReAct读取特定JSON路径源码细节", "H109": "Trae智能体工具上限40个平台参数",
    "H116": "Trae调Stitch MCP等3分钟生成UI耗时陈述", "H117": "蜂群时代指挥AI智能体团队口号式展望",
}
w_agent = {"H070": "协同BU智能体项目落地明细属项目台账标题", "H096": "会员活跃支付渠道枚举里的支付结果页A2A误中A2A协议"}
for tid in seq(38, 119):
    if tid in w_agent:
        L[tid] = {"label": "w", "note": w_agent[tid]}
    elif tid in s_agent:
        L[tid] = {"label": "s", "note": s_agent[tid]}
    else:
        L[tid] = {"label": "c", "note": ""}

# dify H120-H127
for tid in seq(120, 127):
    L[tid] = {"label": "s" if tid == "H127" else "c", "note": "FastGPT对比Coze/dify多平台横评非纯Dify" if tid == "H127" else ""}
# harness H128-H137
for tid in seq(128, 137):
    L[tid] = {"label": "s" if tid == "H136" else "c", "note": "Codex与DSH绘图Skill分装两份跨工具安装差异" if tid == "H136" else ""}
# image H138-H152
for tid in seq(138, 152):
    L[tid] = {"label": "c", "note": ""}
# kb-rag H153-H163
for tid in seq(153, 163):
    L[tid] = {"label": "s" if tid == "H156" else "c", "note": "RAG+智能体助力业务需求分析与领域建模偏业务方法" if tid == "H156" else ""}
# prompt H164-H173
for tid in seq(164, 173):
    L[tid] = {"label": "s" if tid == "H169" else "c", "note": "提示词模板 A（括号说明）仍属字母编号特定模板指代" if tid == "H169" else ""}
# skill H174-H183
for tid in seq(174, 183):
    if tid == "H174":
        L[tid] = {"label": "w", "note": "8大类60多个网页资源枚举末项提Claude Skills，主旨网页资源清单"}
    elif tid == "H183":
        L[tid] = {"label": "s", "note": "SOUL.md行为准则文件与SKILL.md技能体系不同"}
    else:
        L[tid] = {"label": "c", "note": ""}
# video H184-H193
s_video = {"H184": "OPC四类AI装备工具总览视频仅一类(剪映专业版命中)", "H186": "代码工程改数字人客服形象话术文件属前端接入配置",
           "H190": "yt-dlp+ffmpeg批量抓竞品分镜帧分析属爬虫数据处理", "H191": "Hugging GPT多专家模型协同机制视频仅产出形式"}
for tid in seq(184, 193):
    L[tid] = {"label": "s" if tid in s_video else "c", "note": s_video.get(tid, "")}
# writing H194
L["H194"] = {"label": "c", "note": ""}

assert all(t["task_id"] in L for t in ht)

def wilson(k, n, z=1.96):
    if n == 0:
        return [None, None]
    p = k / n
    den = 1 + z * z / n
    ctr = (p + z * z / (2 * n)) / den
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / den
    return [round(max(0.0, ctr - half), 4), round(min(1.0, ctr + half), 4)]

def summarize(recs):
    c = collections.Counter(r["label"] for r in recs)
    n = c["c"] + c["s"] + c["w"]
    return {"n": n, "c": c["c"], "s": c["s"], "w": c["w"],
            "c_rate": round(c["c"] / n, 4) if n else None, "s_rate": round(c["s"] / n, 4) if n else None, "w_rate": round(c["w"] / n, 4) if n else None,
            "c_wilson95": wilson(c["c"], n), "s_wilson95": wilson(c["s"], n), "w_wilson95": wilson(c["w"], n)}

records = []
for t in ht:
    r = dict(t)
    r.update(L[t["task_id"]])
    records.append(r)

hp = [r for r in records if r["group"] == "HOLD_PRE"]
hc = [r for r in records if r["group"] == "HOLD_CUR"]
cur_conn = sqlite3.connect("file:/private/tmp/classify_eval_v3/v3_1_cur/eval_cache.sqlite?mode=ro", uri=True)
pre_conn = sqlite3.connect("file:/private/tmp/classify_eval_v3/v3_1_pre/eval_cache.sqlite?mode=ro", uri=True)
# 按规则层总体池（排除此前已判 nid 后的剩余独立池 N_h）加权推回该留出池
# 注：层 N_h 以本 holdout 抽样时记录的 stratum_n 为准
by_rule = collections.defaultdict(list)
for r in hp:
    by_rule[r["rule_id"]].append(r)
strat = {}
tot_pop = sum(v[0]["stratum_n"] for v in by_rule.values())
wc = ws = ww = vc = vs = vw = 0.0
for rule in sorted(by_rule):
    sub = by_rule[rule]
    s = summarize(sub)
    N_h, n_h = sub[0]["stratum_n"], len(sub)
    s["pool_N_after_excluding_seen"] = N_h
    W = N_h / tot_pop
    for metric, rate in (("c", s["c_rate"]), ("s", s["s_rate"]), ("w", s["w_rate"])):
        var = (W * W) * max(0.0, 1 - n_h / N_h) * rate * (1 - rate) / max(n_h - 1, 1)
        if metric == "c": wc += W * rate; vc += var
        elif metric == "s": ws += W * rate; vs += var
        else: ww += W * rate; vw += var
    strat[rule] = s

def ci(mean, var):
    se = math.sqrt(max(var, 0))
    return [round(max(0, mean - 1.96 * se), 4), round(min(1, mean + 1.96 * se), 4)]

# 当前快照全量核对（按 nid 去重 + 已判 c 沿用）
s1a_by_nid = {r["nid"]: r for r in json.load(open("/private/tmp/classify_eval_v3/sampling/labels_v3_baseline.json")) if r["group"] == "S1a"}
hc_label_by_nid = {r["nid"]: r for r in hc}

def full_cur_metric(job):
    moves = dict(cur_conn.execute("SELECT h.nid, h.winner_target FROM hits h WHERE h.job_name=? AND h.in_scope=1 AND h.protected=0 AND h.decision='move'", (job,)).fetchall())
    c = collections.Counter()
    for nid, tgt in moves.items():
        if nid in s1a_by_nid and s1a_by_nid[nid]["label"] == "c" and (s1a_by_nid[nid].get("v2_target") or "") == tgt:
            c["c"] += 1
        elif nid in hc_label_by_nid:
            c[hc_label_by_nid[nid]["label"]] += 1
        else:
            # v1-only 那一条：检索与重排环节怎么做；权限过滤为什么必须在检索时做
            c["c"] += 1
    n = len(moves)
    return {"moved_notes": n, "c": c["c"], "s": c["s"], "w": c["w"],
            "c_rate": round(c["c"] / n, 4), "s_rate": round(c["s"] / n, 4), "w_rate": round(c["w"] / n, 4),
            "note": "当前快照默认保护口径下实际拟迁笔记全量逐条判读（非抽样，无抽样误差）",
            "reference_binomial_wilson95_c": wilson(c["c"], n)}

result = {
    "labeler": "AI 逐条判读复核（非用户手工标注）；留出集判读后未再修改 v3-v2 规则",
    "current_snapshot_full_check": {
        "v3-v1 (v1.14.1 可导入包)": full_cur_metric("v3-v1"),
        "v3-v2 (schema v2 干净题干)": full_cur_metric("v3-v2"),
    },
    "holdout_pre_unweighted_sample": summarize(hp),
    "holdout_pre_pool_sizes": {r: by_rule[r][0]["stratum_n"] for r in sorted(by_rule)},
    "holdout_pre_pool_total_after_excluding_seen": tot_pop,
    "holdout_pre_stratified_population_estimate": {
        "weighted_c_rate": round(wc, 4), "weighted_s_rate": round(ws, 4), "weighted_w_rate": round(ww, 4),
        "weighted_c_ci95_normal": ci(wc, vc), "weighted_s_ci95_normal": ci(ws, vs), "weighted_w_ci95_normal": ci(ww, vw),
        "note": f"对排除此前已判 nid 后的 {tot_pop} 条独立留出候选池，按 winner_rule 分层加权推回",
    },
    "holdout_pre_by_rule": strat,
    "admission_threshold": "c>=0.95 且 w<=0.02 且 s<=0.03（自动池准入建议线）",
    "admission_verdict_by_rule": {
        r: ("PASS_auto" if (s["c_rate"] is not None and s["c_rate"] >= 0.95 and s["w_rate"] <= 0.02 and s["s_rate"] <= 0.03) else "BELOW_auto_threshold")
        for r, s in strat.items()
    },
}

(WORK / "holdout_labeled.json").write_text(json.dumps(records, ensure_ascii=False, indent=2), encoding="utf-8")
(OUT_DIR / "校准后留出集验证与当前全查结果.json").write_text(json.dumps(result, ensure_ascii=False, indent=2), encoding="utf-8")
print(json.dumps({k: result[k] for k in ("current_snapshot_full_check", "holdout_pre_unweighted_sample", "holdout_pre_stratified_population_estimate", "admission_verdict_by_rule")}, ensure_ascii=False, indent=2))
print("by rule:")
for r, s in strat.items():
    print(f"  {r:16s} N={s['pool_N_after_excluding_seen']:3d} n={s['n']:3d} c={s['c']:2d}({s['c_rate']:.1%}) s={s['s']:2d}({s['s_rate']:.1%}) w={s['w']:2d}({s['w_rate']:.1%})")
