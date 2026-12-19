# AnkiHub（Tauri 2 + Rust + Vue 3）

当前版本：**1.1.2**（产品发布页更新 + 安装包重发，功能同 1.1.1）。

本地桌面工具，通过 AnkiConnect 批量处理 Anki 牌组，读取真实集合统计。

## 功能

- **状态设置**：可选「新卡」「今日到期复习卡」或「新卡 + 复习卡」一起处理；默认新卡按 Easy（ease=4）分批重排；复习卡默认「随机评分」（困难/良好/简单，不含重来），也可手动改回 Easy 或重置为新卡。混合模式里新卡按 Easy，复习卡随机。复习卡只处理今天到期/逾期（is:due），未来复习卡不受影响。
- **分组变更**：按卡片类型（新卡 / 学习中 / 待复习 / 全部，默认新卡）移动卡片到目标牌组，自动建目标牌组；来源列表覆盖根牌组与全部子分组（按层级缩进、可多选，勾选即含其子树）。
- **牌组删除**：按根牌组勾选、连带子树删除，执行前自动备份 collection.anki2(+wal/shm)。
- **牌组命名**：在线迁移（建新牌组→移卡→删空壳）与离线精确改名（需退出 Anki，改 decks 表，保留 ID/配置）。
- **同步最新牌组**：一键重读 Anki 本地集合，拉取新增/移除的牌组与最新队列统计；显示上次同步时间，快捷键 `⌘R`。
- **备份与日志**：一键整库备份，默认目录为用户目录 `~/AnkiBackups/AnkiDeckManager/`（首次安装即可用，无需外置盘）；可在「备份与日志 / 设置」页的「备份目录」卡片里手动输入任意可写绝对路径并保存，也可一键恢复默认或切到应用数据 / 外置盘目录；环境变量 `ANKIHUB_BACKUP_DIR` 优先级最高；页面可查看备份时间、大小、文件数与 WAL，直接打开备份目录；操作日志写入当前备份目录的本地 JSONL。
- **应用内更新**：启动后自动检查 GitHub 最新版本并后台下载（可在设置页关闭）；「设置」页可手动检查、查看更新说明与下载进度、重启完成安装；更新包经 minisign 签名校验。

## 环境要求

- macOS（Apple Silicon / Intel），已安装 Anki 2.1.x 与 AnkiConnect 插件
- AnkiConnect 监听 `127.0.0.1:8765`
- 开发：Node 20+、Rust 1.80+、Xcode Command Line Tools

## 开发

```bash
npm install
npm run tauri dev
```

## 构建

```bash
npm run tauri build
# macOS：src-tauri/target/release/bundle/dmg/*.dmg
# Windows：src-tauri/target/release/bundle/nsis/*.exe、msi/*.msi
```

Windows 构建需 WebView2 运行时（Win10/11 一般已内置）。

## 说明

- 统计数据来自 collection.anki2 的只读副本，写入走 AnkiConnect。
- 评分/Easy 会写 revlog，不可静默撤销；整批回退请用备份。
- 首期只启用 Easy 评分；其他评分、重置、学习中操作后续版本。
- 批量 Easy 前会自动备份整库；删除、离线改名同样自动备份。

## 自动更新

- 更新源：GitHub Release 资产 `latest.json`（`plugins.updater.endpoints`）。
- 签名：`npm run tauri build` 需要 `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`；私钥保存在 `src-tauri/.keys/ankihub.key`（已 gitignore），公钥写在 `tauri.conf.json`。
- 发布：推 `v*` 标签后，工作流构建各平台更新包（`.app.tar.gz` / `.exe` + `.sig`），并生成 `latest.json` 一并发布。
- 网络：检查 25 秒超时、下载 5 分钟超时；国内直连 `release-assets.githubusercontent.com` 不通时，在设置页填写本机 HTTP 代理（如 `http://127.0.0.1:7890`）。
- 详见 `docs/06-发布/更新说明-1.1.0.md`。

## 回归测试

```bash
# 需 Anki 与 AnkiConnect 运行中；会对指定牌组的新卡执行 Easy
cd src-tauri && cargo run --example regress -- "全栈交付" "AI一人公司笔记"
```

2026-12-07 实测：全栈交付 80 张、AI一人公司笔记 534 张，成功 614 / 失败 0。详见 `docs/05-测试/回归测试报告-2026-12-07.md`。
