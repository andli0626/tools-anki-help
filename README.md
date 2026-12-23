# AnkiHub

Anki 牌组批量管理桌面工具（Tauri 2 + Rust + Vue 3），面向 macOS 与 Windows。

产品发布页：https://andli0626.github.io/tools-anki-help/

## 功能

- **状态设置**：选中牌组的新卡或「今日到期复习卡」一键按 Easy 重排；默认新卡，复习卡只处理 `is:due`，未来复习不受影响。
- **分组管理**：三种模式共用一页——按卡类批量移动（来源可选根牌组或任意子分组，支持多选）、把整棵牌组挂到指定父分组、把整个分组（含子牌组）合并到目标牌组并删除原组；均保留队列、学习进度与 revlog，写前自动备份；来源列表与目标牌组支持输入关键词实时筛选。
- **牌组删除**：按根牌组连带子树删除，执行前自动备份。
- **牌组命名**：在线迁移改名与离线精确改名（保留牌组 ID 与配置）。
- **同步最新牌组**：一键重读 Anki 本地集合，提示新增/移除/统计更新；`⌘R` / `Ctrl+R` 快捷键。
<<<<<<< HEAD
- **备份与日志**：操作前整库备份到默认备份目录（macOS `~/Soft/备份anki`，Windows `%USERPROFILE%\AnkiBackups\AnkiHub`），可在「备份与日志 → 备份目录」更改或用环境变量 `ANKIHUB_BACKUP_DIR` 覆盖；JSONL 操作日志可回查。
=======
- **备份与日志**：操作前整库备份，默认目录 `~/AnkiBackups/AnkiDeckManager`（首次安装即可写；可在「备份与日志 / 设置 → 备份目录」改路径，或用 `ANKIHUB_BACKUP_DIR` 覆盖），JSONL 操作日志可回查。
>>>>>>> 7a200186476da94286a7da9c94cc405ab0aab4ee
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
