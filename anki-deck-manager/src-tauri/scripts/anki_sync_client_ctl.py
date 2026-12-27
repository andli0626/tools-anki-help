#!/usr/bin/env python3
"""AnkiHub 三类同步目标客户端配置辅助脚本（由 Anki 自带 Python 执行）。

支持：
  status                 只读查询 prefs21.db 中各 profile 的同步设置（mode=ro，不要求退出 Anki）
  login-test             用账号密码向目标服务 sync_login 换 hkey（只验证，不写 prefs）
  switch                 切换客户端同步目标（custom / ankiweb-login / ankiweb-restore）

安全约定：
  - 密码只从 stdin 读取，绝不走命令行参数或环境变量，也不打印到输出；
  - 写 prefs21.db 前必须先关闭 Collection 并由调用方确保 Anki 已退出；
  - 每次写 prefs21.db 前备份并保留最近 20 份；
  - stdout 最后一行是一行 JSON，诊断信息走 stderr。
"""
from __future__ import annotations

import argparse
import json
import os
import pickle
import shutil
import sqlite3
import sys
import time
import urllib.parse
from pathlib import Path

ANKIWEB_URL_MARKERS = ("ankiweb.net",)
SYNC_KEYS = ("customSyncUrl", "currentSyncUrl", "syncUser", "syncKey")
KEEP_SWITCH_BACKUPS = 20


class CtlError(Exception):
    def __init__(self, code: str, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


def anki2_dir() -> Path:
    env = (os.environ.get("ANKIHUB_ANKI2_DIR") or "").strip()
    if env:
        return Path(env).expanduser()
    home = Path.home()
    if sys.platform == "darwin":
        primary = home / "Library" / "Application Support" / "Anki2"
        others = [home / ".local" / "share" / "Anki2"]
    elif sys.platform.startswith("win"):
        appdata = (os.environ.get("APPDATA") or "").strip()
        primary = (Path(appdata) if appdata else home / "AppData" / "Roaming") / "Anki2"
        others = []
    else:
        xdg = (os.environ.get("XDG_DATA_HOME") or "").strip()
        primary = (Path(xdg).expanduser() if xdg else home / ".local" / "share") / "Anki2"
        others = []
    candidates = [primary, *others]
    # 必须优先选真正含 prefs21.db 的目录：Windows 上若用户目录误建了
    # `~/Library/Application Support/Anki2`（例如被旧版本的 macOS 路径写出来），
    # 不能因为该目录存在就误选它而报 prefs_missing。
    for cand in candidates:
        if (cand / "prefs21.db").is_file():
            return cand
    for cand in candidates:
        if cand.is_dir():
            return cand
    return primary


def prefs_path() -> Path:
    return anki2_dir() / "prefs21.db"


def default_state_file() -> Path:
    env = (os.environ.get("ANKIHUB_SYNC_STATE_FILE") or "").strip()
    if env:
        return Path(env).expanduser()
    home = Path.home()
    if sys.platform.startswith("win"):
        appdata = (os.environ.get("APPDATA") or "").strip()
        cfg = (Path(appdata) if appdata else home / "AppData" / "Roaming") / "AnkiHub"
    elif sys.platform == "darwin":
        cfg = home / "Library" / "Application Support" / "AnkiHub"
    else:
        xdg = (os.environ.get("XDG_CONFIG_HOME") or "").strip()
        cfg = (Path(xdg).expanduser() if xdg else home / ".config") / "AnkiHub"
    return cfg / "sync_client_state.json"


def legacy_web_state_file() -> Path:
    env = (os.environ.get("ANKIHUB_LEGACY_ANKIWEB_STATE") or "").strip()
    if env:
        return Path(env).expanduser()
    return Path.home() / "AnkiSyncServer" / "config" / "ankiweb-state.json"


def mask_user(user: str) -> str:
    if not user:
        return ""
    if "@" in user:
        name, domain = user.split("@", 1)
        keep = name[:2] if len(name) > 2 else name[:1]
        return f"{keep}***@{domain}"
    return user[:2] + "***" if len(user) > 3 else "***"


def normalize_url(raw: str) -> str:
    s = (raw or "").strip()
    if not s:
        raise CtlError("bad_url", "服务地址不能为空")
    if "://" not in s:
        s = "http://" + s
    p = urllib.parse.urlparse(s)
    if p.scheme not in ("http", "https"):
        raise CtlError("bad_url", f"仅支持 http / https 服务地址：{s}")
    if not p.hostname:
        raise CtlError("bad_url", f"服务地址缺少主机名：{s}")
    if p.query or p.fragment:
        raise CtlError("bad_url", "服务地址不能包含查询参数或 # 片段")
    netloc = p.netloc
    host = p.hostname
    if ":" in host and not host.startswith("["):
        netloc = f"[{host}]"
        if p.port:
            netloc += f":{p.port}"
    path = p.path or "/"
    if not path.endswith("/"):
        path += "/"
    return urllib.parse.urlunparse((p.scheme.lower(), netloc, path, "", "", ""))


def is_ankiweb_url(value: str | None) -> bool:
    v = (value or "").strip().lower()
    if not v:
        return True
    return any(m in v for m in ANKIWEB_URL_MARKERS)


def target_class(prof: dict, local_port: int | None = None) -> str:
    cu = (prof.get("customSyncUrl") or "").strip()
    if is_ankiweb_url(cu):
        return "ankiweb"
    try:
        u = urllib.parse.urlparse(cu)
        if u.hostname in ("127.0.0.1", "localhost", "::1"):
            port = u.port or 80
            if local_port is None or port == local_port:
                return "local"
    except Exception:
        pass
    return "custom"


def open_prefs_ro() -> sqlite3.Connection:
    p = prefs_path()
    if not p.is_file():
        raise CtlError("prefs_missing", f"找不到 Anki 配置文件：{p}")
    uri = "file:" + urllib.parse.quote(str(p)) + "?mode=ro"
    return sqlite3.connect(uri, uri=True, timeout=3)


def list_profile_names(con: sqlite3.Connection) -> list[str]:
    return [r[0] for r in con.execute("select name from profiles").fetchall() if not str(r[0]).startswith("_")]


def read_profile(con: sqlite3.Connection, name: str) -> dict:
    row = con.execute(
        "select cast(data as blob) from profiles where name = ? collate nocase",
        (name,),
    ).fetchone()
    if row is None:
        raise CtlError("profile_not_found", f"prefs21.db 里找不到 Profile：{name}")
    return pickle.loads(row[0])


def pick_profile(con: sqlite3.Connection, requested: str = "") -> str:
    names = list_profile_names(con)
    if not names:
        raise CtlError("profile_not_found", "prefs21.db 里没有任何 Anki Profile")
    by_lower = {n.lower(): n for n in names}
    if requested.strip():
        if requested.strip().lower() in by_lower:
            return by_lower[requested.strip().lower()]
        raise CtlError("profile_not_found", f"找不到指定 Profile：{requested}")
    try:
        row = con.execute("select cast(data as blob) from profiles where name = '_global'").fetchone()
        if row:
            g = pickle.loads(row[0])
            last = g.get("last_loaded_profile_name")
            if isinstance(last, str) and last.lower() in by_lower:
                return by_lower[last.lower()]
    except Exception:
        pass
    return names[0]


def write_profile(con: sqlite3.Connection, profile: str, prof: dict) -> None:
    con.execute(
        "update profiles set data = ? where name = ? collate nocase",
        (sqlite3.Binary(pickle.dumps(prof, protocol=4)), profile),
    )
    con.commit()


def backup_prefs(backup_dir: Path) -> Path:
    p = prefs_path()
    backup_dir.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    dst = backup_dir / f"prefs21.db.before-switch-{stamp}"
    i = 2
    while dst.exists():
        dst = backup_dir / f"prefs21.db.before-switch-{stamp}-{i}"
        i += 1
    shutil.copy2(p, dst)
    olds = sorted(backup_dir.glob("prefs21.db.before-switch-*"))
    while len(olds) > KEEP_SWITCH_BACKUPS:
        try:
            olds.pop(0).unlink()
        except OSError:
            break
    return dst


def load_state_file(path: Path) -> dict:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(data, dict):
            data.setdefault("profiles", {})
            return data
    except Exception:
        pass
    return {"profiles": {}}


def save_json_0600(path: Path, data: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + f".{os.getpid()}.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    try:
        os.chmod(tmp, 0o600)
    except OSError:
        pass
    os.replace(tmp, path)
    try:
        os.chmod(path, 0o600)
    except OSError:
        pass


def valid_web_entry(entry: object) -> bool:
    if not isinstance(entry, dict):
        return False
    if not all(k in entry for k in SYNC_KEYS):
        return False
    return is_ankiweb_url(entry.get("customSyncUrl"))


def find_saved_web_fields(profile: str, state_file: Path) -> tuple[dict | None, str]:
    """按优先级查找已保存的 AnkiWeb 四字段。"""
    for source, sf in (("ankihub_state", state_file), ("local_script_state", legacy_web_state_file())):
        entry = load_state_file(sf).get("profiles", {}).get(profile)
        if valid_web_entry(entry):
            return ({k: entry.get(k) for k in SYNC_KEYS}, source)
    # 旧版 before-selfsync 备份兜底
    legacy_backups = Path.home() / "AnkiSyncServer" / "backups"
    if legacy_backups.is_dir():
        for p in sorted(legacy_backups.glob("prefs21.db.before-selfsync-*")):
            try:
                uri = "file:" + urllib.parse.quote(str(p)) + "?mode=ro"
                bcon = sqlite3.connect(uri, uri=True, timeout=2)
                try:
                    row = bcon.execute(
                        "select cast(data as blob) from profiles where name = ? collate nocase",
                        (profile,),
                    ).fetchone()
                finally:
                    bcon.close()
                if row:
                    bp = pickle.loads(row[0])
                    if target_class(bp) == "ankiweb":
                        return ({k: bp.get(k) for k in SYNC_KEYS}, f"backup:{p.name}")
            except Exception:
                continue
    return (None, "none")


def ankiweb_state_summary(state_file: Path, profile: str) -> dict:
    fields, source = find_saved_web_fields(profile, state_file)
    if not fields:
        return {"credentials_saved": False, "sync_user_masked": "", "source": "none", "profile": profile}
    return {
        "credentials_saved": bool(fields.get("syncKey") or fields.get("syncUser")),
        "has_sync_key": bool(fields.get("syncKey")),
        "sync_user_masked": mask_user(fields.get("syncUser") or ""),
        "source": source,
        "profile": profile,
    }


def cmd_status(args: argparse.Namespace) -> dict:
    local_port = args.local_port if args.local_port else None
    con = open_prefs_ro()
    try:
        profile = pick_profile(con, args.profile or "")
        names = list_profile_names(con)
        items = []
        for n in names:
            p = read_profile(con, n)
            items.append({
                "name": n,
                "custom_sync_url": p.get("customSyncUrl") or "",
                "current_sync_url": p.get("currentSyncUrl") or "",
                "sync_user_masked": mask_user(p.get("syncUser") or ""),
                "has_sync_key": bool(p.get("syncKey")),
                "sync_media": bool(p.get("syncMedia", True)),
                "auto_sync": bool(p.get("autoSync", True)),
                "target_class": target_class(p, local_port),
            })
    finally:
        con.close()
    cur = next(x for x in items if x["name"] == profile)
    state_file = Path(args.state_file).expanduser() if args.state_file else default_state_file()
    return {
        "ok": True,
        "prefs_path": str(prefs_path()),
        "active_profile": profile,
        "profiles": items,
        "profile_names": names,
        "current": cur,
        "ankiweb_state": ankiweb_state_summary(state_file, profile),
    }


def read_password() -> str:
    data = sys.stdin.read()
    # 允许末尾换行，但保留密码中间字符
    if data.endswith("\r\n"):
        data = data[:-2]
    elif data.endswith("\n"):
        data = data[:-1]
    if not data:
        raise CtlError("password_required", "密码不能为空")
    return data


def sync_login_hkey(col_path: Path, user: str, password: str, endpoint: str | None) -> str:
    if not col_path.is_file():
        raise CtlError("collection_not_found", f"找不到集合文件：{col_path}")
    try:
        from anki.collection import Collection  # noqa: WPS433
    except Exception as e:
        raise CtlError("anki_import_failed", f"无法加载 Anki 后端（需用 Anki 自带 Python 运行）：{e}")
    col = None
    try:
        col = Collection(str(col_path))
        auth = col.sync_login(user, password, endpoint)
        hkey = getattr(auth, "hkey", "") or ""
        if not hkey:
            raise CtlError("login_failed", "同步服务没有返回登录凭证（hkey）")
        return hkey
    except CtlError:
        raise
    except Exception as e:
        raise CtlError("login_failed", f"登录同步服务失败：{e}")
    finally:
        if col is not None:
            try:
                col.close()
            except Exception:
                pass


def cmd_login_test(args: argparse.Namespace) -> dict:
    password = read_password()
    con = open_prefs_ro()
    try:
        profile = pick_profile(con, args.profile or "")
        prof = read_profile(con, profile)
        user = (args.user or "").strip() or (prof.get("syncUser") or "")
    finally:
        con.close()
    if not user:
        raise CtlError("user_required", "请填写同步账号")
    endpoint = None if args.ankiweb else normalize_url(args.url)
    col_path = anki2_dir() / profile / "collection.anki2"
    t0 = time.time()
    hkey = sync_login_hkey(col_path, user, password, endpoint)
    return {
        "ok": True,
        "profile": profile,
        "user_masked": mask_user(user),
        "endpoint": endpoint or "AnkiWeb 官方默认",
        "hkey_prefix": hkey[:6] + "…",
        "elapsed_ms": int((time.time() - t0) * 1000),
    }


def snapshot_web_if_needed(profile: str, old_prof: dict, state_file: Path, legacy_sync: bool) -> bool:
    """仅当旧目标确为 AnkiWeb 且尚无有效快照时保存，保证来回切三方后仍能还原最初官方凭证。"""
    if target_class(old_prof) != "ankiweb":
        return False
    saved = load_state_file(state_file)
    existing = saved.get("profiles", {}).get(profile)
    if valid_web_entry(existing):
        return False
    fields = {k: old_prof.get(k) for k in SYNC_KEYS}
    # 统一 customSyncUrl 规范：AnkiWeb 官方用空字符串
    fields["customSyncUrl"] = fields.get("customSyncUrl") or ""
    saved.setdefault("profiles", {})[profile] = {
        "saved_at": time.strftime("%Y-%m-%d %H:%M:%S"),
        **fields,
    }
    save_json_0600(state_file, saved)
    if legacy_sync:
        legacy_file = legacy_web_state_file()
        if legacy_file.is_file():
            try:
                legacy = load_state_file(legacy_file)
                legacy.setdefault("profiles", {})[profile] = {
                    "saved_at": time.strftime("%Y-%m-%d %H:%M:%S"),
                    **fields,
                }
                save_json_0600(legacy_file, legacy)
            except Exception as e:
                print(f"合并旧状态文件失败（忽略）：{e}", file=sys.stderr)
    return True


def apply_fields(profile: str, fields: dict, backup_dir: Path) -> Path:
    # 先读再写，避免跨网络操作持锁；写前重新读取最新 profile
    con = open_prefs_ro()
    try:
        prof = read_profile(con, profile)
    finally:
        con.close()
    backup = backup_prefs(backup_dir)
    for k in SYNC_KEYS:
        if k in fields:
            prof[k] = fields[k]
    prof.setdefault("syncMedia", True)
    prof.setdefault("autoSync", True)
    wcon = sqlite3.connect(str(prefs_path()), timeout=10)
    try:
        wcon.execute("begin immediate")
        wcon.execute(
            "update profiles set data = ? where name = ? collate nocase",
            (sqlite3.Binary(pickle.dumps(prof, protocol=4)), profile),
        )
        wcon.commit()
    except Exception:
        wcon.rollback()
        raise
    finally:
        wcon.close()
    return backup


def cmd_switch(args: argparse.Namespace) -> dict:
    mode = args.mode
    state_file = Path(args.state_file).expanduser() if args.state_file else default_state_file()
    backup_dir = Path(args.backup_dir).expanduser()
    con = open_prefs_ro()
    try:
        profile = pick_profile(con, args.profile or "")
        old_prof = read_profile(con, profile)
    finally:
        con.close()

    if mode in ("custom", "ankiweb-login"):
        password = read_password()
        user = (args.user or "").strip()
        if not user:
            raise CtlError("user_required", "请填写同步账号")
        if mode == "custom":
            url = normalize_url(args.url or "")
            endpoint: str | None = url
            fields = {
                "customSyncUrl": url,
                "currentSyncUrl": None,
                "syncUser": user,
            }
        else:
            url = ""
            endpoint = None
            fields = {
                "customSyncUrl": "",
                "currentSyncUrl": None,
                "syncUser": user,
            }
        col_path = anki2_dir() / profile / "collection.anki2"
        hkey = sync_login_hkey(col_path, user, password, endpoint)
        fields["syncKey"] = hkey
        snapshot_web_if_needed(profile, old_prof, state_file, True)
        backup = apply_fields(profile, fields, backup_dir)
        new_target = "ankiweb" if mode == "ankiweb-login" else target_class({"customSyncUrl": url}, args.local_port)
        return {
            "ok": True,
            "mode": mode,
            "profile": profile,
            "target_class": new_target,
            "custom_sync_url": fields["customSyncUrl"],
            "sync_user_masked": mask_user(user),
            "sync_key_masked": hkey[:6] + "…",
            "backup": str(backup),
        }

    if mode == "ankiweb-restore":
        fields, source = find_saved_web_fields(profile, state_file)
        if fields is None:
            fields = {"customSyncUrl": "", "currentSyncUrl": None, "syncUser": "", "syncKey": ""}
            source = "cleared"
        else:
            fields = {k: fields.get(k) for k in SYNC_KEYS}
            fields["customSyncUrl"] = fields.get("customSyncUrl") or ""
            fields["currentSyncUrl"] = None
            # 把解析结果固化到 AnkiHub 状态文件，后续切换更稳定
            st = load_state_file(state_file)
            st.setdefault("profiles", {})[profile] = {
                "saved_at": time.strftime("%Y-%m-%d %H:%M:%S"),
                **fields,
            }
            save_json_0600(state_file, st)
        backup = apply_fields(profile, fields, backup_dir)
        return {
            "ok": True,
            "mode": mode,
            "profile": profile,
            "target_class": "ankiweb",
            "custom_sync_url": fields.get("customSyncUrl") or "",
            "sync_user_masked": mask_user(fields.get("syncUser") or ""),
            "has_sync_key": bool(fields.get("syncKey")),
            "restored_source": source,
            "backup": str(backup),
        }

    raise CtlError("bad_usage", f"未知 switch 模式：{mode}")


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(description="AnkiHub 同步客户端配置辅助工具")
    sub = p.add_subparsers(dest="cmd", required=True)

    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--profile", default="")
    common.add_argument("--state-file", default="")
    common.add_argument("--local-port", type=int, default=0)

    sub.add_parser("status", parents=[common])

    lt = sub.add_parser("login-test", parents=[common])
    lt.add_argument("--url", default="")
    lt.add_argument("--user", default="")
    lt.add_argument("--ankiweb", action="store_true")

    sw = sub.add_parser("switch", parents=[common])
    sw.add_argument("--mode", choices=["custom", "ankiweb-login", "ankiweb-restore"], required=True)
    sw.add_argument("--url", default="")
    sw.add_argument("--user", default="")
    sw.add_argument("--backup-dir", default=str(Path.home() / "AnkiBackups"))
    return p


def force_utf8_stdio() -> None:
    """Windows 管道默认按系统代码页编码，统一改成 UTF-8，避免 Rust 侧按 UTF-8 读取出现乱码。"""
    for stream in (sys.stdout, sys.stderr):
        try:
            stream.reconfigure(encoding="utf-8", errors="replace")
        except Exception:
            pass


def main() -> int:
    force_utf8_stdio()
    args = build_parser().parse_args()
    try:
        if args.cmd == "status":
            out = cmd_status(args)
        elif args.cmd == "login-test":
            out = cmd_login_test(args)
        elif args.cmd == "switch":
            out = cmd_switch(args)
        else:
            raise CtlError("bad_usage", f"未知命令：{args.cmd}")
    except CtlError as e:
        out = {"ok": False, "code": e.code, "error": e.message}
    except Exception as e:
        msg = str(e)
        out = {"ok": False, "code": "internal_error", "error": msg[:400]}
    print(json.dumps(out, ensure_ascii=False), flush=True)
    return 0 if out.get("ok") else 1


if __name__ == "__main__":
    raise SystemExit(main())
