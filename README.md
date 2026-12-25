# AnkiHub

Anki 牌组批量管理桌面工具（Tauri 2 + Rust + Vue 3），面向 macOS 与 Windows。

产品发布页：https://andli0626.github.io/tools-anki-help/

## 功能

- **状态设置**：选中牌组的新卡或「今日到期复习卡」一键按 Easy 重排；默认新卡，复习卡只处理 `is:due`，未来复习不受影响。
- **分组管理**：三种模式共用一页——按卡类批量移动（来源可选根牌组或任意子分组，支持多选）、把整棵牌组挂到指定父分组、把整个分组（含子牌组）合并到目标牌组并删除原组；均保留队列、学习进度与 revlog，写前自动备份；来源列表与目标牌组支持输入关键词实时筛选。
- **牌组删除**：按根牌组连带子树删除，执行前自动备份。
- **牌组命名**：在线迁移改名与离线精确改名（保留牌组 ID 与配置）。
- **同步最新牌组**：一键重读 Anki 本地集合，提示新增/移除/统计更新；`⌘R` / `Ctrl+R` 快捷键。
- **备份与日志**：操作前整库备份到默认备份目录（macOS `~/Soft/备份anki`，Windows `%USERPROFILE%\AnkiBackups\AnkiHub`），可在「备份与日志 → 备份目录」更改或用环境变量 `ANKIHUB_BACKUP_DIR` 覆盖；备份默认最多保留最近 3 份，超出后自动删除较早的备份，可在「自动清理」中改为 1–50 份（快捷 3 / 5 / 7 / 10 份）；JSONL 操作日志默认保留最近 7 天，可回查。
- **同步服务（三类同步目标统一管理）**：统一支持 **Anki 官方服务（AnkiWeb）**、**本机自建服务**（`~/AnkiSyncServer` 的 `anki-sync-server`）与**三方自建服务**（手动填写局域网 / NAS / ZeroTier / 域名等任意已有同步服务 URL + 账号密码）。核心原则是「Anki 客户端同步目标」与「本机服务进程运行状态」解耦：从本机自建切到三方或 AnkiWeb **不会停掉本机服务进程**，也绝不启停三方服务器进程。支持测试连接（`/health` + 可选账号密码登录测试）、保存三方常用配置（只存名称/地址/账号，不存密码）、本机/局域网/ZeroTier 地址复制、外部访问与端口配置。连接任一服务后，现有状态设置、分组、删除、命名、体检压缩等功能照常使用，再通过「同步到当前服务」（或开启可选的「管理后自动同步」）经 AnkiConnect 同步回当前服务。切换前自动退出并重开 Anki、备份 `prefs21.db` 并保存原 AnkiWeb 凭证快照（0600），切回官方服务时还原凭证。
- **应用内更新**：启动时自动检查 GitHub Releases 并在后台下载更新；「设置」页支持手动检查更新、查看进度与重启安装，更新包经 minisign 签名校验。

## 下载安装

前往 [Releases](https://github.com/andli0626/tools-anki-help/releases) 下载：

- macOS（Intel + Apple Silicon 通用）：`AnkiHub_*_universal.dmg`
- Windows x64：`AnkiHub_*_x64-setup.exe` 或 `.msi`

安装包未做代码签名：macOS 首次打开请右键「打开」；Windows 如遇 SmartScreen，选择「更多信息 → 仍要运行」。

使用前请启动 Anki 桌面端，并确保 AnkiConnect 监听 `127.0.0.1:8765`。

## 开发

```bash
cd anki-deck-manager
npm install
npm run tauri dev
```

## 构建

```bash
cd anki-deck-manager
npm run tauri build
# macOS 产物：src-tauri/target/release/bundle/dmg/*.dmg
# Windows 产物：src-tauri/target/release/bundle/nsis/*.exe、msi/*.msi
```

## 版本发布

GitHub Actions 在推送 `v*` 标签或手动触发时，构建 macOS Universal 与 Windows x64 安装包并发布 Release：

```bash
git tag v0.2.1
git push origin v0.2.1
```

详细架构与已知限制见 [`anki-deck-manager/docs/04-开发/开发说明.md`](anki-deck-manager/docs/04-开发/开发说明.md)。

## 目录

- `anki-deck-manager/`：桌面端源码
- `anki-deck-manager/docs/`：文档中心，按 `01-产品 / 04-开发 / 05-测试 / 06-发布 / 08-归档` 分类，截图集中于 `assets/`（索引见 [docs/README.md](anki-deck-manager/docs/README.md)）
- `anki-deck-manager/docs/08-归档/Anki牌组批量管理-高保真原型.html`：早期高保真原型
