#!/usr/bin/env python3
"""隔离环境用：模拟 AnkiConnect（HTTP 127.0.0.1:18765），把写在副本集合 /tmp/iso/collection.anki2 上。
支持动作：multi / modelNamesAndIds / updateModelStyling / updateModelTemplates / createBackup / sync。
仅用于隔离端到端演练，绝不连接真实 Anki 集合。"""
import json
import sqlite3
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

DB = sys.argv[1] if len(sys.argv) > 1 else "/tmp/iso/collection.anki2"
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 18765
LOG = "/tmp/iso/mock_anc.log"
_lock = threading.Lock()


def log(*a):
    with open(LOG, "a", encoding="utf-8") as f:
        f.write(" ".join(str(x) for x in a) + "\n")


def enc_varint(v):
    out = bytearray()
    while True:
        x = v & 0x7F
        v >>= 7
        if v:
            out.append(x | 0x80)
        else:
            out.append(x)
            return bytes(out)


def read_varint(b, i):
    shift = 0
    v = 0
    while True:
        c = b[i]
        i += 1
        v |= (c & 0x7F) << shift
        if not (c & 0x80):
            return v, i
        shift += 7


def pb_parse(b):
    i = 0
    out = []
    n = len(b or b"")
    while i < n:
        key, i = read_varint(b, i)
        f, wt = key >> 3, key & 7
        if wt == 0:
            v, i = read_varint(b, i)
            out.append((f, 0, enc_varint(v)))
        elif wt == 2:
            ln, i = read_varint(b, i)
            out.append((f, 2, b[i:i + ln]))
            i += ln
        elif wt == 5:
            out.append((f, 5, b[i:i + 4]))
            i += 4
        elif wt == 1:
            out.append((f, 1, b[i:i + 8]))
            i += 8
        else:
            raise ValueError(f"wire type {wt}")
    return out


def pb_encode(fields):
    out = bytearray()
    for f, wt, v in fields:
        out += enc_varint((f << 3) | wt)
        if wt == 2:
            out += enc_varint(len(v)) + v
        else:
            out += v
    return bytes(out)


def pb_set(fields, fno, val, wt=2):
    out, done = [], False
    for f, w, v in fields:
        if f == fno and w == wt and not done:
            out.append((f, w, val if wt == 2 else enc_varint(val)))
            done = True
        else:
            out.append((f, w, v))
    if not done:
        out.append((fno, wt, val if wt == 2 else enc_varint(val)))
    return out


def conn():
    c = sqlite3.connect(DB, timeout=30)
    c.create_collation("unicase", lambda a, b: (a.casefold() > b.casefold()) - (a.casefold() < b.casefold()))
    return c


def do_model_names(_p):
    c = conn()
    r = {name: tid for tid, name in c.execute("select id,name from notetypes")}
    c.close()
    return r


def do_update_css(p):
    name = p["model"]["name"]
    css = p["model"]["css"]
    c = conn()
    row = c.execute("select id,config from notetypes where name=?", (name,)).fetchone()
    if not row:
        c.close()
        raise RuntimeError(f"notetype not found: {name}")
    cfg = pb_encode(pb_set(pb_parse(row[1]), 3, css.encode("utf-8")))
    with c:
        c.execute("update notetypes set config=? where id=?", (cfg, row[0]))
    c.close()
    log("CSS", name, len(css))
    return None


def do_update_templates(p):
    name = p["model"]["name"]
    tpls = p["model"]["templates"]
    c = conn()
    row = c.execute("select id from notetypes where name=?", (name,)).fetchone()
    if not row:
        c.close()
        raise RuntimeError(f"notetype not found: {name}")
    ntid = row[0]
    for tname, body in tpls.items():
        q, a = body["Front"], body["Back"]
        trow = c.execute("select ord,config from templates where ntid=? and name=?", (ntid, tname)).fetchone()
        if not trow:
            raise RuntimeError(f"template not found: {name}/{tname}")
        f = pb_parse(trow[1])
        if f and f[0][0] == 3:
            raise RuntimeError(f"unexpected protobuf layout for template config: {[x[0] for x in f][:6]}")
        f = pb_set(f, 1, q.encode("utf-8"))
        f = pb_set(f, 2, a.encode("utf-8"))
        with c:
            c.execute("update templates set config=? where ntid=? and ord=?", (pb_encode(f), ntid, trow[0]))
    c.close()
    log("TPL", name, list(tpls.keys()))
    return None


def do_create_backup(_p):
    return "mock-anki-backup-" + time.strftime("%Y%m%d-%H%M%S")


def do_sync(_p):
    return {"required": False, "message": "mock sync ok"}


def dispatch(action, params):
    with _lock:
        if action == "modelNamesAndIds":
            return do_model_names(params)
        if action == "updateModelStyling":
            return do_update_css(params)
        if action == "updateModelTemplates":
            return do_update_templates(params)
        if action == "createBackup":
            return do_create_backup(params)
        if action == "sync":
            return do_sync(params)
        if action == "getVersion":
            return 6
        log("UNKNOWN", action)
        raise RuntimeError(f"mock AnkiConnect: unsupported action {action}")


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def do_POST(self):
        n = int(self.headers.get("Content-Length", "0"))
        req = json.loads(self.rfile.read(n))
        action = req.get("action")
        params = req.get("params") or {}
        try:
            if action == "multi":
                res = []
                for inner in params.get("actions", []):
                    try:
                        res.append({"result": dispatch(inner["action"], inner.get("params") or {}), "error": None})
                    except Exception as e:  # noqa: BLE001
                        res.append({"result": None, "error": str(e)})
                body = json.dumps({"result": res, "error": None})
            else:
                body = json.dumps({"result": dispatch(action, params), "error": None})
        except Exception as e:  # noqa: BLE001
            body = json.dumps({"result": None, "error": str(e)})
        raw = body.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


if __name__ == "__main__":
    open(LOG, "w").close()
    log(f"mock listening on 127.0.0.1:{PORT} db={DB}")
    ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()