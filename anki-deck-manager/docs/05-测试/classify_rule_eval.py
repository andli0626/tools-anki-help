#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""分类调整规则离线评测脚本（只读，不改动 Anki 集合与配置）

镜像 anki-deck-manager 当前分类引擎（src-tauri/src/classify/engine.rs + rules.rs 的字段解析/匹配语义），
用于在集合快照上评估任意「规则方案」JSON：
  * 逐条规则命中量、目标牌组分布、来源牌组分布
  * 可选：对某条规则抽取 N 条「将迁移的笔记」明细，供人工判读准确率
  * 附带规则体检：目标牌组是否存在、Rust 正则不支持环视/反向引用、同规则多字段为 AND 等提示

用法：
  # 先用 SQLite backup API 或复制的方式做一份快照（Anki 正在运行时不要直接读活动库）
  python3 classify_rule_eval.py \
      --db /tmp/classify_eval/pre_snapshot.anki2 \
      --rules "docs/04-开发/分类方案-精准归类v2-2026-12-27.json" \
      --sample 120 --seed 20261228 --out /tmp/classify_eval/sample.json

  # 与真实运行对账：示例方案 builtin-example 在 15:08 快照上应得到 6,709 笔记 / 6,714 卡片
  python3 classify_rule_eval.py --db <pre_snapshot> --rules <rule_sets.json> --rule-set-id builtin-example

注意：
  * --rules 可以是单套方案对象（导入文件格式），也可以是 App 的 rule_sets.json（数组，需配 --rule-set-id）
  * 匹配语义：同一规则内填写的多个条件字段是 AND；exclude_regex 作用于「题干+换行+分类+换行+答案」
  * 规则顺序即优先级，首个命中的启用的规则生效；__keep__ 表示保持不动
"""
import argparse
import collections
import json
import os
import random
import re
import sqlite3
import sys

# ---------------------------------------------------------------- 文本解析（镜像 Rust 旧版实现）
def clean_legacy(s: str) -> str:
    """镜像 engine.rs strip_tags_entities：字符状态机去标签，再反转义 + 折叠空白为单空格。"""
    out = []
    in_tag = False
    for ch in s:
        if ch == '<':
            in_tag = True
            out.append(' ')
        elif ch == '>':
            in_tag = False
            out.append(' ')
        elif not in_tag:
            out.append(ch)
    t = ''.join(out)
    for a, b in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", '"'),
                 ("&#39;", "'"), ("&apos;", "'"), ("&amp;", "&")]:
        t = t.replace(a, b)
    return " ".join(t.split())


class Collection:
    def __init__(self, db):
        self.conn = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=30)
        self.conn.create_collation("unicase", lambda a, b: (a.lower() > b.lower()) - (a.lower() < b.lower()))
        cur = self.conn.cursor()
        self.decks = {did: n.replace("\x1f", "::") for did, n in cur.execute("SELECT id, name FROM decks")}
        self.nt = {i: n for i, n in cur.execute("SELECT id, name FROM notetypes")}
        self.cards = collections.defaultdict(list)
        for nid, cid, did in cur.execute("SELECT nid, id, did FROM cards ORDER BY nid, id"):
            self.cards[nid].append((cid, did))
        self.notes = {}
        for nid, mid, tags, flds, mod in cur.execute("SELECT id, mid, tags, flds, mod FROM notes"):
            self.notes[nid] = (mid, tags or "", flds, mod)

    def extract_legacy(self, nid):
        mid, tags, flds, _ = self.notes[nid]
        parts_raw = flds.split("\x1f")
        cat_raw = "\n".join(parts_raw)
        m = re.search(r"分类\s*[:：]\s*([^<\n\r}]+)", cat_raw)
        category = clean_legacy(m.group(1)).strip("：: ").strip() if m else ""
        parts = [clean_legacy(p) for p in parts_raw]
        parts = [p for p in parts if p.strip()]
        if not parts:
            q = ""; a = ""
        else:
            q = parts[0]
            a = parts[1] if len(parts) > 1 else q
        cards = self.cards.get(nid) or []
        deck = self.decks.get(cards[0][1], "(未知牌组)") if cards else "(未知牌组)"
        return {
            "nid": nid, "deck": deck, "nt": self.nt.get(mid, ""), "tags": tags.split(),
            "cat": category, "q": q, "a": a, "qt": f"{q}\n{category}", "full": f"{q}\n{category}\n{a}",
            "ncards": len(cards),
        }


# ---------------------------------------------------------------- 规则校验 + 编译
BAD_SYNTAX = re.compile(r"\(\?[=!<]|\\[1-9]|\(\?P=")
FIELDS = ("deck_regex", "category_regex", "question_regex", "text_regex", "exclude_regex", "note_type_regex")


def load_rule_set(path, rule_set_id=None):
    data = json.load(open(path, encoding="utf-8"))
    if isinstance(data, list):
        if not rule_set_id:
            raise SystemExit("rule_sets.json 是数组，请用 --rule-set-id 指定方案 id（如 builtin-example）")
        for rs in data:
            if rs.get("id") == rule_set_id:
                return rs
        raise SystemExit(f"未找到方案 id={rule_set_id}")
    return data


def compile_rules(rs, existing_decks):
    out = []
    for r in rs.get("rules", []):
        if not r.get("enabled", True):
            continue
        m = r.get("match", {}) or {}
        comp = {}
        for k in FIELDS:
            v = (m.get(k) or "")
            if v.strip():
                if BAD_SYNTAX.search(v):
                    raise SystemExit(f"规则 {r.get('id')} 的 {k} 使用了 Rust 正则不支持的语法（环视/反向引用）：{v}")
                try:
                    comp[k] = re.compile(v)
                except re.error as e:
                    raise SystemExit(f"规则 {r.get('id')} 的 {k} 正则无效：{e}")
        target = (r.get("target_deck") or "").strip()
        positive = [k for k in ("deck_regex", "category_regex", "question_regex", "text_regex", "note_type_regex")
                    if (m.get(k) or "").strip()] or m.get("tags_any") or m.get("tags_all")
        if not positive:
            raise SystemExit(f"规则 {r.get('id')} 至少需要一个正向匹配条件（exclude 不算）")
        if target and target != "__keep__" and target not in existing_decks:
            print(f"  [!] 规则 {r.get('id')} 的目标牌组不存在于该快照：{target}", file=sys.stderr)
        out.append({
            "id": r.get("id", ""), "name": r.get("name", ""), "target": target,
            "deck_re": comp.get("deck_regex"), "cat_re": comp.get("category_regex"),
            "q_re": comp.get("question_regex"), "text_re": comp.get("text_regex"),
            "excl_re": comp.get("exclude_regex"), "nt_re": comp.get("note_type_regex"),
            "tags_any": [t.lower() for t in (m.get("tags_any") or [])],
            "tags_all": [t.lower() for t in (m.get("tags_all") or [])],
        })
    return out


# ---------------------------------------------------------------- 评估
def evaluate(rs, notes, existing):
    compiled = compile_rules(rs, existing)
    defaults = rs.get("defaults") or {}
    protected = [p.strip().rstrip(":") for p in (defaults.get("protected_deck_prefixes") or []) if p.strip()]
    stats = collections.Counter()
    by_rule = collections.Counter()
    by_target = collections.Counter()
    by_origin = collections.Counter()
    moves = []
    for n in notes:
        deck = n["deck"]
        if deck == "(未知牌组)":
            stats["unknown_deck"] += 1
            continue
        stats["scanned_notes"] += 1
        if any(deck == p or deck.startswith(p + "::") for p in protected):
            stats["protected"] += 1
            continue
        tags = set(t.lower() for t in n["tags"])
        hit = None
        for c in compiled:
            if c["deck_re"] and not c["deck_re"].search(deck): continue
            if c["cat_re"] and not c["cat_re"].search(n["cat"]): continue
            if c["q_re"] and not c["q_re"].search(n["qt"]): continue
            if c["text_re"] and not c["text_re"].search(n["full"]): continue
            if c["nt_re"] and not c["nt_re"].search(n["nt"]): continue
            if c["tags_any"] and not any(t in tags for t in c["tags_any"]): continue
            if c["tags_all"] and not all(t in tags for t in c["tags_all"]): continue
            if c["excl_re"] and c["excl_re"].search(n["full"]): continue
            hit = c
            break
        if hit is None:
            stats["unmatched"] += 1
            continue
        by_rule[hit["id"]] += 1
        tgt = hit["target"]
        if tgt == "__keep__":
            stats["keep_by_rule"] += 1
            continue
        if tgt not in existing:
            stats["invalid_target"] += 1
            continue
        if tgt == deck:
            stats["same_deck"] += 1
            continue
        stats["to_move_notes"] += 1
        stats["to_move_cards"] += n["ncards"]
        by_target[tgt] += 1
        by_origin[deck] += 1
        moves.append({"nid": n["nid"], "rule": hit["id"], "rule_name": hit["name"], "origin": deck,
                      "target": tgt, "cat": n["cat"][:80], "q": n["q"][:140], "a": n["a"][:80],
                      "nt": n["nt"], "ncards": n["ncards"]})
    return stats, by_rule, by_target, by_origin, moves


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--db", required=True, help="Anki 集合或快照路径（只读打开）")
    ap.add_argument("--rules", required=True, help="规则方案 JSON（单个方案对象或 rule_sets.json 数组）")
    ap.add_argument("--rule-set-id", default="", help="rules 为数组时指定方案 id")
    ap.add_argument("--sample", type=int, default=0, help="额外抽取 N 条命中明细（按规则按比例）")
    ap.add_argument("--sample-rule", default="", help="只抽取某条规则的命中明细")
    ap.add_argument("--seed", type=int, default=20261228)
    ap.add_argument("--out", default="", help="抽样明细输出路径（JSON）")
    ap.add_argument("--top-origins", type=int, default=20)
    args = ap.parse_args()

    rs = load_rule_set(args.rules, args.rule_set_id or None)
    col = Collection(args.db)
    existing = set(col.decks.values())
    print(f"方案：{rs.get('name')}（id={rs.get('id')}，规则 {len(rs.get('rules', []))} 条，schema={rs.get('schema_version')}）")
    print(f"保护前缀：{(rs.get('defaults') or {}).get('protected_deck_prefixes')}")
    notes = [col.extract_legacy(nid) for nid in col.notes.keys()]
    stats, by_rule, by_target, by_origin, moves = evaluate(rs, notes, existing)

    print("\n== 统计 ==")
    for k in ("scanned_notes", "protected", "unmatched", "to_move_notes", "to_move_cards",
              "same_deck", "keep_by_rule", "invalid_target", "unknown_deck"):
        print(f"  {k:16s} {stats.get(k, 0)}")
    print("\n== 命中（规则 -> 目标）==")
    rt = collections.Counter((m["rule"], m["target"]) for m in moves)
    for (rid, tgt), c in sorted(rt.items(), key=lambda x: -x[1]):
        print(f"  {c:6d}  {rid:16s} -> {tgt}")
    print("\n== 目标牌组 ==")
    for tgt, c in by_target.most_common():
        print(f"  {c:6d}  {tgt}")
    print(f"\n== 来源牌组（前 {args.top_origins}）==")
    oc = collections.Counter(m["origin"] for m in moves)
    for deck, c in oc.most_common(args.top_origins):
        print(f"  {c:6d}  {deck}")

    if args.sample:
        rng = random.Random(args.seed)
        pool = [m for m in moves if (not args.sample_rule or m["rule"] == args.sample_rule)]
        sample = rng.sample(pool, min(args.sample, len(pool)))
        out = args.out or "/tmp/classify_rule_eval_sample.json"
        json.dump(sample, open(out, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
        print(f"\n抽样 {len(sample)}/{len(pool)} 条 -> {out}")


if __name__ == "__main__":
    main()