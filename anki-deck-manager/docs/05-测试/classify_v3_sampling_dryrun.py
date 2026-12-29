#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""v3 分层抽样、黄金回归集整理与存量/孤儿卡 dry-run 生成脚本（全程只读快照与 Rust 缓存）。

输入：
  - Rust example 产出的 eval_cache.sqlite（规则命中、题干主干、选项、干净分类、pre->cur 卡片级去向均由 Rust 计算）
  - 15:08 pre_v1_snapshot.anki2 / current_snapshot.anki2（只读，仅查 notes/cards 原字段以补充展示）
  - 台账只读副本 ledger_copy.db（或 Rust 缓存里的 in_ledger/ledger_kind）
  - 既有标注样本 /private/tmp/classify_eval/sample_moved_160_labeled.json 等

注意：
  - 本脚本不做任何规则正则匹配模拟，所有规则命中均来自 Rust example 写入的 hits 表。
  - 样本判读标签由后续逐条判读脚本写入 labels JSON，本脚本只负责抽样与 dry-run 结构组装。
"""
import collections
import csv
import json
import math
import pathlib
import random
import sqlite3

SEED = 20261228
CUR_DB = "/private/tmp/classify_eval_v3/v3_cur/eval_cache.sqlite"
PRE_DB_CACHE = "/private/tmp/classify_eval_v3/v3_pre/eval_cache.sqlite"
OUT_DIR = pathlib.Path("/Volumes/SanDis1TB/WK/WK-Tools/tools-anki-help/anki-deck-manager/docs/05-测试/附件-分类规则v3-2026-12-28")
WORK_DIR = pathlib.Path("/private/tmp/classify_eval_v3/sampling")
WORK_DIR.mkdir(parents=True, exist_ok=True)
OUT_DIR.mkdir(parents=True, exist_ok=True)

AH_TARGET_ROOTS = [
    "AI智能体::01-提示词",
    "AI智能体::02-Skills",
    "AI智能体::03-Harness",
    "AI智能体::04-智能体",
    "管个人::一人公司::AI生图",
    "管个人::一人公司::AI视频",
    "管个人::一人公司::AI写作",
]


def under(deck: str, prefix: str) -> bool:
    return deck == prefix or deck.startswith(prefix + "::")


def wilson(k: int, n: int, z: float = 1.96):
    if n == 0:
        return [None, None]
    p = k / n
    den = 1 + z * z / n
    center = (p + z * z / (2 * n)) / den
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / den
    return [round(max(0.0, center - half), 4), round(min(1.0, center + half), 4)]


def load_notes_map(conn):
    out = {}
    for row in conn.execute("SELECT nid, deck_ui, clean_category, stem, options_preview, source_text, tags, note_type, cand_flags, in_ledger, ledger_kind, ledger_deck FROM notes"):
        keys = ["nid", "deck_ui", "clean_category", "stem", "options_preview", "source_text", "tags", "note_type", "cand_flags", "in_ledger", "ledger_kind", "ledger_deck"]
        out[row[0]] = dict(zip(keys, row))
    return out


def load_hits(conn, job):
    out = {}
    for row in conn.execute("SELECT nid, winner_rule, winner_target, decision, matched_rule_ids, in_scope, protected FROM hits WHERE job_name=?", (job,)):
        out[row[0]] = {
            "winner_rule": row[1], "winner_target": row[2], "decision": row[3],
            "matched_rule_ids": json.loads(row[4]), "in_scope": row[5], "protected": row[6],
        }
    return out


def stratified_sample(pool, k, key_fn, rng):
    groups = collections.defaultdict(list)
    for x in pool:
        groups[key_fn(x)].append(x)
    picked = []
    # 固定层顺序，保证跨平台可复现
    for key in sorted(groups.keys(), key=lambda s: str(s)):
        items = sorted(groups[key], key=lambda r: r["nid"])
        rng.shuffle(items)
        take = min(len(items), k(key, len(items)) if callable(k) else k)
        picked.extend(items[:take])
    return picked


def main():
    rng = random.Random(SEED)
    cur_conn = sqlite3.connect(f"file:{CUR_DB}?mode=ro", uri=True)
    pre_cache = sqlite3.connect(f"file:{PRE_DB_CACHE}?mode=ro", uri=True)
    # 卡片 nid -> 预快照首卡 pre_deck（与 nid 首卡一致，跨牌组为 0 已验证）
    cur_notes = load_notes_map(cur_conn)
    pre_notes = load_notes_map(pre_cache)

    cur_v3v2 = load_hits(cur_conn, "v3-v2")
    cur_v3v1 = load_hits(cur_conn, "v3-v1")
    cur_v3all = load_hits(cur_conn, "v3-v2-all")
    pre_v3v2 = load_hits(pre_cache, "v3-v2")
    pre_v3v1 = load_hits(pre_cache, "v3-v1")
    be_cache = sqlite3.connect("file:/private/tmp/classify_eval_v3/pre_ablation2/eval_cache.sqlite?mode=ro", uri=True)
    pre_builtin_ex = load_hits(be_cache, "builtin-example")

    tasks = []

    def add_task(group, nid, origin_deck, cur_deck, rule, target, extra=None, stratum="", stratum_n=0):
        ninfo = cur_notes.get(nid) or pre_notes.get(nid)
        rec = {
            "task_id": f"T{len(tasks)+1:03d}",
            "group": group,
            "nid": nid,
            "origin_deck": origin_deck,
            "cur_deck": cur_deck,
            "rule_id": rule,
            "proposed_target": target,
            "stratum": stratum,
            "stratum_n": stratum_n,
            "clean_category": ninfo["clean_category"],
            "stem": ninfo["stem"],
            "options_preview": ninfo["options_preview"],
            "source_text": ninfo["source_text"],
            "tags": ninfo["tags"],
            "cand_flags": ninfo["cand_flags"],
            "in_ledger": ninfo["in_ledger"],
            "ledger_kind": ninfo["ledger_kind"],
            "ledger_deck": ninfo["ledger_deck"],
        }
        if extra:
            rec.update(extra)
        tasks.append(rec)

    # ---- S1a：当前生产默认保护口径，v3-v2 与 v3-v1 拟迁 Move 并集全查 ----
    s1a_nids = sorted({
        nid for nid, h in cur_v3v2.items()
        if h["in_scope"] == 1 and h["protected"] == 0 and h["decision"] == "move"
    } | {
        nid for nid, h in cur_v3v1.items()
        if h["in_scope"] == 1 and h["protected"] == 0 and h["decision"] == "move"
    })
    for nid in s1a_nids:
        h2 = cur_v3v2.get(nid)
        h1 = cur_v3v1.get(nid)
        t2 = h2["winner_target"] if h2 and h2["decision"] == "move" else ""
        t1 = h1["winner_target"] if h1 and h1["decision"] == "move" else ""
        add_task("S1a", nid, cur_notes[nid]["deck_ui"], cur_notes[nid]["deck_ui"],
                 (h2 or h1)["winner_rule"], t2 or t1,
                 extra={"v1_target": t1, "v2_target": t2, "v1_rule": (h1 or {})["winner_rule"] if h1 else "", "v2_rule": (h2 or {})["winner_rule"] if h2 else ""},
                 stratum=(h2 or h1)["winner_rule"], stratum_n=len(s1a_nids))

    # ---- S1b：15:08 基线快照 v3-v2 Move 池按 winner_rule 分层抽样 ----
    s1b_pool = [dict(nid=nid, **h) for nid, h in pre_v3v2.items() if h["in_scope"] == 1 and h["protected"] == 0 and h["decision"] == "move"]
    alloc_s1b = {
        "v3-agent-core": 50, "v3-dify": 25, "v3-kb-rag": 25, "v3-harness": 20, "v3-prompt": 20,
        "v3-image": 15, "v3-video": 10, "v3-skill": 10, "v3-writing": 9,
    }
    stratum_sizes_s1b = collections.Counter(x["winner_rule"] for x in s1b_pool)
    s1b_picked = stratified_sample(s1b_pool, lambda k, n: min(n, alloc_s1b.get(k, 0)), lambda x: x["winner_rule"], rng)
    for x in s1b_picked:
        nid = x["nid"]
        add_task("S1b", nid, pre_notes[nid]["deck_ui"], cur_notes[nid]["deck_ui"], x["winner_rule"], x["winner_target"],
                 extra={"pre_v1_target": pre_v3v1[nid]["winner_target"] if nid in pre_v3v1 and pre_v3v1[nid]["decision"] == "move" else ""},
                 stratum=x["winner_rule"], stratum_n=stratum_sizes_s1b[x["winner_rule"]])

    # ---- S2：多规则重叠/边界冲突（pre 快照上 matched_rule_ids >= 2 且 v3-v2 Move） ----
    s2_pool = [dict(nid=nid, **h) for nid, h in pre_v3v2.items() if h["in_scope"] == 1 and h["protected"] == 0 and h["decision"] == "move" and len(h["matched_rule_ids"]) >= 2]
    s2_picked = stratified_sample(s2_pool, 4, lambda x: ",".join(sorted(x["matched_rule_ids"])), rng)[:30]
    for x in s2_picked:
        nid = x["nid"]
        add_task("S2", nid, pre_notes[nid]["deck_ui"], cur_notes[nid]["deck_ui"], x["winner_rule"], x["winner_target"],
                 extra={"matched_rule_ids": x["matched_rule_ids"]}, stratum="multi_rule", stratum_n=len(s2_pool))

    # ---- S3：非保护未命中 v3-v2 笔记中，信号候选池 vs 非信号池两阶段召回 ----
    # 未命中定义：in_scope=1 且 protected=0 且在 cur_v3v2 中不存在（无任何启用规则匹配）
    all_unmatched_nonprot = [nid for nid, n in cur_notes.items() if n["deck_ui"] != "(未知牌组)" and n["cand_flags"] and False]
    # 直接用 Rust 写好的 in_scope / protected 与 cand_flags；排除 protected_builtin_v2（v2 保护前缀）
    s3_base = [
        n for n in cur_notes.values()
        if n["cand_flags"] & 64 == 0 and n["deck_ui"] != "(未知牌组)" and n["nid"] not in cur_v3v2
        # 且当前不在 AnkiHub 7 个目标牌组子树里（避免把已在目标子树只是没触发规则的笔记算漏迁）
        and not any(under(n["deck_ui"], t) for t in AH_TARGET_ROOTS)
    ]
    sig_pool = [n for n in s3_base if (n["cand_flags"] & 15) != 0]
    nonsig_pool = [n for n in s3_base if (n["cand_flags"] & 15) == 0]
    s3_sig_picked = stratified_sample(sig_pool, 25, lambda n: n["deck_ui"].split("::")[0], rng)
    s3_nonsig_picked = stratified_sample(nonsig_pool, 6, lambda n: n["deck_ui"].split("::")[0], rng)
    for n in s3_sig_picked:
        add_task("S3_sig", n["nid"], n["deck_ui"], n["deck_ui"], "", "", stratum="signal_pool", stratum_n=len(sig_pool))
    for n in s3_nonsig_picked:
        add_task("S3_nonsig", n["nid"], n["deck_ui"], n["deck_ui"], "", "", stratum="nonsignal_pool", stratum_n=len(nonsig_pool))

    # ---- S4a：AI智能体 根直挂 + 04-智能体 直挂保护池的 v3-v2 反事实 Move 推荐 ----
    s4a_pool = []
    for nid, n in cur_notes.items():
        if n["deck_ui"] in ("AI智能体", "AI智能体::04-智能体"):
            h = cur_v3v2.get(nid)
            if h and h["protected"] == 1 and h["decision"] == "move":
                s4a_pool.append(dict(nid=nid, **h))
    s4a_sizes = collections.Counter(x["winner_rule"] for x in s4a_pool)
    s4a_picked = stratified_sample(s4a_pool, lambda _key, size: min(size, max(5, round(40 * size / len(s4a_pool)))), lambda x: x["winner_rule"], rng)
    for x in s4a_picked:
        nid = x["nid"]
        add_task("S4a", nid, cur_notes[nid]["deck_ui"], cur_notes[nid]["deck_ui"], x["winner_rule"], x["winner_target"],
                 stratum=x["winner_rule"], stratum_n=s4a_sizes[x["winner_rule"]])

    # ---- S4b：v1 可归因存量（run1 Move 且仍留目标子树 ∪ 台账 191 rule_moved）分层抽 100 ----
    cur_notes_map = cur_notes
    stock_pool_nids = set()
    for nid, (w_target, dec) in []:
        pass
    # 计算 run1_still：pre builtin-example Move 且当前首卡牌组仍处 winner_target 子树
    run1_still = set()
    run1_elsewhere = set()
    for nid, h in pre_builtin_ex.items():
        if h["decision"] == "move" and h["winner_target"] != "__keep__":
            cd = cur_notes_map[nid]["deck_ui"]
            if under(cd, h["winner_target"]):
                run1_still.add(nid)
            else:
                run1_elsewhere.add(nid)
    ledger_moved = {nid for nid, n in cur_notes.items() if n["in_ledger"] == 1 and n["ledger_kind"] == "rule_moved"}
    stock_set = run1_still | ledger_moved
    stock_pool = []
    for nid in sorted(stock_set):
        cd = cur_notes[nid]["deck_ui"]
        stock_pool.append({"nid": nid, "deck": cd, "src_group": "ledger_r3" if nid in ledger_moved else "run1_replay"})
    s4b_sizes = collections.Counter(x["deck"] if not x["deck"].startswith("管个人::") else x["deck"] for x in stock_pool)
    s4b_picked = stratified_sample(stock_pool, lambda k, n: min(n, max(4, round(100 * n / len(stock_pool)))), lambda x: x["deck"], rng)
    for x in s4b_picked:
        nid = x["nid"]
        n = cur_notes[nid]
        pd_row = cur_conn.execute("SELECT pre_deck, pre_did, pre_did_still_exists FROM card_origins WHERE nid=? LIMIT 1", (nid,)).fetchone()
        add_task("S4b", nid, pd_row[0] or "", n["deck_ui"], "stock", n["deck_ui"],
                 extra={"pre_did": pd_row[1], "pre_did_exists_in_pre": pd_row[2], "stock_source": x["src_group"],
                        "ledger_moved": 1 if nid in ledger_moved else 0},
                 stratum=n["deck_ui"], stratum_n=s4b_sizes[n["deck_ui"]])

    # 保存完整样本元数据（供后续判读后计算指标）与紧凑判读表
    meta_path = WORK_DIR / "tasks_full.json"
    meta_path.write_text(json.dumps(tasks, ensure_ascii=False, indent=2), encoding="utf-8")
    print("TOTAL tasks:", len(tasks))
    print("by group:", dict(collections.Counter(t["group"] for t in tasks)))
    print("stratum sizes S3 sig/nonsig:", len(sig_pool), len(nonsig_pool), "S3 base total unmatched non-target nonprot:", len(s3_base))
    print("stock pool size (run1_still | ledger191):", len(stock_pool), "run1_still=", len(run1_still), "ledger191=", len(ledger_moved), "run1_elsewhere=", len(run1_elsewhere))
    print("S4a pool size:", len(s4a_pool), dict(s4a_sizes))

    # 打印第一批供逐条判读（S1a 全部，每条一行精简文本）
    s1a_list = [t for t in tasks if t["group"] == "S1a"]
    print("\n=== S1a batch (count={}) ===".format(len(s1a_list)))
    for i, t in enumerate(s1a_list, 1):
        print(f"{t['task_id']}|{t['origin_deck']}|{t['rule_id']}|{t['proposed_target']}|v1:{t.get('v1_target','')}|{t['stem'].replace(chr(10),' ')[:85]}")


if __name__ == "__main__":
    main()
