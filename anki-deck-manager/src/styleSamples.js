// 模拟题型样卡与预览文档构造（主页模拟对比 + 微调弹窗实时预览共用）
// 样卡结构与 anki-card-generator 输出保持一致：外层 .card（由预览文档 body 承担）→ .sheet 题卡 + .sheet 答卡。

export const STYLE_SAMPLES = [
  {
    id: 'qa',
    label: '问答题',
    typetag: '问答题',
    highlights: ['段落 / 列表项 / 说明块上下间距', '题干 / 答案字号与行高', '题干字体 · 正文字体', '辅助信息字号 / 斜体', '题卡 ↔ 答卡间距 · 卡片内边距'],
    body: `<div class="sheet"><div class="typetag type-qa">问答题</div><div class="q"><p>软件质量的定义是什么，度量质量的基础是什么？</p><p>请分别从“明确需求”与“隐含需求”两个角度说明。</p></div></div><div class="sheet"><div class="a"><p>软件质量可以从“满足需求”与“满足程度”两个层面理解：</p><ul><li>质量是产品或者服务满足明确和隐含需求能力的性能特性的总体</li><li>软件需求是度量软件质量的基础，不满足需求的软件就不具备质量</li><li>只满足明确定义的需求而忽略隐含需求，质量也得不到保证</li></ul><div class="extra"><b>要点：</b>软件需求是度量软件质量的基础；同时满足明确与隐含需求，才能形成完整质量。</div></div><div class="meta"><span class="b">分类：质量概念　生成：2026-12-15 15:23</span><br><span class="src">来源：08_软件项目质量计划.md §第8章 软件项目质量计划 &gt; 软件质量概述</span></div></div>`,
  },
  {
    id: 'mcq',
    label: '单选题',
    typetag: '单选题',
    highlights: ['选项行间距 · 选项逐行', '段落间距', '强调色（答案判定）', '题干 / 答案字号'],
    body: `<div class="sheet"><div class="typetag type-mcq">单选题</div><div class="q">以下哪种 HTTP 状态码表示“资源未找到”？
A. 200 OK
B. 301 Moved Permanently
C. 404 Not Found
D. 500 Internal Server Error</div></div><div class="sheet"><div class="a"><ul><li><b><strong class="verdict">答案：C</strong></b></li><li>404 表示服务器找不到请求的资源；200 成功、301 永久重定向、500 服务器内部错误。</li></ul></div><div class="meta">分类：HTTP 基础　生成：2026-12-26 10:02<br>来源：notes/http.md §状态码</div></div>`,
  },
  {
    id: 'judge',
    label: '判断题',
    typetag: '判断题',
    highlights: ['题干 / 答案字号', '段落间距', '题卡 ↔ 答卡间距', '强调色'],
    body: `<div class="sheet"><div class="typetag type-judge">判断题</div><div class="q">SD-JWT VC 中，持有者绑定可以通过 cnf 声明实现。</div></div><div class="sheet"><div class="a"><ul><li><b><strong class="verdict">答案：正确</strong></b></li><li>SD-JWT VC 使用 cnf（confirmation）声明携带持有者公钥，实现密钥绑定。</li></ul></div><div class="meta">分类：凭证技术　生成：2026-12-26 11:20 <span class="layer">转述</span></div></div>`,
  },
  {
    id: 'cloze',
    label: '填空题',
    typetag: '填空题',
    highlights: ['强调色（填空高亮）', '字号 · 行高', '段落间距'],
    body: `<div class="sheet"><div class="typetag type-cloze">填空题</div><div class="q">Anki 中用于强制全量同步的字段是 {{c1::scm}}，它代表集合的 {{c2::schema modification time}}。</div></div><div class="sheet"><div class="a">Anki 中用于强制全量同步的字段是 <span class="cloze">scm</span>，它代表集合的 <span class="cloze">schema modification time</span>。</div><div class="meta">分类：Anki 同步　来源：anki-db.md</div></div>`,
  },
  {
    id: 'code',
    label: '代码题',
    typetag: '代码题',
    highlights: ['代码字体 · 代码字号 · 代码行距', '卡片内边距', '段落间距'],
    body: `<div class="sheet"><div class="typetag type-code">代码题</div><div class="q">下面 Rust 代码中，写入样式失败后最多重试几次？</div><pre class="code"><code><span class="cl">for attempt in 0..2 {</span>
<span class="cl">    match update_model_css(&amp;p.name, &amp;css).await {</span>
<span class="cl">        Ok(()) =&gt; break,</span>
<span class="cl">        Err(e) =&gt; last_err = e,</span>
<span class="cl">    }</span>
<span class="cl">}</span></code></pre></div><div class="sheet"><div class="a"><p>共尝试 <b>2</b> 次（首次 + 1 次重试，重试前等待 250ms）。</p></div><div class="meta">分类：代码解读　生成：2026-12-27 12:00</div></div>`,
  },
  {
    id: 'rich',
    label: '综合排版',
    typetag: '综合排版',
    highlights: ['标题 / 段落 / 列表 / 说明块上下间距', '代码块 · 表格 · 图片与图注', '辅助信息上下间距'],
    body: `<div class="sheet"><div class="typetag type-rich">综合排版</div><div class="q">综合排版样卡：标题、段落、列表、说明块、表格、代码与配图。</div></div>
<div class="sheet"><div class="a">
<h3>1. 段落与列表</h3>
<p>第一段：用于观察段落上下间距与段前 / 段后拆分效果。</p>
<p>第二段：与第一段之间按较大值折叠。</p>
<ul><li>列表项一：段落、列表的上下间距分别可调</li><li>列表项二：首项上方与末项下方不叠加</li><li>列表项三：相邻项间距取较大值</li></ul>
<div class="extra"><b>说明块：</b>用于观察说明 / 解析块的上下间距。</div>
<h3>2. 表格与代码</h3>
<table><thead><tr><th>内容块</th><th>默认基线</th></tr></thead><tbody><tr><td>段落</td><td>8px</td></tr><tr><td>选项</td><td>6px</td></tr><tr><td>辅助信息</td><td>10px</td></tr></tbody></table>
<pre class="code"><code>const gap = { before: 12, after: 12 }; // 段前 / 段后</code></pre>
<h3>3. 配图与图注</h3>
<div class="figure"><svg width="320" height="96" viewBox="0 0 320 96" xmlns="http://www.w3.org/2000/svg"><rect x="2" y="2" width="316" height="92" rx="10" fill="#f7eed9" stroke="#dcc69a" stroke-width="2"/><text x="160" y="54" text-anchor="middle" font-size="14" fill="#8a6d3b">配图占位 · 上下间距示例</text></svg><div class="hint">图注：用于观察图片与图注的上下间距</div></div>
<p>结尾段落：与上方配图保持间距。</p>
</div><div class="meta">分类：排版综合　生成：2026-12-27 12:00<br><span class="src">来源：styleSamples.js §综合排版样卡</span></div></div>`,
  },
]

export const STYLE_SAMPLE_MAP = Object.fromEntries(STYLE_SAMPLES.map(s => [s.id, s]))

/** 构造 iframe srcdoc：把样式 CSS 与答案面 body 拼成一个独立文档。 */
export function buildPreviewDoc(css, bodyHtml, { night = false, bodyClass = '' } = {}) {
  const cls = bodyClass || `card${night ? ' nightMode' : ''}`
  return `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${css || ''}</style></head><body class="${cls}" style="margin:0">${bodyHtml || ''}</body></html>`
}

/** 去掉卡片 HTML 里自带的 <style> 与 <script>，避免与预览注入的样式冲突或执行卡片内脚本。 */
export function stripStyles(html) {
  return String(html || '')
    .replace(/<style\b[^>]*>[\s\S]*?<\/style>/gi, '')
    .replace(/<script\b[^>]*>[\s\S]*?<\/script>/gi, '')
}

/** 取模拟样卡中的题卡（第一个 .sheet）用于「仅看题面」视图。 */
export function sampleQuestionBody(body) {
  try {
    const doc = new DOMParser().parseFromString(String(body || ''), 'text/html')
    const first = doc.querySelector('.sheet')
    return first ? first.outerHTML : String(body || '')
  } catch (_) {
    return String(body || '')
  }
}