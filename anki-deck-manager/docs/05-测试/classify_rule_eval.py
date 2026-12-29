#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""分类调整规则离线评测脚本（Rust 单源薄封装，绝不修改 Anki 集合与配置）

自 2026-12-28 起废弃 Python 规则镜像（旧 `clean_legacy`/`pick_q_a` 镜像曾因换行折叠、字段下标与
exclude 作用域偏差导致模拟数 1,063 与真实引擎 1,085 不一致），改为直接调用生产同源 Rust example：
  `src-tauri/examples/classify_offline_eval.rs`（内部调用生产 `build_preview_on_conn`、`compile_rules`、
  `NoteCtx::matches` 与 `schema_v2` 编译匹配，且对生产预览结果做逐 nid 对账断言）。

安全约束：
  * 源快照仅以 `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only=ON` 打开；
  * 不读真实 `rule_sets.json`（调用方需显式传文件，传入 App 配置时请先用只读副本）、不写台账、不连 AnkiConnect；
  * 评测产物仅写入 `--workdir`（默认 `/private/tmp/classify_rule_eval_rust`）。

用法示例：
  python3 docs/05-测试/classify_rule_eval.py \
      --db /path/to/current_snapshot.anki2 \
      --rules docs/04-开发/分类方案-精准归类v2-2026-12-27.json \
      --rule-set-label builtin-v2 --sample 120 --seed 20261228 --out /tmp/sample.json

  # 同时评测 schema v2 信封草案
  python3 docs/05-测试/classify_rule_eval.py \
      --db /path/to/current_snapshot.anki2 \
      --rules-v2 v3-v2=docs/05-测试/附件-分类规则v3-2026-12-28/分类规则v3-schemaV2草案-信封包装勿导入v1.14.1.json
"""
import argparse
import json
import os
import pathlib
import random
import sqlite3
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
SRC_TAURI = ROOT / "src-tauri"
DEFAULT_BIN = SRC_TAURI / "target" / "release" / "examples" / "classify_offline_eval"


def main() -> None:
    ap = argparse.ArgumentParser(description="Rust 单源分类规则离线评测（薄封装）")
    ap.add_argument("--db", required=True, help="只读 Anki SQLite 快照路径（禁止传活库写入）")
    ap.add_argument("--rules", help="v1 RuleSet JSON 或 rule_sets.json 数组路径（兼容旧参数）")
    ap.add_argument("--rule-set-id", default="", help="当 --rules 为数组时按 id 选取方案")
    ap.add_argument("--rule-set-label", default="ruleset", help="--rules 对应的任务标签（默认 ruleset）")
    ap.add_argument("--rules-v1", action="append", default=[], help="额外 v1 任务 label=path（可重复；label 加 @stem 做去选项消融）")
    ap.add_argument("--rules-v2", action="append", default=[], help="schema v2 任务 label=path（裸 RuleSetV2 或含 rule_set 信封）")
    ap.add_argument("--pre-db", default="", help="可选：更早基线快照，用于记录卡片 pre->cur 去向")
    ap.add_argument("--ledger-db", default="", help="可选：台账 state.db 只读副本")
    ap.add_argument("--source-decks", default="", help="可选：来源根牌组，用 || 分隔（默认 UI 9 根）")
    ap.add_argument("--workdir", default="/private/tmp/classify_rule_eval_rust", help="评测输出目录（SQLite 缓存+JSON 汇总）")
    ap.add_argument("--sample", type=int, default=0, help="可选：对首个/指定任务 Move 计划抽取 N 条输出明细")
    ap.add_argument("--seed", type=int, default=20261228)
    ap.add_argument("--out", default="", help="--sample 明细输出 JSON 路径")
    ap.add_argument("--bin", default=str(DEFAULT_BIN), help="Rust 离线评测二进制路径")
    ap.add_argument("--no-build", action="store_true", help="不自动 cargo build（默认二进制不存在时自动构建）")
    args = ap.parse_args()

    bin_path = pathlib.Path(args.bin)
    if not bin_path.exists() and not args.no_build:
        env = dict(os.environ)
        env.update({
            "ANKIHUB_SETTINGS_DIR": "/private/tmp/ankihub_test_settings",
            "ANKIHUB_BACKUP_DIR": "/private/tmp/ankihub_test_backups",
            "ANKIHUB_COLLECTION_PATH": "/private/tmp/ankihub_test_nonexistent.anki2",
        })
        subprocess.run(["cargo", "build", "--release", "--example", "classify_offline_eval"], cwd=str(SRC_TAURI), env=env, check=True)

    v1_specs = list(args.rules_v1)
    if args.rules:
        label = args.rule_set_label
        path = args.rules
        if args.rule_set_id:
            # 写出只含所选方案的临时 JSON，交给 Rust 解析与校验
            raw = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
            if isinstance(raw, list):
                chosen = [r for r in raw if r.get("id") == args.rule_set_id]
                if not chosen:
                    raise SystemExit(f"在 {path} 中未找到 rule-set-id={args.rule_set_id}")
                tmp_dir = pathlib.Path(args.workdir)
                tmp_dir.mkdir(parents=True, exist_ok=True)
                sub = tmp_dir / f"_selected_{args.rule_set_id}.json"
                sub.write_text(json.dumps(chosen[0], ensure_ascii=False, indent=2), encoding="utf-8")
                path = str(sub)
                label = args.rule_set_id
        v1_specs.insert(0, f"{label}={path}")

    cmd = [str(bin_path), "--db", args.db, "--out-dir", args.workdir]
    if args.pre_db:
        cmd += ["--pre-db", args.pre_db]
    if args.ledger_db:
        cmd += ["--ledger-db", args.ledger_db]
    if args.source_decks:
        cmd += ["--source-decks", args.source_decks]
    for s in v1_specs:
        cmd += ["--rules-v1", s]
    for s in args.rules_v2:
        cmd += ["--rules-v2", s]
    if not v1_specs and not args.rules_v2:
        raise SystemExit("至少需要提供 --rules、--rules-v1 或 --rules-v2 之一")

    env = dict(os.environ)
    env["ANKIHUB_SETTINGS_DIR"] = str(pathlib.Path(args.workdir) / "_isolated_settings")
    env["ANKIHUB_BACKUP_DIR"] = str(pathlib.Path(args.workdir) / "_isolated_backups")
    env["ANKIHUB_COLLECTION_PATH"] = "/private/tmp/ankihub_test_nonexistent.anki2"
    subprocess.run(cmd, check=True, env=env)

    summary = json.loads((pathlib.Path(args.workdir) / "eval_summary.json").read_text(encoding="utf-8"))
    # 对账断言：生产 build_preview_on_conn 与统一扫描循环必须 100% 一致
    recon = summary.get("single_source_reconciliation", [])
    if v1_specs and not recon:
        raise SystemExit("未获得 v1 生产单源对账结果，终止")
    for r in recon:
        if not r.get("single_source_match"):
            raise SystemExit(f"单源对账失败：{r}")

    print("单源对账全部通过：", [(r["label"], r["to_move_notes"]) for r in recon])
    for j in summary["jobs"]:
        print(f"[{j['kind']}] {j['label']}: 范围扫描={j['scope_scanned_notes']} 保护={j['protected_notes']} "
              f"未命中(非保护)={j['unmatched_notes_nonprotected']} 拟迁笔记={j['to_move_notes']} 拟迁卡={j['to_move_cards']} "
              f"keep_rule={j['kept_by_rule_notes']} same={j['kept_same_deck_notes']} sub={j['kept_subtree_notes']} "
              f"missing_targets={j['missing_targets']} zero_hit={j['zero_matched_rule_ids']}")

    if args.sample > 0:
        target_label = (args.rule_set_label if args.rules else (args.rules_v1[0].split("=")[0] if args.rules_v1 else args.rules_v2[0].split("=")[0]))
        db = sqlite3.connect(f"file:{pathlib.Path(args.workdir) / 'eval_cache.sqlite'}?mode=ro", uri=True)
        rows = db.execute(
            """SELECT n.nid, n.deck_ui, h.winner_rule, h.winner_target, n.clean_category, n.stem, n.options_preview, n.tags
               FROM hits h JOIN notes n ON n.nid = h.nid
               WHERE h.job_name = ? AND h.in_scope = 1 AND h.protected = 0 AND h.decision = 'move'""",
            (target_label,),
        ).fetchall()
        rng = random.Random(args.seed)
        rng.shuffle(rows)
        picked = rows[: args.sample]
        items = [
            {"nid": str(nid), "origin": deck, "rule": rule, "target": tgt, "cat": cat, "q": stem, "options": opt, "tags": tags}
            for nid, deck, rule, tgt, cat, stem, opt, tags in picked
        ]
        out_path = args.out or str(pathlib.Path(args.workdir) / "sample_move.json")
        pathlib.Path(out_path).write_text(json.dumps(items, ensure_ascii=False, indent=2), encoding="utf-8")
        print(f"抽样明细：总体 Move={len(rows)} 抽样={len(items)} 输出={out_path}")


if __name__ == "__main__":
    main()
