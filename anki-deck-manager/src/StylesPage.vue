<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { message } from './ui'

const emit = defineEmits(['changed'])

const loading = ref(false)
const err = ref('')
const catalog = ref({ assets: [], defaultAssetId: 'paper-sheet-v2', tweaks: {}, keepCount: 5, tweakDefaults: {} })
const inv = ref(null)
const activeAssetId = ref('')
const deckTree = ref([])
const deckList = ref([])
const deckQuery = ref('')
const scopeMode = ref('all')
const selectedDecks = ref(new Set())
const sim = ref(null)
const simLoading = ref(false)
const simErr = ref('')
const sample = ref(null)
const sampleErr = ref('')
const sampleLoading = ref(false)
const previewTab = ref('real')
const mockType = ref('qa')
const mockBeforeCss = ref('')

const applying = ref(false)
const applyErr = ref('')
const progress = ref(null)
const applyResult = ref(null)
const showConfirm = ref(false)
const riskChecked = ref(false)
const syncAfter = ref(true)

const tweak = ref({ open: false, assetId: '', params: {}, savedParams: {}, updatedAt: null, saving: false, dirty: false, err: '', rendered: null })
const backupsData = ref({ keepCount: 5, minKeep: 1, maxKeep: 20, backups: [] })
const keepEdit = ref(5)
const savingKeep = ref(false)
const rb = ref({ open: false, meta: null, preview: null, loading: false, running: false, result: null, syncAfter: true, err: '', progress: null })

const unlisteners = []
let simTimer = null

const fmt = n => Number(n || 0).toLocaleString('en-US')
const fmtH = v => (v == null ? '—' : (Math.round(Number(v) * 100) / 100).toString())
const assets = computed(() => catalog.value.assets || [])
const activeAsset = computed(() => assets.value.find(a => a.id === activeAssetId.value) || assets.value[0] || null)
const tweaks = computed(() => catalog.value.tweaks || {})
const effectiveDefault = computed(() => catalog.value.defaultAssetId || 'paper-sheet-v2')
const cssDist = computed(() => inv.value?.css || {})

const filteredDecks = computed(() => {
  const q = deckQuery.value.trim().toLowerCase()
  if (!q) return deckList.value
  return deckList.value.filter(d => d.full.toLowerCase().includes(q))
})
const selectedDeckCount = computed(() => selectedDecks.value.size)

const scopePayload = computed(() => {
  if (scopeMode.value === 'all') return { mode: 'all', deckIds: [], deckNames: [] }
  const deckIds = []
  const deckNames = []
  for (const key of selectedDecks.value) {
    if (key.startsWith('d')) deckIds.push(Number(key.slice(1)))
    else if (key.startsWith('v:')) deckNames.push(key.slice(2))
  }
  return { mode: 'decks', deckIds, deckNames }
})

function flatten(nodes, depth = 0, out = []) {
  for (const n of nodes || []) {
    out.push({ key: n.id, full: n.full, name: n.name, depth, total: n.total || 0, children: n.children || [] })
    flatten(n.children || [], depth + 1, out)
  }
  return out
}

function toggleDeck(key) {
  const s = new Set(selectedDecks.value)
  if (s.has(key)) s.delete(key)
  else s.add(key)
  selectedDecks.value = s
}

const canApply = computed(() => {
  const s = sim.value
  if (!s || s.emptyScope || s.changeTypes <= 0) return false
  if (s.templateRisk?.typeCount > 0 && !riskChecked.value) return false
  return true
})

const savedSparseParams = assetId => {
  const t = tweaks.value[assetId]
  return t && t.params ? t.params : {}
}

// ---------------------------------------------------------------- 初始化

async function loadCatalogAndBackups() {
  const [cat, bk] = await Promise.all([invoke('style_catalog'), invoke('style_backups')])
  catalog.value = cat
  backupsData.value = bk
  keepEdit.value = bk.keepCount
}

async function loadInventory() {
  inv.value = await invoke('style_inventory')
}

async function init(silent = false) {
  if (!silent) loading.value = true
  err.value = ''
  try {
    const [, tree] = await Promise.all([loadCatalogAndBackups(), invoke('deck_tree').catch(() => [])])
    deckTree.value = tree || []
    deckList.value = flatten(tree || [])
    if (!activeAssetId.value) activeAssetId.value = effectiveDefault.value
    await loadInventory()
    if (!mockBeforeCss.value) {
      try {
        const r = await invoke('style_read_css', { assetId: 'paper-sheet-compact-v1', params: {} })
        mockBeforeCss.value = r.css
      } catch (_) { /* ignore */ }
    }
    await refreshSim()
    await refreshSample()
  } catch (e) {
    err.value = String(e)
  } finally {
    loading.value = false
  }
}

async function refreshInventoryAndBackups() {
  try {
    await Promise.all([loadCatalogAndBackups(), loadInventory()])
    keepEdit.value = backupsData.value.keepCount
  } catch (e) { err.value = String(e) }
}

function scheduleSim() {
  clearTimeout(simTimer)
  simTimer = setTimeout(() => { refreshSim() }, 220)
}

async function refreshSim() {
  if (!activeAssetId.value) return
  simLoading.value = true
  simErr.value = ''
  try {
    sim.value = await invoke('style_simulate', {
      assetId: activeAssetId.value,
      params: null,
      scope: scopePayload.value,
    })
  } catch (e) {
    simErr.value = String(e)
    sim.value = null
  } finally {
    simLoading.value = false
  }
}

async function refreshSample() {
  if (!activeAssetId.value) return
  sampleLoading.value = true
  sampleErr.value = ''
  try {
    sample.value = await invoke('style_real_card_sample', {
      assetId: activeAssetId.value,
      params: null,
      notetype: null,
    })
    if (!sample.value) previewTab.value = 'mock'
  } catch (e) {
    sample.value = null
    sampleErr.value = String(e)
    previewTab.value = 'mock'
  } finally {
    sampleLoading.value = false
  }
}

function pickAsset(id) {
  if (activeAssetId.value === id) return
  activeAssetId.value = id
}

watch(activeAssetId, async () => {
  await refreshSim()
  await refreshSample()
})
watch([scopeMode, selectedDecks], scheduleSim)
watch(scopeMode, () => { if (scopeMode.value === 'all') selectedDecks.value = new Set() })

// ---------------------------------------------------------------- 样式库操作

async function setDefault(id) {
  try {
    await invoke('style_set_default_asset', { assetId: id })
    catalog.value = { ...catalog.value, defaultAssetId: id }
    message.success('已设为默认样式（后续替换时默认选中）')
  } catch (e) { message.error(String(e)) }
}

// ---------------------------------------------------------------- 微调

const tweakGroups = [
  {
    label: '字号',
    items: [
      { k: 'qFontPx', label: '题干字号', min: 16, max: 26, step: 0.5, unit: 'px' },
      { k: 'aFontPx', label: '答案字号', min: 14, max: 24, step: 0.5, unit: 'px' },
      { k: 'codeFontPx', label: '代码字号', min: 11, max: 15, step: 0.5, unit: 'px' },
      { k: 'metaFontPx', label: '辅助信息字号', min: 10, max: 14, step: 0.5, unit: 'px' },
    ],
  },
  {
    label: '行距',
    items: [
      { k: 'qLineHeight', label: '题干行距', min: 1.25, max: 1.8, step: 0.01 },
      { k: 'aLineHeight', label: '答案行距', min: 1.4, max: 2.0, step: 0.01 },
      { k: 'codeLineHeight', label: '代码行距', min: 1.4, max: 1.9, step: 0.01 },
    ],
  },
  {
    label: '卡片外观',
    items: [
      { k: 'cardRadius', label: '卡片圆角', min: 0, max: 20, step: 1, unit: 'px' },
      { k: 'cardPadding', label: '卡片内边距', min: 12, max: 28, step: 1, unit: 'px' },
      { k: 'qCardBg', label: '题卡底色（浅色模式）', type: 'color' },
      { k: 'aCardBg', label: '答卡底色（浅色模式）', type: 'color' },
      { k: 'pageBg', label: '页面底色（浅色模式）', type: 'color' },
      { k: 'accent', label: '强调色（题卡左条 / 答案胶囊）', type: 'color' },
    ],
  },
  {
    label: '显示开关',
    items: [
      { k: 'showQBar', label: '题卡左侧强调条', type: 'bool', hint: '手机端题卡的 4px 金棕竖条' },
      { k: 'showAnswerBadge', label: '「答案」胶囊', type: 'bool', hint: '关闭后恢复答卡顶部的分隔线' },
      { k: 'metaItalic', label: '辅助信息斜体', type: 'bool', hint: '分类 / 生成时间 / 来源' },
      { k: 'optionsPerLine', label: '选择题选项逐行', type: 'bool', hint: '关闭后题干空白折叠，A/B/C/D 会连排（不建议）' },
    ],
  },
]

const tweakPresets = {
  compact: {
    label: '小屏更紧凑',
    values: { qFontPx: 18, aFontPx: 16, codeFontPx: 12, metaFontPx: 11, qLineHeight: 1.42, aLineHeight: 1.6, codeLineHeight: 1.5, cardRadius: 10, cardPadding: 13 },
  },
  large: {
    label: '大屏更大字',
    values: { qFontPx: 22, aFontPx: 19, codeFontPx: 14, metaFontPx: 13, qLineHeight: 1.55, aLineHeight: 1.75, codeLineHeight: 1.62, cardRadius: 14, cardPadding: 18 },
  },
}

async function openTweak(asset) {
  try {
    const view = await invoke('style_get_tweak', { assetId: asset.id })
    tweak.value = {
      open: true,
      assetId: asset.id,
      params: { ...view.defaults, ...(view.params || {}) },
      savedParams: { ...(view.params || {}) },
      defaults: view.defaults,
      updatedAt: view.updatedAt,
      saving: false,
      dirty: false,
      err: '',
      rendered: view.rendered,
    }
  } catch (e) { message.error(String(e)) }
}

function applyPreset(key) {
  const p = tweakPresets[key]
  if (!p) return
  for (const [k, v] of Object.entries(p.values)) {
    if (k in tweak.value.params) tweak.value.params[k] = v
  }
  tweak.value.dirty = true
}

function resetTweakForm() {
  tweak.value.params = { ...tweak.value.defaults }
  tweak.value.dirty = true
}

async function saveTweak() {
  const t = tweak.value
  t.saving = true
  t.err = ''
  try {
    const payload = {}
    for (const [k, v] of Object.entries(t.params)) {
      if (v !== t.defaults[k]) payload[k] = v
    }
    const view = await invoke('style_set_tweak', { assetId: t.assetId, params: payload })
    const customized = Object.keys(view.params || {}).length > 0
    catalog.value = {
      ...catalog.value,
      tweaks: {
        ...catalog.value.tweaks,
        [t.assetId]: { params: view.params || {}, updatedAt: view.updatedAt, customized },
      },
    }
    t.open = false
    message.success(customized ? '微调已保存（尚未写入 Anki，替换后生效）' : '参数均为默认值，微调已清空')
    if (t.assetId === activeAssetId.value) {
      await refreshSim()
      await refreshSample()
    }
  } catch (e) {
    t.err = String(e)
  } finally {
    t.saving = false
  }
}

async function resetTweak() {
  const t = tweak.value
  t.saving = true
  t.err = ''
  try {
    await invoke('style_reset_tweak', { assetId: t.assetId })
    const nextTweaks = { ...catalog.value.tweaks }
    delete nextTweaks[t.assetId]
    catalog.value = { ...catalog.value, tweaks: nextTweaks }
    t.params = { ...t.defaults }
    t.savedParams = {}
    t.updatedAt = null
    t.open = false
    message.success('已恢复默认参数')
    if (t.assetId === activeAssetId.value) {
      await refreshSim()
      await refreshSample()
    }
  } catch (e) {
    t.err = String(e)
  } finally {
    t.saving = false
  }
}

function tweakSummary(assetId) {
  const t = tweaks.value[assetId]
  if (!t || !t.params) return ''
  return Object.entries(t.params).map(([k, v]) => `${k}=${v}`).join(' · ')
}

// ---------------------------------------------------------------- 预览（手机 iframe）

function buildDoc(css, bodyHtml) {
  return `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><style>${css || ''}</style></head><body class="card" style="margin:0">${bodyHtml}</body></html>`
}
function stripStyles(html) {
  return String(html || '').replace(/<style[\s\S]*?<\/style>/gi, '')
}
const realBeforeDoc = computed(() => {
  const s = sample.value
  if (!s) return ''
  return buildDoc(s.beforeCss || '', stripStyles(s.answer))
})
const realAfterDoc = computed(() => {
  const s = sample.value
  if (!s) return ''
  return buildDoc(s.css || '', stripStyles(s.answer))
})

const mockSamples = {
  qa: {
    label: '问答题',
    body: `<div class="sheet"><div class="typetag type-qa">问答题</div><div class="q">软件质量的定义是什么，度量质量的基础是什么？</div></div><div class="sheet"><div class="a"><ul><li>质量是产品或者服务满足明确和隐含需求能力的性能特性的总体</li><li>软件需求是度量软件质量的基础，不满足需求的软件就不具备质量</li><li>只满足明确定义的需求而忽略隐含需求，质量也得不到保证</li></ul></div><div class="meta"><span class="b">分类：质量概念　生成：2026-12-15 15:23</span><br><span class="src">来源：08_软件项目质量计划.md §第8章 软件项目质量计划 &gt; 软件质量概述</span></div></div>`,
  },
  mcq: {
    label: '单选题',
    body: `<div class="sheet"><div class="typetag type-mcq">单选题</div><div class="q">以下哪种 HTTP 状态码表示“资源未找到”？
A. 200 OK
B. 301 Moved Permanently
C. 404 Not Found
D. 500 Internal Server Error</div></div><div class="sheet"><div class="a"><div class="verdict">答案：C</div><p style="margin-top:6px">404 表示服务器找不到请求的资源；200 成功、301 永久重定向、500 服务器内部错误。</p></div><div class="meta">分类：HTTP 基础　生成：2026-12-26 10:02<br>来源：notes/http.md §状态码</div></div>`,
  },
  judge: {
    label: '判断题',
    body: `<div class="sheet"><div class="typetag type-judge">判断题</div><div class="q">SD-JWT VC 中，持有者绑定可以通过 cnf 声明实现。</div></div><div class="sheet"><div class="a"><div class="verdict">答案：正确</div><p style="margin-top:6px">SD-JWT VC 使用 cnf（confirmation）声明携带持有者公钥，实现密钥绑定。</p></div><div class="meta">分类：凭证技术　生成：2026-12-26 11:20</div></div>`,
  },
  cloze: {
    label: '填空题',
    body: `<div class="sheet"><div class="typetag type-cloze">填空题</div><div class="q">Anki 中用于强制全量同步的字段是 {{c1::scm}}，它代表集合的 {{c2::schema modification time}}。</div></div><div class="sheet"><div class="a">Anki 中用于强制全量同步的字段是 <span class="cloze">scm</span>，它代表集合的 <span class="cloze">schema modification time</span>。</div><div class="meta">分类：Anki 同步　来源：anki-db.md</div></div>`,
  },
  code: {
    label: '代码题',
    body: `<div class="sheet"><div class="typetag type-code">代码题</div><div class="q">下面 Rust 代码中，写入样式失败后最多重试几次？</div><pre class="code"><code><span class="cl">for attempt in 0..2 {</span>
<span class="cl">    match update_model_css(&amp;p.name, &amp;css).await {</span>
<span class="cl">        Ok(()) =&gt; break,</span>
<span class="cl">        Err(e) =&gt; last_err = e,</span>
<span class="cl">    }</span>
<span class="cl">}</span></code></pre></div><div class="sheet"><div class="a"><p>共尝试 <b>2</b> 次（首次 + 1 次重试，重试前等待 250ms）。</p></div><div class="meta">分类：代码解读　生成：2026-12-27 12:00</div></div>`,
  },
}
const mockTypes = Object.keys(mockSamples).map(k => ({ k, label: mockSamples[k].label }))

function mockDoc(css) {
  return buildDoc(css, mockSamples[mockType.value].body)
}
const mockBeforeDoc = computed(() => mockDoc(mockBeforeCss.value))
const mockAfterDoc = computed(() => mockDoc(sim.value?.targetCss || ''))

// ---------------------------------------------------------------- 执行替换

function openConfirm() {
  if (!sim.value) return
  if (sim.value.emptyScope || sim.value.changeTypes <= 0) {
    message.info('当前范围内的笔记类型已是目标样式，无需替换（可直接设为默认样式）')
    return
  }
  riskChecked.value = sim.value.templateRisk?.typeCount === 0
  syncAfter.value = true
  applyErr.value = ''
  showConfirm.value = true
}

async function doApply() {
  if (!canApply.value || applying.value) return
  applying.value = true
  applyErr.value = ''
  progress.value = { phase: 'prepare', done: 0, total: sim.value.changeTypes, message: '准备执行…' }
  showConfirm.value = false
  try {
    const res = await invoke('style_apply', {
      req: {
        assetId: activeAssetId.value,
        tweak: savedSparseParams(activeAssetId.value),
        scope: scopePayload.value,
        syncAfter: syncAfter.value,
        allowTemplateRisk: risky.value,
      },
    })
    applyResult.value = res
    if (res.written > 0 && res.failed.length === 0) {
      message.success(`已替换 ${res.written} 个笔记类型（${fmt(res.changedNotes)} 条笔记）`)
      emit('changed')
    } else if (res.written > 0) {
      message.warning(`部分完成：成功 ${res.written} 个，失败 ${res.failed.length} 个`)
      emit('changed')
    } else {
      message.info(res.defaultNote || '没有类型需要写入')
    }
    await refreshInventoryAndBackups()
    await refreshSim()
    await refreshSample()
  } catch (e) {
    applyErr.value = String(e)
    message.error(String(e))
  } finally {
    applying.value = false
    progress.value = null
  }
}

// 确认弹窗里是否开启了“模板风险放行”（与 canApply 同源）
const risky = computed(() => sim.value?.templateRisk?.typeCount > 0)

const phaseLabel = p => ({
  prepare: '读取快照与核对',
  backup: '保存样式备份',
  write: '写入笔记类型样式',
  verify: '回读校验',
  finalize: '更新默认样式',
  sync: '触发 Anki 同步',
  done: '完成',
}[p] || p || '处理中')

const progressPercent = computed(() => {
  const pr = progress.value
  if (!pr || !pr.total) return pr?.phase === 'sync' ? 95 : 8
  if (pr.phase === 'sync') return 95
  if (pr.phase === 'done') return 100
  return Math.min(90, Math.round((pr.done / pr.total) * 90))
})

function closeResult() { applyResult.value = null }

// ---------------------------------------------------------------- 备份 / 回滚

async function saveKeep() {
  const n = Number(keepEdit.value)
  if (!Number.isFinite(n)) return
  savingKeep.value = true
  try {
    const r = await invoke('style_set_keep_count', { keep: Math.round(n) })
    keepEdit.value = r.keepCount
    catalog.value = { ...catalog.value, keepCount: r.keepCount }
    await loadCatalogAndBackups()
    message.success(r.pruned > 0 ? `已保存（保留 ${r.keepCount} 份），清理了 ${r.pruned} 份最旧备份` : `已保存（保留 ${r.keepCount} 份）`)
  } catch (e) { message.error(String(e)) } finally { savingKeep.value = false }
}

async function openRollback(meta) {
  rb.value = { open: true, meta, preview: null, loading: true, running: false, result: null, syncAfter: true, err: '', progress: null }
  try {
    rb.value.preview = await invoke('style_rollback_preview', { backupId: meta.id })
  } catch (e) { rb.value.err = String(e) } finally { rb.value.loading = false }
}

async function doRollback() {
  if (rb.value.running || !rb.value.meta) return
  rb.value.running = true
  rb.value.err = ''
  rb.value.progress = { phase: 'prepare', done: 0, total: rb.value.preview?.items || 0, message: '准备回滚…' }
  try {
    const res = await invoke('style_rollback', { req: { backupId: rb.value.meta.id, syncAfter: rb.value.syncAfter } })
    rb.value.result = res
    if (res.failed.length === 0) {
      message.success(`已回滚：恢复 ${res.restored} 个类型（${res.unchanged} 个原本一致）`)
      emit('changed')
    } else {
      message.warning(`部分回滚：成功 ${res.restored} 个，失败 ${res.failed.length} 个`)
    }
    await refreshInventoryAndBackups()
    await refreshSim()
    await refreshSample()
  } catch (e) {
    rb.value.err = String(e)
    message.error(String(e))
  } finally {
    rb.value.running = false
    rb.value.progress = null
  }
}

// ---------------------------------------------------------------- 生命周期

onMounted(async () => {
  unlisteners.push(await listen('style://progress', e => { progress.value = e.payload }))
  unlisteners.push(await listen('style://rollback-progress', e => { if (rb.value.open) rb.value.progress = e.payload }))
  await init()
})
onUnmounted(() => {
  clearTimeout(simTimer)
  for (const u of unlisteners) { try { u() } catch (_) {} }
})
</script>

<template>
  <div class="styles-page">
    <div class="page-hd">
      <div>
        <h1>笔记样式</h1>
        <div class="desc">三套内置 paper-sheet 样式 · 参数微调 · 替换前模拟对比 · 一键全量或指定牌组替换 · 备份回滚 · 替换后自动同步</div>
      </div>
      <div class="right">
        <button class="btn" :disabled="loading" @click="init()">刷新</button>
      </div>
    </div>

    <div v-if="err" class="note danger" style="margin-bottom:12px"><span>✕</span><span>{{ err }}</span></div>

    <!-- 1. 库内盘点 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>库内样式盘点</h3>
        <span class="desc">只读快照统计，不含任何写操作</span>
        <div class="right">
          <span class="muted small">{{ inv?.snapshotAt ? `快照 ${inv.snapshotAt}` : '' }}</span>
        </div>
      </div>
      <div v-if="inv" class="stats kpi-row">
        <div class="stat"><div class="k">笔记类型</div><div class="v">{{ fmt(inv.totalTypes) }}</div><div class="s">有笔记 {{ fmt(inv.typesWithNotes) }} · paper-sheet 家族 {{ fmt(inv.paperTypes) }}</div></div>
        <div class="stat"><div class="k">笔记总数</div><div class="v">{{ fmt(inv.totalNotes) }}</div><div class="s">卡片 {{ fmt(inv.totalCards) }} · 牌组 {{ fmt(inv.deckCount) }}</div></div>
        <div class="stat"><div class="k">当前 CSS 分布</div><div class="v">{{ fmt(cssDist['paper-sheet-v2']?.typeCount || 0) }} <span class="unit">= v2</span></div><div class="s">v1 {{ fmt(cssDist['paper-sheet-compact-v1']?.typeCount || 0) }} · 标准 {{ fmt(cssDist['paper-sheet-standard']?.typeCount || 0) }} · 其他 {{ fmt(cssDist['other']?.typeCount || 0) }}</div></div>
        <div class="stat"><div class="k">当前默认样式</div><div class="v smv">{{ effectiveDefault }}</div><div class="s">{{ inv.defaultSource === 'user' ? '用户指定' : '清单默认' }} · 备份保留 {{ inv.keepCount }} 份</div></div>
      </div>
      <div v-else class="empty">加载中…</div>
    </div>

    <!-- 2. 样式库 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>样式库</h3>
        <span class="desc">点击卡片切换预览目标；「设为默认」只记录默认资产，不会修改 Anki 数据库</span>
        <div class="right">
          <span class="muted small">内置 {{ assets.length }} 套 · 默认 paper-sheet v2</span>
        </div>
      </div>
      <div class="asset-grid">
        <div
          v-for="a in assets"
          :key="a.id"
          class="asset-card"
          :class="{ on: a.id === activeAssetId }"
        >
          <div class="asset-hd">
            <div class="asset-title">
              <b>{{ a.name }}</b>
              <span v-if="a.id === effectiveDefault" class="tag green">当前默认</span>
              <span v-if="tweaks[a.id]?.customized" class="tag warn">已微调</span>
              <span v-if="a.id === activeAssetId" class="tag blue">预览中</span>
            </div>
            <div class="asset-sub">
              <span>{{ a.shortName }}</span><span class="dot">·</span><span>v{{ a.version }}</span><span class="dot">·</span><span>{{ a.updatedAt }}</span>
            </div>
          </div>
          <div class="asset-summary">{{ a.summary }}</div>
          <div class="asset-meta">
            <span>{{ fmt(a.chars) }} 字符 / {{ fmt(a.bytes) }} 字节</span>
            <span class="mono">md5 {{ a.md5.slice(0, 8) }} · sha1 {{ a.sha1_8 }}</span>
          </div>
          <details class="asset-more">
            <summary>变更记录与来源</summary>
            <ul>
              <li v-for="(c, i) in a.changelog" :key="i">{{ c }}</li>
            </ul>
            <div class="muted small">来源：{{ a.source }}</div>
          </details>
          <div v-if="tweaks[a.id]?.customized" class="asset-tweak">
            <span class="tag warn">微调生效中</span>
            <span class="mono muted small">{{ tweakSummary(a.id) }}</span>
          </div>
          <div class="asset-actions">
            <button class="btn small" :class="{ primary: a.id !== activeAssetId }" @click="pickAsset(a.id)">
              {{ a.id === activeAssetId ? '预览中' : '选择预览' }}
            </button>
            <button class="btn small" :disabled="a.id === effectiveDefault" @click="setDefault(a.id)">设为默认</button>
            <button class="btn small" @click="openTweak(a)">微调参数</button>
          </div>
        </div>
      </div>
    </div>

    <!-- 3. 替换范围 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>替换范围</h3>
        <span class="desc">默认一键全量；也可只替换指定牌组（笔记类型不按牌组切分，按整型生效）</span>
        <div class="right">
          <div class="seg">
            <button :class="{ on: scopeMode === 'all' }" @click="scopeMode = 'all'">全库一键替换（默认）</button>
            <button :class="{ on: scopeMode === 'decks' }" @click="scopeMode = 'decks'">指定牌组</button>
          </div>
        </div>
      </div>

      <div v-if="scopeMode === 'all'" class="note info">
        <span>ℹ</span>
        <span>全量范围 = 库内所有「至少有一条笔记」的笔记类型（当前 {{ fmt(inv?.typesWithNotes || 0) }} 个类型 / {{ fmt(inv?.totalNotes || 0) }} 条笔记）。其中模板不含 <code>&lt;div class="sheet"&gt;</code> 的非 paper-sheet 家族类型会在下方模拟与确认步骤单独列出并二次确认。</span>
      </div>

      <div v-else class="scope-grid">
        <div>
          <div class="pick-bar">
            <input class="input" v-model="deckQuery" placeholder="搜索牌组名称或路径…" />
            <button class="btn small" :disabled="!selectedDecks.size" @click="selectedDecks = new Set()">清空</button>
          </div>
          <div class="deck-list">
            <div
              v-for="d in filteredDecks"
              :key="d.key"
              class="deck-row"
              :class="{ on: selectedDecks.has(d.key) }"
              :style="{ paddingLeft: (10 + d.depth * 16) + 'px' }"
              @click="toggleDeck(d.key)"
            >
              <span class="chk" :class="{ on: selectedDecks.has(d.key) }"></span>
              <span class="deck-nm">{{ d.name }}</span>
              <span class="deck-path">{{ d.full }}</span>
              <span class="deck-cnt">{{ fmt(d.total) }} 张</span>
            </div>
            <div v-if="!filteredDecks.length" class="empty">没有匹配的牌组</div>
          </div>
          <div class="muted small" style="margin-top:8px">已选 {{ selectedDeckCount }} 个牌组；选中的牌组自动包含其子牌组。</div>
        </div>
        <div class="scope-tips">
          <div class="sub-hd">范围口径说明</div>
          <ul>
            <li>范围 = 选中牌组（含子牌组）内的卡片所对应的笔记。</li>
            <li>凡是在范围内有笔记的<strong>笔记类型</strong>，整个类型都会替换成目标样式。</li>
            <li>若某类型的笔记同时存在于范围外的牌组，范围外的那部分也会一起变化——下方模拟区会列出这类「跨牌组连带」。</li>
            <li>模拟与执行都基于只读快照统计，不会改动任何数据。</li>
          </ul>
          <div v-if="selectedDecks.size" class="picked-chips">
            <span v-for="k in [...selectedDecks]" :key="k" class="chip" @click="toggleDeck(k)">{{ deckList.find(d => d.key === k)?.full || k }} ✕</span>
          </div>
        </div>
      </div>
    </div>

    <!-- 4. 模拟对比 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>替换前模拟对比</h3>
        <span class="desc">目标：{{ activeAsset?.name || activeAssetId }}<template v-if="sim?.tweakOverridden">（含微调参数）</template> · 范围：{{ sim?.scopeLabel || '—' }}</span>
        <div class="right">
          <span v-if="simLoading" class="muted small">计算中…</span>
          <button class="btn small" :disabled="simLoading" @click="refreshSim()">重新模拟</button>
        </div>
      </div>

      <div v-if="simErr" class="note danger" style="margin-bottom:10px"><span>✕</span><span>{{ simErr }}</span></div>

      <template v-if="sim">
        <div class="stats kpi-row sim-kpi">
          <div class="stat hi">
            <div class="k">将替换（影响笔记数）</div>
            <div class="v">{{ fmt(sim.changeTypes) }} <span class="unit">个类型</span></div>
            <div class="s"><b>{{ fmt(sim.changeNotes) }}</b> 条笔记</div>
          </div>
          <div class="stat">
            <div class="k">已是目标样式（跳过）</div>
            <div class="v">{{ fmt(sim.alreadyTypes) }} <span class="unit">个类型</span></div>
            <div class="s">{{ fmt(sim.alreadyNotes) }} 条笔记</div>
          </div>
          <div class="stat">
            <div class="k">范围内合计</div>
            <div class="v">{{ fmt(sim.selectedTypes) }} <span class="unit">个类型</span></div>
            <div class="s">{{ fmt(sim.selectedNotes) }} 条笔记</div>
          </div>
          <div class="stat" :class="{ warn: (sim.templateRisk?.typeCount || 0) > 0 }">
            <div class="k">模板兼容提示</div>
            <div class="v">{{ fmt(sim.templateRisk?.typeCount || 0) }} <span class="unit">个非 sheet 模板</span></div>
            <div class="s">{{ fmt(sim.templateRisk?.noteCount || 0) }} 条笔记 · 执行前需二次确认</div>
          </div>
        </div>

        <div class="sim-facts">
          <span>目标 CSS：{{ fmt(sim.targetChars) }} 字符 · <span class="mono">md5 {{ sim.targetMd5.slice(0, 8) }}</span> · <span class="mono">sha1 {{ sim.targetSha1_8 }}</span><template v-if="sim.tweakOverridden"> · 含微调</template></span>
          <span>基础资产：{{ fmt(sim.baseChars) }} 字符 · <span class="mono">md5 {{ sim.baseMd5.slice(0, 8) }}</span></span>
          <span>集合 scm：<span class="mono">{{ sim.scm }}</span>（仅改 CSS，不会抬升 scm）</span>
        </div>

        <div v-if="sim.emptyScope" class="note warn" style="margin-top:10px"><span>!</span><span>当前范围内没有任何带笔记的笔记类型，无法替换。</span></div>

        <div v-if="sim.groups?.length" class="group-row">
          <span class="group-title">将变更分组：</span>
          <span v-for="g in sim.groups" :key="g.label" class="tag" :class="g.label === 'paper-sheet 家族' ? 'green' : 'warn'">{{ g.label }} · {{ fmt(g.typeCount) }} 个类型 / {{ fmt(g.noteCount) }} 条笔记</span>
        </div>

        <div v-if="sim.nonPaperTypes > 0" class="note warn" style="margin-top:10px">
          <span>!</span>
          <span>本次范围包含 <b>{{ fmt(sim.nonPaperTypes) }} 个非 paper-sheet 家族类型（{{ fmt(sim.nonPaperNotes) }} 条笔记）</b>：它们没有 <code>&lt;div class="sheet"&gt;</code> 模板，替换后不呈现双卡版式，只统一 CSS。可在下方「其他类型」中查看明细；如只想替换 paper-sheet 家族，请改用「指定牌组」缩小范围。</span>
        </div>

        <div v-if="(sim.crossDeck?.typeCount || 0) > 0" class="note warn" style="margin-top:8px">
          <span>⇄</span>
          <span><b>跨牌组连带：</b>{{ fmt(sim.crossDeck.typeCount) }} 个类型在范围外的牌组还有 {{ fmt(sim.crossDeck.outsideNotes) }} 条笔记（{{ fmt(sim.crossDeck.outsideCards) }} 张卡片）会随整型替换一并变化，例如：{{ sim.crossDeck.typeNames.join('、') }}</span>
        </div>

        <details v-if="sim.previewChanges?.length || sim.previewAlready?.length" class="preview-lists">
          <summary>查看将变更 / 已一致的类型样例</summary>
          <div class="preview-cols">
            <div>
              <div class="sub-hd">将变更（按范围内笔记数取前 {{ sim.previewChanges.length }} 个 / 共 {{ sim.changeTypes }} 个）</div>
              <table class="table mini-table">
                <thead><tr><th>笔记类型</th><th class="num">范围内笔记</th><th class="num">类型总笔记</th><th>模板</th></tr></thead>
                <tbody>
                  <tr v-for="p in sim.previewChanges" :key="p.name">
                    <td>{{ p.name }}</td>
                    <td class="num">{{ fmt(p.noteCount) }}</td>
                    <td class="num">{{ fmt(p.totalNotes) }}</td>
                    <td><span class="tag" :class="p.templateOk ? 'green' : 'warn'">{{ p.templateOk ? 'sheet' : '非 sheet' }}</span></td>
                  </tr>
                </tbody>
              </table>
            </div>
            <div>
              <div class="sub-hd">已是目标样式（前 {{ sim.previewAlready.length }} 个 / 共 {{ sim.alreadyTypes }} 个）</div>
              <table class="table mini-table">
                <thead><tr><th>笔记类型</th><th class="num">范围内笔记</th><th class="num">类型总笔记</th><th>模板</th></tr></thead>
                <tbody>
                  <tr v-for="p in sim.previewAlready" :key="p.name">
                    <td>{{ p.name }}</td>
                    <td class="num">{{ fmt(p.noteCount) }}</td>
                    <td class="num">{{ fmt(p.totalNotes) }}</td>
                    <td><span class="tag" :class="p.templateOk ? 'green' : 'warn'">{{ p.templateOk ? 'sheet' : '非 sheet' }}</span></td>
                  </tr>
                </tbody>
              </table>
            </div>
          </div>
          <div v-if="sim.previewChanges?.length" class="muted small" style="margin-top:6px">清单仅展示范围内笔记数最多的前 8 个类型；完整范围以统计数字为准。</div>
        </details>

        <!-- 4.1 前后预览 -->
        <div class="preview-hd">
          <div class="sub-hd">替换前后效果对比（手机视口 375px）</div>
          <div class="seg">
            <button :class="{ on: previewTab === 'real' }" @click="previewTab = 'real'">真实卡片（Anki）</button>
            <button :class="{ on: previewTab === 'mock' }" @click="previewTab = 'mock'">模拟题型</button>
          </div>
          <span v-if="previewTab === 'real' && sample" class="muted small">抽样类型：{{ sample.notetype }}</span>
          <button v-if="previewTab === 'real'" class="btn small" :disabled="sampleLoading" @click="refreshSample()">{{ sampleLoading ? '抽样中…' : '换一张' }}</button>
        </div>

        <div v-if="previewTab === 'real'">
          <div v-if="sampleErr" class="note warn" style="margin-bottom:8px"><span>!</span><span>真实卡片抽样失败：{{ sampleErr }}。可切换到「模拟题型」查看样式效果。</span></div>
          <div v-if="sample" class="pair-grid">
            <div class="phone-col">
              <div class="phone-hd"><span class="tag outline">替换前</span><span class="muted small">当前 Anki 中的样式 · md5 {{ (sample.beforeCss || '').length ? '现行' : '—' }}</span></div>
              <iframe class="phone-frame" sandbox="allow-scripts" :srcdoc="realBeforeDoc"></iframe>
            </div>
            <div class="phone-col">
              <div class="phone-hd"><span class="tag green">替换后</span><span class="muted small">{{ activeAsset?.shortName }} · md5 {{ sim.targetMd5.slice(0, 8) }}<template v-if="sim.tweakOverridden"> · 含微调</template></span></div>
              <iframe class="phone-frame" sandbox="allow-scripts" :srcdoc="realAfterDoc"></iframe>
            </div>
          </div>
          <div v-else-if="sampleLoading" class="empty">正在通过 AnkiConnect 抽取一张真实卡片…</div>
          <div v-else class="empty">暂无真实卡片可预览（Anki 未运行或库内没有可抽样的 paper-sheet 类型）。</div>
          <div v-if="sample" class="muted small" style="margin-top:6px">真实卡片来自 AnkiConnect cardsInfo（只读），配图已内联；预览只替换样式，不改动 Anki 中的这张卡片。</div>
        </div>

        <div v-else>
          <div class="mock-tabs">
            <button v-for="t in mockTypes" :key="t.k" class="btn small" :class="{ primary: mockType === t.k }" @click="mockType = t.k">{{ t.label }}</button>
          </div>
          <div class="pair-grid">
            <div class="phone-col">
              <div class="phone-hd"><span class="tag outline">替换前（示意）</span><span class="muted small">上一代紧凑版样式</span></div>
              <iframe class="phone-frame" sandbox="allow-scripts" :srcdoc="mockBeforeDoc"></iframe>
            </div>
            <div class="phone-col">
              <div class="phone-hd"><span class="tag green">替换后</span><span class="muted small">{{ activeAsset?.shortName }} · md5 {{ sim.targetMd5.slice(0, 8) }}<template v-if="sim.tweakOverridden"> · 含微调</template></span></div>
              <iframe class="phone-frame" sandbox="allow-scripts" :srcdoc="mockAfterDoc"></iframe>
            </div>
          </div>
          <div class="muted small" style="margin-top:6px">模拟数据仅用于演示题型样式（问答题 / 单选题 / 判断题 / 填空题 / 代码题），不代表库内真实笔记内容。</div>
        </div>

        <!-- 执行条 -->
        <div class="exec-bar glass">
          <div class="exec-info">
            <template v-if="sim.changeTypes > 0">
              <b>将替换 {{ fmt(sim.changeTypes) }} 个类型 / {{ fmt(sim.changeNotes) }} 条笔记</b>
              <span class="muted small">执行前自动保存样式备份 + Anki 整库备份 · 替换后默认自动同步 · 可在备份区一键回滚</span>
            </template>
            <template v-else>
              <b>范围内类型已是目标样式</b>
              <span class="muted small">点击「开始替换」只会把该样式设为默认并记录微调参数，不写入数据库、不触发同步</span>
            </template>
          </div>
          <button class="btn primary" :disabled="applying || simLoading || sim.emptyScope" @click="openConfirm">
            {{ applying ? '正在替换…' : (sim.changeTypes > 0 ? '开始替换…' : '设为默认并应用') }}
          </button>
        </div>

        <!-- 执行进度 -->
        <div v-if="applying" class="progress-card">
          <div class="sub-hd">{{ phaseLabel(progress?.phase) }}</div>
          <div class="bar-wrap"><i :style="{ width: progressPercent + '%' }"></i></div>
          <div class="progress-meta">
            <span>{{ progress?.message || '正在处理…' }}</span>
            <span>{{ progress?.total ? `${progress.done || 0} / ${progress.total}` : '' }}</span>
          </div>
        </div>
        <div v-if="applyErr" class="note danger" style="margin-top:10px"><span>✕</span><span>{{ applyErr }}</span></div>
      </template>
      <div v-else-if="!simLoading" class="empty">选择样式与范围后自动模拟</div>
    </div>

    <!-- 5. 执行结果 -->
    <div v-if="applyResult" class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>执行结果</h3>
        <span class="desc">{{ applyResult.assetName }} · {{ applyResult.scopeLabel }} · {{ applyResult.appliedAt }}</span>
        <div class="right">
          <span class="tag" :class="applyResult.failed.length === 0 ? 'green' : 'warn'">{{ applyResult.failed.length === 0 ? '全部完成' : '部分失败' }}</span>
          <button class="btn small" @click="closeResult">关闭</button>
        </div>
      </div>
      <div class="result-grid">
        <div><span class="k">已替换类型</span><b>{{ fmt(applyResult.written) }} / 计划 {{ fmt(applyResult.changed) }} 个</b></div>
        <div><span class="k">影响笔记</span><b>{{ fmt(applyResult.changedNotes) }} 条</b></div>
        <div><span class="k">原本已是目标样式</span><b>{{ fmt(applyResult.already) }} 个类型 / {{ fmt(applyResult.alreadyNotes) }} 条</b></div>
        <div><span class="k">回读校验</span><b :class="applyResult.verifyOk === applyResult.verifyChecked ? 'ok-txt' : 'bad-txt'">{{ applyResult.verifyOk }} / {{ applyResult.verifyChecked }} 一致</b></div>
        <div><span class="k">scm（未抬升）</span><b :class="applyResult.scmUnchanged ? 'ok-txt' : 'bad-txt'">{{ applyResult.scmBefore }} → {{ applyResult.scmAfter }}</b></div>
        <div><span class="k">notes / cards 行数</span><b :class="applyResult.notesCountUnchanged && applyResult.cardsCountUnchanged ? 'ok-txt' : 'bad-txt'">{{ applyResult.notesCountUnchanged && applyResult.cardsCountUnchanged ? '未变' : '发生变化' }}</b></div>
        <div><span class="k">样式备份</span><b class="mono">{{ applyResult.backupId || '—' }}</b></div>
        <div><span class="k">Anki 自带备份</span><b class="mono" :class="{ 'bad-txt': applyResult.ankiBackupError }">{{ applyResult.ankiBackup || (applyResult.ankiBackupError ? '创建失败' : '—') }}</b></div>
        <div><span class="k">耗时</span><b>{{ (applyResult.durationMs / 1000).toFixed(1) }} s</b></div>
        <div class="span-all"><span class="k">默认样式 / 参数</span><b>{{ applyResult.defaultNote }}</b></div>
        <div class="span-all"><span class="k">自动同步</span>
          <b v-if="applyResult.sync" :class="applyResult.sync.ok ? 'ok-txt' : 'bad-txt'">
            {{ applyResult.sync.ok ? `已同步 · ${applyResult.sync.message}` : `同步失败（不回滚）· ${applyResult.sync.message}` }}
          </b>
          <b v-else class="muted">{{ applyResult.syncSkippedReason || '未触发同步' }}</b>
        </div>
        <div v-if="applyResult.ankiBackupError" class="span-all"><span class="k">Anki 备份说明</span><b class="bad-txt">{{ applyResult.ankiBackupError }}</b></div>
      </div>
      <div v-if="applyResult.failed?.length" class="note danger" style="margin-top:10px">
        <span>✕</span>
        <div>
          <b>失败类型（{{ applyResult.failed.length }} 个）：</b>
          <div v-for="f in applyResult.failed" :key="f.name" class="small">{{ f.name }} — {{ f.error }}</div>
        </div>
      </div>
      <div v-if="applyResult.verifyMismatch?.length" class="note warn" style="margin-top:8px">
        <span>!</span><span>回读不一致类型：{{ applyResult.verifyMismatch.join('、') }}</span>
      </div>
    </div>

    <!-- 6. 样式备份与回滚 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>样式备份与回滚</h3>
        <span class="desc">每次替换前自动保存被改类型的原始 CSS + 当时微调参数；回滚按类型写回并恢复默认样式</span>
        <div class="right keep-box">
          <span class="muted small">保留份数</span>
          <input class="input keep-input" type="number" :min="backupsData.minKeep" :max="backupsData.maxKeep" v-model.number="keepEdit" />
          <button class="btn small" :disabled="savingKeep || Number(keepEdit) === Number(backupsData.keepCount)" @click="saveKeep">{{ savingKeep ? '保存中…' : '保存' }}</button>
        </div>
      </div>
      <table class="table backup-table">
        <thead>
          <tr><th>时间</th><th>样式</th><th class="num">类型</th><th class="num">笔记</th><th>目标 md5</th><th>状态</th><th style="width:96px">操作</th></tr>
        </thead>
        <tbody>
          <tr v-for="b in backupsData.backups" :key="b.id">
            <td>{{ b.createdAt }}<div class="muted small mono">{{ b.id }}</div></td>
            <td>{{ b.assetName }}</td>
            <td class="num">{{ fmt(b.totals?.notetypes) }}</td>
            <td class="num">{{ fmt(b.totals?.notes) }}</td>
            <td class="mono">{{ (b.totals?.md5 || '').slice(0, 8) }}</td>
            <td><span v-if="b.restoredAt" class="tag outline">已回滚 {{ b.restoredAt }}</span><span v-else class="tag green">可回滚</span></td>
            <td><button class="btn small" @click="openRollback(b)">回滚</button></td>
          </tr>
          <tr v-if="!backupsData.backups.length"><td colspan="7" class="empty">还没有样式备份。首次执行替换时会自动创建。</td></tr>
        </tbody>
      </table>
      <div class="muted small" style="margin-top:8px">保留份数范围 {{ backupsData.minKeep }}–{{ backupsData.maxKeep }}（默认 5）；超出后自动删除最旧的样式备份，不影响 Anki 自带备份与其它备份。</div>
    </div>

    <!-- 微调弹窗 -->
    <div v-if="tweak.open" class="mask" @click.self="tweak.open = false">
      <div class="glass modal tweak-modal">
        <div class="modal-hd">
          <h3>微调样式参数</h3>
          <span class="tag warn" style="margin-left:8px">{{ assets.find(a => a.id === tweak.assetId)?.shortName }}</span>
          <button class="x" @click="tweak.open = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="note info" style="margin-bottom:10px">
            <span>ℹ</span>
            <span>微调以「确定性覆盖层」追加在内置基础 CSS 末尾，不改基础 CSS；参数全部为默认时不产生覆盖层（与原始 v2 字节一致）；夜间模式自动保持深色卡片。</span>
          </div>
          <div class="preset-row">
            <span class="muted small">快速预设：</span>
            <button class="btn small" @click="applyPreset('compact')">小屏更紧凑</button>
            <button class="btn small" @click="applyPreset('large')">大屏更大字</button>
            <button class="btn small" @click="resetTweakForm">恢复默认</button>
            <span class="muted small" style="margin-left:auto">{{ tweakSummary(tweak.assetId) || '当前使用默认参数' }}</span>
          </div>
          <div v-for="g in tweakGroups" :key="g.label" class="tweak-group">
            <div class="sub-hd">{{ g.label }}</div>
            <div class="tweak-rows">
              <div v-for="it in g.items" :key="it.k" class="tweak-row">
                <span class="tweak-label">{{ it.label }}</span>
                <template v-if="it.type === 'bool'">
                  <label class="chk-inline"><input type="checkbox" v-model="tweak.params[it.k]" @change="tweak.dirty = true" /><span>{{ tweak.params[it.k] ? '开启' : '关闭' }}</span></label>
                  <span class="muted small tweak-hint">{{ it.hint || '' }}</span>
                </template>
                <template v-else-if="it.type === 'color'">
                  <input type="color" class="color-input" v-model="tweak.params[it.k]" @input="tweak.dirty = true" />
                  <span class="mono small">{{ tweak.params[it.k] }}</span>
                  <span v-if="tweak.params[it.k] !== tweak.defaults[it.k]" class="tag outline">默认 {{ tweak.defaults[it.k] }}</span>
                </template>
                <template v-else>
                  <input type="range" class="range" :min="it.min" :max="it.max" :step="it.step" v-model.number="tweak.params[it.k]" @input="tweak.dirty = true" />
                  <span class="num-val mono">{{ fmtH(tweak.params[it.k]) }}{{ it.unit || '' }}</span>
                  <span class="muted small range-lim">{{ it.min }}–{{ it.max }}</span>
                </template>
              </div>
            </div>
          </div>
          <div v-if="tweak.err" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ tweak.err }}</span></div>
        </div>
        <div class="modal-ft">
          <button class="btn small" :disabled="tweak.saving" @click="resetTweak">重置已保存的微调</button>
          <span style="flex:1"></span>
          <button class="btn" @click="tweak.open = false">取消</button>
          <button class="btn primary" :disabled="tweak.saving || !tweak.dirty" @click="saveTweak">{{ tweak.saving ? '保存中…' : '保存微调' }}</button>
        </div>
      </div>
    </div>

    <!-- 替换确认弹窗 -->
    <div v-if="showConfirm && sim" class="mask" @click.self="showConfirm = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd">
          <h3>确认执行替换</h3>
          <span class="tag blue" style="margin-left:8px">{{ activeAsset?.shortName }}</span>
          <button class="x" @click="showConfirm = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">目标样式</span><b>{{ activeAsset?.name }}<template v-if="sim.tweakOverridden">（含微调）</template></b></div>
            <div><span class="k">替换范围</span><b>{{ sim.scopeLabel }}</b></div>
            <div><span class="k">将替换</span><b>{{ fmt(sim.changeTypes) }} 个类型 / {{ fmt(sim.changeNotes) }} 条笔记</b></div>
            <div><span class="k">已是目标样式</span><b>{{ fmt(sim.alreadyTypes) }} 个类型 / {{ fmt(sim.alreadyNotes) }} 条笔记</b></div>
            <div><span class="k">目标 CSS</span><b class="mono">{{ fmt(sim.targetChars) }} 字符 · md5 {{ sim.targetMd5.slice(0, 8) }} · sha1 {{ sim.targetSha1_8 }}</b></div>
            <div><span class="k">样式备份保留</span><b>{{ sim.keepCount }} 份（超出清理最旧）</b></div>
          </div>

          <template v-if="sim.groups?.length">
            <div class="sub-hd" style="margin-top:12px">将变更分组</div>
            <div class="group-row">
              <span v-for="g in sim.groups" :key="g.label" class="tag" :class="g.label === 'paper-sheet 家族' ? 'green' : 'warn'">{{ g.label }} · {{ fmt(g.typeCount) }} 个类型 / {{ fmt(g.noteCount) }} 条笔记</span>
            </div>
          </template>

          <div v-if="(sim.crossDeck?.typeCount || 0) > 0" class="note warn" style="margin-top:10px">
            <span>⇄</span>
            <span>跨牌组连带：{{ fmt(sim.crossDeck.typeCount) }} 个类型在范围外还有 {{ fmt(sim.crossDeck.outsideNotes) }} 条笔记 / {{ fmt(sim.crossDeck.outsideCards) }} 张卡片会一并变化。</span>
          </div>

          <div v-if="(sim.templateRisk?.typeCount || 0) > 0" class="note danger" style="margin-top:10px">
            <span>!</span>
            <div>
              <b>{{ fmt(sim.templateRisk.typeCount) }} 个类型的模板不含 &lt;div class="sheet"&gt;（{{ fmt(sim.templateRisk.noteCount) }} 条笔记）</b>，替换后不会呈现双卡版式，只会统一 CSS。
              <div class="small" style="margin-top:4px">{{ sim.templateRisk.typeNames.join('、') }}<template v-if="sim.templateRisk.typeCount > sim.templateRisk.typeNames.length"> 等</template></div>
              <label class="chk-inline" style="margin-top:8px"><input type="checkbox" v-model="riskChecked" /><span>我已知悉并同意包含这些非 sheet 模板类型</span></label>
            </div>
          </div>

          <div class="note info" style="margin-top:10px">
            <span>↺</span>
            <span>执行顺序：保存样式备份 → Anki 整库备份 → 逐类型写入 CSS（每类型失败自动重试 1 次）→ 回读校验 CSS / scm / notes·cards 行数 → 设为默认样式 → 自动同步。中途失败不会回滚，可在下方备份区手动回滚。</span>
          </div>

          <label class="chk-inline" style="margin-top:10px">
            <input type="checkbox" v-model="syncAfter" />
            <span>替换完成后自动同步 Anki（推荐；同步失败不影响已写入的样式）</span>
          </label>
        </div>
        <div class="modal-ft">
          <button class="btn" @click="showConfirm = false">取消</button>
          <button class="btn primary" :disabled="!canApply" @click="doApply">确认开始替换</button>
        </div>
      </div>
    </div>

    <!-- 回滚弹窗 -->
    <div v-if="rb.open" class="mask" @click.self="rb.open = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd">
          <h3>回滚样式备份</h3>
          <button class="x" @click="rb.open = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">备份</span><b class="mono">{{ rb.meta?.id }}</b></div>
            <div><span class="k">原始样式</span><b>{{ rb.meta?.assetName }}</b></div>
            <div><span class="k">备份时间</span><b>{{ rb.meta?.createdAt }}</b></div>
            <div><span class="k">备份内容</span><b>{{ fmt(rb.meta?.totals?.notetypes) }} 个类型 / {{ fmt(rb.meta?.totals?.notes) }} 条笔记</b></div>
          </div>

          <div v-if="rb.loading" class="muted small" style="margin-top:10px">正在核对当前样式与备份差异…</div>
          <template v-else-if="rb.preview && !rb.result">
            <div class="note info" style="margin-top:10px">
              <span>↺</span>
              <span>将写回 <b>{{ rb.preview.diff }}</b> 个类型；<b>{{ rb.preview.same }}</b> 个已与备份一致（跳过）<template v-if="rb.preview.missing">；<b>{{ rb.preview.missing }}</b> 个类型在当前库中已不存在（跳过）</template>。回滚成功后会恢复替换前的默认样式与微调参数，并按需触发 Anki 同步。</span>
            </div>
          </template>

          <div v-if="rb.running" class="progress-card" style="margin-top:10px">
            <div class="sub-hd">{{ phaseLabel(rb.progress?.phase) }}</div>
            <div class="bar-wrap"><i :style="{ width: rb.progress?.total ? Math.min(100, Math.round(((rb.progress.done || 0) / rb.progress.total) * 100)) + '%' : '10%' }"></i></div>
            <div class="progress-meta"><span>{{ rb.progress?.message || '处理中…' }}</span><span>{{ rb.progress?.total ? `${rb.progress.done || 0} / ${rb.progress.total}` : '' }}</span></div>
          </div>

          <div v-if="rb.result" style="margin-top:10px">
            <div class="note" :class="rb.result.failed.length === 0 ? 'info' : 'danger'">
              <span>{{ rb.result.failed.length === 0 ? '✓' : '✕' }}</span>
              <div>
                <b>已恢复 {{ fmt(rb.result.restored) }} 个类型</b>（{{ fmt(rb.result.unchanged) }} 个原本一致<template v-if="rb.result.planned">，计划恢复 {{ fmt(rb.result.planned) }} 个</template>）
                <div class="small">回读校验 {{ fmt(rb.result.verifyOk) }} / {{ fmt(rb.result.verifyChecked) }} 一致 · scm {{ rb.result.scmUnchanged ? '未变' : '有变化' }} · notes/cards {{ rb.result.notesCountUnchanged && rb.result.cardsCountUnchanged ? '行数未变' : '行数有变化' }} · 耗时 {{ (rb.result.durationMs / 1000).toFixed(1) }}s</div>
                <div class="small">默认样式：{{ rb.result.defaultRestored || '未设置' }} · 微调参数：{{ rb.result.tweakRestored ? '已恢复到替换前' : '未修改' }}</div>
                <div class="small" v-if="rb.result.sync">同步：{{ rb.result.sync.ok ? `已同步（${rb.result.sync.message}）` : `失败（${rb.result.sync.message}）` }}</div>
                <div class="small" v-else>{{ rb.result.syncSkippedReason || '未触发同步' }}</div>
                <div v-for="f in rb.result.failed" :key="f.name" class="small">失败：{{ f.name }} — {{ f.error }}</div>
              </div>
            </div>
          </div>
          <div v-if="rb.err" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ rb.err }}</span></div>
        </div>
        <div class="modal-ft">
          <template v-if="!rb.result">
            <label class="chk-inline" style="margin-right:auto"><input type="checkbox" v-model="rb.syncAfter" /><span>回滚后自动同步 Anki</span></label>
            <button class="btn" @click="rb.open = false">取消</button>
            <button class="btn primary" :disabled="rb.running || rb.loading || !rb.preview" @click="doRollback">{{ rb.running ? '正在回滚…' : '确认回滚' }}</button>
          </template>
          <template v-else>
            <button class="btn primary" @click="rb.open = false">关闭</button>
          </template>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.styles-page{max-width:1360px}
.muted{color:var(--text-3)}
.small{font-size:11px}
.mono{font-family:ui-monospace,Menlo,monospace}
.stats{display:grid;gap:10px;margin-bottom:0}
.kpi-row{grid-template-columns:repeat(4,minmax(0,1fr));margin-bottom:0}
.stat{padding:12px 14px;border:1px solid var(--border);border-radius:14px;background:rgba(255,255,255,.55);min-width:0}
.stat .k{font-size:11px;color:var(--text-3)}
.stat .v{font-size:24px;font-weight:700;letter-spacing:-.5px;line-height:1.3;margin-top:2px;font-variant-numeric:tabular-nums}
.stat .s{font-size:10.5px;color:var(--text-3);margin-top:2px;line-height:1.5}
.unit{font-size:11px;font-weight:500;color:var(--text-3)}
.smv{font-size:15px!important;padding-top:4px}
.sub-hd{font-size:12px;font-weight:650;margin-bottom:6px}
.asset-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:12px}
.asset-card{border:1px solid var(--border);border-radius:14px;padding:14px;background:rgba(255,255,255,.55);display:flex;flex-direction:column;gap:8px;cursor:pointer;transition:all .15s var(--spring)}
.asset-card:hover{background:#fff}
.asset-card.on{border-color:rgba(10,132,255,.55);background:rgba(10,132,255,.06);box-shadow:0 0 0 3px rgba(10,132,255,.08)}
.asset-title{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:13px}
.asset-sub{display:flex;gap:6px;align-items:center;font-size:11px;color:var(--text-3);margin-top:4px}
.dot{opacity:.5}
.asset-summary{font-size:12px;line-height:1.6;color:var(--text-2);min-height:38px}
.asset-meta{display:flex;flex-direction:column;gap:2px;font-size:11px;color:var(--text-3)}
.asset-more{font-size:11.5px;color:var(--text-2)}
.asset-more summary{cursor:pointer;color:var(--text-3);outline:none}
.asset-more ul{margin:6px 0;padding-left:16px;line-height:1.65}
.asset-tweak{display:flex;gap:6px;align-items:flex-start}
.asset-tweak .mono{word-break:break-all;line-height:1.5}
.asset-actions{display:flex;gap:6px;flex-wrap:wrap;margin-top:auto;padding-top:4px}
.scope-grid{display:grid;grid-template-columns:minmax(0,1.15fr) minmax(0,.85fr);gap:14px}
.pick-bar{display:flex;gap:8px;margin-bottom:8px}
.pick-bar .input{flex:1;height:34px}
.deck-list{border:1px solid var(--border);border-radius:10px;max-height:300px;overflow:auto;background:rgba(255,255,255,.55)}
.deck-row{display:flex;align-items:center;gap:8px;padding:5px 10px;font-size:12px;cursor:pointer;border-bottom:1px solid rgba(0,0,0,.035)}
.deck-row:hover{background:rgba(10,132,255,.06)}
.deck-row.on{background:rgba(10,132,255,.10)}
.deck-nm{white-space:nowrap}
.deck-path{flex:1;min-width:0;font-size:10.5px;color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.deck-cnt{font-size:10.5px;color:var(--text-3);font-variant-numeric:tabular-nums}
.scope-tips{border:1px solid var(--border);border-radius:10px;padding:12px;background:rgba(255,255,255,.4);font-size:12px;line-height:1.75;color:var(--text-2)}
.scope-tips ul{margin:0;padding-left:18px}
.picked-chips{display:flex;flex-wrap:wrap;gap:6px;margin-top:8px}
.chip{font-size:11px;background:rgba(10,132,255,.11);color:#0057c2;border-radius:20px;padding:3px 9px;cursor:pointer}
.chip:hover{background:rgba(255,69,58,.14);color:#c0271f}
.sim-kpi .stat.hi{border-color:rgba(200,146,63,.45);background:rgba(253,243,221,.65)}
.sim-kpi .stat.warn{border-color:rgba(255,159,10,.45);background:rgba(255,159,10,.08)}
.sim-facts{display:flex;flex-wrap:wrap;gap:6px 18px;font-size:11px;color:var(--text-3);margin:2px 0 4px}
.group-row{display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:8px;font-size:11.5px}
.group-title{color:var(--text-3)}
.preview-lists{margin-top:10px;border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:rgba(255,255,255,.4)}
.preview-lists summary{cursor:pointer;font-size:12px;font-weight:600;color:var(--text-2)}
.preview-cols{display:grid;grid-template-columns:1fr 1fr;gap:14px;margin-top:10px}
.mini-table td,.mini-table th{font-size:11.5px;padding:6px 8px}
.mini-table td:first-child{max-width:240px;overflow:hidden;text-overflow:ellipsis}
.preview-hd{display:flex;align-items:center;gap:10px;margin:14px 0 8px;flex-wrap:wrap}
.preview-hd .sub-hd{margin:0}
.pair-grid{display:grid;grid-template-columns:1fr 1fr;gap:14px}
.phone-col{display:flex;flex-direction:column;gap:6px;min-width:0}
.phone-hd{display:flex;align-items:center;gap:8px}
.phone-frame{width:100%;max-width:392px;height:640px;border:1px solid var(--border);border-radius:18px;background:#fff;box-shadow:0 10px 30px -18px rgba(0,20,50,.4)}
.mock-tabs{display:flex;gap:6px;flex-wrap:wrap;margin-bottom:10px}
.exec-bar{position:sticky;bottom:8px;z-index:5;display:flex;align-items:center;gap:14px;padding:12px 16px;margin-top:14px;border-radius:14px;box-shadow:0 10px 30px -12px rgba(0,30,80,.35);flex-wrap:wrap}
.exec-info{flex:1;min-width:240px;display:flex;flex-direction:column;gap:2px;font-size:12.5px}
.progress-card{margin-top:12px;border:1px solid var(--border);border-radius:12px;padding:12px 14px;background:rgba(255,255,255,.55)}
.bar-wrap{height:6px;border-radius:99px;background:rgba(0,0,0,.07);overflow:hidden;margin:6px 0}
.bar-wrap i{display:block;height:100%;border-radius:99px;background:#0a84ff;transition:width .2s ease}
.progress-meta{display:flex;justify-content:space-between;gap:10px;font-size:11.5px;color:var(--text-3);margin-top:6px}
.result-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:8px 16px;font-size:12px}
.result-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.result-grid .k{font-size:11px;color:var(--text-3)}
.result-grid b{font-weight:600;word-break:break-word}
.result-grid .span-all{grid-column:1 / -1}
.ok-txt{color:#1c8a3e}.bad-txt{color:#c0271f}
.keep-box{display:flex;align-items:center;gap:6px}
.keep-input{width:64px;height:30px;text-align:center;padding:0 6px}
.backup-table td{font-size:12px;padding:8px 10px}
.note.ok{background:rgba(48,209,88,.10);color:#1c8a3e}
.mask{position:fixed;inset:0;background:rgba(15,23,42,.38);backdrop-filter:blur(4px);z-index:100;display:flex;align-items:center;justify-content:center;padding:24px}
.modal{width:min(640px,94vw);max-height:88vh;overflow:auto;padding:18px 20px}
.tweak-modal{width:min(720px,94vw)}
.modal-hd{display:flex;align-items:center;margin-bottom:12px}
.modal-hd h3{font-size:15px;font-weight:650}
.modal-hd .x{margin-left:auto;border:none;background:transparent;font-size:15px;color:var(--text-3);cursor:pointer}
.modal-body{font-size:12.5px;line-height:1.7;color:var(--text-2)}
.modal-ft{display:flex;align-items:center;justify-content:flex-end;gap:8px;margin-top:16px;flex-wrap:wrap}
.preset-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-bottom:10px}
.tweak-group{border-top:1px solid var(--border);padding-top:10px;margin-top:10px}
.tweak-rows{display:flex;flex-direction:column;gap:8px}
.tweak-row{display:grid;grid-template-columns:150px minmax(0,1fr) 64px 62px;align-items:center;gap:10px;font-size:12px}
.tweak-row .tweak-hint{grid-column:2 / -1}
.tweak-label{color:var(--text-2)}
.range{width:100%;accent-color:#0a84ff}
.num-val{text-align:right;font-size:12px}
.range-lim{font-size:10.5px;white-space:nowrap}
.color-input{width:44px;height:26px;padding:0;border:1px solid var(--border);border-radius:6px;background:transparent;cursor:pointer}
.chk-inline{display:inline-flex;align-items:center;gap:6px;font-size:12px;color:var(--text-2)}
.confirm-grid{display:grid;grid-template-columns:1fr 1fr;gap:8px 16px;font-size:12px}
.confirm-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.confirm-grid .k{font-size:11px;color:var(--text-3)}
.confirm-grid b{font-weight:600;word-break:break-word}
@media (max-width:1100px){
  .asset-grid{grid-template-columns:1fr}
  .scope-grid,.pair-grid,.preview-cols{grid-template-columns:1fr}
  .kpi-row{grid-template-columns:repeat(2,minmax(0,1fr))}
  .result-grid,.confirm-grid{grid-template-columns:1fr 1fr}
}
</style>