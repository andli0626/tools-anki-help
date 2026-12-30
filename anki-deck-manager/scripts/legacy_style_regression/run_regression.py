#!/usr/bin/env python3
"""历史笔记样式回归抽检（随机 100 条 · 修改前后渲染比对 · A1–A11 自动断言 · 截图归档）。

用法（在仓库任意目录执行）：
  python3 scripts/legacy_style_regression/run_regression.py \
      --round 1 --seed 20261230 \
      --outdir docs/assets/legacy-style-regression

依赖：
  - 只读副本：自动把本机 Anki 集合（collection.anki2 + wal/shm）拷到临时目录后读取，**不写原集合**；
  - Anki 运行中且 AnkiConnect（127.0.0.1:8765）可用：用 cardsInfo 取真实渲染后的题/答 HTML；
  - 无头 Google Chrome；
  - 目标有效样式（一键替换将写入的 CSS）：先用
      cargo run --quiet --bin style_export -- --asset paper-sheet-v2 --compat --css-out /tmp/regress/target_compat.css
    导出（基础 + 微调 + 历史兼容层），脚本默认读该文件，也可用 --target-css 指定。

断言口径见 docs/05-测试/回归测试-历史笔记样式-100条抽检-2026-12-30.md。
"""
import argparse
import base64
import hashlib
import html
import json
import random
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.request
from collections import Counter, defaultdict
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO = SCRIPT_DIR.parent.parent
CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
DEFAULT_COLLECTION = str(Path.home() / "Library/Application Support/Anki2/账户 1/collection.anki2")
DEFAULT_MEDIA = str(Path.home() / "Library/Application Support/Anki2/账户 1/collection.media")
ANC = "http://127.0.0.1:8765"
CANDIDATE_FIELDS = {"MNLink", "ClozeFront", "TextFront", "MNMindMap", "Remarks"}
COMBOS = [
    ("390l", 390, 844, False),
    ("390n", 390, 844, True),
    ("768l", 768, 1024, False),
    ("768n", 768, 1024, True),
]
SIDES = ["q", "a"]


# ------------------------------------------------------------------ 基础工具

def log(*a):
    print(*a, flush=True)


def anc(action, params=None, timeout=120):
    data = json.dumps({"action": action, "version": 6, "params": params or {}}).encode()
    req = urllib.request.Request(ANC, data=data, headers={"Content-Type": "application/json"})
    r = json.load(urllib.request.urlopen(req, timeout=timeout))
    if r.get("error"):
        raise RuntimeError(f"AnkiConnect {action}: {r['error']}")
    return r["result"]


def pb_fields(b):
    out = []
    i = 0
    n = len(b) if b is not None else 0
    while i < n:
        shift = 0
        key = 0
        while True:
            if i >= n:
                return out
            c = b[i]
            i += 1
            key |= (c & 0x7F) << shift
            if not (c & 0x80):
                break
            shift += 7
        f = key >> 3
        wt = key & 7
        if wt == 0:
            shift = 0
            v = 0
            while True:
                c = b[i]
                i += 1
                v |= (c & 0x7F) << shift
                if not (c & 0x80):
                    break
                shift += 7
            out.append((f, wt, v))
        elif wt == 2:
            shift = 0
            ln = 0
            while True:
                c = b[i]
                i += 1
                ln |= (c & 0x7F) << shift
                if not (c & 0x80):
                    break
                shift += 7
            out.append((f, wt, b[i:i + ln]))
            i += ln
        elif wt == 5:
            out.append((f, wt, b[i:i + 4]))
            i += 4
        elif wt == 1:
            out.append((f, wt, b[i:i + 8]))
            i += 8
        else:
            return out
    return out


def copy_collection(src, workdir):
    workdir.mkdir(parents=True, exist_ok=True)
    dst = workdir / "collection.anki2"
    for suffix in ("", "-wal", "-shm"):
        s = Path(src + suffix)
        if s.exists():
            shutil.copy2(s, workdir / ("collection.anki2" + suffix))
    return dst


def load_types(conn):
    types = {}
    for tid, name, cfg in conn.execute("select id,name,config from notetypes"):
        css = ""
        for f, wt, v in pb_fields(cfg):
            if f == 3 and wt == 2:
                css = v.decode("utf-8", "replace")
        types[tid] = {"id": tid, "name": name, "css": css, "fields": [], "templates": []}
    for tid, ord_, name, cfg in conn.execute("select ntid,ord,name,config from templates"):
        q = a = None
        for f, wt, v in pb_fields(cfg):
            if f == 1 and wt == 2 and q is None:
                q = v.decode("utf-8", "replace")
            if f == 2 and wt == 2 and a is None:
                a = v.decode("utf-8", "replace")
        if tid in types:
            types[tid]["templates"].append((ord_, name, q or "", a or ""))
    for tid, ord_, name in conn.execute("select ntid,ord,name from fields"):
        if tid in types:
            types[tid]["fields"].append((ord_, name))
    for t in types.values():
        t["fields"] = [n for _, n in sorted(t["fields"])]
        t["templates"].sort()
    return types


STYLE_RE = re.compile(r'''style\s*=\s*["']''', re.I)


def sampling(conn, types, n, seed):
    """分层随机：S1 旧派生 / S2 MarginNote 族 / S3 其它含内联样式历史类型 / S4 正常生成类型。"""
    totals = dict(conn.execute("select mid, count(*) from notes group by mid"))
    active = {tid: types[tid] for tid in totals if totals[tid] > 0 and tid in types}
    # 众数 CSS md5 = 当前默认样式对应类型
    md5s = Counter()
    for tid, t in active.items():
        md5s[hashlib.md5(t["css"].encode()).hexdigest()] += totals[tid]
    common_md5 = md5s.most_common(1)[0][0] if md5s else ""
    strata = defaultdict(list)
    cand = {}
    for tid, t in active.items():
        name = t["name"].lower()
        if any(f in CANDIDATE_FIELDS for f in t["fields"]) or "marginnote" in name:
            cand[tid] = t
            strata["S2"].append(tid)
        elif hashlib.md5(t["css"].encode()).hexdigest() != common_md5:
            strata["S1"].append(tid)
    for tid in list(active):
        if tid in cand or tid in strata["S1"]:
            continue
        # 是否含内联风格（任一字段命中 style="）
        found = False
        for (flds,) in conn.execute("select flds from notes where mid=? limit 200", (tid,)):
            if any(STYLE_RE.search(x) for x in flds.split("\x1f")):
                found = True
                break
        strata["S3" if found else "S4"].append(tid)
    counts = {k: sum(totals[t] for t in v) for k, v in strata.items()}
    total_notes = sum(counts.values()) or 1
    keys = ["S1", "S2", "S3", "S4"]
    raw = {k: counts[k] * n / total_notes for k in keys}
    alloc = {k: int(raw[k]) for k in keys}
    rem = n - sum(alloc.values())
    for k in sorted(keys, key=lambda x: -(raw[x] - alloc[x]))[:rem] if rem > 0 else []:
        alloc[k] += 1
    # 保底：S1 / S2 至少 10 条（从最大层扣减）
    for k in ("S1", "S2"):
        if counts[k] > 0 and alloc[k] < 10:
            need = min(10, counts[k]) - alloc[k]
            donor = max(keys, key=lambda x: alloc[x])
            take = min(need, max(0, alloc[donor] - (10 if donor in ("S1", "S2") else 0)))
            alloc[k] += take
            alloc[donor] -= take
    rng = random.Random(seed)
    picked = []
    for k in keys:
        if alloc[k] <= 0 or not strata[k]:
            continue
        pool = []
        for tid in sorted(strata[k]):
            pool.extend(r[0] for r in conn.execute("select id from notes where mid=?", (tid,)))
        pool.sort()
        chosen = rng.sample(pool, min(alloc[k], len(pool)))
        picked.extend((nid, k) for nid in chosen)
    return picked, counts, alloc, common_md5


def note_meta(conn, types, nid):
    row = conn.execute("select mid, flds from notes where id=?", (nid,)).fetchone()
    mid, flds = row
    cards = [r[0] for r in conn.execute("select id from cards where nid=? order by ord,id", (nid,))]
    return mid, flds, cards


# ------------------------------------------------------------------ 文档 / Chrome

def strip_style(text):
    return re.sub(r"^\s*(<style[^>]*>.*?</style>\s*)+", "", text or "", flags=re.S)


def build_doc(css, body_html, night, media_uri):
    cls = "card card1" + (" nightMode night_mode" if night else "")
    return (
        "<!doctype html><html><head><meta charset='utf-8'>"
        f"<base href='{media_uri}'><style>{css}</style></head>"
        f"<body class='{cls}'><div id='qa'>{body_html}</div></body></html>"
    )


def run_chrome(args, timeout=120):
    prof = tempfile.mkdtemp(prefix="ah-regress-chrome-")
    cmd = [
        CHROME, "--headless=new", "--disable-gpu", "--no-first-run", "--no-default-browser-check",
        "--hide-scrollbars", "--allow-file-access-from-files", f"--user-data-dir={prof}",
    ] + args
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=timeout, errors="replace")
    finally:
        shutil.rmtree(prof, ignore_errors=True)


def run_checks(harness_html, workdir, timeout=150):
    p = workdir / "harness_checks.html"
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(harness_html, encoding="utf-8")
    r = run_chrome(["--virtual-time-budget=8000", "--dump-dom", p.as_uri()], timeout=timeout)
    out = r.stdout or ""
    m = re.search(r'<pre id="__res__">(.*?)</pre>', out, flags=re.S)
    if not m:
        raise RuntimeError(f"harness 无结果（chrome rc={r.returncode}）：{(r.stderr or '')[:400]}")
    raw = html.unescape(m.group(1)).strip()
    if raw == "PENDING":
        raise RuntimeError("harness 在虚拟时间预算内未完成")
    return json.loads(raw)


def run_shot(shot_html, workdir, png_path, width, height, timeout=150):
    p = workdir / "harness_shot.html"
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(shot_html, encoding="utf-8")
    png_path.parent.mkdir(parents=True, exist_ok=True)
    r = run_chrome([
        f"--screenshot={png_path}", f"--window-size={width},{height}",
        "--virtual-time-budget=8000", "--force-device-scale-factor=1", p.as_uri(),
    ], timeout=timeout)
    return png_path.exists()


# ------------------------------------------------------------------ 单个笔记的 harness 组装

def check_specs_for(renders, nid):
    """renders: {'q': {'before': (css, html), 'after': (css, html)}, 'a': {...}}"""
    specs = []
    for side in SIDES:
        for stage in ("before", "after"):
            css, body = renders[side][stage]
            for tag, w, h, night in COMBOS:
                doc = build_doc(css, body, night, MEDIA_URI)
                specs.append({
                    "id": f"{side}-{stage}-{tag}", "nid": str(nid), "side": side, "stage": stage,
                    "w": w, "h": h, "night": night,
                    "docB64": base64.b64encode(doc.encode("utf-8")).decode("ascii"),
                })
    return specs


def checks_harness_html(specs):
    js = (SCRIPT_DIR / "harness_checks.js").read_text(encoding="utf-8")
    return (
        "<!doctype html><html><head><meta charset='utf-8'><style>"
        "iframe{position:fixed;left:-20000px;top:0;border:0}"
        "</style></head><body><div id='frames'></div><pre id='__res__'>PENDING</pre>"
        "<script>window.__SPECS__=" + json.dumps(specs, ensure_ascii=False) + ";</script>"
        "<script>" + js + "</script></body></html>"
    )


SHOT_ROWS = [("a", "390l", 600), ("a", "390n", 600), ("a", "768l", 640)]


def shot_harness_html(renders, nid, title):
    cells = []
    for side, tag, vh in SHOT_ROWS:
        w, h, night = next(c for c in COMBOS if c[0] == tag)[1:]
        scale = 0.5 if w == 768 else 1
        for stage in ("before", "after"):
            css, body = renders[side][stage]
            doc = build_doc(css, body, night, MEDIA_URI)
            label = ("答卡" if side == "a" else "题卡") + ("·夜间" if night else "·浅色") + ("·768" if w == 768 else "·390") + f"·首屏{vh}px"
            cells.append(
                f"<div class='cell'><div class='lbl {'after' if stage == 'after' else ''}'>{label} · "
                f"{'改后（目标+兼容层）' if stage == 'after' else '改前（库内现行）'}</div>"
                f"<div class='sc' style='width:{int(w * scale) + 2}px;height:{int(vh * scale) + 2}px'>"
                f"<iframe sandbox='' style='width:{w}px;height:{vh}px;transform:scale({scale});transform-origin:0 0;border:0' "
                f"srcdoc='{html.escape(doc, quote=True)}'></iframe></div></div>"
            )
    return (
        "<!doctype html><html><head><meta charset='utf-8'><style>"
        "body{margin:0;background:#eef2f7;font:12px -apple-system,'PingFang SC',sans-serif;color:#223}"
        ".hd{padding:6px 10px;font-weight:700;font-size:13px}.grid{display:grid;grid-template-columns:repeat(2,392px);gap:6px;padding:0 8px 8px}"
        ".lbl{padding:2px 6px;font-weight:600;color:#8a3b3b}.lbl.after{color:#0a6b3a}"
        ".sc{overflow:hidden;background:#fff;border:1px solid #c9d3df;border-radius:6px}"
        "</style></head><body><div class='hd'>" + html.escape(title) + "</div><div class='grid'>" + "".join(cells) + "</div></body></html>"
    )


MEDIA_URI = ""


# ------------------------------------------------------------------ 主流程

def main():
    global MEDIA_URI
    ap = argparse.ArgumentParser()
    ap.add_argument("--collection", default=DEFAULT_COLLECTION)
    ap.add_argument("--media", default=DEFAULT_MEDIA)
    ap.add_argument("--target-css", default="/tmp/regress/target_compat.css")
    ap.add_argument("--round", type=int, default=1)
    ap.add_argument("--seed", type=int, default=20261230)
    ap.add_argument("--n", type=int, default=100)
    ap.add_argument("--outdir", default=str(REPO / "docs/assets/legacy-style-regression"))
    ap.add_argument("--limit", type=int, default=0, help="仅跑前 N 条（调试）")
    ap.add_argument("--skip-shots", action="store_true")
    ap.add_argument("--cloze-only", action="store_true", help="仅做含 cloze 标记笔记的文本级全量检查")
    ap.add_argument("--workdir", default="")
    args = ap.parse_args()

    t0 = time.time()
    target_css = Path(args.target_css).read_text(encoding="utf-8")
    target_md5 = hashlib.md5(target_css.encode()).hexdigest()
    MEDIA_URI = Path(args.media).resolve().as_uri() + "/"
    workdir = Path(args.workdir) if args.workdir else Path(tempfile.mkdtemp(prefix="ah-regress-work-"))
    workdir.mkdir(parents=True, exist_ok=True)
    round_dir = Path(args.outdir) / f"round-{args.round}-seed{args.seed}"
    if not args.cloze_only:
        round_dir.mkdir(parents=True, exist_ok=True)

    db_copy = copy_collection(args.collection, workdir / "db")
    conn = sqlite3.connect(str(db_copy))
    conn.create_collation("unicase", lambda a, b: (a.casefold() > b.casefold()) - (a.casefold() < b.casefold()))
    types = load_types(conn)
    cloze_type_ids = set()
    try:
        model_names = sorted({t["name"] for t in types.values()})
        for i in range(0, len(model_names), 150):
            for md in anc("findModelsByName", {"modelNames": model_names[i:i + 150]}) or []:
                if md.get("type") == 1:
                    for tid, t in types.items():
                        if t["name"] == md.get("name"):
                            cloze_type_ids.add(tid)
    except Exception as e:  # noqa: BLE001
        log("cloze 类型探测失败（按非 cloze 处理）：", e)
    log(f"[{time.strftime('%H:%M:%S')}] 只读副本就绪 {db_copy}；目标 CSS md5={target_md5} chars={len(target_css)}")

    # ---------- cloze 专项文本级检查 ----------
    if args.cloze_only:
        # 1) 真 cloze 类型：随机 100 条含 {{c 的笔记，AnkiConnect 渲染后题/答非空且不裸露标记
        # 2) 非 cloze 类型却含 {{cN:: 的笔记：全量列出，空白/裸露记为数据层 findings（非样式问题）
        rows = conn.execute("select id, mid, flds from notes where flds like '%{{c%'").fetchall()
        cloze_type_notes = [r[0] for r in rows if r[1] in cloze_type_ids]
        weird = [(r[0], types.get(r[1], {}).get("name", "?")) for r in rows if r[1] not in cloze_type_ids and re.search(r"\{\{c\d+::", r[2])]
        rng = random.Random(args.seed + 7)
        sample = rng.sample(cloze_type_notes, min(args.n, len(cloze_type_notes)))

        def cards_for(nids):
            out = {}
            for i in range(0, len(nids), 50):
                chunk = nids[i:i + 50]
                cs = conn.execute(
                    f"select nid, id from cards where nid in ({','.join('?' * len(chunk))}) order by nid, ord", chunk
                ).fetchall()
                by_nid = {}
                for nid, cid in cs:
                    by_nid.setdefault(nid, cid)
                for c in anc("cardsInfo", {"cards": [by_nid[n] for n in chunk if n in by_nid]}):
                    out[c["note"]] = c
            return out

        info = cards_for(sample)
        results = []
        for nid in sample:
            c = info.get(nid)
            fails = []
            if not c:
                fails.append("AnkiConnect 未返回")
            else:
                q = re.sub(r"<\s*(script|style)[^>]*>.*?</\s*\1>", " ", strip_style(c["question"]), flags=re.S)
                a = re.sub(r"<\s*(script|style)[^>]*>.*?</\s*\1>", " ", strip_style(c["answer"]), flags=re.S)
                pq, pa = re.sub(r"<[^>]+>", "", q).strip(), re.sub(r"<[^>]+>", "", a).strip()
                if not pq or not pa:
                    fails.append(f"题/答为空（{len(pq)}/{len(pa)} 字）")
                if re.search(r"\{\{c\d+::", pq) or re.search(r"\{\{c\d+::", pa):
                    fails.append("cloze 标记裸露")
                if "TemplateSyntaxError" in c["question"] + c["answer"]:
                    fails.append("TemplateSyntaxError")
            results.append({"nid": nid, "type": c["modelName"] if c else "?", "ok": not fails, "fails": fails})

        weird_info = cards_for([n for n, _ in weird])
        weird_rows = []
        for nid, tname in weird:
            c = weird_info.get(nid)
            blank = False
            if c:
                q = re.sub(r"<\s*(script|style)[^>]*>.*?</\s*\1>", " ", strip_style(c["question"]), flags=re.S)
                a = re.sub(r"<\s*(script|style)[^>]*>.*?</\s*\1>", " ", strip_style(c["answer"]), flags=re.S)
                bq = not re.sub(r"<[^>]+>", "", q).strip() and "<img" not in q.lower() and "<script" not in q.lower()
                ba = not re.sub(r"<[^>]+>", "", a).strip() and "<img" not in a.lower() and "<script" not in a.lower()
                blank = bq or ba
            weird_rows.append({"nid": nid, "type": tname, "blank": blank})
        ok = sum(1 for r in results if r["ok"])
        out = {
            "kind": "cloze", "seed": args.seed, "total": len(results), "ok": ok,
            "clozeTypeSampled": len(sample), "clozeTypeNotesInDb": len(cloze_type_notes),
            "notes": results,
            "nonClozeTypeWithClozeMarkup": {
                "total": len(weird_rows),
                "byType": dict(Counter(r["type"] for r in weird_rows)),
                "blank": sum(1 for r in weird_rows if r["blank"]),
                "nids": [r["nid"] for r in weird_rows],
            },
            "elapsed": round(time.time() - t0, 1),
        }
        (workdir / "cloze_check.json").write_text(json.dumps(out, ensure_ascii=False, indent=1))
        log(f"CLOZE 真 cloze 类型抽样 {ok}/{len(results)} 通过（库内含 {{c 的 cloze 笔记 {len(cloze_type_notes)} 条）")
        log(f"  非 cloze 类型含 {{{{cN:: 标记：{out['nonClozeTypeWithClozeMarkup']['total']} 条 {out['nonClozeTypeWithClozeMarkup']['byType']}，其中渲染空白 {out['nonClozeTypeWithClozeMarkup']['blank']} 条")
        return 0

    # ---------- 抽样 ----------
    picked, pool_counts, alloc, common_md5 = sampling(conn, types, args.n, args.seed)
    if args.limit > 0:
        picked = picked[:args.limit]
    log(f"[{time.strftime('%H:%M:%S')}] 抽样 {len(picked)} 条：池 {pool_counts} 分配 {alloc}；当前默认 CSS md5={common_md5}")

    # ---------- 取真实渲染题/答（AnkiConnect）----------
    meta = {}
    for nid, stratum in picked:
        mid, flds, cards = note_meta(conn, types, nid)
        meta[nid] = {"nid": nid, "mid": mid, "type": types[mid]["name"], "stratum": stratum, "cards": cards, "flds": flds}

    info_by_nid = {}
    nids = list(meta.keys())
    for i in range(0, len(nids), 25):
        chunk = nids[i:i + 25]
        card_ids = []
        for nid in chunk:
            if meta[nid]["cards"]:
                card_ids.append(meta[nid]["cards"][0])
        infos = anc("cardsInfo", {"cards": card_ids})
        for c in infos:
            if isinstance(c, dict) and c.get("note"):
                info_by_nid[c["note"]] = c
    log(f"[{time.strftime('%H:%M:%S')}] cardsInfo 取回 {len(info_by_nid)}/{len(nids)} 条渲染结果")

    notes_out = []
    for idx, (nid, stratum) in enumerate(picked, 1):
        m = meta[nid]
        c = info_by_nid.get(nid)
        rec = {"nid": nid, "type": m["type"], "stratum": stratum, "seedIndex": idx, "fails": [], "pass": True}
        if not c:
            rec["skipped"] = True
            rec["skipReason"] = "AnkiConnect cardsInfo 未返回（孤儿卡：所属牌组在集合中不存在，Anki 不渲染）"
            rec["pass"] = None
            notes_out.append(rec)
            continue
        q_html = strip_style(c["question"])
        a_html = strip_style(c["answer"])
        live_css = c["css"]
        plain_q = re.sub(r"<\s*(script|style)[^>]*>.*?</\s*\1>", " ", q_html, flags=re.S)
        plain_a = re.sub(r"<\s*(script|style)[^>]*>.*?</\s*\1>", " ", a_html, flags=re.S)
        plain_q = re.sub(r"<[^>]+>", "", plain_q).strip()
        plain_a = re.sub(r"<[^>]+>", "", plain_a).strip()

        def has_media(h, plain):
            return bool(plain) or bool(re.search(r"<img\b[^>]*src\s*=\s*[\"'][^\"']+", h, re.I)) or "<script" in h.lower()

        # A11 模板渲染：只认模板层错误（语法错误 / 未展开的 Anki 模板标签）
        tag_re = re.compile(r"\{\{[#^/]|\{\{cloze:|\{\{FrontSide\}\}|\{\{type:|\{\{hint:", re.I)
        if "TemplateSyntaxError" in q_html + a_html or tag_re.search(q_html) or tag_re.search(a_html):
            rec["fails"].append({"case": "html", "id": "A11", "detail": "模板渲染异常：存在未展开的模板标签或语法错误"})
        # 数据层面：原始字段有可见文字但渲染结果空白（非样式问题，计入 findings）
        raw_vals = m["flds"].split("\x1f")
        raw_plain = "".join(re.sub(r"<[^>]+>", "", v) for v in raw_vals).strip()
        raw_plain = raw_plain.replace("{{c", "").replace("}}", "")
        blank_q = not has_media(q_html, plain_q)
        blank_a = not has_media(a_html, plain_a)
        if (blank_q or blank_a) and raw_plain:
            rec.setdefault("findings", []).append(
                "空白卡：字段有文字但渲染为空（题%s/答%s）" % ("空" if blank_q else "有", "空" if blank_a else "有"))
        # A10 cloze：封桥型笔记（type=1）题/答不为空且不裸露 {{c；非 cloze 类型里含 {{c 属于历史数据问题
        if m["mid"] in cloze_type_ids:
            if not plain_q or not plain_a or "{{c" in plain_q or "{{c" in plain_a:
                rec["fails"].append({"case": "html", "id": "A10", "detail": f"cloze 渲染异常（题 {len(plain_q)} 字 / 答 {len(plain_a)} 字）"})
        elif "{{c" in plain_q or "{{c" in plain_a or "{{c" in q_html or "{{c" in a_html:
            rec.setdefault("findings", []).append("非 cloze 类型字段内含 {{c 标记（历史数据）")

        renders = {
            "q": {"before": (live_css, q_html), "after": (target_css, q_html)},
            "a": {"before": (live_css, a_html), "after": (target_css, a_html)},
        }
        specs = check_specs_for(renders, nid)
        try:
            res = run_checks(checks_harness_html(specs), workdir / "chrome")
        except Exception as e:  # noqa: BLE001
            rec["pass"] = False
            rec["fails"].append({"case": "-", "id": "A7", "detail": f"渲染检查失败：{e}"})
            notes_out.append(rec)
            continue
        cases = res["note"][str(nid)]["cases"]
        # after：A1–A7 断言
        for cid, cr in cases.items():
            side, stage, tag = cid.split("-")
            if stage != "after":
                continue
            for f in cr["fails"]:
                rec["fails"].append({"case": cid, **f})
        # A8 内容不丢失（同侧同视口/主题 before → after）
        for side in SIDES:
            for tag, *_ in COMBOS:
                b = cases[f"{side}-before-{tag}"]["metrics"]
                a = cases[f"{side}-after-{tag}"]["metrics"]
                bt, at = Counter(b.get("tokens") or {}), Counter(a.get("tokens") or {})
                lost = [(t, n - at.get(t, 0)) for t, n in bt.items() if at.get(t, 0) < n]
                if lost:
                    rec["fails"].append({"case": f"{side}-{tag}", "id": "A8",
                                         "detail": f"可见文本丢失 {len(lost)} 个 token，例：{lost[:3]}"})
                bi, ai = b.get("imgs") or {}, a.get("imgs") or {}
                if (ai.get("ok", 0) + ai.get("broken", 0)) < (bi.get("ok", 0) + bi.get("broken", 0)):
                    rec["fails"].append({"case": f"{side}-{tag}", "id": "A8",
                                         "detail": f"有效图片数减少 {bi} → {ai}"})
        # A9 正常类型（S4）浅色内联颜色不回归
        if stratum == "S4":
            for side in SIDES:
                for tag in ("390l", "768l"):
                    bcol = cases[f"{side}-before-{tag}"]["metrics"].get("inlineColors") or []
                    acol = cases[f"{side}-after-{tag}"]["metrics"].get("inlineColors") or []
                    if len(bcol) == len(acol) and bcol != acol:
                        diff = [(x, y) for x, y in zip(bcol, acol) if x != y][:3]
                        rec["fails"].append({"case": f"{side}-{tag}", "id": "A9",
                                             "detail": f"浅色内联颜色变化 {diff}"})
        # 截图（拼板：改前 | 改后）
        if not args.skip_shots:
            png = round_dir / f"{nid}.png"
            title = f"{m['type']} · nid {nid} · {stratum} · 改前（库内现行）| 改后（目标+历史兼容层）"
            try:
                run_shot(shot_harness_html(renders, nid, title), workdir / "chrome", png, 820, 1930)
                rec["shot"] = str(png)
            except Exception as e:  # noqa: BLE001
                rec["shotError"] = str(e)[:200]
        # 去重计数
        rec["failCount"] = len(rec["fails"])
        rec["pass"] = rec["failCount"] == 0
        notes_out.append(rec)
        if idx % 10 == 0 or idx == len(picked):
            p1 = sum(1 for x in notes_out if x["pass"])
            sk = sum(1 for x in notes_out if x.get("skipped"))
            log(f"[{time.strftime('%H:%M:%S')}] {idx}/{len(picked)} 完成，PASS {p1}/{len(notes_out) - sk}（跳过 {sk}），用时 {time.time() - t0:.0f}s")

    skipped = sum(1 for r in notes_out if r.get("skipped"))
    tested = len(notes_out) - skipped
    passed = sum(1 for r in notes_out if r["pass"])
    by_stratum = {}
    for s in ("S1", "S2", "S3", "S4"):
        rs = [r for r in notes_out if r["stratum"] == s and not r.get("skipped")]
        if rs:
            by_stratum[s] = {"total": len(rs), "pass": sum(1 for r in rs if r["pass"])}
    fail_by_assert = Counter(f["id"] for r in notes_out for f in r["fails"])
    fail_kinds = Counter((f["id"], f["detail"][:60]) for r in notes_out for f in r["fails"])
    finding_kinds = Counter(f for r in notes_out for f in r.get("findings", []))
    summary = {
        "round": args.round, "seed": args.seed, "total": len(notes_out), "tested": tested,
        "skipped": skipped, "pass": passed,
        "targetCssMd5": target_md5, "liveCommonMd5": common_md5,
        "poolCounts": pool_counts, "alloc": alloc, "byStratum": by_stratum,
        "failByAssert": dict(fail_by_assert),
        "topFailKinds": [{"assert": k[0], "detail": k[1], "count": v} for k, v in fail_kinds.most_common(20)],
        "notesWithFindings": sum(1 for r in notes_out if r.get("findings")),
        "topFindings": [{"detail": k, "count": v} for k, v in finding_kinds.most_common(10)],
        "elapsedSec": round(time.time() - t0, 1),
    }
    out = {"summary": summary, "sample": [{"nid": n, "stratum": s} for n, s in picked], "notes": notes_out}
    (round_dir / "results.json").write_text(json.dumps(out, ensure_ascii=False, indent=1), encoding="utf-8")
    if args.workdir:
        (workdir / "results.json").write_text(json.dumps(out, ensure_ascii=False, indent=1), encoding="utf-8")
    log("SUMMARY " + json.dumps(summary, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    sys.exit(main())