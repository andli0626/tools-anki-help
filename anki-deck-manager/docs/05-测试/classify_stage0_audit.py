#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""阶段 0：只读牌组结构画像、307 口径归因、孤儿牌组卡找回与备份可恢复性核查。

只打开已落盘的 SQLite 快照副本（mode=ro + PRAGMA query_only=ON），绝不连接或写入 Anki 活库，
也不修改 AnkiHub 设置、台账或规则配置。
"""
from __future__ import annotations

import argparse
import collections
import csv
import datetime as dt
import glob
import html
import json
import math
import os
import re
import sqlite3
from pathlib import Path

NINE_ROOTS = [
    "AI全栈交付", "AI全栈开发", "AI智能体", "业务专家", "关注项目",
    "开发基础", "管个人", "管团队", "解决方案",
]

TAG_RE = re.compile(r"<[^>]+>")
BR_RE = re.compile(r"<br\s*/?>", re.I)
BLOCK_RE = re.compile(r"</?(?:div|p|li|tr|h[1-6])\b[^>]*>", re.I)
OPT_RE = re.compile(r"(?:^|[\n\s])(?:A[.、．)]\s*|（?\s*A\s*）\s*[.、．]?\s*)")


def ucmp(a: str, b: str) -> int:
    al, bl = (a or "").lower(), (b or "").lower()
    return (al > bl) - (al < bl)


def open_ro(path: str) -> sqlite3.Connection:
    c = sqlite3.connect(f"file:{path}?mode=ro", uri=True, timeout=60)
    c.create_collation("unicase", ucmp)
    c.execute("PRAGMA query_only=ON")
    return c


def ui_name(raw: str | None) -> str:
    return (raw or "").replace("\x1f", "::")


def display_clean(s: str, n: int = 160) -> str:
    s = BR_RE.sub(" ", s or "")
    s = TAG_RE.sub(" ", s)
    s = html.unescape(s)
    return re.sub(r"\s+", " ", s).strip()[:n]


def text_lines(s: str) -> str:
    s = BR_RE.sub("\n", s or "")
    s = BLOCK_RE.sub("\n", s)
    s = TAG_RE.sub(" ", s)
    s = html.unescape(s)
    lines = [re.sub(r"\s+", " ", x).strip() for x in s.split("\n")]
    return "\n".join(x for x in lines if x)


def has_opt(s: str) -> bool:
    t = text_lines(s)
    # 要求有 A 选项后跟着 B 选项，避免普通英文句首误判
    return bool(re.search(r"(?:^|\n|\s)A[.、．)]\s*\S", t) and re.search(r"(?:^|\n|\s)B[.、．)]\s*\S", t))


def wilson(k: int, n: int) -> list[float]:
    if n == 0:
        return [0.0, 0.0]
    z = 1.959963984540054
    p = k / n
    den = 1 + z * z / n
    c = p + z * z / (2 * n)
    r = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n))
    return [round(100 * (c - r) / den, 2), round(100 * (c + r) / den, 2)]


def load_db(path: str) -> dict:
    c = open_ro(path)
    decks_rows = c.execute("SELECT id, name FROM decks").fetchall()
    decks = {int(did): ui_name(name) for did, name in decks_rows}
    nt_names = {int(i): n for i, n in c.execute("SELECT id, name FROM notetypes")}
    field_map: dict[int, dict[int, str]] = collections.defaultdict(dict)
    for ntid, ord_, name in c.execute("SELECT ntid, ord, name FROM fields"):
        field_map[int(ntid)][int(ord_)] = name

    cards_by_nid: dict[int, list[tuple[int, int]]] = collections.defaultdict(list)
    card_rows = c.execute("SELECT id, nid, did FROM cards ORDER BY id").fetchall()
    for cid, nid, did in card_rows:
        cards_by_nid[int(nid)].append((int(cid), int(did)))

    notes: dict[int, dict] = {}
    orphan_nids = []
    for nid, mid, tags, flds in c.execute("SELECT id, mid, tags, flds FROM notes"):
        nid = int(nid)
        cards = cards_by_nid.get(nid, [])
        if not cards:
            orphan_nids.append(nid)
        parts = (flds or "").split("\x1f")
        names = field_map.get(int(mid), {})
        max_ord = max(list(names.keys()) + list(range(len(parts)))) if (names or parts) else -1
        pairs = []
        for i in range(max_ord + 1):
            fname = names.get(i, f"#{i}")
            val = parts[i] if i < len(parts) else ""
            pairs.append((fname, val))
        notes[nid] = {
            "nid": nid,
            "mid": int(mid),
            "nt": nt_names.get(int(mid), ""),
            "tags": (tags or "").split(),
            "pairs": pairs,
            "cards": cards,
        }

    direct_cards = collections.Counter()
    direct_notes = collections.Counter()
    missing_did_cards = collections.Counter()
    missing_did_nids: dict[int, set[int]] = collections.defaultdict(set)
    for cid, _, did in card_rows:
        did = int(did)
        direct_cards[did] += 1
        if did not in decks:
            missing_did_cards[did] += 1
    for nid, nd in notes.items():
        seen_dids = set(did for _, did in nd["cards"])
        for did in seen_dids:
            direct_notes[did] += 1
            if did not in decks:
                missing_did_nids[did].add(nid)

    subtree_cards, subtree_notes = collections.Counter(), collections.Counter()
    for did, name in decks.items():
        pref = name + "::"
        subtree_cards[did] = direct_cards[did] + sum(v for k, v in direct_cards.items() if decks.get(k, "").startswith(pref))
        subtree_notes[did] += direct_notes[did] + sum(v for k, v in direct_notes.items() if decks.get(k, "").startswith(pref))

    result = {
        "path": path,
        "conn": None,  # closed below
        "decks": decks,
        "notes": notes,
        "cards_total": len(card_rows),
        "direct_cards": direct_cards,
        "direct_notes": direct_notes,
        "subtree_cards": subtree_cards,
        "subtree_notes": subtree_notes,
        "orphan_nids": orphan_nids,
        "missing_did_cards": missing_did_cards,
        "missing_did_nids": missing_did_nids,
    }
    c.close()
    return result


def prefix_in(name: str, prefixes: list[str]) -> bool:
    for p in prefixes:
        if name == p or name.startswith(p + "::"):
            return True
    return False


def field_of(pairs: list[tuple[str, str]], candidates: list[str]) -> str:
    low = [(n.lower(), v) for n, v in pairs]
    for c in candidates:
        cl = c.lower()
        for n, v in low:
            if n == cl and v.strip():
                return v
    for c in candidates:
        cl = c.lower()
        for n, v in low:
            if (cl in n or n in cl) and v.strip():
                return v
    return ""


def meta_of(nd: dict) -> tuple[str, str]:
    txt = "\n".join(text_lines(v) for _, v in nd["pairs"][:3])
    m = re.search(r"分类\s*[:：]\s*([^\n<>]+)", txt)
    cat = m.group(1).strip() if m else ""
    if not cat:
        cat = text_lines(field_of(nd["pairs"], ["Category", "分类"]))[:120]
    src = text_lines(field_of(nd["pairs"], ["Source", "来源", "Chapter", "章节", "src_doc"]))[:200]
    return cat, src


def question_raw_of(nd: dict) -> str:
    v = field_of(nd["pairs"], ["Front", "正面", "题干", "Question", "问题", "Text", "题目"])
    return v if v else (nd["pairs"][0][1] if nd["pairs"] else "")


def profile(db: dict, protected: list[str], label: str, all_normal_roots: list[str]) -> dict:
    decks = db["decks"]
    notes = db["notes"]
    depth_counter = collections.Counter()
    max_depth = 0
    deepest = []
    empty_decks = []
    nonleaf_direct_cards = 0
    leaf_direct_cards = 0
    for did, name in decks.items():
        d = len(name.split("::"))
        depth_counter[d] += 1
        if d > max_depth:
            max_depth = d
        deepest.append((d, name))
        has_child = any(other != name and other.startswith(name + "::") for other in decks.values())
        if db["subtree_cards"][did] == 0:
            empty_decks.append(name)
        if has_child:
            nonleaf_direct_cards += db["direct_cards"][did]
        else:
            leaf_direct_cards += db["direct_cards"][did]

    root_rows = []
    for root in all_normal_roots:
        dids = [did for did, n in decks.items() if n == root or n.startswith(root + "::")]
        root_did = next((did for did, n in decks.items() if n == root), None)
        subtree_cards = sum(db["direct_cards"][d] for d in dids)
        subtree_notes = len({nid for nid, nd in notes.items() for _, did in nd["cards"] if did in set(dids)})
        root_rows.append({
            "root": root,
            "deck_nodes": len(dids),
            "root_direct_cards": db["direct_cards"][root_did] if root_did is not None else 0,
            "subtree_cards": subtree_cards,
            "subtree_notes": subtree_notes,
            "protected_by_v2": prefix_in(root, protected),
        })
    root_rows.sort(key=lambda r: -r["subtree_cards"])

    cross_deck_notes = 0
    cross_root_notes = 0
    multi_card_notes = 0
    mixed_protected_notes = 0
    for nd in notes.values():
        dids = set(did for _, did in nd["cards"])
        names = [decks.get(d, "<MISSING>") for d in dids]
        if len(nd["cards"]) > 1:
            multi_card_notes += 1
        if len(dids) > 1:
            cross_deck_notes += 1
        roots_of = {n.split("::")[0] for n in names}
        if len(roots_of) > 1:
            cross_root_notes += 1
        prot_flags = {prefix_in(n, protected) for n in names}
        if len(prot_flags) > 1:
            mixed_protected_notes += 1

    # 口径归因：按 SQL c.did IN source_dids 的扫描方式
    def root_source_set(roots):
        dids = set()
        for did, name in decks.items():
            if any(name == r or name.startswith(r + "::") for r in roots):
                dids.add(did)
        return dids

    src9 = root_source_set(NINE_ROOTS)
    scanned_nids_9 = {nid for nid, nd in notes.items() if any(did in src9 for _, did in nd["cards"])}
    missing_deck_card_nids = set()
    missing_deck_all_cards_nids = set()
    for nid, nd in notes.items():
        dids = [did for _, did in nd["cards"]]
        if dids and any(d not in decks for d in dids):
            missing_deck_card_nids.add(nid)
        if dids and all(d not in decks for d in dids):
            missing_deck_all_cards_nids.add(nid)

    all_known_dids = set(decks.keys())
    scanned_all_known_nids = {nid for nid, nd in notes.items() if any(did in all_known_dids for _, did in nd["cards"])}
    other_roots_present = sorted({n.split("::")[0] for n in decks.values()} - set(NINE_ROOTS))

    top_direct = sorted(
        [{"deck": decks[d], "direct_cards": db["direct_cards"][d], "subtree_cards": db["subtree_cards"][d]} for d in decks],
        key=lambda x: -x["direct_cards"],
    )[:40]

    cat_prefix = collections.Counter()
    tag_top = collections.Counter()
    html_q = 0
    opt_q = 0
    cat_nonempty = 0
    src_nonempty = 0
    for nd in notes.values():
        qraw = question_raw_of(nd)
        if BR_RE.search(qraw) or BLOCK_RE.search(qraw):
            html_q += 1
        if has_opt(qraw):
            opt_q += 1
        cat, src = meta_of(nd)
        if cat:
            cat_nonempty += 1
            cat_prefix[cat.split(" / ")[0].split("｜")[0][:30]] += 1
        if src:
            src_nonempty += 1
        tag_top.update(nd["tags"][:])

    return {
        "label": label,
        "notes_total": len(notes),
        "cards_total": db["cards_total"],
        "deck_rows": len(decks),
        "root_names_all": sorted({n.split("::")[0] for n in decks.values()}),
        "other_roots_beyond_ui9": other_roots_present,
        "orphan_notes_no_card": len(db["orphan_nids"]),
        "orphan_note_ids_sample": db["orphan_nids"][:20],
        "multi_card_notes": multi_card_notes,
        "cross_deck_multi_card_notes": cross_deck_notes,
        "cross_root_multi_card_notes": cross_root_notes,
        "mixed_protected_scope_notes": mixed_protected_notes,
        "max_depth": max_depth,
        "depth_distribution": dict(sorted(depth_counter.items())),
        "deepest_decks": [n for _, n in sorted(deepest, reverse=True)[:15]],
        "empty_decks_count": len(empty_decks),
        "empty_decks_sample": sorted(empty_decks)[:40],
        "nonleaf_direct_cards": nonleaf_direct_cards,
        "leaf_direct_cards": leaf_direct_cards,
        "roots_summary": root_rows,
        "top_direct_decks": top_direct,
        "field_and_text_coverage": {
            "category_nonempty_notes": cat_nonempty,
            "source_or_chapter_nonempty_notes": src_nonempty,
            "tags_nonempty_notes": sum(1 for nd in notes.values() if nd["tags"]),
            "question_has_br_or_block_html_notes": html_q,
            "question_has_abcd_options_notes": opt_q,
            "top_category_prefixes": cat_prefix.most_common(35),
            "top_tags": tag_top.most_common(35),
        },
        "scan_scope_reconciliation": {
            "ui_9_roots": NINE_ROOTS,
            "scanned_notes_sql_9_roots": len(scanned_nids_9),
            "notes_total_minus_scanned_9": len(notes) - len(scanned_nids_9),
            "scanned_notes_all_known_decks": len(scanned_all_known_nids),
            "notes_total_minus_scanned_all_known": len(notes) - len(scanned_all_known_nids),
            "notes_touching_missing_did_cards": len(missing_deck_card_nids),
            "notes_whose_all_cards_missing_did": len(missing_deck_all_cards_nids),
            "orphan_notes_no_card": len(db["orphan_nids"]),
        },
    }


def find_missing_did_history(missing_dids: set[int], extra_dbs: list[str]) -> dict[int, list[dict]]:
    out: dict[int, list[dict]] = collections.defaultdict(list)
    for p in extra_dbs:
        if not os.path.exists(p):
            continue
        c = open_ro(p)
        found = {}
        for did in missing_dids:
            r = c.execute("SELECT name FROM decks WHERE id=?", (did,)).fetchone()
            if r:
                found[did] = ui_name(r[0])
        c.close()
        for did, name in found.items():
            out[did].append({"snapshot": p, "name": name})
    return out


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--pre", required=True)
    ap.add_argument("--cur", required=True)
    ap.add_argument("--history", required=True)
    ap.add_argument("--rule-sets", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--mid", default="")
    args = ap.parse_args()

    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    rs_all = json.loads(Path(args.rule_sets).read_text(encoding="utf-8"))
    v2 = next(r for r in rs_all if r["id"] == "builtin-v2")
    protected = v2["defaults"]["protected_deck_prefixes"]

    pre = load_db(args.pre)
    cur = load_db(args.cur)

    cur_roots_all = sorted({n.split("::")[0] for n in cur["decks"].values() if n != "系统默认"})
    p_pre = profile(pre, protected, "pre_v1_2026-12-27_15:08", NINE_ROOTS)
    p_cur = profile(cur, protected, "current_live_consistent_snapshot", cur_roots_all)

    # did 级牌组改名/移动
    renamed = []
    pre_name_by_did = pre["decks"]
    for did, old_name in pre_name_by_did.items():
        new_name = cur["decks"].get(did)
        if new_name is None:
            renamed.append({"did": did, "change": "removed_from_decks_table", "old_name": old_name, "new_name": None})
        elif new_name != old_name:
            renamed.append({"did": did, "change": "renamed_or_moved", "old_name": old_name, "new_name": new_name})
    added_decks = sorted(set(cur["decks"].values()) - set(pre["decks"].values()))

    # 被删牌组孤儿卡找回：查多个历史快照的 decks 表
    extra_dbs = [
        "/Volumes/SanDis1TB/anki笔记/99-工具/anki_redeck/backup/raw_20261227-0931/collection.anki2",
        "/Volumes/SanDis1TB/anki笔记/99-工具/anki_redeck/backup/live_20261227-114308_v6/collection.anki2",
        args.pre,
        "/Volumes/SanDis1TB/anki笔记/90-备份/20261228-152554/collection.anki2",
        "/Volumes/SanDis1TB/anki笔记/90-备份/20261228-164027/collection.anki2",
        "/Volumes/SanDis1TB/anki笔记/90-备份/20261228-193109/collection.anki2",
    ]
    missing_dids = set(cur["missing_did_cards"].keys())
    did_hist = find_missing_did_history(missing_dids, extra_dbs)

    def raw_flds(nd: dict) -> str:
        return "\x1f".join(v for _, v in nd["pairs"])

    def norm_q(s: str) -> str:
        s = re.sub(r"<[^>]+>", " ", s or "")
        s = html.unescape(s)
        s = re.sub(r"分类\s*[:：].*?(?=\s*(?:生成|日期|来源)\s*[:：]|$)", " ", s, flags=re.S)
        s = re.sub(r"生成\s*[:：]\s*20\d\d[-/]\d\d[-/]\d\d(\s+\d\d:\d\d(:\d\d)?)?", " ", s)
        return re.sub(r"\s+", " ", s).strip()[:160]

    missing_did_note_set = {n for ns in cur["missing_did_nids"].values() for n in ns}
    norm_to_normal = collections.defaultdict(list)
    for nid, nd in cur["notes"].items():
        if nid not in missing_did_note_set:
            qn = norm_q(raw_flds(nd))
            if len(qn) >= 12:
                norm_to_normal[qn].append(nid)
    missing_rows = []
    per_missing_did_summary = []
    orphan_dup_cards_total = 0
    for did, cnt in sorted(cur["missing_did_cards"].items(), key=lambda x: -x[1]):
        known = did_hist.get(did, [])
        last_name = known[-1]["name"] if known else ""
        sample_qs = []
        sample_nids = []
        # 直接遍历该缺失 did 的所有卡，保证每卡一行、不重复、不漏卡
        all_did_cards = []
        for nid in sorted(cur["missing_did_nids"][did]):
            for cid, cdid in cur["notes"][nid]["cards"]:
                if cdid == did:
                    all_did_cards.append((cid, nid))
        all_did_cards.sort()
        assert len(all_did_cards) == cnt, (did, len(all_did_cards), cnt)
        dup_cards = 0
        for cid, nid in all_did_cards:
            nd = cur["notes"][nid]
            qn = norm_q(raw_flds(nd))
            is_dup = int(len(qn) >= 12 and qn in norm_to_normal)
            dup_cards += is_dup
            missing_rows.append({
                "nid": nid, "cid": cid, "missing_did": did,
                "missing_did_created_at": dt.datetime.fromtimestamp(int(did) / 1000).astimezone().strftime("%Y-%m-%d %H:%M:%S"),
                "last_known_deck_name": last_name,
                "last_known_in_snapshot": known[-1]["snapshot"] if known else "",
                "duplicate_in_existing_decks": is_dup,
                "current_deck": "<deleted-did>",
                "question_preview": display_clean(question_raw_of(nd), 200),
                "category": meta_of(nd)[0],
                "tags": " ".join(nd["tags"][:12]),
            })
        orphan_dup_cards_total += dup_cards
        sample_nids = [n for _, n in all_did_cards[:3]]
        for nid in sample_nids:
            sample_qs.append(display_clean(question_raw_of(cur["notes"][nid]), 120))
        per_missing_did_summary.append({
            "missing_did": did,
            "created_at_from_did_ms": dt.datetime.fromtimestamp(int(did) / 1000).astimezone().strftime("%Y-%m-%d %H:%M:%S"),
            "card_count": cnt, "distinct_notes": len(cur["missing_did_nids"][did]),
            "duplicate_cards_in_existing_decks": dup_cards,
            "non_duplicate_cards_to_recover": cnt - dup_cards,
            "last_known_deck_name": last_name, "found_in_n_snapshots": len(known),
            "seen_in_snapshots": [Path(x["snapshot"]).name for x in known],
            "sample_questions": sample_qs,
        })

    # 导出全部孤儿牌组卡明细（CSV，UTF-8 BOM）
    miss_csv = out / "孤儿牌组卡-恢复线索明细.csv"
    with open(miss_csv, "w", encoding="utf-8-sig", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(missing_rows[0].keys()) if missing_rows else ["nid"])
        w.writeheader()
        w.writerows(missing_rows)

    # 备份可恢复性：按 run_id 与 snapshot.jsonl 搜索常见根
    hist = json.loads(Path(args.history).read_text(encoding="utf-8"))
    search_roots = [
        "/Users/lilin/Soft/备份anki/classify",
        "/Volumes/SanDis1TB/anki笔记/90-备份",
        "/Volumes/SanDis1TB/anki笔记/99-工具",
        str(Path.home() / "Library/Application Support/AnkiHub"),
        "/tmp",
    ]
    backup_health = []
    for rec in hist:
        run_id = rec["run_id"]
        recorded = rec.get("backup_dir", "")
        snap_recorded = os.path.join(recorded, "snapshot.jsonl")
        found_dirs = []
        for sr in search_roots:
            if os.path.isdir(sr):
                # run_id 深度最多两层
                for cand in glob.glob(os.path.join(sr, "**", run_id), recursive=True):
                    if os.path.isdir(cand) and cand not in found_dirs:
                        found_dirs.append(cand)
        backup_health.append({
            "run_id": run_id,
            "created_at": rec.get("created_at"),
            "finished_at": rec.get("finished_at"),
            "rule_set_name": rec.get("rule_set_name"),
            "include_children": rec.get("include_children"),
            "scanned_notes": rec.get("scanned_notes"),
            "planned_notes": rec.get("planned_notes"),
            "planned_cards": rec.get("planned_cards"),
            "done_cards": rec.get("done_cards"),
            "failed_cards": rec.get("failed_cards"),
            "status": rec.get("status"),
            "verified": rec.get("verified"),
            "verify_summary": rec.get("verify_summary"),
            "sync_after": rec.get("sync_after"),
            "sync_ok": rec.get("sync_ok"),
            "rolled_back": rec.get("rolled_back"),
            "recorded_backup_dir": recorded,
            "recorded_snapshot_exists": os.path.exists(snap_recorded),
            "alternate_dirs_found": found_dirs,
            "verifiable_or_rollbackable_by_current_button": os.path.exists(snap_recorded),
        })

    # 顶层常规备份中可用作参考的快照（不冒充逐次分类 snapshot.jsonl）
    full_backups = []
    for pattern in [
        "/Volumes/SanDis1TB/anki笔记/90-备份/2026*/collection.anki2",
        "/Volumes/SanDis1TB/anki笔记/99-工具/anki_redeck/backup/*/collection.anki2",
        "/Volumes/SanDis1TB/anki笔记/99-工具/anki_redeck/backup_before_classify_ui_test_20261227/collection.anki2",
    ]:
        for p in sorted(glob.glob(pattern)):
            st = os.stat(p)
            full_backups.append({
                "path": p,
                "mtime": dt.datetime.fromtimestamp(st.st_mtime).astimezone().isoformat(),
                "bytes": st.st_size,
            })

    deck_diff = {
        "pre_decks": len(pre["decks"]),
        "cur_decks": len(cur["decks"]),
        "added_names_count": len(added_decks),
        "added_names_sample": added_decks[:40],
        "removed_names_sample": sorted(set(pre["decks"].values()) - set(cur["decks"].values()))[:40],
        "same_did_renamed_or_removed_count": len(renamed),
        "same_did_renamed_or_removed": renamed[:80],
    }

    report_json = {
        "generated_at": dt.datetime.now().astimezone().isoformat(),
        "safety": "只读快照分析；未修改活库、配置、台账、规则或调度字段",
        "pre_profile": p_pre,
        "current_profile": p_cur,
        "deck_diff_pre_to_current": deck_diff,
        "missing_did_recovery": {
            "missing_did_values_count": len(missing_dids),
            "missing_did_cards_total": sum(cur["missing_did_cards"].values()),
            "duplicate_cards_in_existing_decks_total": orphan_dup_cards_total,
            "non_duplicate_cards_to_recover_total": sum(cur["missing_did_cards"].values()) - orphan_dup_cards_total,
            "found_in_at_least_one_snapshot": sum(1 for x in per_missing_did_summary if x["last_known_deck_name"]),
            "not_found_in_any_snapshot": sum(1 for x in per_missing_did_summary if not x["last_known_deck_name"]),
            "by_did": per_missing_did_summary,
            "detail_csv": str(miss_csv),
        },
        "history_backup_health": backup_health,
        "reference_full_backups": full_backups,
    }
    (out / "阶段0-牌组画像与恢复核查.json").write_text(json.dumps(report_json, ensure_ascii=False, indent=2), encoding="utf-8")

    # 精简控制台输出
    print(json.dumps({
        "pre_scan_reconcile": p_pre["scan_scope_reconciliation"],
        "cur_scan_reconcile": p_cur["scan_scope_reconciliation"],
        "pre_notes_cards_decks": [p_pre["notes_total"], p_pre["cards_total"], p_pre["deck_rows"]],
        "cur_notes_cards_decks": [p_cur["notes_total"], p_cur["cards_total"], p_cur["deck_rows"]],
        "cur_roots": p_cur["roots_summary"],
        "cur_multi": {k: p_cur[k] for k in ("multi_card_notes", "cross_deck_multi_card_notes", "cross_root_multi_card_notes", "mixed_protected_scope_notes")},
        "cur_coverage": {k: v for k, v in p_cur["field_and_text_coverage"].items() if not isinstance(v, list)},
        "deck_diff": {k: v for k, v in deck_diff.items() if k not in ("same_did_renamed_or_removed",)},
        "missing_did_recovery_summary": {k: v for k, v in report_json["missing_did_recovery"].items() if k != "by_did"},
        "backup_health": backup_health,
    }, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
