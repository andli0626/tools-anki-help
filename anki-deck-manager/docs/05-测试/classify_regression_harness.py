#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""分类调整回归脚本（规则引擎增强 + 分类台账 + 重新分类历史开关）。

用临时构造的 Anki 集合（SQLite）+ 本地 mock AnkiConnect，驱动编译好的 classify_smoke 示例，
覆盖：
  1) 字段感知解析：字段名识别（分类/问题/答案/生成/来源）、无字段名时跳过「分类：…」首字段；
  2) 答案尾部「分类/生成/来源」元信息剔除，不污染全文匹配；
  3) 规则命中后的去向：迁移 / 保留规则 / 已在目标 / 目标子树不降级（不上提）/ 保护牌组跳过；
  4) 分类台账：执行成功后入账；默认再次预览应命中台账跳过；开启重新分类历史后忽略台账；
     回滚后清理本轮台账（手动基线不受影响）；
  5) 多卡笔记整笔记迁移。

用法：
  python3 classify_regression_harness.py --bin <classify_smoke 可执行文件> [--out result.json]
"""
import argparse
import json
import os
import shutil
import sqlite3
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, HTTPServer

SEP = "\x1f"
DECKS = {
    1: "默认",
    2: "源",
    101: "保护",
    102: f"保护{SEP}子",
    201: "目标视频",
    202: f"目标视频{SEP}子专题",
    203: "目标智能体",
    204: f"目标智能体{SEP}02-Skills",
    205: "目标写作",
}
MODELS = {
    "100": {"name": "问答·全字段", "flds": [{"name": "分类"}, {"name": "问题"}, {"name": "答案"}, {"name": "生成"}, {"name": "来源"}]},
    "101": {"name": "问答·三字段", "flds": [{"name": "正面"}, {"name": "背面"}, {"name": "分类"}]},
    # 102 故意缺失字段定义 → 走「无字段名」解析分支
}


def flds(*parts):
    return SEP.join(parts)


# (nid, mid, tags, flds, [(cid, did), ...])
NOTES = [
    # n1：字段名识别（分类/问题/答案/生成/来源），分类首字段不能当题干
    (1, 100, "", flds("视频生成教程", "Seedance 怎么用？", "视频生成模型", "2026-10-01", "a.md"), [(11, 2)]),
    # n2：无字段名（mid 102），首字段是「分类：…」；答案尾部带元信息
    (2, 102, "", flds("<div>分类：AI智能体</div>", "<div>Agent 怎么用？</div>", "<div>答：调用工具</div>",
                       "<div>分类：AI智能体 生成：2026-10-01 来源：b.md</div>"), [(21, 2)]),
    # n3：已在目标子树内（目标视频::子专题）→ 命中视频规则也不上提到父牌组
    (3, 101, "", flds("Seedance 实战", "答案", "AI"), [(31, 202)]),
    # n4：保护牌组内 → 不参与（保护优先于台账）
    (4, 101, "", flds("Seedance 在保护组", "答案", "AI"), [(41, 102)]),
    # n5：分类「基础」命中保留规则（即便题干含 Seedance 也不再往后走）
    (5, 100, "", flds("基础", "Seedance 属于什么？", "视频生成模型", "2026-10-01", "c.md"), [(51, 2)]),
    # n6：「技能包含哪些」不能命中「技能包」→ 未命中
    (6, 101, "", flds("技能包含哪些？", "只是包含关系", "AI"), [(61, 2)]),
    # n7：Claude Skills → 迁移到 目标智能体::02-Skills
    (7, 101, "", flds("Claude Skills 怎么用？", "见文档", "AI"), [(71, 2)]),
    # n8：已在目标牌组（目标智能体）→ 同牌组保留并入账
    (8, 101, "", flds("Agent 是什么？", "智能体", "AI"), [(81, 203)]),
    # n9：未命中
    (9, 102, "", flds("<div>这个方案怎么写？</div>", "<div>普通回答</div>"), [(91, 2)]),
    # n10：关键词只在答案里（不在题干行）→ 不命中（题干行锚定）
    (10, 101, "", flds("怎么写总结？", "答案里提到 Agent 调用", "AI"), [(101, 2)]),
    # n11：多卡笔记 → 2 张卡整笔记一起迁移
    (11, 100, "", flds("视频生成", "Seedance 多卡", "视频生成模型", "2026-10-01", "d.md"), [(111, 2), (112, 2)]),
]

RULES = {
    "schema_version": 1,
    "id": "harness-v2",
    "name": "回归测试方案",
    "description": "合成数据回归：字段感知解析 + 不降级护栏 + 台账",
    "defaults": {"protected_deck_prefixes": ["保护"], "keep_unmatched": True},
    "rules": [
        {"id": "t-keep", "name": "保留基础", "enabled": True, "target_deck": "__keep__",
         "match": {"category_regex": "^基础"}, "note": ""},
        {"id": "t-video", "name": "视频", "enabled": True, "target_deck": "目标视频",
         "match": {"question_regex": r"\A[^\n]*?(?:视频生成|Seedance)"}, "note": ""},
        {"id": "t-skill", "name": "技能", "enabled": True, "target_deck": "目标智能体::02-Skills",
         "match": {"question_regex": r"\A[^\n]*?(?:Claude\s*Skills?|技能包(?:[^含括]|$))"}, "note": ""},
        {"id": "t-agent", "name": "智能体", "enabled": True, "target_deck": "目标智能体",
         "match": {"question_regex": r"\A[^\n]*?(?:智能体(?:[^系]|$)|(?:^|[^A-Za-z])Agent(?:[^A-Za-z]|$))",
                   "exclude_regex": r"User-?Agent|AgentUsers"}, "note": ""},
    ],
    "created_at": "2026-12-28 00:00:00",
    "updated_at": "2026-12-28 00:00:00",
}

EXPECT = {
    "preview": {
        "scanned_notes": 11, "scanned_cards": 12, "move_notes": 4, "move_cards": 5,
        "kept_rule": 1, "kept_same": 1, "kept_subtree": 1, "ledger_skipped": 0,
        "protected": 1, "unmatched": 3, "invalid": 0,
        "rows": {
            "t-video|源|目标视频|Seedance 怎么用？",
            "t-video|源|目标视频|Seedance 多卡",
            "t-agent|源|目标智能体|Agent 怎么用？",
            "t-skill|源|目标智能体::02-Skills|Claude Skills 怎么用？",
        },
    },
    "ledger1": {"total": 7, "baseline": 0, "moved": 4, "kept": 3},
    "preview_ledger": {
        # 阶段 2 起未命中笔记写入 scan_cache：默认再次预览走缓存跳过（unmatched=0, cache_skipped=3）
        "scanned_notes": 11, "scan moves": 0, "ledger_skipped": 7, "protected": 1, "unmatched": 0, "cache_skipped": 3,
    },
    "preview_reclassify": {
        "scanned_notes": 11, "move_notes": 0, "ledger_skipped": 0, "kept_same": 5,
        "kept_subtree": 1, "kept_rule": 1, "protected": 1, "unmatched": 3,
    },
    "ledger2_after_rollback": {"total": 0},
}


def build_collection(path):
    if os.path.exists(path):
        os.remove(path)
    conn = sqlite3.connect(path)
    cur = conn.cursor()
    cur.executescript(
        """
        CREATE TABLE col (id INTEGER PRIMARY KEY, crt INTEGER, mod INTEGER, models TEXT, decks TEXT, conf TEXT, tags TEXT);
        CREATE TABLE decks (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
        CREATE TABLE notes (id INTEGER PRIMARY KEY, guid TEXT, mid INTEGER, mod INTEGER, usn INTEGER, tags TEXT, flds TEXT, sfld TEXT, csum INTEGER, flags INTEGER, data TEXT);
        CREATE TABLE cards (id INTEGER PRIMARY KEY, nid INTEGER, did INTEGER, ord INTEGER, mod INTEGER, usn INTEGER, type INTEGER, queue INTEGER, due INTEGER, ivl INTEGER, factor INTEGER, reps INTEGER, lapses INTEGER, left INTEGER, odue INTEGER, odid INTEGER, flags INTEGER, data TEXT);
        """
    )
    cur.execute("INSERT INTO col (id, crt, mod, models, decks, conf, tags) VALUES (1, 1767000000, 0, ?, '{}', '{}', '{}')",
                (json.dumps(MODELS, ensure_ascii=False),))
    for did, name in DECKS.items():
        cur.execute("INSERT INTO decks (id, name) VALUES (?, ?)", (did, name))
    for nid, mid, tags, fields, cards in NOTES:
        cur.execute("INSERT INTO notes (id, guid, mid, mod, usn, tags, flds, sfld, csum, flags, data) VALUES (?, ?, ?, 0, 0, ?, ?, '', 0, 0, '')",
                    (nid, f"g{nid}", mid, tags, fields))
        for i, (cid, did) in enumerate(cards):
            cur.execute(
                "INSERT INTO cards (id, nid, did, ord, mod, usn, type, queue, due, ivl, factor, reps, lapses, left, odue, odid, flags, data) "
                "VALUES (?, ?, ?, ?, 0, 0, 0, 0, ?, 0, 0, 0, 0, 0, 0, 0, 0, '')",
                (cid, nid, did, i, cid),
            )
    conn.commit()
    conn.close()


class MockAnkiConnect:
    def __init__(self, collection_path):
        self.collection_path = collection_path
        self.calls = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def do_POST(self):
                length = int(self.headers.get("Content-Length", 0))
                body = json.loads(self.rfile.read(length).decode("utf-8"))
                action = body.get("action")
                params = body.get("params") or {}
                outer.calls.append(action)
                result, error = None, None
                try:
                    if action == "version":
                        result = 6
                    elif action == "sync":
                        result = None
                    elif action == "changeDeck":
                        did_row = None
                        conn = sqlite3.connect(outer.collection_path, timeout=10)
                        # 真实 Anki 集合的 decks.name 带 COLLATE unicase，不注册会报 no such collation sequence
                        conn.create_collation("unicase", lambda a, b: (a.lower() > b.lower()) - (a.lower() < b.lower()))
                        cur = conn.cursor()
                        deck_name = params["deck"].replace("::", SEP)
                        cur.execute("SELECT id FROM decks WHERE name = ?", (deck_name,))
                        row = cur.fetchone()
                        if not row:
                            error = f"deck was not found: {params['deck']}"
                        else:
                            did_row = row[0]
                            cids = params["cards"]
                            marks = ",".join("?" * len(cids))
                            cur.execute(f"UPDATE cards SET did = ? WHERE id IN ({marks})", [did_row] + cids)
                            conn.commit()
                            result = None
                        conn.close()
                    else:
                        error = f"unsupported action {action}"
                except Exception as e:  # noqa
                    error = str(e)
                payload = json.dumps({"result": result, "error": error}).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        self.server = HTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.server.server_address[1]
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()


def kv(line):
    tag, rest = line.split(" ", 1)
    out = {"__tag": tag}
    for part in rest.split(" "):
        if "=" in part:
            k, v = part.split("=", 1)
            out[k] = v
    return out


def parse_run_output(stdout):
    parsed = {}
    tables = {}
    for line in stdout.splitlines():
        if not line.strip():
            continue
        tag = line.split(" ", 1)[0]
        if tag == "ROWS":
            # ROWS total=N rows=[...]（Debug 格式）
            total_part = line.split(" total=", 1)[1].split(" ", 1)[0]
            tables["ROWS_total"] = int(total_part)
            # 提取 "rule|cur|target|question" 片段
            import re
            rows = re.findall(r'"([^"]+)"', line)
            tables["ROWS"] = set(rows)
        elif tag == "LEDGER1":
            tables["LEDGER1"] = kv(line)
        elif tag == "LEDGER2":
            tables["LEDGER2"] = kv(line)
        elif tag in ("PREVIEW", "PREVIEW_LEDGER", "PREVIEW_RECLASSIFY"):
            tables[tag] = kv(line)
        elif tag in ("RUN", "VERIFY", "ROLLBACK", "HISTORY"):
            tables[tag] = kv(line)
        else:
            parsed[tag] = line
    return tables


def run_bin(binary, rule_path, mode, workdir, port, collection_path):
    env = os.environ.copy()
    env.update({
        "ANKIHUB_COLLECTION_PATH": collection_path,
        "ANKIHUB_SETTINGS_DIR": os.path.join(workdir, "settings"),
        "ANKIHUB_BACKUP_DIR": os.path.join(workdir, "backups"),
        "ANKIHUB_ANKICONNECT_URL": f"http://127.0.0.1:{port}",
        "CLASSIFY_SMOKE_DECKS": "源||保护||目标视频||目标视频::子专题||目标智能体||目标智能体::02-Skills",
    })
    proc = subprocess.run([binary, rule_path, mode], env=env, capture_output=True, text=True, timeout=120)
    if proc.returncode != 0:
        raise RuntimeError(f"classify_smoke {mode} 失败：\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}")
    return parse_run_output(proc.stdout), proc.stdout.strip()


def check(name, actual, expected, failures):
    if actual != expected:
        failures.append(f"{name}: 期望 {expected!r}，实际 {actual!r}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin", required=True, help="classify_smoke 可执行文件路径")
    ap.add_argument("--out", default="", help="把结果 JSON 写到该路径（可选）")
    args = ap.parse_args()

    failures = []
    report = {}
    for mode in ("preview", "ledger"):
        work = tempfile.mkdtemp(prefix=f"classify-harness-{mode}-")
        try:
            col = os.path.join(work, "collection.anki2")
            build_collection(col)
            rule_path = os.path.join(work, "rules.json")
            with open(rule_path, "w", encoding="utf-8") as f:
                json.dump(RULES, f, ensure_ascii=False)
            os.makedirs(os.path.join(work, "settings", "classify"), exist_ok=True)
            mock = MockAnkiConnect(col)
            try:
                t, stdout = run_bin(args.bin, rule_path, mode, work, mock.port, col)
            finally:
                mock.close()
            report[mode] = {"stdout": stdout, "parsed": {k: (sorted(v) if isinstance(v, set) else v) for k, v in t.items()}}
            p = t.get("PREVIEW") or {}
            e = EXPECT["preview"]
            for k in ("scanned_notes", "scanned_cards", "move_notes", "move_cards", "kept_rule", "kept_same", "kept_subtree", "ledger_skipped", "protected", "unmatched", "invalid"):
                check(f"[{mode}] preview.{k}", int(p.get(k, -1)), e[k], failures)
            check(f"[{mode}] 明细行", t.get("ROWS"), e["rows"], failures)
            if mode == "ledger":
                l1 = t.get("LEDGER1", {})
                for k, v in EXPECT["ledger1"].items():
                    check(f"ledger1.{k}", int(l1.get(k, -1)), v, failures)
                pl = t.get("PREVIEW_LEDGER", {})
                el = EXPECT["preview_ledger"]
                check("台账预览.scanned_notes", int(pl.get("scanned_notes", -1)), el["scanned_notes"], failures)
                check("台账预览.move_notes", int(pl.get("move_notes", -1)), el["scan moves"], failures)
                check("台账预览.ledger_skipped", int(pl.get("ledger_skipped", -1)), el["ledger_skipped"], failures)
                check("台账预览.protected", int(pl.get("protected", -1)), el["protected"], failures)
                check("台账预览.unmatched", int(pl.get("unmatched", -1)), el["unmatched"], failures)
                check("台账预览.cache_skipped", int(pl.get("cache_skipped", -1)), el["cache_skipped"], failures)
                check("台账预览.reclassify", pl.get("reclassify"), "false", failures)
                pr = t.get("PREVIEW_RECLASSIFY", {})
                er = EXPECT["preview_reclassify"]
                for k in ("scanned_notes", "move_notes", "ledger_skipped", "kept_same", "kept_subtree", "kept_rule", "protected", "unmatched"):
                    check(f"重新分类预览.{k}", int(pr.get(k, -1)), er[k], failures)
                check("重新分类预览.reclassify", pr.get("reclassify"), "true", failures)
                l2 = t.get("LEDGER2", {})
                check("回滚后台账总数", int(l2.get("total", -1)), 0, failures)
                check("执行结果", t.get("RUN", {}).get("status"), "success", failures)
                check("校验结果", t.get("VERIFY", {}).get("ok"), "true", failures)
        finally:
            shutil.rmtree(work, ignore_errors=True)

    ok = not failures
    print("=" * 60)
    print("分类规则增强 + 台账回归：" + ("全部通过 ✅" if ok else "存在失败 ❌"))
    for f in failures:
        print(" - " + f)
    if args.out:
        with open(args.out, "w", encoding="utf-8") as f:
            json.dump({"ok": ok, "failures": failures, "report": report}, f, ensure_ascii=False, indent=2)
    raise SystemExit(0 if ok else 1)


if __name__ == "__main__":
    main()