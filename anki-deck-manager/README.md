# AnkiHub（Tauri 2 + Rust + Vue 3）

当前版本：**1.6.1**（「自建同步」升级为「**同步服务**」：统一管理 **Anki 官方服务（AnkiWeb）**、**本机自建服务**（`~/AnkiSyncServer`）与**三方自建服务**——可手动填写局域网 / NAS / ZeroTier / 域名的任意已有 `anki-sync-server` 地址与账号密码连接；连上任一服务后，继续使用现有牌组管理能力，再把改动「同步到当前服务」写回该服务；切离本机服务默认不停本机服务进程，AnkiWeb 登录凭证快照自动保护还原）。

本地桌面工具，通过 AnkiConnect 批量处理 Anki 牌组，读取真实集合统计。

## 功能

- **状态设置**：可选「新卡」「今日到期复习卡」或「新卡 + 复习卡」一起处理；默认新卡按 Easy（ease=4）分批重排；复习卡默认「随机评分」（困难/良好/简单，不含重来），也可手动改回 Easy 或重置为新卡。混合模式里新卡按 Easy，复习卡随机。复习卡只处理今天到期/逾期（is:due），未来复习卡不受影响。
- **分组变更**：按卡片类型（新卡 / 学习中 / 待复习 / 全部，默认新卡）移动卡片到目标牌组，自动建目标牌组；来源列表覆盖根牌组与全部子分组（按层级缩进、可多选，勾选即含其子树）。
- **牌组删除**：按根牌组勾选、连带子树删除，执行前自动备份 collection.anki2(+wal/shm)。
- **牌组命名**：在线迁移（建新牌组→移卡→删空壳）与离线精确改名（需退出 Anki，改 decks 表，保留 ID/配置）。
- **同步最新牌组**：一键重读 Anki 本地集合，拉取新增/移除的牌组与最新队列统计；显示上次同步时间，快捷键 `⌘R`。
- **备份与日志**：一键整库备份到默认备份目录（macOS `~/Soft/备份anki`，Windows `%USERPROFILE%\AnkiBackups\AnkiHub`，其他 `~/AnkiBackups/AnkiHub`）；可在「备份与日志 → 备份目录」更改或恢复默认（优先级：环境变量 `ANKIHUB_BACKUP_DIR` > 应用设置 > 平台默认）；页面可查看备份时间、大小、文件数与 WAL，直接打开备份目录；操作日志写入本地 JSONL。
- **体检压缩**：只读体检主库占 AnkiWeb 300 MiB 上限的百分比、WAL、附件、重复笔记类型与牌组分布；一键压缩 / 深度压缩（退出 Anki → 折叠 WAL → 备份 → 删旧复习记录 → 清理数据库（空笔记/异常/重复/孤立）→ 内联图片/音频转为附件 → 压缩笔记内容 → VACUUM → 压缩附件图片 → 去重并移走未引用附件 → 抬 scm 全量上传）；内联外置把正文中的 data URI 图片/音频写入 `collection.media`，主库只留文件名，不占用 300 MiB 主库上限；提供保守（82/1920）、均衡（78/1600）、激进（70/1280 + PNG 转 WebP）三档预设；清理含复习记录的空笔记默认跳过，未引用附件默认移入备份目录（可选彻底删除），重复笔记保留复习最多者并合并标签；笔记内容只删注释/折叠多余空白，不改渲染；附件图片默认备份原图到 `<备份目录>/media/`，支持「预估可省空间」（分区展示内联外置/清理可回收/附件图片与笔记内容）、实时进度与取消；只折叠 WAL；样式去重合并（预览后执行）；附件体检、明细导出 CSV 与重复引用合并。写操作前自动备份到备份目录 `optimize/<时间戳>/`。
- **同步服务（1.6.0 起，三类目标统一管理）**：一个页面管理三类同步服务——**Anki 官方服务（AnkiWeb）**、**本机自建服务**（`~/AnkiSyncServer` 的 `anki-sync-server`，可用 `ANKIHUB_SYNC_SERVER_DIR` 覆盖）、**三方自建服务**（手动填写任意已有 `anki-sync-server` URL + 账号密码）。核心原则是「客户端同步目标」与「本机服务进程」解耦：切到三方或 AnkiWeb 默认**不停止本机服务进程**（本机服务可继续供手机等设备同步），也绝不启停三方服务器进程。**三方自建**：服务地址自动规范化（补 `http://`、尾部 `/`、禁内嵌密码与 query）、「测试连接」（`/health` 延迟检测；填了密码且 Anki 未运行才追加真实登录测试）、常用配置增删填（只保存名称/地址/账号/Profile 到 `settings.json`，**绝不保存密码**，每次连接仅本次输入密码）。**凭证保护**：切换三方/官方前关闭运行中的 Anki，用内嵌 Python 辅助脚本通过 stdin 读取密码调 `sync_login` 换 `hkey`，备份 `prefs21.db` 到 `<备份根目录>/sync-prefs/`（保留 20 份）后写库，AnkiWeb 原凭证快照存 `~/Library/Application Support/AnkiHub/sync_client_state.json`（0600，不被三方凭证覆盖），切回官方可一键还原或重新登录。完成后重开 Anki、等 AnkiConnect 就绪并自动同步一次，失败时若原 Anki 在运行会自动重开。**连上后统一管理**：状态设置、分组管理、牌组删除、牌组命名、体检压缩等照常作用于本机 Anki 集合，点「同步到当前服务」（或开启可选「管理后自动同步」）统一经 AnkiConnect `sync` 写回当前目标（600s 超时、忙碌重试，不自动选择全量上传/下载方向）。**本机自建卡**保留原 1.5.0 能力（设为当前目标、停止本机服务可选是否同时切回官方、外部访问开关、端口修改、密码强度自检、日志与运行目录），并保留本机/局域网/ZeroTier 地址复制。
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
