# 修复说明：技能发布报 `无法执行 cargo` 且状态区显示 undefined（2026-12-28）

> 范围：前端 `src/StylesPage.vue`（技能状态展示兜底）、后端 `src-tauri/src/styles/skill_publish.rs`（伴生导出器优先、PATH 补齐、错误 JSON 校验）。版本号沿用 1.14.0（缺陷修复，未升版）；不改技能仓库脚本与任何样式资产。

## 一、问题现象

「笔记样式 → 技能发布」出现两处异常：

1. 状态卡片多个字段显示异常：`技能当前版本 v—`、`预计发布版本 vundefined → vundefined`、`版本判定 undefined ·`、`AnkiHub 默认资产 · v`、`有效样式 md5 … · 微调 项`、`上次同步 v— · —`；但顶部仍显示「有未发布改动（等待你手动发布）」。
2. 点击「同步并发布技能…」并确认后，发布日志报错：
   `无法执行 cargo: [Errno 2] No such file or directory: 'cargo'（可改用 --bundle-file 消费已导出的 bundle）`
   `sync_from_ankihub 错误: 无法执行 cargo ...`

## 二、根因

- 从 Finder / Dock 启动的 macOS 应用拿不到登录 shell 的 `PATH`（缺少 `~/.cargo/bin`、`/opt/homebrew/bin` 等）。`skill_publish.rs` 启动 `sync_from_ankihub.py` 时直接继承应用进程的环境，脚本内部调用 `cargo run --bin style_export` 时找不到 `cargo`。
- `--check --json` 在导出 bundle 阶段失败时，脚本按约定输出 `{"ok": false, "error": "..."}` 并以退出码 2 结束；后端 `run_status` 只检查能否解析 JSON，把这个错误对象当作状态包装返回（`inSync` 缺省为 `false`），前端便按「有未发布改动」渲染，缺失字段全部显示为 `undefined` / `—`。
- AnkiHub 打包时已在 `AnkiHub.app/Contents/MacOS/` 附带 `style_export` 伴生导出器，可直接导出当前默认资产 + 已保存微调的 bundle，但此前未使用，仍绕道 `cargo`。

## 三、改动

### 3.1 后端 `src-tauri/src/styles/skill_publish.rs`

| 改动 | 说明 |
| --- | --- |
| `sidecar_exporter()` + `try_sidecar_bundle()` | 优先查找与主程序同目录的 `style_export`（Windows 为 `style_export.exe`），执行 `style_export --out <临时 bundle>`；成功则以 `TempFileGuard` 管理临时文件并在命令结束后清理 |
| `with_bundle_flag()` | `--check` 与 `--release` 均在固定参数后追加 `--bundle-file <临时 bundle>`，脚本据此跳过内部 `cargo` 导出 |
| `augmented_path()` + `script_command()` | 启动脚本时补齐 `~/.cargo/bin`、`/opt/homebrew/bin`、`/usr/local/bin`、`/usr/bin`、`/bin` 到 `PATH`，伴生导出器不可用时脚本仍能通过 `cargo` 兜底，同时保证 `git` / `gh` 可用 |
| `run_status(root, bundle_file)` | 识别脚本错误 JSON（`"ok": false`）并返回 `技能状态检查失败：<error>`，不再包装成状态；同时校验 `skillVersion` 字段存在，避免前端渲染 undefined |
| 单测 | 新增 `bundle_flag_is_appended_only_when_present`、`augmented_path_contains_cargo_bin`，原有参数固定 / 目录解析 / 反序列化测试保持通过 |

### 3.2 前端 `src/StylesPage.vue`

- 「预计发布版本」：缺少 `nextVersion` 时展示「无需发布」，版本号缺失时以 `—` 占位，不再拼出 `vundefined`。
- 「AnkiHub 默认资产」「AnkiHub 有效样式」：`assetId` / `assetVersion` / `targetMd5` / `tweakParamCount` 均提供 `—` 兜底。

## 四、验证

| 项目 | 命令 / 方式 | 结果 |
| --- | --- | --- |
| 前端构建 | `npm run build` | 通过 |
| 后端测试 | `cargo test --bin anki-deck-manager` | 155 passed / 0 failed / 2 ignored（含新增 2 项单测） |
| 伴生导出器 + 脚本 | `style_export --out /tmp/b.json` + `sync_from_ankihub.py --check --json --bundle-file /tmp/b.json` | 返回真实状态：`skillVersion 1.23.0`、`nextVersion 1.23.1`、`patch`、`paper-sheet-v2 v2.1.0`、`md5 2312f90e…`、微调 21 项 |
| 无 cargo 环境预演发布 | `env -i HOME=… PATH=/usr/bin:/bin python3.14 scripts/sync_from_ankihub.py --release --yes --dry-run --json --bundle-file /tmp/b.json` | `ok=true, dry_run=true, new_version=1.23.1, bump=patch`，不再依赖 `cargo`（dry-run 未写任何文件） |
| 真实应用走查 | 本地构建并替换 `~/Applications/AnkiHub.app` 后打开「笔记样式 → 技能发布」 | 状态区正常显示 v1.23.0、v1.23.0 → v1.23.1、patch 判定、默认资产、md5 / 微调 21 项、上次同步 v1.21.0 与原因列表，无 undefined（见截图） |

![技能发布-修复后状态](../assets/skill-publish-fix/技能发布-修复后状态.png)

## 五、未触发与边界

- 本次仅验证只读状态与 `--dry-run` 预演，**未点击确认发布**，未改动技能仓库版本 / 提交 / 远端 Release（仍待用户主动触发）。
- 若伴生 `style_export` 被手动删除或不可执行，会退回脚本内 `cargo` 导出路径；`PATH` 已补齐 `~/.cargo/bin`，需本机装有 Rust 工具链。