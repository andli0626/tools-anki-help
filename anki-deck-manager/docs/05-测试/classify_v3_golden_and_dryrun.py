#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成黄金回归集 JSON 与三类 dry-run CSV（全部只读 Rust 评测缓存/快照，不写入真实库、不执行迁移）。

产物（写入 docs/05-测试/附件-分类规则v3-2026-12-28/）：
  1. 黄金回归集-分类规则-2026-12-28.json
  2. 当前拟迁明细-v3-v1与v3-v2对照-2026-12-28.csv
  3. review确认池候选-默认停用-2026-12-28.csv
  4. 可归因存量处置dry-run-2026-12-28.csv
  5. 孤儿牌组卡处置dry-run-2026-12-28.csv
  6. dryrun汇总-2026-12-28.json
"""
import collections
import csv
import datetime
import json
import pathlib
import re
import sqlite3

ROOT = pathlib.Path("/Volumes/SanDis1TB/WK/WK-Tools/tools-anki-help/anki-deck-manager")
OUT_DIR = ROOT / "docs/05-测试/附件-分类规则v3-2026-12-28"
TMP = pathlib.Path("/private/tmp/classify_eval_v3")
CACHE_CUR = TMP / "v3_1_cur/eval_cache.sqlite"
CACHE_PRE = TMP / "v3_1_pre/eval_cache.sqlite"
CACHE_ABL = TMP / "pre_ablation2/eval_cache.sqlite"
SNAP_CUR = "/Volumes/SanDis1TB/anki笔记/90-备份/classify/forensic/current_snapshot.anki2"
NOW = datetime.datetime.now().strftime("%Y-%m-%d %H:%M:%S")

AH_TARGET_ROOTS = [
    "AI智能体::01-提示词", "AI智能体::02-Skills", "AI智能体::03-Harness", "AI智能体::04-智能体",
    "管个人::一人公司::AI生图", "管个人::一人公司::AI视频", "管个人::一人公司::AI写作",
]
PROTECTED_PREFIXES = [
    "AI智能体", "管团队::AI工具", "管团队::AI Native", "管个人::一人公司::AI视频",
    "管个人::一人公司::AI生图", "管个人::一人公司::AI写作", "管个人::一人公司::AI建模",
    "关注项目", "业务专家", "解决方案", "管个人::NAS",
]


def under(deck: str, prefix: str) -> bool:
    return deck == prefix or deck.startswith(prefix + "::")


def is_protected(deck: str) -> bool:
    return any(under(deck, p) for p in PROTECTED_PREFIXES)


def ucmp(a, b):
    a = (a or "").lower()
    b = (b or "").lower()
    return (a > b) - (a < b)


def trunc(s, n=400):
    s = s or ""
    s = re.sub(r"\s+", " ", s)
    return s if len(s) <= n else s[: n - 1] + "…"


def load_hits(conn, job):
    out = {}
    for nid, rule, target, dec, prot, scope in conn.execute(
        "SELECT nid, winner_rule, winner_target, decision, protected, in_scope FROM hits WHERE job_name=?", (job,)
    ):
        out[nid] = {"rule": rule, "target": target, "decision": dec, "protected": bool(prot), "in_scope": bool(scope)}
    return out


def compact_hit(h):
    if not h:
        return {"hit": False}
    return {
        "hit": True, "rule": h["rule"], "target": h["target"], "decision": h["decision"],
        "protected": h["protected"], "in_scope": h["in_scope"],
        "effective_move": h["decision"] == "move" and h["in_scope"] and not h["protected"],
    }


# ---------------------------------------------------------------- 黄金回归集
def build_golden():
    cur_c = sqlite3.connect(f"file:{CACHE_CUR}?mode=ro", uri=True)
    pre_c = sqlite3.connect(f"file:{CACHE_PRE}?mode=ro", uri=True)
    abl_c = sqlite3.connect(f"file:{CACHE_ABL}?mode=ro", uri=True)

    pre_notes = {r[0]: {"deck": r[1], "protected": bool(r[2])} for r in pre_c.execute("SELECT nid, deck_ui, protected_builtin_v2 FROM notes")}
    jobs = {
        "pre_builtin_example": load_hits(abl_c, "builtin-example"),
        "pre_builtin_v2": load_hits(abl_c, "builtin-v2"),
        "pre_v3_v1": load_hits(pre_c, "v3-v1"),
        "pre_v3_v2": load_hits(pre_c, "v3-v2"),
        "pre_v3_v2_all": load_hits(pre_c, "v3-v2-all"),
        "cur_v3_v1": load_hits(cur_c, "v3-v1"),
        "cur_v3_v2": load_hits(cur_c, "v3-v2"),
        "cur_v3_v2_all": load_hits(cur_c, "v3-v2-all"),
    }

    records = []
    collections_meta = []

    def add_record(corpus, seq, nid, verdict, note, rule, origin_deck, target, category, text, src):
        r = {
            "record_id": f"{corpus}:{seq:03d}",
            "corpus": corpus,
            "nid": int(nid),
            "verdict": verdict,
            "verdict_note": note or "",
            "rule": rule or "",
            "origin_deck": origin_deck or "",
            "target_original": target or "",
            "category": trunc(category, 200),
            "text": trunc(text, 500),
            "source": src,
        }
        r["replay"] = {k: compact_hit(v.get(int(nid))) for k, v in jobs.items()}
        records.append(r)

    # 1. v1 160
    d = json.load(open("/private/tmp/classify_eval/sample_moved_160_labeled.json"))
    for i, x in enumerate(d, 1):
        add_record("v1_moved_160", i, x["nid"], x["verdict"], "", x.get("rule"), x.get("origin"), x.get("target"), x.get("cat"), x.get("q"), "sample_moved_160_labeled.json")
    collections_meta.append({
        "name": "v1_moved_160", "n": len(d), "verdict_counts": dict(collections.Counter(x["verdict"] for x in d)),
        "description": "2026-12-27 v1/builtin-example 迁移抽样 160 条既有标注（correct 99 / suboptimal 37 / wrong 24），保留原 verdict；wrong 19 条来自 ex-agent。",
    })

    # 2. v2 143
    d2 = json.load(open("/private/tmp/classify_eval/sample_v2_143_labeled.json"))
    for i, x in enumerate(d2, 1):
        add_record("v2_143", i, x["nid"], x["verdict"], x.get("rule_name", ""), x.get("rule"), x.get("origin"), x.get("target"), x.get("cat"), x.get("q"), "sample_v2_143_labeled.json")
    collections_meta.append({
        "name": "v2_143", "n": len(d2), "verdict_counts": dict(collections.Counter(x["verdict"] for x in d2)),
        "description": "2026-12-27 v2 候选迁移抽样 143 条既有标注（c 108 / s 20 / w 15）。原 v2 抽样验证报告在剔除 13 条边界样本后给出 n=130 子集口径（c 81.5% / s 14.6% / w 3.8%）；本文件保留 143 条全量标签，两套口径不混用。",
    })

    # 3. unmatched 120 参考池（未标注）
    du = json.load(open("/private/tmp/classify_eval/sample_unmatched_120.json"))
    for i, x in enumerate(du, 1):
        add_record("unmatched_120", i, x["nid"], "unlabeled", "未命中随机参考池，未逐条标注", "", x.get("deck"), "", x.get("cat"), x.get("q"), "sample_unmatched_120.json")
    collections_meta.append({"name": "unmatched_120", "n": len(du), "verdict_counts": {"unlabeled": len(du)}, "description": "未命中规则的随机参考池（120 条，未标注，仅作对照）。"})

    # 4. 本次 627 基线（含 S1-S4）
    base = json.load(open(TMP / "sampling/labels_v3_baseline.json"))
    for x in base:
        add_record(f"baseline_{x['group']}", int(x["task_id"][1:]), x["nid"], x["label"], x.get("note"),
                   x.get("rule_id") or x.get("v2_rule") or x.get("v1_rule"),
                   x.get("origin_deck"), x.get("proposed_target"), x.get("clean_category"), x.get("stem"), "labels_v3_baseline.json")
    collections_meta.append({
        "name": "baseline_S1-S4_627", "n": len(base),
        "group_counts": dict(collections.Counter(x["group"] for x in base)),
        "verdict_counts": dict(collections.Counter(x["label"] for x in base)),
        "description": "2026-12-28 校准前 v3 分层抽样 627 条（S1a 80/S1b 184/S2 23/S3 161/S4a 68/S4b 111），AI 逐条判读复核，非用户手工标注。",
    })

    # 5. holdout 194
    hold = json.load(open(TMP / "sampling/holdout_labeled.json"))
    for x in hold:
        add_record(f"holdout_{x['group']}", int(x["task_id"][1:]), x["nid"], x["label"], x.get("note"),
                   x.get("rule_id"), x.get("origin_deck"), x.get("proposed_target"), x.get("clean_category"), x.get("stem"), "holdout_labeled.json")
    collections_meta.append({
        "name": "holdout_194", "n": len(hold),
        "group_counts": dict(collections.Counter(x["group"] for x in hold)),
        "verdict_counts": dict(collections.Counter(x["label"] for x in hold)),
        "description": "校准后独立留出集：HOLD_CUR 37 条（当前快照默认保护口径新增拟迁全查）+ HOLD_PRE 157 条（15:08 pre 池按 winner_rule 分层、排除旧 nid 后抽取）；判读完成后未再调整 v3-v2 规则。",
    })

    # 回放对照指标
    def outcome_for(rec, job):
        nid = rec["nid"]
        h = jobs[job].get(nid)
        pn = pre_notes.get(nid)
        if pn is None:
            return "not_in_pre_snapshot"
        old_t = rec["target_original"]
        if pn["protected"]:
            return "protected_by_v3_prefix"
        if h is None:
            return "no_rule_match"
        if h["decision"] == "move":
            return "retained_same_target" if h["target"] == old_t else "redirected_other_target"
        return "keep_decision"

    def replay_metrics(corpus, good_vals, bad_vals, sub_vals=()):
        recs = [r for r in records if r["corpus"] == corpus]
        out = {"corpus": corpus, "n": len(recs), "by_job": {}}
        for job in ("pre_v3_v1", "pre_v3_v2"):
            out["by_job"][job] = {}
            for label_name, vals in (("good", good_vals), ("bad", bad_vals), ("suboptimal", sub_vals)):
                sub = [r for r in recs if r["verdict"] in vals]
                if not sub:
                    continue
                oc = collections.Counter(outcome_for(r, job) for r in sub)
                out["by_job"][job][label_name] = {"n": len(sub), **{k: oc.get(k, 0) for k in (
                    "retained_same_target", "redirected_other_target", "protected_by_v3_prefix", "no_rule_match", "keep_decision", "not_in_pre_snapshot")}}
        return out

    replay_metrics_list = [
        replay_metrics("v1_moved_160", {"correct"}, {"wrong"}, {"suboptimal"}),
        replay_metrics("v2_143", {"c"}, {"w"}, {"s"}),
    ]

    # v3 命中计数、导入安全性等
    golden = {
        "title": "分类规则黄金回归集（既有标注 + 2026-12-28 基线与留出判读 + 新旧规则回放）",
        "generated_at": NOW,
        "labeler_note": "所有 2026-12-28 新增标签为 AI 逐条判读复核，非用户手工标注；留出集判读后未再修改规则参数。",
        "label_semantics": {
            "c": "符合目标专题牌组", "s": "次优（相关但更适合更具体牌组或原位语境）", "w": "误迁（主题不符/词义误伤/顺带提及）",
            "keep": "S3 应保留原位", "miss_auto": "S3 可自动迁移但未命中", "miss_review": "S3 宜转人工确认但未命中",
            "correct": "既有标注：正确", "suboptimal": "既有标注：次优", "wrong": "既有标注：误迁", "unlabeled": "参考池未标注",
        },
        "collections": collections_meta,
        "replay_jobs": {
            "pre_builtin_example": "15:08 pre 快照上回放 builtin-example（run 1 规则）",
            "pre_builtin_v2": "15:08 pre 快照上回放 builtin-v2",
            "pre_v3_v1": "15:08 pre 快照上校准后 v3 的 v1.14.1 兼容包",
            "pre_v3_v2": "15:08 pre 快照上校准后 v3 的 schema v2 草案（干净题干）",
            "cur_v3_v1": "当前快照上校准后 v3 的 v1.14.1 兼容包（生产默认保护口径，effective_move 才是会执行的迁移）",
            "cur_v3_v2": "当前快照上校准后 v3 的 schema v2 草案",
        },
        "replay_metrics": replay_metrics_list,
        "records": records,
    }
    p = OUT_DIR / "黄金回归集-分类规则-2026-12-28.json"
    p.write_text(json.dumps(golden, ensure_ascii=False, indent=2), encoding="utf-8")
    print("WROTE", p, "records=", len(records))
    print("golden replay metrics:")
    for m in replay_metrics_list:
        print(" ", m["corpus"], {job: m["by_job"][job] for job in m["by_job"]})
    return golden


# ---------------------------------------------------------------- 1) 当前拟迁 + review 候选
def build_current_moves():
    cur_c = sqlite3.connect(f"file:{CACHE_CUR}?mode=ro", uri=True)
    notes = {r[0]: {"deck": r[1], "stem": r[2], "clean_category": r[3], "in_ledger": r[4], "ledger_kind": r[5]}
             for r in cur_c.execute("SELECT nid, deck_ui, stem, clean_category, in_ledger, ledger_kind FROM notes")}

    def load_moves(job):
        out = {}
        for nid, rule, target, dec, prot, scope in cur_c.execute(
            "SELECT nid, winner_rule, winner_target, decision, protected, in_scope FROM hits WHERE job_name=?", (job,)
        ):
            if dec == "move" and scope and not prot:
                out[nid] = {"rule": rule[:-3] if rule.endswith(":v1") else rule, "target": target}
        return out

    mv1 = load_moves("v3-v1")
    mv2 = load_moves("v3-v2")
    mv_all = load_moves("v3-v2-all")

    base = {int(r["nid"]): r for r in json.load(open(TMP / "sampling/labels_v3_baseline.json")) if r["group"] == "S1a"}
    hold = {int(r["nid"]): r for r in json.load(open(TMP / "sampling/holdout_labeled.json")) if r["group"] == "HOLD_CUR"}
    MANUAL = {1797845866999: ("c", "检索与重排环节怎么做；权限过滤为什么必须在检索时做？——知识库 RAG 主题明确，v1 独有恢复项")}

    def label_of(nid):
        if nid in MANUAL:
            return MANUAL[nid][0], MANUAL[nid][1], "人工补核（v1 独有 1 条）"
        if nid in hold:
            return hold[nid]["label"], hold[nid].get("note", ""), "HOLD_CUR 补判"
        if nid in base:
            return base[nid]["label"], base[nid].get("note", ""), "S1a 基线判读"
        return "", "", "未判读"

    union = sorted(set(mv1) | set(mv2), key=lambda n: (-len(notes[n]["deck"]), n))
    rows = []
    cnt = collections.Counter()
    for nid in union:
        n = notes.get(nid, {})
        lab, lnote, lsrc = label_of(nid)
        v1 = mv1.get(nid)
        v2 = mv2.get(nid)
        rev = mv_all.get(nid) if nid not in mv2 else None
        rows.append({
            "nid": nid, "cur_deck": n.get("deck", ""), "stem": trunc(n.get("stem", ""), 300),
            "clean_category": trunc(n.get("clean_category", ""), 120),
            "in_v3_v1_move": int(bool(v1)), "v3_v1_rule": v1["rule"] if v1 else "", "v3_v1_target": v1["target"] if v1 else "",
            "in_v3_v2_move": int(bool(v2)), "v3_v2_rule": v2["rule"] if v2 else "", "v3_v2_target": v2["target"] if v2 else "",
            "label": lab, "label_note": lnote, "label_source": lsrc,
            "review_candidate_only": int(bool(rev)), "review_rule": rev["rule"] if rev else "", "review_target": rev["target"] if rev else "",
        })
        cnt[(lab, "v1" if v1 else "", "v2" if v2 else "")] += 1

    p = OUT_DIR / "当前拟迁明细-v3-v1与v3-v2对照-2026-12-28.csv"
    with open(p, "w", encoding="utf-8-sig", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0].keys()))
        w.writeheader()
        w.writerows(rows)
    print("WROTE", p, "rows=", len(rows), "v1=", len(mv1), "v2=", len(mv2))
    # 指标
    for tag, sub in (("v3-v1", [r for r in rows if r["in_v3_v1_move"]]), ("v3-v2", [r for r in rows if r["in_v3_v2_move"]])):
        c = collections.Counter(r["label"] for r in sub)
        print(f"  {tag}: n={len(sub)} labels={dict(c)}")
    # review-only 候选
    rev_rows = []
    for nid, rev in sorted(mv_all.items()):
        if nid in mv2:
            continue
        n = notes.get(nid, {})
        lab, lnote, lsrc = "", "", ""
        rev_rows.append({"nid": nid, "cur_deck": n.get("deck", ""), "stem": trunc(n.get("stem", ""), 300), "clean_category": trunc(n.get("clean_category", ""), 120),
                         "review_rule": rev["rule"], "review_target": rev["target"], "label": lab, "label_source": lsrc, "status": "review候选（对应规则 enabled:false，默认不执行；未逐条判读）"})
    pr = OUT_DIR / "review确认池候选-默认停用-2026-12-28.csv"
    with open(pr, "w", encoding="utf-8-sig", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rev_rows[0].keys()))
        w.writeheader()
        w.writerows(rev_rows)
    print("WROTE", pr, "rows=", len(rev_rows), "by_review_rule=", dict(collections.Counter(r["review_rule"] for r in rev_rows)))
    return {"union": len(rows), "v1_moves": len(mv1), "v2_moves": len(mv2),
            "v1_labels": dict(collections.Counter(r["label"] for r in rows if r["in_v3_v1_move"])),
            "v2_labels": dict(collections.Counter(r["label"] for r in rows if r["in_v3_v2_move"])),
            "review_only": len(rev_rows), "review_by_rule": dict(collections.Counter(r["review_rule"] for r in rev_rows))}


# ---------------------------------------------------------------- 2) 可归因存量处置 dry-run
def build_stock_dryrun():
    cur_c = sqlite3.connect(f"file:{CACHE_CUR}?mode=ro", uri=True)
    abl_c = sqlite3.connect(f"file:{CACHE_ABL}?mode=ro", uri=True)
    snap = sqlite3.connect(f"file:{SNAP_CUR}?mode=ro", uri=True)
    snap.create_collation("unicase", ucmp)
    cur_deck_ids = {r[0] for r in snap.execute("SELECT id FROM decks")}

    notes = {r[0]: {"deck": r[1], "stem": r[2], "in_ledger": r[3], "ledger_kind": r[4]}
             for r in cur_c.execute("SELECT nid, deck_ui, stem, in_ledger, ledger_kind FROM notes")}
    t1 = {n for n, v in notes.items() if v["in_ledger"] == 1 and v["ledger_kind"] == "rule_moved"}

    # 15:08 pre builtin-example（run 1 规则回放）
    r1 = {nid: (tgt, dec) for nid, tgt, dec in abl_c.execute(
        "SELECT nid, winner_target, decision FROM hits WHERE job_name='builtin-example' AND in_scope=1")}
    t2 = {n for n, (tgt, dec) in r1.items() if dec == "move" and tgt != "__keep__" and n in notes and under(notes[n]["deck"], tgt)}

    # card_origins：真实 did 变化且当前进入 AH 7 目标子树
    co = cur_c.execute(
        "SELECT cid, nid, cur_did, cur_deck, pre_did, pre_deck FROM card_origins WHERE pre_did IS NOT NULL AND cur_did != pre_did"
    ).fetchall()
    ah_cards = [r for r in co if r[3] != "<deleted-did>" and any(under(r[3], t) for t in AH_TARGET_ROOTS)]
    t3_notes = {r[1] for r in ah_cards if r[1] not in (t1 | t2)}
    # 补充：T1 台账笔记的所有卡（含 17 条 15:08 后新建、pre_did 为 NULL 或当前未在 AH 的）
    all_cards_by_nid = collections.defaultdict(list)
    for r in cur_c.execute("SELECT cid, nid, cur_did, cur_deck, pre_did, pre_deck FROM card_origins"):
        all_cards_by_nid[r[1]].append(r)

    v3h = load_hits(cur_c, "v3-v2")
    v3all = load_hits(cur_c, "v3-v2-all")

    rows = []
    action_counts = collections.Counter()
    tier_notes = {"T1_ledger": set(), "T2_run1_replay": set(), "T3_other_since_1508": set()}
    for tier, nids in (("T1_ledger", t1), ("T2_run1_replay", t2), ("T3_other_since_1508", t3_notes)):
        for nid in sorted(nids):
            n = notes.get(nid)
            if not n:
                continue
            tier_notes[tier].add(nid)
            for cid, cnid, cur_did, cur_deck, pre_did, pre_deck in sorted(all_cards_by_nid.get(nid, []), key=lambda x: x[0]):
                pre_did_exists = (pre_did in cur_deck_ids) if pre_did is not None else False
                h = v3h.get(nid)
                rec_target = ""
                rec_rule = ""
                raw_dec = ""
                prot = ""
                if h and h["decision"] == "move" and h["target"] != cur_deck:
                    rec_target, rec_rule, raw_dec, prot = h["target"], h["rule"], h["decision"], int(h["protected"])
                elif h:
                    raw_dec, prot = h["decision"], int(h["protected"])
                rev_h = v3all.get(nid)
                rev_target = rev_h["target"] if (rev_h and rev_h["decision"] == "move" and rev_h["rule"].startswith("v3-rev-") and rev_h["target"] != cur_deck) else ""
                rev_rule = rev_h["rule"] if rev_target else ""

                # suggested_action 启发式（dry-run 建议，未逐条判读）
                if tier == "T1_ledger":
                    action = "保留原位"
                    reason = "T1 精确台账（run3 rule_moved 191 条；S4b 台账样本 9/9 c，质量高）；默认仅人工抽检"
                elif rec_target:
                    action = "去更具体现有牌组"
                    reason = f"v3-v2 反事实命中 {rec_rule}→{rec_target}（当前在保护前缀内不会自动执行；S4a 对同池抽查 c=85.3%，建议逐条确认）"
                elif pre_did_exists and pre_did is not None and pre_deck and pre_deck != cur_deck and pre_deck.startswith("AI智能体::"):
                    action = "回原现有牌组(pre_did仍存在)"
                    reason = f"原 did 仍在 current 快照且原牌组 {pre_deck} 比当前更具体（子牌组上提到父牌组），建议回原；未逐条判读"
                elif cur_deck == "AI智能体::04-智能体":
                    if pre_did_exists and pre_did is not None and pre_deck and not is_protected(pre_deck):
                        action = "人工复核"
                        reason = f"S4b 抽样：留 04-智能体直挂 c≈51%/s≈28%/w≈21%；pre_did 仍存在（原牌组 {pre_deck}），需按题干确认保留原位/回原 pre_deck（未逐条判读）"
                    else:
                        action = "人工复核"
                        reason = "S4b 抽样：留 04-智能体直挂 c≈51%/s≈28%/w≈21%；v3 无更具体推荐，需逐条确认（未逐条判读）"
                elif any(under(cur_deck, t) for t in AH_TARGET_ROOTS):
                    action = "保留原位"
                    reason = "当前已在具体专题牌组（非 04-智能体直挂）；v3 无反事实更具体推荐；S4b 同层抽样以 c 为主但含 s/w，建议抽检"
                else:
                    action = "人工复核"
                    reason = "当前牌组不在 7 个目标子树内或信息不足，需人工确认"
                action_counts[(tier, action)] += 1
                rows.append({
                    "nid": nid, "cid": cid, "cur_did": cur_did, "cur_deck": cur_deck,
                    "pre_did": pre_did if pre_did is not None else "", "pre_deck": pre_deck or "",
                    "pre_did_current_exists": (int(pre_did_exists) if pre_did is not None else ""),
                    "attribution_tier": tier, "in_ledger": 1 if nid in t1 else 0,
                    "ledger_kind": n["ledger_kind"] if nid in t1 else "",
                    "v3_v2_hit_rule": h["rule"] if h else "", "v3_v2_raw_decision": raw_dec,
                    "v3_v2_protected": prot, "v3_v2_recommended_target": rec_target,
                    "v3_v2_all_review_rule": rev_rule, "v3_v2_all_review_target": rev_target,
                    "suggested_action": action, "reason": reason, "stem": trunc(n["stem"], 300),
                })
    p = OUT_DIR / "可归因存量处置dry-run-2026-12-28.csv"
    with open(p, "w", encoding="utf-8-sig", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0].keys()))
        w.writeheader()
        w.writerows(rows)
    print("WROTE", p, "rows(cards)=", len(rows), "tier notes=", {k: len(v) for k, v in tier_notes.items()},
          "tier cards=", dict(collections.Counter(r["attribution_tier"] for r in rows)))
    print("  actions:", dict(action_counts))
    print("  pre_did_current_exists:", dict(collections.Counter((r["attribution_tier"], str(r["pre_did_current_exists"])) for r in rows)))
    print("  rec_target tiers:", dict(collections.Counter((r["attribution_tier"], r["suggested_action"]) for r in rows)))
    return {
        "rows_cards": len(rows), "tier_notes": {k: len(v) for k, v in tier_notes.items()},
        "tier_cards": dict(collections.Counter(r["attribution_tier"] for r in rows)),
        "actions_by_tier": {f"{tier}|{act}": n for (tier, act), n in sorted(action_counts.items())},
        "pre_did_current_exists_by_tier": {f"{tier}|{str(x)}": n for (tier, x), n in sorted(collections.Counter((r["attribution_tier"], str(r["pre_did_current_exists"])) for r in rows).items())},
        "rec_target_by_tier": {f"{tier}|{act}": n for (tier, act), n in sorted(collections.Counter((r["attribution_tier"], r["v3_v2_recommended_target"] != "") for r in rows).items())},
    }


# ---------------------------------------------------------------- 3) 孤儿牌组卡处置 dry-run
def build_orphan_dryrun():
    orph_csv = OUT_DIR / "孤儿牌组卡-恢复线索明细.csv"
    orph = list(csv.DictReader(open(orph_csv, encoding="utf-8-sig")))
    cur_c = sqlite3.connect(f"file:{CACHE_CUR}?mode=ro", uri=True)
    cur_notes = {r[0]: {"deck": r[1], "stem": r[2]} for r in cur_c.execute("SELECT nid, deck_ui, stem FROM notes")}
    v3h = load_hits(cur_c, "v3-v2")
    # 归一化同题干 -> 现有非孤儿牌组（用于重复卡参考）
    def norm_q(s):
        s = re.sub(r"<[^>]+>", " ", s or "")
        import html
        s = html.unescape(s)
        return re.sub(r"\s+", " ", s).strip()[:160]

    orph_nids = {int(r["nid"]) for r in orph}
    norm_to_decks = collections.defaultdict(collections.Counter)
    for nid, n in cur_notes.items():
        if nid in orph_nids or n["deck"] == "(未知牌组)":
            continue
        q = norm_q(n["stem"])
        if len(q) >= 12:
            norm_to_decks[q][n["deck"]] += 1

    GROUP_MAP = {
        "1798435571355": ("AI全栈交付::02-交付负责人::需求调研", "牌组名含“需求调研” + 同主题既有笔记主落点（AI全栈交付::02-交付负责人 59 / AI全栈开发::01-需求 52）；备选 AI全栈交付::02-交付负责人 / AI全栈开发::01-需求"),
        "1798344441172": ("解决方案::数据埋点", "同题名“数据埋点中级开发考核”；现有牌组 解决方案::数据埋点 已有同名同主题笔记 6 条"),
        "1798434765835": ("AI全栈开发::04-测试::美观度", "题干《美观度测试及上线规范》与现有牌组名“美观度”直接匹配（该牌组当前 0 卡）；同主题笔记亦分散在 AI全栈交付::02-交付负责人 37 / AI全栈交付::01-项目经理 36，可备选"),
        "1798435748674": ("AI全栈交付::01-项目经理", "题干《移动项目建设工作规范》；同主题既有笔记 01-项目经理 13 / 02-交付负责人 9 / 03-研发代表 2，取最多者；建议人工确认（备选 AI全栈交付::02-交付负责人）"),
    }
    for did in ("1798344800753", "1798344800754", "1798344800755", "1798344800756", "1798344800757", "1798344800758", "1798344800759", "1798344800760", "1798344800761"):
        GROUP_MAP[did] = ("关注项目::宁企通", "题干均为宁企通H5 四工程中级开发考核；现存含“宁企通H5”笔记 86 条在 关注项目::宁企通（另分散于 AI全栈开发::03-开发::前端::M8 等）")
    for did in ("1798344713479", "1798344713480", "1798344713481", "1798344713482", "1798344713483", "1798344713484", "1798344713485", "1798344713486"):
        GROUP_MAP[did] = ("关注项目::准格尔干部", "题干为 ZGEQ（准格尔）项目源码考核；抽样 300 条含 ZGEQ 的笔记 298 条位于 关注项目::准格尔干部")

    # 校验所有建议牌组当前都存在（从快照 decks 表）
    snap = sqlite3.connect(f"file:{SNAP_CUR}?mode=ro", uri=True)
    snap.create_collation("unicase", ucmp)
    existing = {r[1].replace("\x1f", "::") for r in snap.execute("SELECT id, name FROM decks")}

    rows = []
    for r in orph:
        nid = int(r["nid"])
        did = r["missing_did"]
        dup = int(r["duplicate_in_existing_decks"])
        stem = cur_notes.get(nid, {}).get("stem", "")
        q = norm_q(stem)
        dup_deck = ""
        if dup and q in norm_to_decks:
            dup_deck = norm_to_decks[q].most_common(1)[0][0]
        proposed, basis = GROUP_MAP.get(did, ("", ""))
        if proposed and proposed not in existing:
            proposed = ""
            basis = "候选牌组不在当前快照，需人工指定现有牌组"
        h = v3h.get(nid)
        v3target = h["target"] if (h and h["decision"] == "move") else ""
        if dup:
            action = "不搬移-人工核对重复"
            reason = f"疑似重复导入残留：现有正常牌组存在同题干笔记（重复所在牌组：{dup_deck or '未定位'}）；先人工核对并处理重复后，再决定是否归入现有牌组（不新建缺失牌组）"
        elif proposed:
            action = "建议归入现有牌组"
            reason = f"无重复；{basis}；dry-run 建议，未逐条判读；不新建原缺失牌组"
        else:
            action = "建议人工归入现有牌组"
            reason = "无重复；未自动匹配到明确现有牌组，需人工按题干选现有牌组（不新建原缺失牌组）"
        rows.append({
            "nid": nid, "cid": r["cid"], "missing_did": did,
            "missing_did_created_at": r["missing_did_created_at"],
            "duplicate_in_existing_decks": dup,
            "duplicate_existing_deck": dup_deck,
            "current_deck": r["current_deck"],
            "question_preview": trunc(r["question_preview"], 200),
            "category": trunc(r["category"], 120), "tags": r["tags"],
            "proposed_existing_deck": proposed if not dup else (proposed or dup_deck),
            "proposal_basis": basis,
            "v3_v2_target": v3target,
            "suggested_action": action, "reason": reason,
        })
    p = OUT_DIR / "孤儿牌组卡处置dry-run-2026-12-28.csv"
    with open(p, "w", encoding="utf-8-sig", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(rows[0].keys()))
        w.writeheader()
        w.writerows(rows)
    print("WROTE", p, "rows=", len(rows), "actions=", dict(collections.Counter(r["suggested_action"] for r in rows)))
    print("  proposed decks:", dict(collections.Counter(r["proposed_existing_deck"] for r in rows)))
    print("  v3 auto hits among orphans:", sum(1 for nid in orph_nids if nid in v3h))
    return {
        "rows": len(rows), "actions": dict(collections.Counter(r["suggested_action"] for r in rows)),
        "proposed_decks": dict(collections.Counter(r["proposed_existing_deck"] for r in rows)),
        "duplicate_existing_decks": dict(collections.Counter(r["duplicate_existing_deck"] for r in rows)),
        "v3_auto_hits": sum(1 for nid in orph_nids if nid in v3h),
    }


def main():
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    golden = build_golden()
    cur = build_current_moves()
    stock = build_stock_dryrun()
    orphan = build_orphan_dryrun()
    summary = {
        "generated_at": NOW,
        "note": "全部 dry-run 仅输出建议清单，未执行任何迁移；未修改真实 rule_sets.json/state.db/history.json/settings.json。",
        "current_moves": cur,
        "stock_dryrun": stock,
        "orphan_dryrun": orphan,
        "golden_records": len(golden["records"]),
        "golden_replay_metrics": golden["replay_metrics"],
    }
    p = OUT_DIR / "dryrun汇总-2026-12-28.json"
    p.write_text(json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8")
    print("WROTE", p)


if __name__ == "__main__":
    main()