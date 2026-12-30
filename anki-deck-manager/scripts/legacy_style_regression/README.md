# 历史笔记样式回归抽检脚本（legacy_style_regression）

> 用途：对「一键替换（含历史兼容层）」做真实库级回归——按类型笔记数分层随机抽 100 条笔记，用无头 Chrome 在手机 390 / 桌面 768 × 浅色 / 夜间 四种视口下对比「改前（库内现行 CSS）」与「改后（目标有效样式 = 基础 CSS + 微调 + 历史兼容层）」渲染，执行 A1–A11 自动断言并归档每条笔记的前后拼板截图。

- 不进产品包，不影响 `npm run build` / Tauri 打包；只在仓库内开发/验收用。
- 只读：集合一律先拷 `collection.anki2`（含 `-wal` / `-shm`）到临时目录再打开，**不写原库**；渲染取 AnkiConnect `cardsInfo`（只读接口）；输出只写仓库 `docs/assets/legacy-style-regression/` 与临时目录。

## 文件

| 文件 | 作用 |
|---|---|
| `run_regression.py` | 驱动：复制只读集合 → 分层抽样（固定 seed）→ 取真实题/答 HTML → 生成 16 个 iframe 的检查页调用无头 Chrome → 回收 `<pre id="__res__">` 里的断言结果 → 只在 Python 侧做 A8/A9/A10/A11 → 写 `results.json` + 每 note 拼板 PNG |
| `harness_checks.js` | 注入检查页：并行加载 N 个 iframe（srcdoc），逐个执行 A1–A7 与 metrics（可见文本 token、浅色内联颜色、图片）后把结果 JSON 写入 `__res__` 并移除 iframe |

## 前置条件

1. Anki 正在运行且安装 AnkiConnect（`http://127.0.0.1:8765`）；
2. 目标有效样式（一键替换将写入的 CSS）先导出：

   ```bash
   cd <repo>
   cargo run --quiet --manifest-path src-tauri/Cargo.toml --bin style_export -- \
       --asset paper-sheet-v2 --compat --css-out /tmp/regress/target_compat.css
   ```

   该文件与 `style_simulate` 的 `targetCss` 逐字节一致（基础 CSS + 已保存微调 + 历史兼容层）。
3. 无头 Chrome：`/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`；
4. Python 3（仅标准库）。

## 用法

```bash
# 一轮 100 条（含每条拼板截图，约 2.5 分钟）
python3 scripts/legacy_style_regression/run_regression.py \
    --round 1 --seed 20261230 \
    --outdir docs/assets/legacy-style-regression

# 仅调试前 N 条 / 不截图
python3 scripts/legacy_style_regression/run_regression.py --round 0 --seed 20261230 --limit 3 --skip-shots --outdir /tmp/x

# cloze 专项（真 cloze 类型随机抽 100 条文本级检查 + 全量列出非 cloze 类型却含 {{cN:: 的笔记）
python3 scripts/legacy_style_regression/run_regression.py --cloze-only --seed 20261230 --workdir /tmp/regress/cloze
```

参数：`--collection`（默认本机 `账户 1/collection.anki2`）、`--media`（默认同目录 `collection.media`）、`--target-css`（默认 `/tmp/regress/target_compat.css`）、`--n`（默认 100）、`--seed`、`--round`、`--outdir`。

## 抽样设计（分层随机，固定种子可复现）

样本池 = 全库有笔记的类型，按当前默认样式（众数 CSS md5）与候选历史特征分 4 层，按笔记数成比例分配 100 席，S1/S2 各保底 ≥10：

| 层 | 定义 | 规模（2026-12-30 实测） | 100 席分配 |
|---|---|---|---|
| S1 | 旧派生 CSS（css md5 ≠ 当前库内众数 md5） | 86,944 条 | 32 |
| S2 | MarginNote 族（字段含 MNLink/ClozeFront/TextFront/MNMindMap/Remarks 或类型名含 marginnote） | 52,606 条 | 20 |
| S3 | 其它含内联 `style=` 的历史类型 | 5,543 条 | 2 |
| S4 | 当前默认样式的正常生成类型（不回归对照） | 124,664 条 | 46 |

## 断言口径（A1–A11）

| # | 检查 | 位置 | 判定 |
|---|---|---|---|
| A1 | `.b` 冲突还原 | JS | `.sheet .q/.a ... .b`：font-size 与容器一致、font-style normal、border-top 0、display inline、color 继承 |
| A2 | 链接归一 | JS | `.sheet a` 无下划线、色/字号随父级；`.meta/.src a` 无下边框 |
| A3 | 内联字号 | JS | `[style*="font-size"]` 计算字号 == 父级 |
| A4 | 夜间可读 | JS | 夜间内联 background 透明、内联 color 继承；正文对比度 ≥4.5（大字 ≥3） |
| A5 | 旧容器/`<font>` | JS | 无边框/背景/圆角，字号/行高/颜色继承 |
| A6 | 图片 | JS | 空 src 折叠（display:none）；有效图可见且不超容器宽 |
| A7 | 布局 | JS | 无横向溢出；有文字/图片的侧卡片高度 >8（纯空白/脚本卡不判定） |
| A8 | 内容不丢 | Python | after 可见文本 token 计数 ≥ before（逐词计数），有效图数不减少 |
| A9 | 正常类型不回归 | Python | S4 层浅色下内联颜色列表与 before 一致 |
| A10 | cloze | Python | 真 cloze 类型（AnkiConnect model.type==1）：题/答非空且不裸露 `{{cN::` |
| A11 | 模板渲染 | Python | 无 `TemplateSyntaxError`、无未展开的 Anki 标签（`{{#`/`{{^`/`{{/`/`{{cloze:`/`{{FrontSide}}`/`{{type:`/`{{hint:`） |

**非样式 finding（记入 findings，不判 FAIL）**：原始字段有可见文字但渲染为空的卡片（空白卡）、非 cloze 类型字段内含 `{{cN::` 标记。这类属数据/模板语义问题，需另行拍板处理。
**skipped**：AnkiConnect `cardsInfo` 返回 `{}` 的孤儿卡（所属牌组在集合中不存在，Anki 不渲染），不计入通过率分母。

## 输出

```
docs/assets/legacy-style-regression/round-<k>-seed<s>/
  results.json     # summary + 抽样清单 + 逐条结果（fails/findings/shot）
  <nid>.png        # 拼板：答卡·浅色390 / 答卡·夜间390 / 答卡·浅色768（各 600~640px 首屏），左改前右改后
docs/assets/legacy-style-regression/cloze-check-seed<s>.json
```

## 迭代闭环

同批 100 条复测须全部 PASS；验收须「连续两轮新种子 100/100 PASS」。若 FAIL：按断言归因（兼容层规则缺失 → 改 `src-tauri/src/styles/compat.rs` 并升 `COMPAT_VERSION`；模板适配缺失 → `template_fix.rs`/`template_ops.rs`；脚本误判 → 修断言口径），再导出新 `target_compat.css` 复测，直到收敛（上限 6 轮）。