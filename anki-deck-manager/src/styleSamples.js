// 模拟题型样卡与预览文档构造（主页模拟对比 + 微调弹窗实时预览共用）
// 样卡结构与 anki-card-generator 输出保持一致：外层 .card（由预览文档 body 承担）→ .sheet 题卡 + .sheet 答卡。

export const STYLE_SAMPLES = [
  {
    id: 'qa',
    label: '问答题',
    typetag: '问答题',
    highlights: ['题干 / 答案字号与行高', '题干字体 · 正文字体', '列表项间距 · 段落间距', '辅助信息字号 / 斜体', '题卡 ↔ 答卡间距 · 卡片内边距'],
    body: `<div class="sheet"><div class="typetag type-qa">问答题</div><div class="q">软件质量的定义是什么，度量质量的基础是什么？</div></div><div class="sheet"><div class="a"><ul><li>质量是产品或者服务满足明确和隐含需求能力的性能特性的总体</li><li>软件需求是度量软件质量的基础，不满足需求的软件就不具备质量</li><li>只满足明确定义的需求而忽略隐含需求，质量也得不到保证</li></ul></div><div class="meta"><span class="b">分类：质量概念　生成：2026-12-15 15:23</span><br><span class="src">来源：08_软件项目质量计划.md §第8章 软件项目质量计划 &gt; 软件质量概述</span></div></div>`,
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
D. 500 Internal Server Error</div></div><div class="sheet"><div class="a"><div class="verdict">答案：C</div><p style="margin-top:6px">404 表示服务器找不到请求的资源；200 成功、301 永久重定向、500 服务器内部错误。</p></div><div class="meta">分类：HTTP 基础　生成：2026-12-26 10:02<br>来源：notes/http.md §状态码</div></div>`,
  },
  {
    id: 'judge',
    label: '判断题',
    typetag: '判断题',
    highlights: ['题干 / 答案字号', '段落间距', '题卡 ↔ 答卡间距', '强调色'],
    body: `<div class="sheet"><div class="typetag type-judge">判断题</div><div class="q">SD-JWT VC 中，持有者绑定可以通过 cnf 声明实现。</div></div><div class="sheet"><div class="a"><div class="verdict">答案：正确</div><p style="margin-top:6px">SD-JWT VC 使用 cnf（confirmation）声明携带持有者公钥，实现密钥绑定。</p></div><div class="meta">分类：凭证技术　生成：2026-12-26 11:20</div></div>`,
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
]

export const STYLE_SAMPLE_MAP = Object.fromEntries(STYLE_SAMPLES.map(s => [s.id, s]))

/** 构造 iframe srcdoc：把样式 CSS 与答案面 body 拼成一个独立文档。 */
export function buildPreviewDoc(css, bodyHtml, { night = false } = {}) {
  return `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${css || ''}</style></head><body class="card${night ? ' nightMode' : ''}" style="margin:0">${bodyHtml || ''}</body></html>`
}

/** 去掉卡片 HTML 里自带的 <style>，避免与预览注入的样式冲突。 */
export function stripStyles(html) {
  return String(html || '').replace(/<style[\s\S]*?<\/style>/gi, '')
}