<script setup>
import { ref, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { message } from './ui'
import StylePreviewFrame from './components/StylePreviewFrame.vue'
import TweakModal from './components/TweakModal.vue'
import { STYLE_SAMPLES, STYLE_SAMPLE_MAP, sampleQuestionBody, buildPreviewDoc, stripStyles } from './styleSamples'

const emit = defineEmits(['changed'])

const loading = ref(false)
const err = ref('')
const catalog = ref({ assets: [], defaultAssetId: 'paper-sheet-v2', tweaks: {}, keepCount: 5, tweakDefaults: {} })
const inv = ref(null)
const styleTab = ref('work') // work（替换工作台）| lib（样式库）| maint（高级与备份）
const maintTab = ref('tpl') // tpl | bak | skill
const bakTab = ref('style') // style | tpl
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
const mockType = ref('qa') // qa / mcq / judge / cloze / code / rich / all
const mockBase = ref('current') // current（库内当前样式）/ v1 / standard
const previewWidth = ref(390) // 390 | 768
const previewNight = ref(false)
const realSide = ref('answer') // answer（题+答）| question（仅题面）
const showChrome = ref(true)
const pairLayout = ref('row') // row | col
const baseCssCache = ref({ 'paper-sheet-compact-v1': '', 'paper-sheet-standard': '' })

const applying = ref(false)
const applyErr = ref('')
const progress = ref(null)
const applyResult = ref(null)
const showConfirm = ref(false)
const riskChecked = ref(false)
const syncAfter = ref(true)
const retryingApplySync = ref(false)
const retryingTplSync = ref(false)
// 删除按钮配套 Anki 插件状态（ankihub_quick_delete）
const quickDeletePlug = ref({ loading: false, installing: false, data: null, err: '' })
const installPluginChecked = ref(true)
const DEL_BTN_PREVIEW = '<button type="button" class="ah-del-card" onclick="return false;">删除此卡</button>'
const quickDeleteInstalled = computed(() => !!quickDeletePlug.value.data?.installed && !!quickDeletePlug.value.data?.inSync)
const quickDeleteNeedsInstall = computed(() => !quickDeleteInstalled.value)

// 一键替换（按已设置的默认样式 + 全库）：独立模拟结果与确认上下文
const ALL_SCOPE = { mode: 'all', deckIds: [], deckNames: [], includeEmptyTypes: true }
const quickSim = ref(null)
const quickSimLoading = ref(false)
const quickSimErr = ref('')
let quickSimSeq = 0
let simSeq = 0
let sampleSeq = 0
const applyCtx = ref(null) // { assetId, asset, sim, scope, quick }
// 一键替换增强：历史模板联动开关 / 历史兼容层开关 / 历史笔记扫描 / 历史卡抽样
const unifyHistTpl = ref(true)
const compatBusy = ref(false)
const legacyScan = ref(null)
const legacySample = ref(null)
const legacySampleLoading = ref(false)

const tweak = ref({ open: false, assetId: '', asset: null, view: null })
const backupsData = ref({ keepCount: 5, minKeep: 1, maxKeep: 20, backups: [] })
const keepEdit = ref(5)
const savingKeep = ref(false)
const rb = ref({ open: false, meta: null, preview: null, loading: false, running: false, result: null, syncAfter: true, err: '', progress: null })

// 技能同步发布（仅手动触发：只读状态，确认弹窗后才调用 style_skill_publish）
const skillPub = ref({ loading: false, err: '', data: null })
const skillPublish = ref({ confirmOpen: false, pushRemote: true, running: false, log: [], result: null, err: '' })

// 历史模板统一（B 桶：CSS 已是默认样式但模板不含 sheet）
const tpl = ref({ loading: false, err: '', plan: null, backups: { keepCount: 0, backups: [] }, audit: null, auditLoading: false, confirmOpen: false, running: false, result: null, errApply: '' })
const tplRb = ref({ open: false, meta: null, preview: null, loading: false, running: false, result: null, syncAfter: true, err: '' })

const unlisteners = []
let simTimer = null

const fmt = n => Number(n || 0).toLocaleString('en-US')
const fmtH = v => (v == null ? '—' : (Math.round(Number(v) * 100) / 100).toString())
const assets = computed(() => catalog.value.assets || [])
const activeAsset = computed(() => assets.value.find(a => a.id === activeAssetId.value) || assets.value[0] || null)
const tweaks = computed(() => catalog.value.tweaks || {})
const effectiveDefault = computed(() => catalog.value.defaultAssetId || 'paper-sheet-v2')
const defaultAsset = computed(() => assets.value.find(a => a.id === effectiveDefault.value) || null)
const cssDist = computed(() => inv.value?.css || {})
const tplPlans = computed(() => tpl.value.plan?.plans || [])
const invNonSheet = computed(() => inv.value?.nonSheetTypes || [])
const invPending = computed(() => inv.value?.pendingTypesList || [])
const assetLabel = id => (assets.value.find(a => a.id === id) || {}).shortName || id || '—'
function familyLabel(fp) {
  if (!fp || fp === 'other' || fp === 'legacyTweak') return '自定义/旧版 CSS'
  return assetLabel(fp)
}

const filteredDecks = computed(() => {
  const q = deckQuery.value.trim().toLowerCase()
  if (!q) return deckList.value
  return deckList.value.filter(d => d.full.toLowerCase().includes(q))
})
const selectedDeckCount = computed(() => selectedDecks.value.size)

const scopePayload = computed(() => {
  if (scopeMode.value === 'all') return { mode: 'all', deckIds: [], deckNames: [], includeEmptyTypes: true }
  const deckIds = []
  const deckNames = []
  for (const key of selectedDecks.value) {
    if (key.startsWith('d')) deckIds.push(Number(key.slice(1)))
    else if (key.startsWith('v:')) deckNames.push(key.slice(2))
  }
  return { mode: 'decks', deckIds, deckNames, includeEmptyTypes: false }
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

const confirmSim = computed(() => applyCtx.value?.sim || null)
const canApply = computed(() => {
  const s = confirmSim.value
  if (!s || s.emptyScope || s.changeTypes <= 0) return false
  if (s.templateRisk?.typeCount > 0 && !riskChecked.value) return false
  return true
})

// 一键替换主按钮是否可用 / 全库是否已一致
const quickReady = computed(() => {
  const s = quickSim.value
  return !!s && !quickSimErr.value && !s.emptyScope && s.changeTypes > 0 && !quickSimLoading.value && !loading.value && !applying.value
})
const quickClean = computed(() => {
  const s = quickSim.value
  return !!s && !quickSimErr.value && !s.emptyScope && s.changeTypes <= 0
})

// 历史兼容层 / 历史模板联动 / 历史笔记扫描（一键替换增强）
const quickCompat = computed(() => quickSim.value?.compat?.setting || catalog.value?.compat || null)
const compatOn = computed(() => quickCompat.value?.enabled !== false)
const histTpl = computed(() => quickSim.value?.legacyTemplates || null)
const histTplEligible = computed(() => (histTpl.value?.eligibleEmpty || 0) + (histTpl.value?.withNotesEligible || 0))
const histLegacy = computed(() => quickSim.value?.legacy || legacyScan.value || null)
const driftReasonText = computed(() => {
  const r = quickSim.value?.driftReasons
  if (!r) return ''
  const parts = []
  if (r.oldDerived?.typeCount) parts.push(`${fmt(r.oldDerived.typeCount)} 个类型为旧派生样式（旧基础 + 旧微调，${fmt(r.oldDerived.noteCount)} 条笔记）`)
  if (r.tweakDiff?.typeCount) parts.push(`${fmt(r.tweakDiff.typeCount)} 个类型为旧口径样式（未含历史兼容层或微调不同，${fmt(r.tweakDiff.noteCount)} 条笔记）`)
  if (r.other?.typeCount) parts.push(`${fmt(r.other.typeCount)} 个类型为其它 CSS（${fmt(r.other.noteCount)} 条笔记）`)
  return parts.join('；')
})
const legacyStatRows = computed(() => {
  const p = histLegacy.value?.patterns
  if (!p) return []
  return [
    { k: 'bConflict', label: '.b 类名冲突（题/答正文被误伤）', n: p.bConflict },
    { k: 'mnappLinks', label: '来源链接 marginnote3app://', n: p.mnappLinks },
    { k: 'inlineFontSize', label: '内联字号', n: p.inlineFontSize },
    { k: 'inlineColor', label: '内联颜色', n: p.inlineColor },
    { k: 'inlineBg', label: '内联背景（夜间白块）', n: p.inlineBg },
    { k: 'oldContainer', label: '旧容器 / class', n: p.oldContainer },
    { k: 'fontTag', label: '<font> 标签', n: p.fontTag },
    { k: 'imgClassC', label: '思维导图 img.c', n: p.imgClassC },
  ]
})

const savedSparseParams = assetId => {
  const t = tweaks.value[assetId]
  return t && t.params ? t.params : {}
}
const savedKindParams = assetId => {
  const t = tweaks.value[assetId]
  return t && t.kindParams ? t.kindParams : {}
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
    loadQuickDeleteStatus()
    deckTree.value = tree || []
    deckList.value = flatten(tree || [])
    if (!activeAssetId.value) activeAssetId.value = effectiveDefault.value
    // 各面板数据彼此独立，并发请求共享后端单飞快照缓存，避免串行等待与重复整库复制。
    await Promise.all([
      loadInventory(),
      loadAltBase(),
      refreshSim(),
      refreshQuickSim(),
      refreshSample(),
      loadTemplateData(),
    ])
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

async function loadQuickDeleteStatus() {
  quickDeletePlug.value.loading = true
  quickDeletePlug.value.err = ''
  try {
    quickDeletePlug.value.data = await invoke('style_quick_delete_status')
  } catch (e) {
    quickDeletePlug.value.err = String(e)
  } finally {
    quickDeletePlug.value.loading = false
  }
}

async function installQuickDeleteAddon(silent = false) {
  if (quickDeletePlug.value.installing) return false
  quickDeletePlug.value.installing = true
  quickDeletePlug.value.err = ''
  try {
    const r = await invoke('style_quick_delete_install')
    quickDeletePlug.value.data = r
    if (!silent) message.success(r?.message || '配套插件已安装，请重启 Anki 后生效')
    return true
  } catch (e) {
    quickDeletePlug.value.err = String(e)
    if (!silent) message.error(String(e))
    return false
  } finally {
    quickDeletePlug.value.installing = false
  }
}

// 变更后统一刷新：catalog/盘点/备份 + 一键替换汇总 + 自定义模拟与样卡
async function refreshAllData() {
  await refreshInventoryAndBackups()
  await Promise.all([refreshQuickSim(), refreshSim(), refreshSample(), loadTemplateData()])
  loadQuickDeleteStatus()
}

// 一键替换汇总：始终针对「默认样式 + 已保存微调 + 全库」，与 activeAsset / 范围选择无关
async function refreshQuickSim() {
  const assetId = effectiveDefault.value
  if (!assetId) return
  const seq = ++quickSimSeq
  quickSimLoading.value = true
  quickSimErr.value = ''
  try {
    const r = await invoke('style_simulate', {
      assetId,
      params: null,
      scope: ALL_SCOPE,
    })
    if (seq !== quickSimSeq) return
    quickSim.value = r
  } catch (e) {
    if (seq !== quickSimSeq) return
    quickSimErr.value = String(e)
    quickSim.value = null
  } finally {
    if (seq === quickSimSeq) quickSimLoading.value = false
  }
}

function scheduleSim() {
  clearTimeout(simTimer)
  simTimer = setTimeout(() => { refreshSim() }, 220)
}

async function refreshSim() {
  if (!activeAssetId.value) return
  // 立即执行时清掉尚未触发的防抖定时器，防止紧接着再发一次重复请求
  if (simTimer) {
    clearTimeout(simTimer)
    simTimer = null
  }
  const seq = ++simSeq
  simLoading.value = true
  simErr.value = ''
  try {
    const r = await invoke('style_simulate', {
      assetId: activeAssetId.value,
      params: null,
      scope: scopePayload.value,
    })
    if (seq !== simSeq) return
    sim.value = r
  } catch (e) {
    if (seq !== simSeq) return
    simErr.value = String(e)
    sim.value = null
  } finally {
    if (seq === simSeq) simLoading.value = false
  }
}

// ---------------- 工作台真实笔记按题型预览 ----------------
const KIND_OPTS = [
  { id: 'qa', label: '问答' },
  { id: 'mcq', label: '单选' },
  { id: 'judge', label: '判断' },
  { id: 'cloze', label: '填空' },
  { id: 'code', label: '代码' },
  { id: 'rich', label: '综合' },
]
const kindLabelMap = Object.fromEntries(KIND_OPTS.map(k => [k.id, k.label]))
const realKind = ref('qa')
const realKindSamples = ref({})
const realKindLoading = ref(false)
const realKindErr = ref('')
const realSeen = ref({}) // 每种题型最近抽过的 cardId，换一张时排除
let realReqSeq = 0

async function loadRealKind(kind, reshuffle = false) {
  if (!kind) return
  if (!reshuffle && realKindSamples.value[kind]) return // 已有缓存直接秒切
  const seq = ++realReqSeq
  realKindLoading.value = true
  realKindErr.value = ''
  const excludeIds = reshuffle ? (realSeen.value[kind] || []) : []
  try {
    const r = await invoke('style_kind_card_samples', { kind, excludeIds })
    if (seq !== realReqSeq) return
    const s = r?.samples?.[kind] || null
    if (s) {
      realKindSamples.value = { ...realKindSamples.value, [kind]: s }
      const prevSeen = realSeen.value[kind] || []
      realSeen.value = { ...realSeen.value, [kind]: [...prevSeen, s.cardId].slice(-30) }
    } else {
      realKindErr.value = `库内暂未抽到「${kindLabelMap[kind] || kind}」题型的真实卡片`
    }
  } catch (e) {
    if (seq !== realReqSeq) return
    realKindErr.value = String(e)
  } finally {
    if (seq === realReqSeq) realKindLoading.value = false
  }
}

async function refreshSample() {
  await loadRealKind(realKind.value, true)
}

function pickAsset(id) {
  if (activeAssetId.value === id) return
  activeAssetId.value = id
}

watch(activeAssetId, async () => { await refreshSim() })
watch(effectiveDefault, () => { refreshQuickSim() })
watch([scopeMode, selectedDecks], scheduleSim)
// 切换范围模式不再清空已勾选牌组（切回「指定牌组」时保留选择），payload 已按模式忽略牌组
watch(realKind, k => {
  if (previewTab.value === 'real') loadRealKind(k, false)
})

// ---------------------------------------------------------------- 样式库操作

async function setDefault(id) {
  try {
    await invoke('style_set_default_asset', { assetId: id })
    catalog.value = { ...catalog.value, defaultAssetId: id }
    message.success('已设为默认样式（尚未写入 Anki，执行替换后生效）')
    await refreshQuickSim()
  } catch (e) { message.error(String(e)) }
}

// ---------------------------------------------------------------- 导航与快捷操作

const scopeBoxEl = ref(null)
const previewBoxEl = ref(null)

function scrollToEl(elRef) {
  nextTick(() => {
    const el = elRef.value
    if (el) el.scrollIntoView({ behavior: 'smooth', block: 'start' })
  })
}

function goMaint(sub) {
  maintTab.value = sub
  styleTab.value = 'maint'
  if (sub === 'skill') loadSkillStatus()
}

function openQuickPreview() {
  if (effectiveDefault.value) pickAsset(effectiveDefault.value)
  scopeMode.value = 'all'
  styleTab.value = 'work'
  previewTab.value = 'real'
  scrollToEl(previewBoxEl)
}
function openQuickScope() {
  styleTab.value = 'work'
  scopeMode.value = 'decks'
  scrollToEl(scopeBoxEl)
}
function openQuickTweak() { if (defaultAsset.value) openTweak(defaultAsset.value) }
function goBackups() { goMaint('bak') }
function goLibrary() { styleTab.value = 'lib' }
function goWorkWithAsset(id) {
  if (id) pickAsset(id)
  styleTab.value = 'work'
  scrollToEl(previewBoxEl)
}
function retryQuickSim() { refreshQuickSim() }

// ---------------- 微调摘要胶囊（替代长参数串） ----------------
function tweakBrief(assetId) {
  const t = tweaks.value[assetId]
  if (!t) return { globalCount: 0, kinds: [], customized: false }
  const globalCount = Object.keys(t.params || {}).length
  const kinds = Object.entries(t.kindParams || {})
    .filter(([, m]) => m && Object.keys(m).length)
    .map(([id, m]) => ({ id, label: kindLabelMap[id] || id, count: Object.keys(m).length }))
  return { globalCount, kinds, customized: globalCount > 0 || kinds.length > 0 }
}

// ---------------- 样式库实时缩略预览 ----------------
const libCss = ref({})
const libCssLoading = ref(false)
const libPreviewKind = ref('qa')
const libPreviewScale = 0.66
let libCssSeq = 0

async function loadLibraryCss(force = false) {
  if (libCssLoading.value) return
  if (!force && Object.keys(libCss.value).length >= assets.value.length && assets.value.length > 0) return
  const seq = ++libCssSeq
  libCssLoading.value = true
  try {
    const list = await Promise.all(assets.value.map(async a => {
      try {
        const r = await invoke('style_read_css', {
          assetId: a.id,
          params: savedSparseParams(a.id),
          kindParams: savedKindParams(a.id),
        })
        return [a.id, r?.css || '']
      } catch (_) { return [a.id, ''] }
    }))
    if (seq !== libCssSeq) return
    libCss.value = Object.fromEntries(list)
  } finally {
    if (seq === libCssSeq) libCssLoading.value = false
  }
}
const libMockSample = computed(() => STYLE_SAMPLE_MAP[libPreviewKind.value] || STYLE_SAMPLES[0])
watch(styleTab, v => {
  if (v === 'lib') loadLibraryCss()
})
watch([styleTab, maintTab], ([st, mt]) => {
  if (st === 'maint' && mt === 'skill' && !skillPub.value.loading) loadSkillStatus()
})

// ---------------- 工作台预览计算与自适应缩放 ----------------
const curRealSample = computed(() => realKindSamples.value[realKind.value] || null)
const realKindMeta = computed(() => KIND_OPTS.find(k => k.id === realKind.value) || KIND_OPTS[0])

function wrapRealBody(raw, kind, tagged, side, addDeleteBtn) {
  const clean = stripStyles(raw || '')
  let body = clean
  if (!tagged && side !== 'question') body = `<div class="type-${kind}">${clean}</div>`
  if (addDeleteBtn && side === 'answer') body = `${body}\n${DEL_BTN_PREVIEW}`
  return body
}

const curRealBody = computed(() => {
  const s = curRealSample.value
  if (!s) return ''
  const raw = realSide.value === 'question' ? s.question : s.answer
  return wrapRealBody(raw || s.answer, realKind.value, s.tagged !== false, realSide.value, !!sim.value?.deleteButtonOn)
})
// 替换前保留真实卡片原样 HTML（若库内已注入按钮则保留展示），替换后按需追加按钮预览
const curRealRawBody = computed(() => {
  const s = curRealSample.value
  if (!s) return ''
  const raw = realSide.value === 'question' ? s.question : s.answer
  return wrapRealBody(raw || s.answer, realKind.value, s.tagged !== false, realSide.value, false)
})
const realViewFallbackMock = computed(() => !curRealSample.value && !realKindLoading.value)
const mockFallbackSample = computed(() => STYLE_SAMPLE_MAP[realKind.value] || STYLE_SAMPLES[0])
const mockFallbackBeforeCss = computed(() => sim.value?.currentFamilyCss || baseCssCache.value['paper-sheet-compact-v1'] || '')
function deckShortName(key) {
  const d = deckList.value.find(x => x.key === key)
  return d ? d.name : String(key)
}
const curRealBeforeCss = computed(() => curRealSample.value?.beforeCss || sim.value?.currentFamilyCss || '')
const curRealAfterCss = computed(() => sim.value?.targetCss || curRealSample.value?.css || '')
const curRealDeckTitle = computed(() => {
  const s = curRealSample.value
  if (!s) return 'Anki'
  return String(s.deckName || s.notetype || 'Anki').split('::').pop() || 'Anki'
})

const stageEl = ref(null)
const stageW = ref(0)
let stageRo = null

const pairScale = computed(() => {
  const avail = pairLayout.value === 'col'
    ? (stageW.value > 40 ? stageW.value - 24 : 640)
    : (stageW.value > 40 ? (stageW.value - 44) / 2 : 420)
  const s = avail / previewWidth.value
  return Math.max(0.3, Math.min(1, Math.round(s * 1000) / 1000))
})
const pairFrameHeight = computed(() => (previewWidth.value >= 700 ? 600 : 600))

function setupStageRo() {
  if (stageRo) { stageRo.disconnect(); stageRo = null }
  nextTick(() => {
    const el = stageEl.value
    if (!el || typeof ResizeObserver === 'undefined') return
    stageRo = new ResizeObserver(entries => {
      for (const en of entries) {
        const w = en.contentRect.width
        if (w > 40) stageW.value = w
      }
    })
    stageRo.observe(el)
  })
}
watch([styleTab, previewTab, mockType, pairLayout], () => setupStageRo())

// ---------------- 模板预览懒挂载（避免一次渲染上百个 iframe） ----------------
const openPlanMids = ref(new Set())
function togglePlanPreview(mid) {
  const s = new Set(openPlanMids.value)
  if (s.has(mid)) s.delete(mid)
  else s.add(mid)
  openPlanMids.value = s
}

const isDefaultTarget = computed(() => !!activeAssetId.value && activeAssetId.value === effectiveDefault.value)
const isQuickMode = computed(() => isDefaultTarget.value && scopeMode.value === 'all')
const nonSheetTotal = computed(() => (quickSim.value?.templateRisk?.typeCount || 0) + (quickSim.value?.alreadyNonSheet?.typeCount || 0))
const customTweakCount = computed(() => Object.values(tweaks.value || {}).filter(t => t?.customized).length)

function handleWorkbenchApply() {
  if (isQuickMode.value) openQuickConfirm()
  else openConfirm()
}

const cssBreakdown = computed(() => {
  const c = cssDist.value || {}
  const rows = [
    { k: 'paper-sheet-v2', label: '全端阅读 v2', n: c['paper-sheet-v2']?.typeCount || 0, cls: 'seg-b1' },
    { k: 'paper-sheet-compact-v1', label: '紧凑 v1', n: c['paper-sheet-compact-v1']?.typeCount || 0, cls: 'seg-b2' },
    { k: 'paper-sheet-standard', label: '标准版', n: c['paper-sheet-standard']?.typeCount || 0, cls: 'seg-b3' },
    { k: 'legacyTweak', label: '旧微调', n: c.legacyTweak?.typeCount || 0, cls: 'seg-b4' },
    { k: 'other', label: '其它/自定义', n: c.other?.typeCount || 0, cls: 'seg-b5' },
  ].filter(r => r.n > 0)
  const sum = rows.reduce((a, r) => a + r.n, 0) || 1
  return rows.map(r => ({ ...r, pct: (r.n / sum) * 100 }))
})

function selectFilteredDecks() {
  const s = new Set(selectedDecks.value)
  for (const d of filteredDecks.value) s.add(d.key)
  selectedDecks.value = s
}

// 历史兼容层开关：只改设置（不写库），随后重新核对全库
async function toggleCompat(ev) {
  if (compatBusy.value) return
  const enabled = ev.target.checked
  compatBusy.value = true
  try {
    const r = await invoke('style_compat_set', { enabled })
    catalog.value = { ...catalog.value, compat: r }
    message.success(enabled ? '已开启历史兼容层（随下次一键替换写入有效样式）' : '已关闭历史兼容层（下次一键替换不再追加）')
    await refreshAllData()
    loadLegacyScan()
  } catch (e) {
    ev.target.checked = !enabled
    message.error(String(e))
  } finally { compatBusy.value = false }
}
async function loadLegacyScan() {
  try { legacyScan.value = await invoke('style_legacy_scan') } catch (_) { legacyScan.value = null }
}
async function loadLegacySample() {
  if (legacySampleLoading.value) return
  legacySampleLoading.value = true
  try {
    legacySample.value = await invoke('style_real_card_sample', { assetId: effectiveDefault.value, params: null, notetype: 'MarginNote3New' })
  } catch (e) { message.error(String(e)) } finally { legacySampleLoading.value = false }
}
const legacyBeforeDoc = computed(() => (legacySample.value ? buildPreviewDoc(legacySample.value.beforeCss || '', stripStyles(legacySample.value.answer)) : ''))
const legacyAfterDoc = computed(() => (legacySample.value ? buildPreviewDoc(legacySample.value.css || '', stripStyles(legacySample.value.answerAfter || legacySample.value.answer)) : ''))

// ---------------------------------------------------------------- 微调（弹窗在 components/TweakModal.vue）

async function openTweak(asset) {
  try {
    const view = await invoke('style_get_tweak', { assetId: asset.id })
    tweak.value = { open: true, assetId: asset.id, asset, view }
  } catch (e) { message.error(String(e)) }
}
function closeTweak() {
  tweak.value = { ...tweak.value, open: false }
}

function onCompatChanged() { refreshAllData(); loadLegacyScan() }
async function onTweakSaved({ view, customized }) {
  const id = tweak.value.assetId
  catalog.value = {
    ...catalog.value,
    tweaks: {
      ...catalog.value.tweaks,
      [id]: {
        params: view.params || {},
        kindParams: view.kindParams || {},
        updatedAt: view.updatedAt,
        customized: !!customized || !!Object.keys(view.kindParams || {}).length,
      },
    },
  }
  tweak.value = { ...tweak.value, open: false }
  libCss.value = {}
  message.success(customized ? '微调已保存（尚未写入 Anki，替换后生效）' : '参数均为默认值，微调已清空')
  await refreshAllData()
  if (styleTab.value === 'lib') loadLibraryCss(true)
}

async function onTweakReset() {
  const id = tweak.value.assetId
  const nextTweaks = { ...catalog.value.tweaks }
  delete nextTweaks[id]
  catalog.value = { ...catalog.value, tweaks: nextTweaks }
  tweak.value = { ...tweak.value, open: false }
  libCss.value = {}
  message.success('已恢复默认参数')
  await refreshAllData()
  if (styleTab.value === 'lib') loadLibraryCss(true)
}

function tweakSummary(assetId) {
  const t = tweaks.value[assetId]
  if (!t || (!t.params && !t.kindParams)) return ''
  const items = (catalog.value.tweakSchema?.groups || []).flatMap(g => g.items || [])
  const map = Object.fromEntries(items.map(i => [i.key, i]))
  const fmtEntries = obj => Object.entries(obj || {}).map(([k, v]) => {
    const it = map[k]
    if (!it) return `${k}=${v}`
    if (it.control === 'select') {
      const o = (it.options || []).find(x => x.value === v)
      return `${it.label}=${o ? o.label : v}`
    }
    if (it.control === 'bool') return `${it.label}=${v ? '开启' : '关闭'}`
    return `${it.label}=${v}${it.unit || ''}`
  }).join(' · ')
  const kindNames = Object.fromEntries((catalog.value.tweakSchema?.kinds || []).map(k => [k.id, k.label]))
  const kindParts = Object.entries(t.kindParams || {})
    .filter(([, m]) => m && Object.keys(m).length)
    .map(([k, m]) => `${kindNames[k] || k} ${Object.keys(m).length} 项`)
  const parts = []
  if (t.params && Object.keys(t.params).length) parts.push(fmtEntries(t.params))
  if (kindParts.length) parts.push(`单题型独立：${kindParts.join(' · ')}`)
  return parts.join('｜')
}

// 默认样式当前已保存的微调摘要（用于一键替换 Hero）
const defaultTweak = computed(() => {
  const id = effectiveDefault.value
  const t = tweaks.value[id]
  const hasGlobal = !!(t && t.params && Object.keys(t.params).length)
  const hasKind = !!(t && t.kindParams && Object.values(t.kindParams).some(m => m && Object.keys(m).length))
  return {
    customized: hasGlobal || hasKind,
    summary: tweakSummary(id),
  }
})
const latestBackup = computed(() => (backupsData.value.backups || [])[0] || null)

// ---------------------------------------------------------------- 预览（手机 iframe）

async function loadAltBase() {
  for (const id of ['paper-sheet-compact-v1', 'paper-sheet-standard']) {
    if (baseCssCache.value[id]) continue
    try {
      const r = await invoke('style_read_css', { assetId: id, params: {} })
      baseCssCache.value = { ...baseCssCache.value, [id]: r.css }
    } catch (_) { /* ignore */ }
  }
}

const realBeforeDoc = computed(() => {
  const s = sample.value
  if (!s) return ''
  return buildPreviewDoc(s.beforeCss || '', stripStyles(s.answer))
})
const realAfterDoc = computed(() => {
  const s = sample.value
  if (!s) return ''
  return buildPreviewDoc(s.css || '', stripStyles(s.answerAfter || s.answer))
})
// 模拟题型「替换后」：若开启了删除按钮，答案末尾追加按钮（与写入模板的按钮一致）
const afterBody = (body) => (sim.value?.deleteButtonOn ? `${body}\n${DEL_BTN_PREVIEW}` : body)

const mockTypes = [...STYLE_SAMPLES.map(s => ({ k: s.id, label: s.label })), { k: 'all', label: '全部题型' }]
const curMockSample = computed(() => STYLE_SAMPLE_MAP[mockType.value] || STYLE_SAMPLES[0])

// 「替换前」基准 CSS：库内当前样式（盘点中占比最大的 paper-sheet CSS）/ 上一代紧凑 v1 / 标准版
const mockBeforeCss = computed(() => {
  if (mockBase.value === 'v1') return baseCssCache.value['paper-sheet-compact-v1'] || ''
  if (mockBase.value === 'standard') return baseCssCache.value['paper-sheet-standard'] || ''
  return sim.value?.currentFamilyCss || baseCssCache.value['paper-sheet-compact-v1'] || ''
})
const mockBaseLabel = computed(() => {
  if (mockBase.value === 'v1') return '上一代紧凑版 v1（回退用）'
  if (mockBase.value === 'standard') return '标准版（宽屏）'
  const s = sim.value
  if (s?.currentFamilyNotes > 0) return `库内当前样式 · ${familyLabel(s.currentFamilyFp)}（${fmt(s.currentFamilyTypes)} 个类型 / ${fmt(s.currentFamilyNotes)} 条笔记）`
  return '库内当前样式'
})
const mockPairScale = computed(() => Math.min(1, 392 / previewWidth.value))
const mockPairHeight = computed(() => (previewWidth.value >= 700 ? 780 : 640))
const mockAllScale = 0.62

// ---------------------------------------------------------------- 执行替换

function openConfirm() {
  const s = sim.value
  if (!s) return
  if (s.emptyScope || s.changeTypes <= 0) {
    message.info('当前范围内的笔记类型已是目标样式，无需替换（可直接设为默认样式）')
    return
  }
  applyCtx.value = { assetId: activeAssetId.value, asset: activeAsset.value, sim: s, scope: scopePayload.value, quick: false }
  riskChecked.value = s.templateRisk?.typeCount === 0
  syncAfter.value = true
  applyErr.value = ''
  showConfirm.value = true
}

// 一键替换：目标恒为「默认样式（含已保存微调）」、范围恒为全库
function openQuickConfirm() {
  const s = quickSim.value
  if (!s || quickSimLoading.value || applying.value) return
  if (s.emptyScope || s.changeTypes <= 0) {
    message.info('全库笔记类型已是默认样式，无需替换')
    return
  }
  applyCtx.value = { assetId: effectiveDefault.value, asset: defaultAsset.value, sim: s, scope: ALL_SCOPE, quick: true }
  riskChecked.value = s.templateRisk?.typeCount === 0
  unifyHistTpl.value = ((s.legacyTemplates?.eligibleEmpty || 0) + (s.legacyTemplates?.withNotesEligible || 0)) > 0
  syncAfter.value = true
  installPluginChecked.value = true
  applyErr.value = ''
  showConfirm.value = true
}

async function doApply() {
  const ctx = applyCtx.value
  if (!canApply.value || applying.value || !ctx) return
  applying.value = true
  applyErr.value = ''
  progress.value = { phase: 'prepare', done: 0, total: ctx.sim.changeTypes, message: '准备执行…' }
  showConfirm.value = false
  const wantInstall = !!ctx.sim.deleteButtonOn && installPluginChecked.value && quickDeleteNeedsInstall.value
  try {
    const res = await invoke('style_apply', {
      req: {
        assetId: ctx.assetId,
        tweak: savedSparseParams(ctx.assetId),
        kindTweaks: savedKindParams(ctx.assetId),
        scope: ctx.scope,
        syncAfter: syncAfter.value,
        allowTemplateRisk: (ctx.sim.templateRisk?.typeCount || 0) > 0,
        compatLayer: null,
        unifyHistoricalTemplates: !!(ctx.quick && unifyHistTpl.value && ((ctx.sim.legacyTemplates?.eligibleEmpty || 0) + (ctx.sim.legacyTemplates?.withNotesEligible || 0) > 0)),
      },
    })
    if (wantInstall) {
      const ok = await installQuickDeleteAddon(true)
      if (ok) {
        const msg = quickDeletePlug.value.data?.message || '配套插件已安装，请重启 Anki 后生效'
        res.defaultNote = `${res.defaultNote || ''} · ${msg}`
        message.info(msg)
      }
    }
    applyResult.value = res
    const verb = ctx.quick ? '已按默认样式替换' : '已替换'
    if (res.written > 0 && res.failed.length === 0) {
      message.success(`${verb} ${res.written} 个笔记类型（${fmt(res.changedNotes)} 条笔记）`)
      emit('changed')
    } else if (res.written > 0) {
      message.warning(`部分完成：成功 ${res.written} 个，失败 ${res.failed.length} 个`)
      emit('changed')
    } else {
      message.info(res.defaultNote || '没有类型需要写入')
    }
    await refreshAllData()
  } catch (e) {
    applyErr.value = String(e)
    message.error(String(e))
  } finally {
    applying.value = false
    progress.value = null
  }
}

// 自动同步被 Anki 编辑窗口挡下或临时失败后，可在结果卡片里重试，无需重新替换样式
async function retryApplySync() {
  if (!applyResult.value || retryingApplySync.value) return
  retryingApplySync.value = true
  try {
    const r = await invoke('anki_sync_now')
    applyResult.value.sync = { ok: true, message: r?.message || 'Anki 同步完成', elapsedMs: r?.elapsed_ms || 0 }
    message.success('Anki 同步完成')
  } catch (e) {
    applyResult.value.sync = { ...(applyResult.value.sync || { elapsedMs: 0 }), ok: false, message: String(e) }
    message.error(String(e))
  } finally {
    retryingApplySync.value = false
  }
}

async function retryTplSync() {
  if (!tpl.value.result || retryingTplSync.value) return
  retryingTplSync.value = true
  try {
    const r = await invoke('anki_sync_now')
    tpl.value.result.sync = { ok: true, message: r?.message || 'Anki 同步完成' }
    message.success('Anki 同步完成')
  } catch (e) {
    tpl.value.result.sync = { ...(tpl.value.result.sync || {}), ok: false, message: String(e) }
    message.error(String(e))
  } finally {
    retryingTplSync.value = false
  }
}

// 确认弹窗里是否开启了“模板风险放行”（与 canApply 同源，按当前确认上下文判断）
const risky = computed(() => (confirmSim.value?.templateRisk?.typeCount || 0) > 0)

const phaseLabel = p => ({
  prepare: '读取快照与核对',
  backup: '保存样式备份',
  templates: '统一历史模板',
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
    await refreshAllData()
  } catch (e) {
    rb.value.err = String(e)
    message.error(String(e))
  } finally {
    rb.value.running = false
    rb.value.progress = null
  }
}

// ---------------------------------------------------------------- 历史模板统一

async function loadTemplateData() {
  tpl.value.loading = true
  tpl.value.err = ''
  try {
    const [plan, bk] = await Promise.all([invoke('style_template_plan'), invoke('style_template_backups')])
    tpl.value.plan = plan
    tpl.value.backups = bk
  } catch (e) {
    tpl.value.err = String(e)
  } finally {
    tpl.value.loading = false
  }
}

async function loadAudit() {
  tpl.value.auditLoading = true
  try {
    tpl.value.audit = await invoke('style_audit')
  } catch (e) { message.error(String(e)) } finally { tpl.value.auditLoading = false }
}

async function doTemplateApply() {
  tpl.value.confirmOpen = false
  tpl.value.running = true
  tpl.value.errApply = ''
  tpl.value.result = null
  try {
    const r = await invoke('style_template_apply', { req: { syncAfter: true, onlyNames: [] } })
    tpl.value.result = r
    if (r.failed?.length || r.verifyMismatch?.length) message.warning(`部分完成：成功 ${r.updatedTypes} / 计划 ${r.plannedTypes}，回读不一致 ${r.verifyMismatch?.length || 0}`)
    else message.success(`已统一 ${r.updatedTypes} 个历史类型模板（${fmt(r.plannedNotes)} 条笔记）`)
    emit('changed')
    await refreshAllData()
  } catch (e) {
    tpl.value.errApply = String(e)
    message.error(String(e))
  } finally {
    tpl.value.running = false
  }
}

async function openTplRollback(meta) {
  tplRb.value = { open: true, meta, preview: null, loading: true, running: false, result: null, syncAfter: true, err: '' }
  try {
    tplRb.value.preview = await invoke('style_template_rollback_preview', { backupId: meta.id })
  } catch (e) { tplRb.value.err = String(e) } finally { tplRb.value.loading = false }
}

async function doTplRollback() {
  if (tplRb.value.running || !tplRb.value.meta) return
  tplRb.value.running = true
  tplRb.value.err = ''
  try {
    const res = await invoke('style_template_rollback', { backupId: tplRb.value.meta.id, syncAfter: tplRb.value.syncAfter })
    tplRb.value.result = res
    if (res.failed?.length || res.verifyMismatch?.length) message.warning(`部分回滚：成功 ${res.restored} 个`)
    else message.success(`已回滚 ${res.restored} 个类型的模板`)
    emit('changed')
    await refreshAllData()
  } catch (e) {
    tplRb.value.err = String(e)
    message.error(String(e))
  } finally {
    tplRb.value.running = false
  }
}

function tplDoc(css, html) {
  return `<!doctype html><html><head><meta charset="utf-8"><style>html,body{margin:0;padding:10px;background:#f3f5f8;font-family:-apple-system,BlinkMacSystemFont,"PingFang SC","Microsoft YaHei",sans-serif}body{display:flex;justify-content:center}.card{width:100%;max-width:390px}${css || ''}</style></head><body><div class="card">${html || ''}</div></body></html>`
}

// ---------------------------------------------------------------- 技能同步发布（仅手动触发）

async function loadSkillStatus() {
  skillPub.value.loading = true
  skillPub.value.err = ''
  try {
    skillPub.value.data = await invoke('style_skill_status')
  } catch (e) {
    skillPub.value.err = String(e)
    skillPub.value.data = null
  } finally {
    skillPub.value.loading = false
  }
}
function openSkillPublishConfirm() {
  const d = skillPub.value.data
  if (!d || d.inSync || skillPublish.value.running) return
  skillPublish.value.err = ''
  skillPublish.value.confirmOpen = true
}
async function confirmSkillPublish() {
  if (skillPublish.value.running) return
  skillPublish.value.confirmOpen = false
  skillPublish.value.running = true
  skillPublish.value.log = []
  skillPublish.value.result = null
  skillPublish.value.err = ''
  try {
    await invoke('style_skill_publish', { req: { push: skillPublish.value.pushRemote } })
  } catch (e) {
    skillPublish.value.running = false
    skillPublish.value.err = String(e)
    message.error(String(e))
  }
}
watch(() => skillPublish.value.running, running => {
  if (!running && skillPub.value.data) loadSkillStatus()
})

// ---------------------------------------------------------------- 生命周期

onMounted(async () => {
  unlisteners.push(await listen('style://progress', e => { progress.value = e.payload }))
  unlisteners.push(await listen('style://rollback-progress', e => { if (rb.value.open) rb.value.progress = e.payload }))
  unlisteners.push(await listen('style://skill-publish-progress', e => {
    const p = e.payload || {}
    if (!p.done) {
      skillPublish.value.log.push(p.line)
      if (skillPublish.value.log.length > 500) skillPublish.value.log.shift()
    } else {
      skillPublish.value.running = false
      skillPublish.value.result = p.result || null
      if (!p.ok) skillPublish.value.err = (p.result && p.result.error) || '发布失败，请查看日志'
    }
  }))
  await init()
  loadLegacyScan()
  setupStageRo()
})
onUnmounted(() => {
  clearTimeout(simTimer)
  if (stageRo) { stageRo.disconnect(); stageRo = null }
  for (const u of unlisteners) { try { u() } catch (_) {} }
})
</script>

<template>
  <div class="styles-page">
    <!-- 页头 -->
    <div class="page-hd">
      <div>
        <h1>笔记样式</h1>
        <div class="desc">挑选样式与微调 · 真机前后对比 · 全库或按牌组替换 · 自动备份与回滚</div>
      </div>
      <div class="right">
        <button
          v-if="styleTab !== 'work'"
          class="btn primary"
          :disabled="!quickReady || applying"
          :title="quickClean ? '全库笔记类型已是默认样式' : '按已设置的默认样式（含已保存微调）替换全库笔记样式'"
          @click="openQuickConfirm"
        >
          {{ applying ? '正在替换…' : (quickClean ? '全库已是默认样式' : (quickSimLoading ? '正在核对全库…' : '一键统一为默认样式')) }}
        </button>
        <button class="btn" :disabled="loading" title="重新读取样式清单、盘点快照与模拟结果（只读，不同步 Anki）" @click="init()">
          {{ loading ? '刷新中…' : '↻ 刷新数据' }}
        </button>
      </div>
    </div>

    <!-- 3 个主分区 -->
    <div class="tabs m-tabs main-tabs" role="tablist" aria-label="笔记样式分区">
      <button role="tab" class="tab" :class="{ on: styleTab === 'work' }" :aria-selected="styleTab === 'work'" @click="styleTab = 'work'">
        替换工作台
        <i v-if="quickSim && !quickClean && !quickSimLoading" class="tab-dot" title="全库存在未统一的类型"></i>
      </button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'lib' }" :aria-selected="styleTab === 'lib'" @click="styleTab = 'lib'">
        样式库
        <span v-if="customTweakCount" class="tab-n">{{ customTweakCount }} 已微调</span>
      </button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'maint' }" :aria-selected="styleTab === 'maint'" @click="styleTab = 'maint'">
        高级与备份
        <span v-if="nonSheetTotal" class="tab-n tab-n-warn" title="模板未统一类型数">{{ nonSheetTotal }}</span>
      </button>
    </div>

    <div v-if="err" class="note danger mb-12"><span>✕</span><span>{{ err }}</span></div>

    <!-- 执行进度（任意 Tab 可见） -->
    <div v-if="applying" class="progress-card shared-progress glass">
      <div class="sub-hd">{{ phaseLabel(progress?.phase) }}</div>
      <div class="bar-wrap"><i :style="{ width: progressPercent + '%' }"></i></div>
      <div class="progress-meta">
        <span>{{ progress?.message || '正在处理…' }}</span>
        <span>{{ progress?.total ? `${progress?.done || 0} / ${progress.total}` : '' }}</span>
      </div>
    </div>
    <div v-if="applyErr" class="note danger mb-12"><span>✕</span><span>{{ applyErr }}</span></div>

    <!-- 执行结果（任意 Tab 可见；主指标 + 折叠技术校验） -->
    <div v-if="applyResult" class="glass card result-card">
      <div class="card-head">
        <h3>替换结果</h3>
        <span class="desc">{{ applyResult.assetName }} · {{ applyResult.scopeLabel }} · {{ applyResult.appliedAt }}</span>
        <div class="right">
          <span class="tag" :class="applyResult.failed.length === 0 ? 'green' : 'warn'">{{ applyResult.failed.length === 0 ? '全部完成' : '部分失败' }}</span>
          <button class="btn small" @click="closeResult">关闭</button>
        </div>
      </div>
      <div class="stats kpi-row result-kpis">
        <div class="stat hi"><div class="k">已写入笔记类型</div><div class="v">{{ fmt(applyResult.written) }} <span class="unit">/ 计划 {{ fmt(applyResult.changed) }} 个</span></div><div class="s">原本已是目标样式跳过 {{ fmt(applyResult.already) }} 个</div></div>
        <div class="stat"><div class="k">影响笔记</div><div class="v">{{ fmt(applyResult.changedNotes) }}</div><div class="s">条笔记的样式已更新</div></div>
        <div class="stat"><div class="k">回读校验</div><div class="v" :class="applyResult.verifyOk === applyResult.verifyChecked ? 'ok-txt' : 'bad-txt'">{{ applyResult.verifyOk }} / {{ applyResult.verifyChecked }}</div><div class="s">一致 · 耗时 {{ (applyResult.durationMs / 1000).toFixed(1) }}s</div></div>
        <div class="stat"><div class="k">Anki 同步</div><div class="v sm-txt" :class="applyResult.sync && !applyResult.sync.ok ? 'bad-txt' : ''">
          <template v-if="applyResult.sync">{{ applyResult.sync.ok ? '已同步' : '同步未完成' }}</template>
          <template v-else>未触发</template>
        </div><div class="s">{{ applyResult.sync?.message || applyResult.syncSkippedReason || '—' }}</div></div>
      </div>
      <div v-if="applyResult.sync && !applyResult.sync.ok" class="mt-8">
        <button class="btn small primary" :disabled="retryingApplySync" @click="retryApplySync">{{ retryingApplySync ? '正在同步…' : '关闭 Anki 浏览/编辑窗口后重试同步' }}</button>
      </div>
      <div class="result-foot muted-12">
        <span>样式备份：<span class="mono">{{ applyResult.backupId || '—' }}</span></span>
        <span v-if="applyResult.compatEnabled">历史兼容层 v{{ applyResult.compatVersion }} 已写入</span>
        <span v-if="applyResult.unifiedTemplateTypes">联动统一模板 {{ fmt(applyResult.unifiedTemplateTypes) }} 个类型</span>
      </div>
      <details class="tech-fold">
        <summary>详细安全校验与技术参数</summary>
        <div class="tech-body result-grid">
          <div><span class="k">样式备份</span><b class="mono">{{ applyResult.backupId || '—' }}</b></div>
          <div><span class="k">Anki 自带备份</span><b class="mono">{{ applyResult.ankiBackup || (applyResult.ankiBackupError ? '创建失败' : '—') }}</b></div>
          <div><span class="k">scm（未抬升）</span><b :class="applyResult.scmUnchanged ? 'ok-txt' : 'bad-txt'">{{ applyResult.scmBefore }} → {{ applyResult.scmAfter }}</b></div>
          <div><span class="k">notes / cards 行数</span><b :class="applyResult.notesCountUnchanged && applyResult.cardsCountUnchanged ? 'ok-txt' : 'bad-txt'">{{ applyResult.notesCountUnchanged && applyResult.cardsCountUnchanged ? '未变化' : '发生变化' }}</b></div>
          <div v-if="applyResult.templateWritten"><span class="k">删除按钮模板</span><b>已更新 {{ fmt(applyResult.templateWritten || 0) }} 个 · 备份 {{ applyResult.templateBackupId || '—' }}</b></div>
          <div v-if="applyResult.legacy"><span class="k">历史笔记修复命中</span><b>{{ fmt(applyResult.legacy.affectedNotes) }} / {{ fmt(applyResult.legacy.scannedNotes) }} 条</b></div>
          <div class="span-all"><span class="k">默认样式说明</span><b>{{ applyResult.defaultNote }}</b></div>
        </div>
      </details>
      <div v-if="applyResult.failed?.length" class="note danger mt-8">
        <span>✕</span>
        <div>
          <b>失败类型（{{ applyResult.failed.length }} 个）：</b>
          <div v-for="f in applyResult.failed" :key="f.name" class="small">{{ f.name }} — {{ f.error }}</div>
        </div>
      </div>
      <div v-if="applyResult.verifyMismatch?.length" class="note warn mt-8"><span>!</span><span>回读不一致类型：{{ applyResult.verifyMismatch.join('、') }}</span></div>
      <div v-if="applyResult.compatEnabled" class="mt-8">
        <button class="btn small" :disabled="legacySampleLoading" @click="loadLegacySample">{{ legacySampleLoading ? '抽取中…' : '抽 1 张历史卡（MarginNote3New）看兼容修复效果' }}</button>
        <div v-if="legacySample" class="legacy-sample-pair">
          <div>
            <div class="phone-hd"><span class="tag outline">修复前</span><span class="muted-12">库内现行 CSS</span></div>
            <StylePreviewFrame :css="legacySample.beforeCss || ''" :body="stripStyles(legacySample.answer)" :width="390" :height="420" :scale="0.82" chrome device-title="MarginNote 历史卡" />
          </div>
          <div>
            <div class="phone-hd"><span class="tag green">修复后</span><span class="muted-12">含历史兼容层</span></div>
            <StylePreviewFrame :css="legacySample.css || ''" :body="stripStyles(legacySample.answerAfter || legacySample.answer)" :width="390" :height="420" :scale="0.82" chrome device-title="MarginNote 历史卡" />
          </div>
        </div>
      </div>
    </div>

    <div class="tab-panels">

    <!-- ==================== 1. 替换工作台 ==================== -->
    <div v-show="styleTab === 'work'" class="tab-panel">

      <!-- 当前默认样式与全库健康状态横幅 -->
      <section class="glass card status-hero" :class="{ clean: quickClean && !quickSimLoading, warn: quickSim && !quickClean && !quickSimLoading }">
        <div class="sh-main">
          <div class="sh-eyebrow muted-12">当前默认样式</div>
          <div class="sh-title-row">
            <h2>{{ defaultAsset?.name || effectiveDefault }}</h2>
            <span v-if="defaultAsset?.shortName" class="tag blue">{{ defaultAsset.shortName }}</span>
            <span class="muted-12">{{ inv?.defaultSource === 'user' ? '用户指定' : (inv?.defaultSource ? '清单默认' : '') }}</span>
          </div>

          <div class="sh-verdict">
            <template v-if="quickSimLoading && !quickSim"><span class="v-badge loading">↻</span><span>正在核对全库笔记类型与默认样式的差异…</span></template>
            <template v-else-if="quickSimErr">
              <span class="v-badge err">✕</span><span>全库核对失败：{{ quickSimErr }}</span>
              <button class="btn small" :disabled="quickSimLoading" @click="retryQuickSim">重试</button>
            </template>
            <template v-else-if="quickSim && quickClean">
              <span class="v-badge ok">✓</span><span>全库 <b>{{ fmt(quickSim.selectedTypes) }}</b> 个类型（{{ fmt(quickSim.selectedNotes) }} 条笔记）已与默认样式一致</span>
            </template>
            <template v-else-if="quickSim">
              <span class="v-badge warn">!</span>
              <span>有 <b>{{ fmt(quickSim.changeTypes) }}</b> 个类型（<b>{{ fmt(quickSim.changeNotes) }}</b> 条笔记）未使用当前默认样式</span>
            </template>
            <template v-else><span class="v-badge loading">…</span><span>正在读取全库状态…</span></template>
          </div>

          <!-- 微调与兼容层摘要胶囊（替代整屏参数长串） -->
          <div class="sh-chips">
            <template v-if="defaultTweak.customized">
              <button v-if="tweakBrief(effectiveDefault).globalCount" class="chip-btn" :title="tweakSummary(effectiveDefault)" @click="openQuickTweak">
                全局微调 {{ tweakBrief(effectiveDefault).globalCount }} 项 ✎
              </button>
              <button
                v-for="kb in tweakBrief(effectiveDefault).kinds"
                :key="kb.id"
                class="chip-btn kind"
                title="该题型有独立样式参数，点击打开微调"
                @click="openQuickTweak"
              >{{ kb.label }}独立 {{ kb.count }} 项</button>
            </template>
            <span v-else class="chip-plain">默认参数（未微调）</span>
            <span class="chip-plain" :class="{ off: !compatOn }">历史兼容层 {{ compatOn ? '已开启' : '已关闭' }}</span>
            <button v-if="nonSheetTotal" class="chip-btn warn-chip" @click="goMaint('tpl')">模板未统一 {{ nonSheetTotal }} 类 →</button>
          </div>

          <details v-if="quickSim?.driftDetected" class="drift-fold">
            <summary>为什么有差异？查看漂移原因（上次替换于 {{ quickSim.lastApply?.appliedAt || '—' }}）</summary>
            <div class="drift-body">
              {{ driftReasonText || '部分类型可能被历史导入、外部技能回写或旧微调参数改写。' }}
              <div class="muted-12 mt-4">点击右侧「一键统一为默认样式」即可覆盖回当前默认样式（执行前自动备份）。</div>
            </div>
          </details>
        </div>

        <div class="sh-side">
          <button class="btn primary sh-cta" :disabled="!quickReady || applying" @click="openQuickConfirm">
            {{ applying ? '正在替换…' : (quickClean ? '全库样式已统一 ✓' : (quickSimLoading ? '正在核对全库…' : '一键统一为默认样式')) }}
          </button>
          <div class="sh-side-sub">
            <button class="btn small" :disabled="!defaultAsset" @click="openQuickTweak">微调默认样式</button>
            <button class="btn small" @click="goLibrary">更换样式</button>
          </div>
          <div class="sh-recent muted-12">
            <div v-if="quickSim?.lastApply">上次替换：{{ quickSim.lastApply.appliedAt.slice(5, 16) }}<template v-if="quickSim.lastApply.changedNotes != null">（{{ fmt(quickSim.lastApply.changedNotes) }} 条）</template></div>
            <div v-if="latestBackup">最近备份：{{ String(latestBackup.createdAt || '').slice(5, 16) }} · <a href="javascript:;" class="inline-link" @click.prevent="goBackups">备份与回滚</a></div>
            <div v-else>首次替换将自动创建样式与整库备份</div>
          </div>
        </div>
      </section>

      <!-- 左配置 / 右真机预览 工作区 -->
      <div class="work-grid">
        <aside class="work-config">
          <!-- 步骤 1：目标样式 -->
          <section class="glass card cfg-card">
            <div class="cfg-hd"><span class="step-no">1</span><h3>目标样式</h3><span class="cfg-hint muted-12">点击切换预览</span></div>
            <div class="asset-pick-list">
              <button v-for="a in assets" :key="a.id" type="button" class="ap-item" :class="{ on: a.id === activeAssetId }" @click="pickAsset(a.id)">
                <div class="ap-top">
                  <b>{{ a.shortName || a.name }}</b>
                  <span v-if="a.id === effectiveDefault" class="tag green mini-tag">默认</span>
                  <span v-if="tweaks[a.id]?.customized" class="tag warn mini-tag">已微调</span>
                  <span v-if="a.id === activeAssetId" class="ap-check">✓</span>
                </div>
                <div class="ap-sub">{{ a.summary }}</div>
              </button>
            </div>
            <div class="cfg-foot-row">
              <span class="muted-12">{{ isDefaultTarget ? '目标 = 当前默认样式' : '目标 ≠ 当前默认样式' }}</span>
              <div class="link-group">
                <button class="link-btn" :disabled="!activeAsset" @click="activeAsset && openTweak(activeAsset)">微调</button>
                <button v-if="!isDefaultTarget" class="link-btn primary-txt" @click="setDefault(activeAssetId)">设为默认</button>
              </div>
            </div>
          </section>

          <!-- 步骤 2：替换范围（原位选择，不再跳 Tab） -->
          <section ref="scopeBoxEl" class="glass card cfg-card">
            <div class="cfg-hd"><span class="step-no">2</span><h3>替换范围</h3><span v-if="scopeMode === 'decks' && selectedDeckCount" class="tag blue mini-tag">已选 {{ selectedDeckCount }}</span></div>
            <div class="seg full-seg">
              <button :class="{ on: scopeMode === 'all' }" @click="scopeMode = 'all'">全库（{{ fmt(inv?.totalTypes || 0) }} 类）</button>
              <button :class="{ on: scopeMode === 'decks' }" @click="scopeMode = 'decks'">指定牌组</button>
            </div>
            <div v-if="scopeMode === 'all'" class="scope-brief muted-12">
              覆盖全部 <b>{{ fmt(inv?.totalTypes || 0) }}</b> 个笔记类型（有笔记 {{ fmt(inv?.typesWithNotes || 0) }} 类 · 无笔记历史类型 {{ fmt(inv?.noNoteTypes || 0) }} 类），一并统一 CSS。
            </div>
            <div v-else class="deck-picker">
              <div class="pick-bar">
                <input class="input" v-model="deckQuery" placeholder="搜索牌组名称…" />
                <button class="btn small" :disabled="!selectedDecks.size" @click="selectedDecks = new Set()">清空</button>
              </div>
              <div class="pick-sub-bar muted-12">
                <span>已选 <b>{{ selectedDeckCount }}</b> 个（含子牌组）</span>
                <button v-if="deckQuery.trim() && filteredDecks.length" class="link-btn" @click="selectFilteredDecks">选中全部 {{ filteredDecks.length }} 个匹配项</button>
              </div>
              <div class="deck-list slim">
                <div
                  v-for="d in filteredDecks.slice(0, 200)"
                  :key="d.key"
                  class="deck-row"
                  :class="{ on: selectedDecks.has(d.key) }"
                  :style="{ paddingLeft: (10 + Math.min(d.depth, 4) * 14) + 'px' }"
                  :title="d.full"
                  @click="toggleDeck(d.key)"
                >
                  <span class="chk" :class="{ on: selectedDecks.has(d.key) }"></span>
                  <span class="deck-nm">{{ d.name }}</span>
                  <span class="deck-cnt">{{ fmt(d.total) }}</span>
                </div>
                <div v-if="filteredDecks.length > 200" class="muted-12" style="padding:6px 10px">匹配较多，仅显示前 200 个，请搜索缩小范围</div>
                <div v-if="!filteredDecks.length" class="empty">没有匹配的牌组</div>
              </div>
              <div v-if="selectedDecks.size" class="picked-chips">
                <span v-for="k in [...selectedDecks].slice(0, 10)" :key="k" class="chip" title="点击移除" @click="toggleDeck(k)">{{ deckShortName(k) }} ✕</span>
                <span v-if="selectedDecks.size > 10" class="muted-12">等 {{ selectedDecks.size }} 个</span>
              </div>
              <div class="scope-note muted-12">范围 = 选中牌组（含子牌组）的卡片；凡在范围内有笔记的类型会整型替换。</div>
            </div>
          </section>

          <!-- 步骤 3：历史兼容与修复 -->
          <section class="glass card cfg-card">
            <div class="cfg-hd"><span class="step-no">3</span><h3>兼容与修复</h3></div>
            <label class="switch-row">
              <input type="checkbox" :checked="compatOn" :disabled="compatBusy || quickSimLoading" @change="toggleCompat" />
              <div>
                <b>历史兼容层 v{{ quickCompat?.version || 1 }}</b>
                <div class="muted-12">修复旧笔记内联字号/颜色、夜间白块与 .b 冲突</div>
              </div>
            </label>
            <div v-if="histLegacy && histLegacy.affectedNotes > 0" class="fix-brief">
              <div>可顺带修复 <b>{{ fmt(histLegacy.affectedNotes) }}</b> 条历史笔记 <span class="muted-12">（{{ compatOn ? '已纳入本次替换' : '兼容层关闭中，本次不生效' }}）</span></div>
              <details class="inline-fold">
                <summary>查看命中形态明细</summary>
                <div class="fix-detail-list">
                  <div v-for="r in legacyStatRows" :key="r.k"><span>{{ r.label }}</span><b>{{ fmt(r.n) }}</b></div>
                </div>
                <div class="muted-12 mt-4">含 cloze 标记 {{ fmt(histLegacy.clozeNotes || 0) }} 条仅统计、保留模板原文；题答同文不在修复范围。</div>
              </details>
            </div>
            <div v-if="quickSim && quickSim.alreadyNonSheet?.typeCount > 0" class="note warn small-note">
              <span>!</span>
              <div>{{ fmt(quickSim.alreadyNonSheet.typeCount) }} 个类型 CSS 已一致但模板不含 sheet。<button class="link-btn" @click="goMaint('tpl')">去统一模板 →</button></div>
            </div>
            <div v-if="quickSim?.deleteButtonOn" class="note small-note" :class="quickDeleteInstalled ? 'info' : 'warn'">
              <span>🗑</span>
              <div>
                已开启「删除此卡」按钮（将更新 {{ fmt(quickSim.templateChangeTypes || 0) }} 个类型模板）。
                <template v-if="!quickDeleteInstalled">
                  <div class="muted-12">需安装配套 Anki 插件按钮才能点击生效：</div>
                  <div class="mt-4">
                    <button class="btn small primary" :disabled="quickDeletePlug.installing" @click="installQuickDeleteAddon()">{{ quickDeletePlug.installing ? '安装中…' : '安装配套插件' }}</button>
                  </div>
                  <div v-if="quickDeletePlug.err" class="small bad-txt">{{ quickDeletePlug.err }}</div>
                </template>
                <div v-else class="muted-12">配套插件 v{{ quickDeletePlug.data?.version || '—' }} 已就绪</div>
              </div>
            </div>
          </section>
        </aside>

        <!-- 右栏：效果预览 + 模拟执行 -->
        <section ref="previewBoxEl" class="glass card work-preview">
          <div class="wp-hd">
            <div>
              <h3>替换前后对比</h3>
              <div class="muted-12 wp-sub">目标 <b>{{ activeAsset?.shortName || activeAssetId }}</b><template v-if="sim?.tweakOverridden">（含微调与单题型参数）</template> · 范围 <b>{{ sim?.scopeLabel || '—' }}</b></div>
            </div>
            <div class="right wp-tools">
              <div class="seg">
                <button :class="{ on: previewTab === 'real' }" @click="previewTab = 'real'">真实笔记</button>
                <button :class="{ on: previewTab === 'mock' }" @click="previewTab = 'mock'">模拟样卡</button>
              </div>
              <div class="seg">
                <button :class="{ on: previewWidth === 390 }" @click="previewWidth = 390">手机 390</button>
                <button :class="{ on: previewWidth === 768 }" @click="previewWidth = 768">桌面 768</button>
              </div>
              <div class="seg">
                <button :class="{ on: pairLayout === 'row' }" title="左右并排对比" @click="pairLayout = 'row'">并排</button>
                <button :class="{ on: pairLayout === 'col' }" title="上下排列对比" @click="pairLayout = 'col'">上下</button>
              </div>
              <label class="tool-check" title="显示手机状态栏与底部横条外框"><input type="checkbox" v-model="showChrome" />外框</label>
              <button class="btn small" :class="{ 'night-on': previewNight }" @click="previewNight = !previewNight">{{ previewNight ? '🌙 夜间' : '☀️ 日间' }}</button>
            </div>
          </div>

          <!-- 预览二级工具条 -->
          <div class="wp-subbar">
            <template v-if="previewTab === 'real'">
              <div class="kind-pills">
                <button v-for="k in KIND_OPTS" :key="k.id" class="kind-pill" :class="{ on: realKind === k.id }" @click="realKind = k.id">{{ k.label }}</button>
              </div>
              <div class="subbar-right">
                <div class="seg mini-seg">
                  <button :class="{ on: realSide === 'answer' }" @click="realSide = 'answer'">题 + 答</button>
                  <button :class="{ on: realSide === 'question' }" @click="realSide = 'question'">仅题面</button>
                </div>
                <button class="btn small" :disabled="realKindLoading" @click="refreshSample()">{{ realKindLoading ? '抽样中…' : '换一张' }}</button>
              </div>
            </template>
            <template v-else>
              <div class="kind-pills">
                <button v-for="t in mockTypes" :key="t.k" class="kind-pill" :class="{ on: mockType === t.k }" @click="mockType = t.k">{{ t.label }}</button>
              </div>
              <div class="subbar-right">
                <label class="opt-l">基准
                  <select class="sel" v-model="mockBase">
                    <option value="current">库内当前样式</option>
                    <option value="v1">紧凑版 v1</option>
                    <option value="standard">标准版</option>
                  </select>
                </label>
              </div>
            </template>
          </div>

          <div class="sample-caption muted-12">
            <template v-if="previewTab === 'real' && curRealSample">
              <span class="tag green mini-tag">Anki 真实笔记</span>
              <span class="cap-ellipsis">{{ curRealSample.notetype }} · {{ curRealSample.deckName || '—' }}（卡片 #{{ curRealSample.cardId }}）</span>
              <span v-if="realKindLoading" class="tag outline mini-tag">换抽中…</span>
              <span v-if="!curRealSample.tagged && realSide === 'answer'" class="tag warn mini-tag">回退样本已按题型作用域标记</span>
            </template>
            <template v-else-if="previewTab === 'real'">
              <span>{{ realKindLoading ? `正在从 Anki 抽取「${realKindMeta.label}」真实笔记…` : `暂未抽到该题型真实笔记${realKindErr ? '：' + realKindErr : ''}，暂用同题型样卡展示` }}</span>
            </template>
            <template v-else>
              <span>{{ mockType === 'all' ? '6 类题型缩略总览（手机 390 视口）' : curMockSample.highlights.join(' · ') }}</span>
            </template>
          </div>

          <!-- 预览舞台 -->
          <div ref="stageEl" class="preview-stage" :class="{ night: previewNight }">
            <template v-if="previewTab === 'mock' && mockType === 'all'">
              <div class="all-grid">
                <div v-for="s in STYLE_SAMPLES" :key="s.id" class="all-row">
                  <div class="all-lbl"><b>{{ s.label }}</b><span class="muted-12">{{ s.highlights.join(' · ') }}</span></div>
                  <div class="all-frames">
                    <div class="af"><span class="tag outline mini-tag">替换前</span><StylePreviewFrame :css="mockBeforeCss" :body="s.body" :width="390" :height="480" :scale="0.62" :night="previewNight" :chrome="showChrome" /></div>
                    <div class="af"><span class="tag green mini-tag">替换后</span><StylePreviewFrame :css="sim?.targetCss || ''" :body="afterBody(s.body)" :width="390" :height="480" :scale="0.62" :night="previewNight" :chrome="showChrome" /></div>
                  </div>
                </div>
              </div>
            </template>
            <template v-else>
              <div class="pair-wrap" :class="{ col: pairLayout === 'col' }">
                <div class="frame-col">
                  <div class="frame-hd"><span class="tag outline">替换前</span><span class="muted-12 frame-hd-note">{{ previewTab === 'real' && !realViewFallbackMock ? '库内现行样式' : '库内当前/基准样式' }}</span></div>
                  <StylePreviewFrame
                    :css="previewTab === 'real' && !realViewFallbackMock ? curRealBeforeCss : (previewTab === 'real' ? mockFallbackBeforeCss : mockBeforeCss)"
                    :body="previewTab === 'real' ? (realViewFallbackMock ? mockFallbackSample.body : curRealRawBody) : (mockType === 'all' ? mockFallbackSample.body : curMockSample.body)"
                    :width="previewWidth"
                    :height="pairFrameHeight"
                    :scale="pairScale"
                    :night="previewNight"
                    :chrome="showChrome"
                    device-title="Anki 手机端"
                  />
                </div>
                <div class="frame-col">
                  <div class="frame-hd"><span class="tag green">替换后</span><span class="muted-12 frame-hd-note">{{ activeAsset?.shortName || activeAssetId }}</span></div>
                  <StylePreviewFrame
                    :css="previewTab === 'real' && !realViewFallbackMock ? curRealAfterCss : (sim?.targetCss || '')"
                    :body="previewTab === 'real' ? (realViewFallbackMock ? afterBody(mockFallbackSample.body) : curRealBody) : afterBody(mockType === 'all' ? mockFallbackSample.body : curMockSample.body)"
                    :width="previewWidth"
                    :height="pairFrameHeight"
                    :scale="pairScale"
                    :night="previewNight"
                    :chrome="showChrome"
                    device-title="Anki 手机端"
                  />
                </div>
              </div>
            </template>
            <div v-if="simLoading" class="stage-loading-tag muted-12">模拟数据更新中…</div>
          </div>

          <!-- 模拟影响摘要与风险条 -->
          <div class="sim-summary">
            <div v-if="sim" class="ss-numbers">
              <div class="ss-item"><span class="muted-12">将替换</span><b class="hl">{{ fmt(sim.changeTypes) }}</b><span class="ss-unit">个类型</span><em>{{ fmt(sim.changeNotes) }} 条笔记</em></div>
              <div class="ss-divider"></div>
              <div class="ss-item"><span class="muted-12">已一致跳过</span><b>{{ fmt(sim.alreadyTypes) }}</b><span class="ss-unit">个类型</span><em>{{ fmt(sim.alreadyNotes) }} 条笔记</em></div>
              <div class="ss-divider"></div>
              <div class="ss-item" :class="{ warn: (sim.templateRisk?.typeCount || 0) > 0 }"><span class="muted-12">模板无 sheet</span><b>{{ fmt(sim.templateRisk?.typeCount || 0) }}</b><span class="ss-unit">个类型</span><em>{{ fmt(sim.templateRisk?.noteCount || 0) }} 条笔记</em></div>
            </div>
            <div v-else class="muted-12">{{ simLoading ? '正在计算范围影响…' : '选择样式与范围后自动模拟' }}</div>
            <div v-if="simErr" class="note danger small-note mt-8"><span>✕</span><span>{{ simErr }}</span></div>
            <div v-if="sim?.emptyScope" class="note warn small-note mt-8"><span>!</span><span>当前范围内没有任何带笔记的笔记类型，无法替换。</span></div>
            <div v-if="(sim?.templateRisk?.typeCount || 0) > 0" class="note warn small-note mt-8">
              <span>!</span>
              <div>以下 {{ sim.templateRisk.typeCount }} 个类型模板不含 <code>&lt;div class="sheet"&gt;</code>，替换后仅统一 CSS、不呈现双卡版式（确认时需勾选知悉）：{{ sim.templateRisk.typeNames?.join('、') }}<template v-if="sim.templateRisk.typeCount > (sim.templateRisk.typeNames?.length || 0)"> 等</template></div>
            </div>
            <div v-if="(sim?.crossDeck?.typeCount || 0) > 0" class="note warn small-note mt-8">
              <span>⇄</span>
              <span><b>跨牌组连带：</b>{{ sim.crossDeck.typeCount }} 个类型在范围外牌组还有 {{ fmt(sim.crossDeck.outsideNotes) }} 条笔记（{{ fmt(sim.crossDeck.outsideCards) }} 张卡片）会随整型替换一并变化。</span>
            </div>
            <div v-if="(sim?.nonPaperTypes || 0) > 0" class="muted-12 mt-4">含 {{ fmt(sim.nonPaperTypes) }} 个非 paper-sheet 家族类型（{{ fmt(sim.nonPaperNotes) }} 条笔记），将一并统一为目标 CSS。</div>
          </div>

          <!-- 执行条 -->
          <div class="exec-bar">
            <div class="exec-info">
              <b>{{ isQuickMode ? '全库统一为默认样式（含已保存微调）' : (isDefaultTarget ? '仅替换所选牌组' : `应用「${activeAsset?.shortName || activeAssetId}」到所选范围`) }}</b>
              <span class="muted-12">执行前自动备份样式与 Anki 整库 · 可一键回滚 · 支持自动同步</span>
            </div>
            <div class="exec-btns">
              <button v-if="!isDefaultTarget" class="btn" :disabled="applying || !activeAsset" @click="setDefault(activeAssetId)">仅设为默认样式</button>
              <button class="btn primary go-btn" :disabled="applying || simLoading || !sim || sim.emptyScope || sim.changeTypes <= 0" @click="handleWorkbenchApply">
                {{ applying ? '正在替换…' : (sim && sim.changeTypes <= 0 ? '所选范围已是目标样式 ✓' : (isQuickMode ? '一键替换为默认样式…' : '开始替换所选范围…')) }}
              </button>
            </div>
          </div>

          <!-- 技术参数与变更清单（折叠） -->
          <details v-if="sim" class="tech-fold">
            <summary>技术参数与类型样例清单</summary>
            <div class="tech-body">
              <div class="sim-facts">
                <span>目标 CSS：{{ fmt(sim.targetChars) }} 字符 · <span class="mono">md5 {{ sim.targetMd5.slice(0, 8) }}</span></span>
                <span>基础资产：{{ fmt(sim.baseChars) }} 字符 · <span class="mono">md5 {{ sim.baseMd5.slice(0, 8) }}</span></span>
                <span>集合 scm：<span class="mono">{{ sim.scm }}</span>（不抬升）</span>
              </div>
              <div v-if="sim.groups?.length" class="group-row">
                <span class="group-title">将变更分组：</span>
                <span v-for="g in sim.groups" :key="g.label" class="tag" :class="g.label === 'paper-sheet 家族' ? 'green' : 'warn'">{{ g.label }} · {{ fmt(g.typeCount) }} 类型 / {{ fmt(g.noteCount) }} 笔记</span>
              </div>
              <details v-if="sim.previewChanges?.length || sim.previewAlready?.length" class="preview-lists">
                <summary>查看将变更 / 已一致的类型样例（前 {{ sim.previewChanges.length }} 个）</summary>
                <div class="preview-cols">
                  <div>
                    <div class="sub-hd">将变更（共 {{ sim.changeTypes }} 个）</div>
                    <table class="table mini-table">
                      <thead><tr><th>笔记类型</th><th class="num">范围内</th><th class="num">总计</th><th>模板</th></tr></thead>
                      <tbody>
                        <tr v-for="p in sim.previewChanges" :key="p.name"><td :title="p.name">{{ p.name }}</td><td class="num">{{ fmt(p.noteCount) }}</td><td class="num">{{ fmt(p.totalNotes) }}</td><td><span class="tag" :class="p.templateOk ? 'green' : 'warn'">{{ p.templateOk ? 'sheet' : '非 sheet' }}</span></td></tr>
                      </tbody>
                    </table>
                  </div>
                  <div>
                    <div class="sub-hd">已是目标样式（共 {{ sim.alreadyTypes }} 个）</div>
                    <table class="table mini-table">
                      <thead><tr><th>笔记类型</th><th class="num">范围内</th><th class="num">总计</th><th>模板</th></tr></thead>
                      <tbody>
                        <tr v-for="p in sim.previewAlready" :key="p.name"><td :title="p.name">{{ p.name }}</td><td class="num">{{ fmt(p.noteCount) }}</td><td class="num">{{ fmt(p.totalNotes) }}</td><td><span class="tag" :class="p.templateOk ? 'green' : 'warn'">{{ p.templateOk ? 'sheet' : '非 sheet' }}</span></td></tr>
                      </tbody>
                    </table>
                  </div>
                </div>
              </details>
            </div>
          </details>
        </section>
      </div>

      <!-- 库内盘点与只读诊断（默认折叠，数据完整保留） -->
      <details class="glass card diag-card">
        <summary class="diag-summary">
          <b>库内盘点与只读诊断</b>
          <span v-if="inv" class="muted-12">{{ fmt(inv.totalTypes) }} 个类型 · {{ fmt(inv.totalNotes) }} 条笔记 · {{ fmt(inv.totalCards) }} 张卡片 · 已统一默认样式 {{ fmt(inv.css?.target?.typeCount || 0) }} 个类型</span>
          <span v-else class="muted-12">正在加载盘点…</span>
          <span class="diag-more muted-12">展开分布 / 未统一清单 / 历史扫描 / A–E 审计</span>
        </summary>
        <div v-if="inv" class="diag-body">
          <div class="stats kpi-row">
            <div class="stat"><div class="k">笔记类型</div><div class="v">{{ fmt(inv.totalTypes) }}</div><div class="s">有笔记 {{ fmt(inv.typesWithNotes) }} · 无笔记历史类型 {{ fmt(inv.noNoteTypes) }} · paper 家族 {{ fmt(inv.paperTypes) }}</div></div>
            <div class="stat"><div class="k">笔记与卡片</div><div class="v">{{ fmt(inv.totalNotes) }}</div><div class="s">卡片 {{ fmt(inv.totalCards) }} · 牌组 {{ fmt(inv.deckCount) }}</div></div>
            <div class="stat hi"><div class="k">已是当前默认样式</div><div class="v">{{ fmt(inv.css?.target?.typeCount || 0) }} <span class="unit">个类型</span></div><div class="s">{{ fmt(inv.css?.target?.noteCount || 0) }} 条笔记 · 模板也统一 {{ fmt(inv.unifiedTypes) }} 个</div></div>
            <div class="stat" :class="{ warn: (inv.pendingTypes || 0) > 0 }"><div class="k">待统一（CSS 或模板）</div><div class="v">{{ fmt(inv.pendingTypes || 0) }} <span class="unit">个类型</span></div><div class="s">{{ fmt(inv.pendingNotes || 0) }} 条笔记 · 快照 {{ inv.snapshotAt }}</div></div>
          </div>

          <div v-if="cssBreakdown.length" class="dist-block">
            <div class="sub-hd">库内 CSS 资产分布（按笔记类型数）</div>
            <div class="dist-bar"><i v-for="r in cssBreakdown" :key="r.k" :class="r.cls" :style="{ width: r.pct + '%' }" :title="`${r.label}：${r.n} 个类型`"></i></div>
            <div class="dist-legend"><span v-for="r in cssBreakdown" :key="r.k"><i :class="r.cls"></i>{{ r.label }} {{ fmt(r.n) }}</span></div>
          </div>

          <div class="inv-extra">
            <div class="inv-tags">
              <span class="tag" :class="inv.noNoteTypesNonTarget ? 'warn' : 'green'">无笔记历史类型 {{ fmt(inv.noNoteTypes) }} 个（CSS 未统一 {{ fmt(inv.noNoteTypesNonTarget) }} 个）</span>
              <span v-if="inv.nonSheetTypeCount" class="tag warn">模板不含 sheet {{ fmt(inv.nonSheetTypeCount) }} 个 / {{ fmt(inv.nonSheetNoteCount) }} 条笔记</span>
              <span v-if="inv.missingFieldTypes?.length" class="tag warn">模板引用缺失字段 {{ fmt(inv.missingFieldTypes.length) }} 个类型</span>
              <span v-if="inv.otherTypeCount" class="tag">非 paper 家族 {{ fmt(inv.otherTypeCount) }} 个类型</span>
              <span class="tag" :class="inv.compat?.enabled ? 'green' : 'warn'">历史兼容层 v{{ inv.compat?.version || 1 }} · {{ inv.compat?.enabled ? '生效中' : '已关闭' }}</span>
            </div>

            <details v-if="invNonSheet.length || invPending.length" class="inv-details">
              <summary>查看未统一清单（{{ fmt(inv.pendingTypes) }} 个类型 / {{ fmt(inv.pendingNotes) }} 条笔记）</summary>
              <table class="table mini-table" style="margin-top:8px">
                <thead><tr><th>笔记类型</th><th class="num">笔记</th><th>未统一原因</th><th>分组</th></tr></thead>
                <tbody>
                  <tr v-for="p in invPending.slice(0, 40)" :key="p.name">
                    <td>{{ p.name }}</td>
                    <td class="num">{{ fmt(p.noteCount) }}</td>
                    <td><span v-for="r in p.reasons" :key="r" class="tag" :class="r === 'css' ? 'warn' : 'blue'" style="margin-right:4px">{{ r === 'css' ? 'CSS≠默认' : '模板无 sheet' }}</span></td>
                    <td>{{ p.group }}</td>
                  </tr>
                </tbody>
              </table>
              <div v-if="invPending.length > 40" class="muted-12" style="margin-top:4px">仅展示前 40 个；完整清单见「高级与备份 → 历史模板统一」。</div>
            </details>

            <details class="inv-details" @toggle="e => { if (e.target.open && !legacyScan) loadLegacyScan() }">
              <summary>历史笔记扫描明细{{ histLegacy ? `（命中 ${fmt(histLegacy.affectedNotes)} 条）` : '' }}</summary>
              <template v-if="histLegacy">
                <div class="small muted-12" style="margin-top:6px">候选历史类型 {{ fmt(histLegacy.candidateTypes) }} 个 / 扫描 {{ fmt(histLegacy.scannedNotes) }} 条笔记；兼容层 v{{ histLegacy.compatVersion }}{{ histLegacy.compatEnabled ? '已开启' : '已关闭' }}</div>
                <table class="table mini-table" style="margin-top:6px">
                  <thead><tr><th>历史形态</th><th class="num">命中笔记</th><th>修复方式</th></tr></thead>
                  <tbody>
                    <tr v-for="r in legacyStatRows" :key="r.k"><td>{{ r.label }}</td><td class="num">{{ fmt(r.n) }}</td><td>历史兼容层</td></tr>
                    <tr><td>空历史类型（模板不含 sheet）</td><td class="num">{{ fmt(histLegacy.emptyHistoryTypes) }} 个类型</td><td>一键替换时可选统一模板</td></tr>
                  </tbody>
                </table>
              </template>
              <div v-else class="muted-12" style="margin-top:6px">加载中…</div>
            </details>

            <details class="inv-details">
              <summary>只读审计（A/B/C/D/E 分桶）</summary>
              <div style="margin:8px 0"><button class="btn small" :disabled="tpl.auditLoading" @click="loadAudit">{{ tpl.auditLoading ? '审计中…' : (tpl.audit ? '重新审计' : '运行只读审计') }}</button></div>
              <template v-if="tpl.audit">
                <div class="audit-buckets">
                  <div v-for="k in ['a','b','c','d','e']" :key="k" class="audit-b">
                    <b>{{ k.toUpperCase() }} 桶</b>
                    <span>{{ fmt(tpl.audit.buckets?.[k]?.typeCount) }} 个类型<template v-if="tpl.audit.buckets?.[k]?.noteCount"> / {{ fmt(tpl.audit.buckets[k].noteCount) }} 条笔记</template></span>
                    <span class="muted-12">{{ tpl.audit.buckets?.[k]?.label }}</span>
                  </div>
                </div>
                <details v-if="tpl.audit.cTypes?.length" class="inv-details" style="margin-top:8px">
                  <summary>无笔记历史类型（C 桶，{{ tpl.audit.cTypes.length }} 个）</summary>
                  <table class="table mini-table" style="margin-top:6px">
                    <thead><tr><th>笔记类型</th><th>字段</th><th class="num">CSS 字符</th><th>CSS 状态</th><th>模板 sheet</th></tr></thead>
                    <tbody>
                      <tr v-for="c in tpl.audit.cTypes" :key="c.name">
                        <td>{{ c.name }}</td>
                        <td class="small">{{ (c.fields || []).join(' / ') }}</td>
                        <td class="num">{{ fmt(c.cssLen) }}</td>
                        <td><span class="tag" :class="c.cssStatus === 'target' ? 'green' : 'warn'">{{ c.cssStatus }}</span></td>
                        <td><span class="tag" :class="c.sheet ? 'green' : 'outline'">{{ c.sheet ? '含 sheet' : '无' }}</span></td>
                      </tr>
                    </tbody>
                  </table>
                </details>
              </template>
            </details>
          </div>
        </div>
      </details>
    </div>

    <!-- ==================== 2. 样式库 ==================== -->
    <div v-show="styleTab === 'lib'" class="tab-panel">
      <section class="glass card">
        <div class="card-head">
          <div>
            <h3>样式库</h3>
            <div class="desc">缩略图为该资产实时渲染效果（含已保存微调与单题型参数）；「设为默认」只记录默认资产，不直接改 Anki</div>
          </div>
          <div class="right">
            <div class="seg">
              <button :class="{ on: libPreviewKind === 'qa' }" @click="libPreviewKind = 'qa'">问答题预览</button>
              <button :class="{ on: libPreviewKind === 'mcq' }" @click="libPreviewKind = 'mcq'">单选题预览</button>
              <button :class="{ on: libPreviewKind === 'code' }" @click="libPreviewKind = 'code'">代码题预览</button>
            </div>
            <button class="btn small" :disabled="libCssLoading" @click="loadLibraryCss(true)">{{ libCssLoading ? '渲染中…' : '刷新缩略图' }}</button>
          </div>
        </div>

        <div class="lib-grid">
          <article v-for="a in assets" :key="a.id" class="lib-card" :class="{ 'is-default': a.id === effectiveDefault }">
            <div class="lib-thumb-wrap" title="点击前往工作台查看大图前后对比" @click="goWorkWithAsset(a.id)">
              <StylePreviewFrame :css="libCss[a.id] || ''" :body="libMockSample.body" :width="390" :height="470" :scale="libPreviewScale" :chrome="true" :device-title="a.shortName" />
              <div class="lib-thumb-hover">前往工作台对比与替换 →</div>
            </div>
            <div class="lib-body">
              <div class="lib-title-row"><b>{{ a.name }}</b></div>
              <div class="lib-tags">
                <span v-if="a.id === effectiveDefault" class="tag green">当前默认</span>
                <span class="tag outline">{{ a.shortName }}</span>
                <span v-if="tweaks[a.id]?.customized" class="tag warn">已微调</span>
              </div>
              <p class="lib-summary">{{ a.summary }}</p>
              <div class="lib-brief muted-12">
                <template v-if="tweakBrief(a.id).customized">
                  <span v-if="tweakBrief(a.id).globalCount" class="brief-chip">全局 {{ tweakBrief(a.id).globalCount }} 项</span>
                  <span v-for="kb in tweakBrief(a.id).kinds" :key="kb.id" class="brief-chip kind">{{ kb.label }} +{{ kb.count }}</span>
                </template>
                <span v-else>默认参数 · 未微调</span>
              </div>
              <div class="lib-actions">
                <button class="btn primary small" @click="openTweak(a)">微调参数</button>
                <button class="btn small" @click="goWorkWithAsset(a.id)">对比与替换</button>
                <button class="btn small" :disabled="a.id === effectiveDefault" @click="setDefault(a.id)">{{ a.id === effectiveDefault ? '已是默认' : '设为默认' }}</button>
              </div>
              <details class="tech-fold asset-fold">
                <summary>版本、变更记录与来源</summary>
                <div class="muted-12 tech-meta-line">v{{ a.version }} · 更新 {{ a.updatedAt }} · {{ fmt(a.chars) }} 字符 · md5 {{ a.md5.slice(0, 8) }} · sha1 {{ a.sha1_8 }}</div>
                <ul class="asset-chlog"><li v-for="(c, i) in a.changelog" :key="i">{{ c }}</li></ul>
                <div class="muted-12">来源：{{ a.source }}</div>
              </details>
            </div>
          </article>
        </div>
      </section>
    </div>

    <!-- ==================== 3. 高级与备份 ==================== -->
    <div v-show="styleTab === 'maint'" class="tab-panel">
      <div class="maint-subnav">
        <div class="seg maint-seg">
          <button :class="{ on: maintTab === 'tpl' }" @click="maintTab = 'tpl'">历史模板统一 <b v-if="tpl.plan?.changeTypes">{{ tpl.plan.changeTypes }}</b></button>
          <button :class="{ on: maintTab === 'bak' }" @click="maintTab = 'bak'">备份与回滚 <b>{{ backupsData.backups.length }}</b></button>
          <button :class="{ on: maintTab === 'skill' }" @click="maintTab = 'skill'">同步发布技能</button>
        </div>
        <span class="muted-12">高级维护功能；日常使用只需在「替换工作台」操作即可</span>
      </div>

      <!-- 模板统一 -->
      <div v-show="maintTab === 'tpl'">
        <div class="glass card mb-12">
          <div class="card-head">
            <h3>历史模板统一</h3>
            <span class="desc">CSS 已是默认样式但模板仍不含 &lt;div class="sheet"&gt; 的类型：按字段自动适配「题面双卡 + 答案胶囊 + 条件块」</span>
            <div class="right"><button class="btn small" :disabled="tpl.loading || tpl.running" @click="loadTemplateData">{{ tpl.loading ? '干跑中…' : '重新干跑' }}</button></div>
          </div>
          <div v-if="tpl.err" class="note danger"><span>✕</span><span>{{ tpl.err }}</span></div>
          <div v-if="tpl.errApply" class="note danger mt-8"><span>✕</span><span>{{ tpl.errApply }}</span></div>
          <div v-if="tpl.loading && !tpl.plan" class="empty">正在生成模板统一干跑方案…</div>
          <template v-else-if="tpl.plan">
            <div class="stats kpi-row">
              <div class="stat hi"><div class="k">待统一类型</div><div class="v">{{ fmt(tpl.plan.changeTypes) }} <span class="unit">个类型</span></div><div class="s">{{ fmt(tpl.plan.changeNotes) }} 条笔记</div></div>
              <div class="stat" :class="{ warn: tpl.plan.confirmTypes > 0 }"><div class="k">需人工确认</div><div class="v">{{ fmt(tpl.plan.confirmTypes) }} <span class="unit">个类型</span></div><div class="s">{{ tpl.plan.confirmTypes > 0 ? '字段名未识别，执行时自动跳过' : '字段均可自动识别' }}</div></div>
              <div class="stat"><div class="k">目标 CSS（沿用默认）</div><div class="v smv mono">{{ (tpl.plan.targetMd5 || '').slice(0, 8) }}</div><div class="s">{{ tpl.plan.targetAssetId }}</div></div>
              <div class="stat"><div class="k">干跑快照</div><div class="v sm-txt">{{ tpl.plan.snapshotAt }}</div><div class="s">集合 scm {{ tpl.plan.scm }} · 只改模板不改 CSS</div></div>
            </div>

            <div v-if="!tplPlans.length" class="note ok mt-10"><span>✓</span><span>库内所有有笔记的笔记类型都已具备双卡模板，无需统一。</span></div>
            <template v-else>
              <div class="quick-actions">
                <button class="btn primary" :disabled="tpl.running || tpl.loading" @click="tpl.confirmOpen = true">{{ tpl.running ? '正在统一模板…' : '执行模板统一…' }}</button>
                <span class="muted-12">执行前自动备份模板与 Anki 整库（可回滚），逐类型写入并回读校验</span>
              </div>
              <div v-if="tpl.running" class="note info mt-10"><span>↻</span><span>正在备份并写入模板，请稍候（多数类型约 1–2 秒/个）…</span></div>

              <div v-if="tpl.result" class="glass card mt-12 inner-result-card">
                <div class="card-head">
                  <h3>模板统一结果</h3>
                  <span class="desc">{{ tpl.result.appliedAt }} · 耗时 {{ (tpl.result.durationMs / 1000).toFixed(1) }} s</span>
                  <div class="right"><span class="tag" :class="(tpl.result.failed?.length || tpl.result.verifyMismatch?.length) ? 'warn' : 'green'">{{ (tpl.result.failed?.length || tpl.result.verifyMismatch?.length) ? '部分失败' : '全部完成' }}</span></div>
                </div>
                <div class="result-grid">
                  <div><span class="k">已统一类型</span><b>{{ fmt(tpl.result.updatedTypes) }} / 计划 {{ fmt(tpl.result.plannedTypes) }} 个</b></div>
                  <div><span class="k">影响笔记</span><b>{{ fmt(tpl.result.plannedNotes) }} 条</b></div>
                  <div><span class="k">回读校验</span><b :class="(tpl.result.verifyMismatch?.length || 0) ? 'bad-txt' : 'ok-txt'">{{ fmt(tpl.result.verifyOk) }} / {{ fmt(tpl.result.plannedTypes) }} 一致</b></div>
                  <div><span class="k">模板备份</span><b class="mono">{{ tpl.result.backupId || '—' }}</b></div>
                  <div><span class="k">Anki 自带备份</span><b class="mono">{{ tpl.result.ankiBackup || (tpl.result.ankiBackupError ? '创建失败' : '—') }}</b></div>
                  <div><span class="k">自动同步</span>
                    <b v-if="tpl.result.sync" :class="tpl.result.sync.ok ? 'ok-txt' : 'bad-txt'">{{ tpl.result.sync.ok ? `已同步 · ${tpl.result.sync.message}` : `同步失败（模板已写入）· ${tpl.result.sync.message}` }}</b>
                    <b v-else class="muted-12">{{ tpl.result.syncSkippedReason || '未触发同步' }}</b>
                    <button v-if="tpl.result.sync && !tpl.result.sync.ok" class="btn small mt-4" :disabled="retryingTplSync" @click="retryTplSync">{{ retryingTplSync ? '正在同步…' : '重试同步' }}</button>
                  </div>
                </div>
                <div v-if="tpl.result.failed?.length" class="note danger mt-8"><span>✕</span><span>{{ tpl.result.failed.map(f => `${f.name}：${f.error}`).join('；') }}</span></div>
              </div>

              <div class="plans-toolbar">
                <span class="sub-hd" style="margin:0">共 {{ tplPlans.length }} 个待处理类型</span>
                <span class="muted-12">字段映射已列出；预览图按需展开，避免大量 iframe 同时加载卡顿</span>
              </div>
              <div v-for="p in tplPlans" :key="p.mid" class="tpl-plan">
                <div class="tpl-plan-hd">
                  <b>{{ p.name }}</b>
                  <span class="tag blue">{{ fmt(p.noteCount) }} 条笔记</span>
                  <span class="tag">{{ p.group }}</span>
                  <span v-if="p.isCloze" class="tag outline">cloze</span>
                  <span class="tag" :class="p.needsConfirm ? 'warn' : 'green'">{{ p.needsConfirm ? '需人工确认' : '自动适配' }}</span>
                  <span class="tag" :class="p.cssIsTarget ? 'green' : 'warn'">{{ p.cssIsTarget ? 'CSS 已是默认' : 'CSS 将一并校正' }}</span>
                  <button class="btn small plan-toggle-btn" @click="togglePlanPreview(p.mid)">{{ openPlanMids.has(p.mid) ? '收起预览 ▲' : '展开前后预览 ▼' }}</button>
                </div>
                <div class="tpl-note muted-12">{{ p.note }}</div>
                <div class="tpl-map small">
                  <span>题面字段：<b>{{ p.mapping?.front || '—' }}</b><template v-if="p.mapping?.frontFallbacks?.length">（回退 {{ p.mapping.frontFallbacks.join(' / ') }}）</template></span>
                  <span>答案字段：<b>{{ p.mapping?.back || '—' }}</b></span>
                  <span>字段：<span class="mono">{{ (p.fields || []).join(' / ') }}</span></span>
                </div>
                <template v-if="openPlanMids.has(p.mid)">
                  <div class="tpl-pair-grid">
                    <div class="tpl-col"><div class="phone-hd"><span class="tag outline">题面 · 改前</span></div><iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewBeforeQ)"></iframe></div>
                    <div class="tpl-col"><div class="phone-hd"><span class="tag green">题面 · 改后（双卡）</span></div><iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewAfterQ)"></iframe></div>
                    <div class="tpl-col"><div class="phone-hd"><span class="tag outline">答案 · 改前</span></div><iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewBeforeA)"></iframe></div>
                    <div class="tpl-col"><div class="phone-hd"><span class="tag green">答案 · 改后（答案胶囊）</span></div><iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewAfterA)"></iframe></div>
                  </div>
                  <details class="inv-details">
                    <summary>查看改后模板原文（{{ p.templates.map(t => t.name).join('、') }}）</summary>
                    <div v-for="t in p.templates" :key="t.ord" class="tpl-src">
                      <div class="sub-hd" style="margin-top:8px">模板「{{ t.name }}」<span class="muted-12">（{{ t.changed ? '将改写' : '无需改动' }}）</span></div>
                      <div class="muted-12">题面</div><pre class="tpl-code">{{ t.afterQfmt }}</pre>
                      <div class="muted-12">答案</div><pre class="tpl-code">{{ t.afterAfmt }}</pre>
                    </div>
                  </details>
                </template>
              </div>
              <div class="muted-12 mt-8">预览为取每个类型第一条真实笔记做的简化渲染（只读，不写入 Anki）。模板备份已集中到「备份与回滚」<button class="link-btn" @click="bakTab = 'tpl'; maintTab = 'bak'">前往查看 →</button></div>
            </template>
          </template>
        </div>
      </div>

      <!-- 备份与回滚（样式 + 模板集中） -->
      <div v-show="maintTab === 'bak'">
        <div class="glass card">
          <div class="card-head">
            <h3>备份与回滚</h3>
            <span class="desc">每次替换 / 模板统一前自动保存原始内容；回滚按类型写回并做回读校验</span>
            <div class="right keep-box">
              <span class="muted-12">样式备份保留</span>
              <input class="input keep-input" type="number" :min="backupsData.minKeep" :max="backupsData.maxKeep" v-model.number="keepEdit" />
              <button class="btn small" :disabled="savingKeep || Number(keepEdit) === Number(backupsData.keepCount)" @click="saveKeep">{{ savingKeep ? '保存中…' : '保存' }}</button>
            </div>
          </div>
          <div class="bak-tabs seg">
            <button :class="{ on: bakTab === 'style' }" @click="bakTab = 'style'">样式备份（{{ backupsData.backups.length }}）</button>
            <button :class="{ on: bakTab === 'tpl' }" @click="bakTab = 'tpl'">模板备份（{{ (tpl.backups.backups || []).length }}）</button>
          </div>

          <template v-if="bakTab === 'style'">
            <table class="table backup-table">
              <thead><tr><th>时间</th><th>样式</th><th class="num">类型</th><th class="num">笔记</th><th>目标 md5</th><th>状态</th><th style="width:96px">操作</th></tr></thead>
              <tbody>
                <tr v-for="b in backupsData.backups" :key="b.id">
                  <td>{{ b.createdAt }}<div class="muted-12 mono">{{ b.id }}</div></td>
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
            <div class="muted-12 mt-8">保留份数范围 {{ backupsData.minKeep }}–{{ backupsData.maxKeep }}（默认 5）；超出后自动清理最旧的样式备份，不影响 Anki 自带备份与模板备份。</div>
          </template>
          <template v-else>
            <table class="table backup-table">
              <thead><tr><th>时间</th><th class="num">类型</th><th class="num">笔记</th><th>备份目录</th><th>状态</th><th style="width:96px">操作</th></tr></thead>
              <tbody>
                <tr v-for="b in tpl.backups.backups" :key="b.id">
                  <td>{{ b.createdAt }}<div class="muted-12 mono">{{ b.id }}</div></td>
                  <td class="num">{{ fmt(b.notetypes) }}</td>
                  <td class="num">{{ fmt(b.notes) }}</td>
                  <td class="mono small" style="word-break:break-all">{{ b.dir }}</td>
                  <td><span v-if="b.restoredAt" class="tag outline">已回滚 {{ b.restoredAt }}</span><span v-else class="tag green">可回滚</span></td>
                  <td><button class="btn small" @click="openTplRollback(b)">回滚</button></td>
                </tr>
                <tr v-if="!(tpl.backups.backups || []).length"><td colspan="6" class="empty">还没有模板备份。首次执行模板统一或删除按钮模板写入时会自动创建。</td></tr>
              </tbody>
            </table>
          </template>
        </div>
      </div>

      <!-- 技能发布 -->
      <div v-show="maintTab === 'skill'">
        <div class="glass card mb-12">
          <div class="card-head">
            <h3>同步并发布技能</h3>
            <span class="desc">本机微调与替换不会自动同步到技能仓库；只有你确认后才会发布</span>
            <div class="right"><button class="btn small" :disabled="skillPub.loading || skillPublish.running" @click="loadSkillStatus">{{ skillPub.loading ? '检查中…' : '刷新状态' }}</button></div>
          </div>
          <div v-if="skillPub.err" class="note danger"><span>✕</span><span>{{ skillPub.err }}</span></div>
          <div v-else-if="!skillPub.data && skillPub.loading" class="empty">正在检查技能仓库与 AnkiHub 当前样式的差异…</div>
          <template v-else-if="skillPub.data">
            <div class="skill-pub-head">
              <span class="tag" :class="skillPub.data.inSync ? 'green' : 'warn'">{{ skillPub.data.inSync ? '已同步到位（无待发布改动）' : '有未发布改动（等待你手动发布）' }}</span>
              <span class="muted-12 mono">{{ skillPub.data.skillDir }}</span>
            </div>
            <div class="result-grid" style="margin-top:10px">
              <div><span class="k">技能当前版本</span><b>v{{ skillPub.data.status?.skillVersion || '—' }}</b></div>
              <div><span class="k">预计发布版本</span><b>{{ skillPub.data.inSync || !skillPub.data.status?.nextVersion ? '无需发布' : `v${skillPub.data.status?.skillVersion || '—'} → v${skillPub.data.status?.nextVersion}` }}</b></div>
              <div><span class="k">版本判定</span><b>{{ skillPub.data.inSync ? '—' : `${skillPub.data.status?.autoBump} · ${skillPub.data.status?.autoBumpReason || ''}` }}</b></div>
              <div><span class="k">AnkiHub 默认资产</span><b>{{ skillPub.data.status?.assetId || '—' }} · v{{ skillPub.data.status?.assetVersion || '—' }}</b></div>
              <div><span class="k">AnkiHub 有效样式</span><b class="mono">md5 {{ (skillPub.data.status?.targetMd5 || '').slice(0, 8) || '—' }}… · 微调 {{ skillPub.data.status?.tweakParamCount ?? '—' }} 项</b></div>
              <div><span class="k">上次同步</span><b>v{{ skillPub.data.status?.lastSynced?.skillVersion || '—' }} · {{ skillPub.data.status?.lastSynced?.syncedAt || '—' }}</b></div>
            </div>
            <template v-if="!skillPub.data.inSync">
              <div class="sub-hd" style="margin-top:12px">累积变更（截至现在，尚未发布到技能）</div>
              <ul class="skill-pub-list"><li v-for="(r, i) in skillPub.data.status?.reasons || []" :key="i">{{ r }}</li></ul>
              <table v-if="skillPub.data.status?.paramDiff?.length" class="table backup-table" style="margin-top:8px">
                <thead><tr><th>微调参数</th><th>技能当前值</th><th>AnkiHub 当前值</th></tr></thead>
                <tbody><tr v-for="d in skillPub.data.status.paramDiff" :key="d.key"><td class="mono">{{ d.key }}</td><td>{{ d.old === null || d.old === undefined ? '∅（未设置）' : d.old }}</td><td>{{ d.new === null || d.new === undefined ? '∅（移除）' : d.new }}</td></tr></tbody>
              </table>
            </template>
            <div class="note info mt-10"><span>i</span><div>一次发布吸收截至当前的全部累积改动：仅微调变化 → patch；默认资产 / 基础 CSS / 资产版本变化或首次 → minor。</div></div>
            <div class="quick-actions">
              <button class="btn primary" :disabled="skillPub.data.inSync || skillPublish.running || skillPub.loading" @click="openSkillPublishConfirm">{{ skillPublish.running ? '正在发布…' : '同步并发布技能…' }}</button>
              <span class="muted-12">{{ skillPub.data.inSync ? '当前已一致，无需发布' : '点击后先弹出确认框；确认前不会改动任何文件' }}</span>
            </div>
          </template>
        </div>

        <div v-if="skillPublish.running || skillPublish.log.length || skillPublish.result || skillPublish.err" class="glass card">
          <div class="card-head"><h3>发布日志与结果</h3><span class="desc">{{ skillPublish.running ? '正在执行发布…' : '已完成' }}</span></div>
          <div v-if="skillPublish.err" class="note danger mb-12"><span>✕</span><span>{{ skillPublish.err }}</span></div>
          <div v-if="skillPublish.result && skillPublish.result.ok" class="note ok mb-12">
            <span>✓</span>
            <div>
              <b v-if="skillPublish.result.noop">已一致，无待发布改动：{{ skillPublish.result.message }}</b>
              <b v-else>已发布 {{ skillPublish.result.tag }}（{{ skillPublish.result.bump }}：{{ skillPublish.result.bumpReason }}）</b>
              <div v-if="skillPublish.result.pushed && skillPublish.result.push" class="small">远端推送：{{ skillPublish.result.push.ok ? '成功' : '部分失败' }} · GitHub Release：{{ skillPublish.result.push.githubRelease?.ok ? '已发布' : (skillPublish.result.push.githubRelease?.reason || '未确认') }}</div>
            </div>
          </div>
          <pre v-if="skillPublish.log.length" class="skill-pub-log">{{ skillPublish.log.join('\n') }}</pre>
        </div>
      </div>
    </div>
    </div>

    <!-- 微调弹窗 -->
    <TweakModal
      v-if="tweak.open && tweak.view"
      :key="tweak.assetId"
      :asset="tweak.asset"
      :view="tweak.view"
      @close="closeTweak"
      @saved="onTweakSaved"
      @reset="onTweakReset"
      @compat-changed="onCompatChanged"
    />

    <!-- 替换确认弹窗 -->
    <div v-if="showConfirm && applyCtx && confirmSim" class="mask" @click.self="showConfirm = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd">
          <h3>{{ applyCtx.quick ? '确认一键替换为默认样式' : '确认执行替换' }}</h3>
          <span class="tag blue" style="margin-left:8px">{{ applyCtx.asset?.shortName }}</span>
          <button class="x" @click="showConfirm = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="confirm-mode">
            <span class="k">执行方式</span>
            <b>{{ applyCtx.quick ? '一键替换 · 默认样式 · 全库' : '自定义目标与范围' }}</b>
          </div>
          <div class="confirm-grid">
            <div><span class="k">目标样式</span><b>{{ applyCtx.asset?.name || applyCtx.assetId }}<template v-if="confirmSim.tweakOverridden">（含微调）</template></b></div>
            <div><span class="k">替换范围</span><b>{{ confirmSim.scopeLabel }}</b></div>
            <div><span class="k">将替换</span><b>{{ fmt(confirmSim.changeTypes) }} 个类型 / {{ fmt(confirmSim.changeNotes) }} 条笔记</b></div>
            <div><span class="k">已是目标样式</span><b>{{ fmt(confirmSim.alreadyTypes) }} 个类型 / {{ fmt(confirmSim.alreadyNotes) }} 条笔记</b></div>
            <div v-if="confirmSim.deleteButtonOn"><span class="k">删除按钮</span><b>写入按钮样式 · 更新 {{ fmt(confirmSim.templateChangeTypes || 0) }} 个类型模板</b></div>
            <div v-if="confirmSim.compat?.enabled"><span class="k">历史兼容层</span><b>v{{ confirmSim.compat.version }}（随 CSS 一并写入）</b></div>
            <div v-if="confirmSim.legacy"><span class="k">历史笔记修复</span><b>{{ fmt(confirmSim.legacy.affectedNotes) }} 条笔记将受益</b></div>
          </div>

          <div class="exec-steps">
            <span>1 样式+整库备份</span><i>→</i><span>2 写入 CSS / 模板</span><i>→</i><span>3 回读校验</span><i>→</i><span>4 设为默认并同步</span>
          </div>

          <div v-if="confirmSim.deleteButtonOn && quickDeleteNeedsInstall" class="note warn mt-10">
            <span>!</span>
            <div>
              <b>尚未安装/更新配套 Anki 插件「{{ quickDeletePlug.data?.name || 'AnkiHub 一键删卡' }}」</b>：不安装则按钮点击无反应。
              <label class="chk-inline" style="margin-top:6px"><input type="checkbox" v-model="installPluginChecked" /><span>替换成功后同时安装配套 Anki 插件（需重启 Anki 生效）</span></label>
            </div>
          </div>
          <div v-else-if="confirmSim.deleteButtonOn && quickDeleteInstalled" class="note info mt-10"><span>✓</span><span>配套插件已安装 v{{ quickDeletePlug.data?.version || '—' }}；关闭开关后再一键替换会自动清理按钮标记。</span></div>

          <template v-if="confirmSim.groups?.length">
            <div class="sub-hd" style="margin-top:12px">将变更分组</div>
            <div class="group-row"><span v-for="g in confirmSim.groups" :key="g.label" class="tag" :class="g.label === 'paper-sheet 家族' ? 'green' : 'warn'">{{ g.label }} · {{ fmt(g.typeCount) }} 个类型 / {{ fmt(g.noteCount) }} 条笔记</span></div>
          </template>

          <div v-if="(confirmSim.crossDeck?.typeCount || 0) > 0" class="note warn mt-10">
            <span>⇄</span><span>跨牌组连带：{{ confirmSim.crossDeck.typeCount }} 个类型在范围外还有 {{ fmt(confirmSim.crossDeck.outsideNotes) }} 条笔记 / {{ fmt(confirmSim.crossDeck.outsideCards) }} 张卡片会一并变化。</span>
          </div>

          <div v-if="(confirmSim.templateRisk?.typeCount || 0) > 0" class="note danger mt-10">
            <span>!</span>
            <div>
              <b>{{ fmt(confirmSim.templateRisk.typeCount) }} 个类型的模板不含 &lt;div class="sheet"&gt;（{{ fmt(confirmSim.templateRisk.noteCount) }} 条笔记）</b>，替换后不会呈现双卡版式，只会统一 CSS。
              <div class="small" style="margin-top:4px">{{ confirmSim.templateRisk.typeNames.join('、') }}<template v-if="confirmSim.templateRisk.typeCount > confirmSim.templateRisk.typeNames.length"> 等</template></div>
              <label class="chk-inline" style="margin-top:8px"><input type="checkbox" v-model="riskChecked" /><span>我已知悉并同意包含这些非 sheet 模板类型</span></label>
            </div>
          </div>

          <div v-if="applyCtx.quick && histTpl && histTplEligible > 0" class="note info mt-10">
            <span>🧩</span>
            <div>
              <b>同时统一 {{ fmt(histTplEligible) }} 个可自动适配的历史模板：</b>
              <div class="small">
                <template v-if="histTpl.eligibleEmpty">空历史类型 {{ fmt(histTpl.eligibleEmpty) }} 个（{{ (histTpl.eligibleEmptyNames || []).slice(0, 6).join('、') }}<template v-if="histTpl.eligibleEmpty > 6"> 等</template>）</template>
                <template v-if="histTpl.withNotesEligible">；有笔记类型 {{ fmt(histTpl.withNotesEligible) }} 个 / {{ fmt(histTpl.withNotesNotes) }} 条笔记</template>
              </div>
              <label class="chk-inline" style="margin-top:6px"><input type="checkbox" v-model="unifyHistTpl" /><span>一并统一为 paper-sheet 双卡模板（写入前自动保存模板备份，可回滚）</span></label>
              <div v-if="histTpl.needsConfirmEmpty" class="small muted-12" style="margin-top:2px">另有 {{ fmt(histTpl.needsConfirmEmpty) }} 个空历史类型需人工确认，不随一键替换改动。</div>
            </div>
          </div>

          <details class="tech-fold" style="margin-top:10px">
            <summary>查看校验细节（md5 / sha1 / 失败处理说明）</summary>
            <div class="tech-body small">
              <div>目标 CSS：{{ fmt(confirmSim.targetChars) }} 字符 · md5 {{ confirmSim.targetMd5.slice(0, 8) }} · sha1 {{ confirmSim.targetSha1_8 }} · 样式备份保留 {{ confirmSim.keepCount }} 份</div>
              <div class="mt-4">执行顺序：保存样式备份 → Anki 整库备份 → 逐类型写入 CSS（每类型失败自动重试 1 次）→（可选）统一历史模板 → 回读校验 CSS / 模板 / scm / notes·cards 行数 → 设为默认样式 → 自动同步。中途失败不会自动回滚，可在「备份与回滚」手动回滚。</div>
            </div>
          </details>

          <label class="chk-inline" style="margin-top:10px"><input type="checkbox" v-model="syncAfter" /><span>替换完成后自动同步 Anki（推荐；同步失败不影响已写入的样式）</span></label>
        </div>
        <div class="modal-ft">
          <button class="btn" @click="showConfirm = false">取消</button>
          <button class="btn primary" :disabled="!canApply" @click="doApply">{{ applyCtx.quick ? '确认一键替换' : '确认开始替换' }}</button>
        </div>
      </div>
    </div>

    <!-- 回滚弹窗 -->
    <div v-if="rb.open" class="mask" @click.self="rb.open = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd"><h3>回滚样式备份</h3><button class="x" @click="rb.open = false">✕</button></div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">备份</span><b class="mono">{{ rb.meta?.id }}</b></div>
            <div><span class="k">原始样式</span><b>{{ rb.meta?.assetName }}</b></div>
            <div><span class="k">备份时间</span><b>{{ rb.meta?.createdAt }}</b></div>
            <div><span class="k">备份内容</span><b>{{ fmt(rb.meta?.totals?.notetypes) }} 个类型 / {{ fmt(rb.meta?.totals?.notes) }} 条笔记</b></div>
          </div>
          <div v-if="rb.loading" class="muted-12" style="margin-top:10px">正在核对当前样式与备份差异…</div>
          <div v-if="rb.preview && !rb.result" class="note info" style="margin-top:10px">
            <span>↺</span>
            <span>将写回 <b>{{ rb.preview.diff }}</b> 个类型；<b>{{ rb.preview.same }}</b> 个已一致（跳过）<template v-if="rb.preview.missing">；<b>{{ rb.preview.missing }}</b> 个已不存在（跳过）</template>。回滚成功后恢复替换前的默认样式与微调参数<template v-if="rb.preview.templateBackupId">，并一并回滚同次模板变更</template>。</span>
          </div>
          <div v-if="rb.running" class="progress-card" style="margin-top:10px">
            <div class="sub-hd">{{ phaseLabel(rb.progress?.phase) }}</div>
            <div class="bar-wrap"><i :style="{ width: rb.progress?.total ? Math.min(100, Math.round(((rb.progress.done || 0) / rb.progress.total) * 100)) + '%' : '10%' }"></i></div>
            <div class="progress-meta"><span>{{ rb.progress?.message || '处理中…' }}</span><span>{{ rb.progress?.total ? `${rb.progress.done || 0} / ${rb.progress.total}` : '' }}</span></div>
          </div>
          <div v-if="rb.result" style="margin-top:10px">
            <div class="note" :class="rb.result.failed.length === 0 ? 'info' : 'danger'">
              <span>{{ rb.result.failed.length === 0 ? '✓' : '✕' }}</span>
              <div>
                <b>已恢复 {{ fmt(rb.result.restored) }} 个类型</b>（{{ fmt(rb.result.unchanged) }} 个原本一致）
                <div class="small">回读校验 {{ fmt(rb.result.verifyOk) }} / {{ fmt(rb.result.verifyChecked) }} 一致 · scm {{ rb.result.scmUnchanged ? '未变' : '有变化' }} · 耗时 {{ (rb.result.durationMs / 1000).toFixed(1) }}s</div>
                <div class="small">默认样式：{{ rb.result.defaultRestored || '未设置' }} · 微调参数：{{ rb.result.tweakRestored ? '已恢复' : '未修改' }}</div>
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
          <template v-else><button class="btn primary" @click="rb.open = false">关闭</button></template>
        </div>
      </div>
    </div>

    <!-- 模板统一确认弹窗 -->
    <div v-if="tpl.confirmOpen && tpl.plan" class="mask" @click.self="tpl.confirmOpen = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd"><h3>确认执行历史模板统一</h3><span class="tag blue" style="margin-left:8px">模板统一</span><button class="x" @click="tpl.confirmOpen = false">✕</button></div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">将统一类型</span><b>{{ fmt(tpl.plan.changeTypes) }} 个类型 / {{ fmt(tpl.plan.changeNotes) }} 条笔记</b></div>
            <div><span class="k">目标 CSS</span><b class="mono">{{ tpl.plan.targetAssetId }} · md5 {{ (tpl.plan.targetMd5 || '').slice(0, 8) }}</b></div>
            <div><span class="k">需人工确认类型</span><b>{{ fmt(tpl.plan.confirmTypes) }} 个（自动跳过）</b></div>
            <div><span class="k">集合 scm（当前）</span><b class="mono">{{ tpl.plan.scm }}</b></div>
          </div>
          <div class="note info" style="margin-top:10px">
            <span>↺</span>
            <span>将改写：{{ tplPlans.map(p => `${p.name}（${fmt(p.noteCount)}）`).join('、') }}。执行顺序：保存模板备份 → Anki 整库备份 → updateModelTemplates → 回读校验双卡结构 → 自动同步。可在「备份与回滚 → 模板备份」一键还原。</span>
          </div>
        </div>
        <div class="modal-ft">
          <button class="btn" @click="tpl.confirmOpen = false">取消</button>
          <button class="btn primary" :disabled="tpl.running" @click="doTemplateApply">确认执行模板统一</button>
        </div>
      </div>
    </div>

    <!-- 模板回滚弹窗 -->
    <div v-if="tplRb.open" class="mask" @click.self="tplRb.open = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd"><h3>回滚模板备份</h3><button class="x" @click="tplRb.open = false">✕</button></div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">备份</span><b class="mono">{{ tplRb.meta?.id }}</b></div>
            <div><span class="k">备份时间</span><b>{{ tplRb.meta?.createdAt }}</b></div>
            <div><span class="k">包含类型</span><b>{{ fmt(tplRb.preview?.notetypes) }} 个</b></div>
            <div><span class="k">内容</span><b>{{ (tplRb.preview?.items || []).map(i => i.name).join('、') || '—' }}</b></div>
          </div>
          <div v-if="tplRb.loading" class="muted-12" style="margin-top:10px">正在读取模板备份…</div>
          <div v-if="tplRb.result" class="note" :class="(tplRb.result.failed?.length || tplRb.result.verifyMismatch?.length) ? 'danger' : 'info'" style="margin-top:10px">
            <span>{{ (tplRb.result.failed?.length || tplRb.result.verifyMismatch?.length) ? '✕' : '✓' }}</span>
            <div>
              <b>已回滚 {{ fmt(tplRb.result.restored) }} / 计划 {{ fmt(tplRb.result.planned) }} 个类型</b>
              <div class="small" v-if="tplRb.result.verifyMismatch?.length">回读不一致：{{ tplRb.result.verifyMismatch.join('、') }}</div>
              <div class="small" v-for="f in tplRb.result.failed || []" :key="f.name">失败：{{ f.name }} — {{ f.error }}</div>
            </div>
          </div>
          <div v-if="tplRb.err" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ tplRb.err }}</span></div>
        </div>
        <div class="modal-ft">
          <template v-if="!tplRb.result">
            <label class="chk-inline" style="margin-right:auto"><input type="checkbox" v-model="tplRb.syncAfter" /><span>回滚后自动同步 Anki</span></label>
            <button class="btn" @click="tplRb.open = false">取消</button>
            <button class="btn primary" :disabled="tplRb.running || tplRb.loading || !tplRb.preview" @click="doTplRollback">{{ tplRb.running ? '正在回滚…' : '确认回滚' }}</button>
          </template>
          <template v-else><button class="btn primary" @click="tplRb.open = false">关闭</button></template>
        </div>
      </div>
    </div>

    <!-- 技能发布确认弹窗 -->
    <div v-if="skillPublish.confirmOpen && skillPub.data" class="mask" @click.self="skillPublish.confirmOpen = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd"><h3>确认同步并发布技能</h3><span class="tag blue" style="margin-left:8px">{{ skillPub.data.status?.autoBump }} 版本</span><button class="x" @click="skillPublish.confirmOpen = false">✕</button></div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">版本变化</span><b>v{{ skillPub.data.status?.skillVersion }} → v{{ skillPub.data.status?.nextVersion }}</b></div>
            <div><span class="k">版本判定依据</span><b>{{ skillPub.data.status?.autoBump }}：{{ skillPub.data.status?.autoBumpReason }}</b></div>
            <div><span class="k">目标资产</span><b>{{ skillPub.data.status?.assetId }} · v{{ skillPub.data.status?.assetVersion }}</b></div>
            <div><span class="k">目标样式</span><b class="mono">md5 {{ (skillPub.data.status?.targetMd5 || '').slice(0, 8) }}… · 微调 {{ skillPub.data.status?.tweakParamCount }} 项</b></div>
            <div class="span-all"><span class="k">将执行</span><b>写入 styles/paper/style.css 与升级说明 → 跑门禁 → git commit + tag v{{ skillPub.data.status?.nextVersion }} → 备份并更新运行副本</b></div>
            <div class="span-all"><span class="k">技能仓库</span><b class="mono">{{ skillPub.data.skillDir }}</b></div>
          </div>
          <label class="chk-inline" style="margin-top:12px;align-items:flex-start"><input type="checkbox" v-model="skillPublish.pushRemote" /><span>本地发布后推送到 <b>GitHub / Gitee</b> 并等待 GitHub Release（默认勾选）</span></label>
          <div class="muted-12" style="margin-top:8px">只有点「确认发布」才会执行；点「取消」不会改动任何文件、版本号或远端。</div>
        </div>
        <div class="modal-ft">
          <button class="btn" @click="skillPublish.confirmOpen = false">取消</button>
          <button class="btn primary" @click="confirmSkillPublish">确认发布</button>
        </div>
      </div>
    </div>
  </div>
</template>



<style scoped>
.styles-page{max-width:1440px}
.mb-12{margin-bottom:12px}.mt-4{margin-top:4px}.mt-8{margin-top:8px}.mt-10{margin-top:10px}.mt-12{margin-top:12px}
.muted,.muted-12{color:var(--text-3)}
.muted-12{font-size:calc(11.5px * var(--fs-scale, 1));line-height:1.5}
.small{font-size:calc(11.5px * var(--fs-scale, 1))}
.mono{font-family:ui-monospace,Menlo,monospace}
.sub-hd{font-size:calc(12.5px * var(--fs-scale, 1));font-weight:650;margin-bottom:6px}
.unit{font-size:calc(11px * var(--fs-scale, 1));font-weight:500;color:var(--text-3)}
.ok-txt{color:#1c8a3e}.bad-txt{color:#c0271f}.warn-txt{color:#b25000}.primary-txt{color:#0071e3}
.inline-link{color:#0a84ff;text-decoration:none;cursor:pointer}
.link-btn{border:none;background:none;padding:2px 4px;font-size:calc(12px * var(--fs-scale, 1));color:#0a84ff;cursor:pointer;font-family:inherit;border-radius:5px}
.link-btn:hover{background:rgba(10,132,255,.09)}
.link-btn:disabled{opacity:.45;cursor:default}
.mini-tag{font-size:calc(10.5px * var(--fs-scale, 1));padding:0 6px;line-height:17px}
.tag.outline{box-shadow:inset 0 0 0 1px var(--line-1);background:rgba(255,255,255,.5)}
.note.ok{background:rgba(48,209,88,.10);color:#1c8a3e}
.main-tabs{margin-bottom:12px}
.tab-dot{width:7px;height:7px;border-radius:99px;background:#ff9f0a;display:inline-block}
.tab.on .tab-dot{background:#fff}
.tab-n-warn{background:rgba(255,159,10,.18);color:#9a5b00}
.tab.on .tab-n-warn{background:rgba(255,255,255,.25);color:#fff}

/* 进度与结果 */
.progress-card{margin-top:0;border:1px solid var(--border);border-radius:12px;padding:12px 14px;background:rgba(255,255,255,.55)}
.shared-progress{margin:0 0 12px;padding:14px 16px}
.bar-wrap{height:6px;border-radius:99px;background:rgba(0,0,0,.07);overflow:hidden;margin:6px 0}
.bar-wrap i{display:block;height:100%;border-radius:99px;background:#0a84ff;transition:width .2s ease}
.progress-meta{display:flex;justify-content:space-between;gap:10px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);margin-top:6px}
.result-card{margin-bottom:14px}
.result-kpis{margin-bottom:10px}
.result-foot{display:flex;flex-wrap:wrap;gap:6px 18px;margin:6px 0 8px}
.result-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:8px 16px;font-size:calc(12px * var(--fs-scale, 1))}
.result-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.result-grid .k{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.result-grid b{font-weight:600;word-break:break-word}
.result-grid .span-all{grid-column:1 / -1}
.legacy-sample-pair{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:14px;margin-top:10px;max-width:900px}
.tech-fold{border-top:1px dashed var(--line-1);padding-top:8px;margin-top:8px}
.tech-fold summary{cursor:pointer;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);user-select:none}
.tech-fold summary:hover{color:#0a84ff}
.tech-body{padding-top:8px;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2)}

/* 状态横幅 */
.status-hero{display:grid;grid-template-columns:minmax(0,1fr) auto;gap:22px;align-items:center;padding:18px 20px;margin-bottom:14px;position:relative;overflow:hidden}
.status-hero::before{content:'';position:absolute;left:0;top:0;bottom:0;width:4px;background:#ff9f0a}
.status-hero.clean::before{background:#30d158}
.status-hero.warn::before{background:#ff9f0a}
.sh-eyebrow{font-weight:600;letter-spacing:.02em}
.sh-title-row{display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-top:3px}
.sh-title-row h2{font-size:calc(19px * var(--fs-scale, 1));font-weight:650;letter-spacing:-.3px;margin:0;color:var(--text-1)}
.sh-verdict{display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-top:10px;font-size:calc(13.5px * var(--fs-scale, 1));color:var(--text-2)}
.sh-verdict b{color:var(--text-1);font-size:calc(15px * var(--fs-scale, 1));font-variant-numeric:tabular-nums}
.v-badge{width:22px;height:22px;border-radius:99px;display:inline-flex;align-items:center;justify-content:center;font-size:12px;font-weight:700;flex:none}
.v-badge.ok{background:rgba(48,209,88,.16);color:#1c8a3e}
.v-badge.warn{background:rgba(255,159,10,.18);color:#a86200}
.v-badge.err{background:rgba(255,69,58,.15);color:#c0271f}
.v-badge.loading{background:rgba(10,132,255,.13);color:#0a84ff}
.sh-chips{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-top:10px}
.chip-btn{display:inline-flex;align-items:center;gap:4px;border:1px solid rgba(10,132,255,.25);background:rgba(10,132,255,.07);color:#075bbb;border-radius:99px;padding:3px 10px;font-size:calc(11.5px * var(--fs-scale, 1));cursor:pointer;font-family:inherit;transition:all .15s}
.chip-btn:hover{background:rgba(10,132,255,.14)}
.chip-btn.kind{background:rgba(118,84,214,.08);border-color:rgba(118,84,214,.22);color:#5a3ec8}
.chip-btn.kind:hover{background:rgba(118,84,214,.15)}
.chip-btn.warn-chip{background:rgba(255,159,10,.11);border-color:rgba(255,159,10,.3);color:#925700}
.chip-plain{display:inline-flex;align-items:center;border-radius:99px;padding:3px 10px;font-size:calc(11.5px * var(--fs-scale, 1));background:rgba(48,209,88,.1);color:#1c8a3e}
.chip-plain.off{background:rgba(0,0,0,.06);color:var(--text-3)}
.drift-fold{margin-top:8px;font-size:calc(11.5px * var(--fs-scale, 1));color:#8a5600}
.drift-fold summary{cursor:pointer;user-select:none;font-weight:500}
.drift-body{margin-top:5px;padding:8px 10px;border-radius:8px;background:rgba(255,159,10,.09);line-height:1.6}
.sh-side{display:flex;flex-direction:column;align-items:stretch;gap:8px;min-width:250px;padding-left:18px;border-left:1px solid var(--line-1)}
.sh-cta{min-height:40px;font-size:calc(14px * var(--fs-scale, 1));font-weight:600;padding:0 20px;white-space:nowrap}
.sh-side-sub{display:flex;gap:8px}
.sh-side-sub .btn{flex:1}
.sh-recent{font-size:calc(11px * var(--fs-scale, 1));line-height:1.6;color:var(--text-3)}

/* 左配置 / 右预览 网格 */
.work-grid{display:grid;grid-template-columns:330px minmax(0,1fr);gap:14px;align-items:start;margin-bottom:14px}
.work-config{display:flex;flex-direction:column;gap:12px;min-width:0}
.cfg-card{padding:14px 15px}
.cfg-hd{display:flex;align-items:center;gap:8px;margin-bottom:10px}
.cfg-hd h3{font-size:calc(14px * var(--fs-scale, 1));font-weight:650;margin:0}
.cfg-hint{margin-left:auto}
.step-no{width:20px;height:20px;border-radius:99px;background:rgba(10,132,255,.12);color:#0a84ff;font-size:11.5px;font-weight:700;display:inline-flex;align-items:center;justify-content:center;flex:none}

.asset-pick-list{display:flex;flex-direction:column;gap:6px}
.ap-item{text-align:left;border:1px solid var(--border);border-radius:10px;padding:8px 10px;background:rgba(255,255,255,.55);cursor:pointer;font-family:inherit;transition:all .15s;color:var(--text-1)}
.ap-item:hover{background:#fff;border-color:rgba(10,132,255,.3)}
.ap-item.on{border-color:rgba(10,132,255,.55);background:rgba(10,132,255,.07);box-shadow:0 0 0 2px rgba(10,132,255,.08)}
.ap-top{display:flex;align-items:center;gap:5px;font-size:calc(12.5px * var(--fs-scale, 1))}
.ap-top b{font-weight:600}
.ap-check{margin-left:auto;color:#0a84ff;font-weight:700}
.ap-sub{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-top:3px;line-height:1.4;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.cfg-foot-row{display:flex;align-items:center;justify-content:space-between;margin-top:8px;gap:6px}
.link-group{display:flex;align-items:center;gap:4px}

.full-seg{display:flex;width:100%;box-sizing:border-box}
.full-seg button{flex:1;justify-content:center}
.scope-brief{margin-top:8px;line-height:1.6}
.deck-picker{margin-top:10px}
.pick-bar{display:flex;gap:6px;margin-bottom:6px}
.pick-bar .input{flex:1;height:32px;min-width:0}
.pick-sub-bar{display:flex;align-items:center;justify-content:space-between;margin-bottom:6px}
.deck-list{border:1px solid var(--border);border-radius:10px;overflow:auto;background:rgba(255,255,255,.65)}
.deck-list.slim{max-height:220px}
.deck-row{display:flex;align-items:center;gap:7px;padding:5px 10px;font-size:calc(12px * var(--fs-scale, 1));cursor:pointer;border-bottom:1px solid rgba(0,0,0,.035);user-select:none}
.deck-row:last-child{border-bottom:none}
.deck-row:hover{background:rgba(10,132,255,.06)}
.deck-row.on{background:rgba(10,132,255,.11)}
.chk{width:14px;height:14px;border-radius:4px;border:1.5px solid rgba(0,0,0,.22);background:#fff;flex:none;box-sizing:border-box;position:relative}
.chk.on{background:#0a84ff;border-color:#0a84ff}
.chk.on::after{content:'✓';position:absolute;inset:0;color:#fff;font-size:10px;line-height:12px;text-align:center;font-weight:700}
.deck-nm{flex:1;min-width:0;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.deck-cnt{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);font-variant-numeric:tabular-nums}
.picked-chips{display:flex;flex-wrap:wrap;gap:5px;margin-top:8px}
.chip{font-size:calc(11px * var(--fs-scale, 1));background:rgba(10,132,255,.11);color:#0057c2;border-radius:20px;padding:2px 8px;cursor:pointer;max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.chip:hover{background:rgba(255,69,58,.14);color:#c0271f}
.scope-note{margin-top:8px;line-height:1.5}

.switch-row{display:flex;align-items:flex-start;gap:8px;cursor:pointer;font-size:calc(12.5px * var(--fs-scale, 1))}
.switch-row input{margin-top:3px;accent-color:#0a84ff}
.switch-row b{font-weight:600}
.fix-brief{margin-top:9px;padding:8px 10px;border-radius:9px;background:rgba(10,132,255,.06);font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2);line-height:1.5}
.inline-fold{margin-top:4px;font-size:calc(11.5px * var(--fs-scale, 1))}
.inline-fold summary{cursor:pointer;color:#0a84ff}
.fix-detail-list{display:grid;grid-template-columns:1fr auto;gap:3px 12px;margin-top:6px;font-size:calc(11px * var(--fs-scale, 1))}
.fix-detail-list b{font-variant-numeric:tabular-nums}
.small-note{margin-top:8px;align-items:flex-start;padding:8px 10px;font-size:calc(11.5px * var(--fs-scale, 1))}
.small-note button{margin-left:4px}

/* 右侧预览 */
.work-preview{padding:16px 18px;min-width:0}
.wp-hd{display:flex;align-items:flex-start;justify-content:space-between;gap:12px;flex-wrap:wrap}
.wp-hd h3{font-size:calc(16px * var(--fs-scale, 1));font-weight:650;margin:0}
.wp-sub{margin-top:3px}
.wp-sub b{color:var(--text-2);font-weight:600}
.wp-tools{display:flex;align-items:center;gap:7px;flex-wrap:wrap}
.wp-tools .seg button{padding:4px 9px;font-size:calc(11.5px * var(--fs-scale, 1))}
.tool-check{display:inline-flex;align-items:center;gap:4px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2);cursor:pointer;padding:0 4px}
.tool-check input{accent-color:#0a84ff}
.night-on{background:#2c2c2e!important;color:#fff!important;border-color:#2c2c2e!important}

.wp-subbar{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-top:12px;padding:8px 10px;border-radius:10px;background:rgba(0,0,0,.025);border:1px solid var(--line-1)}
.kind-pills{display:flex;align-items:center;gap:5px;flex-wrap:wrap}
.kind-pill{border:1px solid transparent;background:rgba(255,255,255,.72);color:var(--text-2);border-radius:99px;padding:4px 11px;font-size:calc(12px * var(--fs-scale, 1));cursor:pointer;font-family:inherit;transition:all .15s;box-shadow:0 1px 2px rgba(0,0,0,.04)}
.kind-pill:hover{background:#fff;color:var(--text-1)}
.kind-pill.on{background:#0a84ff;color:#fff;font-weight:600;box-shadow:0 3px 8px -3px rgba(10,132,255,.55)}
.subbar-right{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
.mini-seg button{padding:3px 8px;font-size:calc(11px * var(--fs-scale, 1))}
.opt-l{display:inline-flex;align-items:center;gap:5px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.sel{height:27px;border:1px solid var(--border);border-radius:7px;padding:0 6px;font-size:calc(11.5px * var(--fs-scale, 1));background:#fff;color:var(--text-1)}
.sample-caption{display:flex;align-items:center;gap:6px;margin:8px 2px 6px;min-height:20px}
.cap-ellipsis{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}

.preview-stage{position:relative;border-radius:14px;background:linear-gradient(180deg,#f1f4f9,#eef1f6);padding:16px 10px 18px;border:1px solid var(--line-1);transition:background .2s}
.preview-stage.night{background:linear-gradient(180deg,#1b1d22,#15171b);border-color:rgba(255,255,255,.08)}
.preview-stage.night .frame-hd .muted-12{color:rgba(235,235,245,.6)}
.pair-wrap{display:flex;align-items:flex-start;justify-content:center;gap:24px;flex-wrap:wrap}
.pair-wrap.col{flex-direction:column;align-items:center;gap:16px}
.frame-col{display:flex;flex-direction:column;gap:7px;min-width:0}
.frame-hd{display:flex;align-items:center;gap:7px}
.frame-hd-note{max-width:210px;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.stage-loading-tag{position:absolute;top:8px;right:10px;background:rgba(255,255,255,.85);border-radius:99px;padding:2px 8px}
.all-grid{display:flex;flex-direction:column;gap:10px}
.all-row{display:flex;gap:14px;align-items:flex-start;border:1px solid var(--border);border-radius:12px;padding:10px 12px;background:rgba(255,255,255,.6)}
.preview-stage.night .all-row{background:rgba(255,255,255,.05)}
.all-lbl{flex:0 0 110px;display:flex;flex-direction:column;gap:4px;font-size:calc(12px * var(--fs-scale, 1));line-height:1.5}
.all-frames{display:flex;gap:12px;flex-wrap:wrap}
.af{display:flex;flex-direction:column;gap:4px;align-items:flex-start}

/* 模拟摘要与执行 */
.sim-summary{margin-top:12px;padding:12px 14px;border:1px solid var(--border);border-radius:12px;background:rgba(255,255,255,.55)}
.ss-numbers{display:flex;align-items:center;gap:16px;flex-wrap:wrap}
.ss-item{display:flex;align-items:baseline;gap:5px;font-size:calc(12px * var(--fs-scale, 1))}
.ss-item b{font-size:calc(22px * var(--fs-scale, 1));font-weight:650;font-variant-numeric:tabular-nums;letter-spacing:-.4px}
.ss-item b.hl{color:#0a84ff}
.ss-item em{font-style:normal;font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-left:2px}
.ss-item.warn b{color:#d98200}
.ss-unit{font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.ss-divider{width:1px;height:24px;background:var(--line-1)}
.exec-bar{position:sticky;bottom:10px;z-index:5;display:flex;align-items:center;justify-content:space-between;gap:14px;padding:12px 16px;margin-top:12px;border-radius:14px;border:1px solid rgba(10,132,255,.2);background:rgba(255,255,255,.92);backdrop-filter:blur(18px) saturate(180%);box-shadow:0 12px 30px -14px rgba(0,30,80,.32);flex-wrap:wrap}
.exec-info{display:flex;flex-direction:column;gap:3px;font-size:calc(13px * var(--fs-scale, 1));min-width:200px}
.exec-btns{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
.go-btn{min-height:37px;padding:0 20px;font-weight:600}
.sim-facts{display:flex;flex-wrap:wrap;gap:6px 16px;font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.group-row{display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:8px;font-size:calc(11.5px * var(--fs-scale, 1))}
.group-title{color:var(--text-3)}
.preview-lists{margin-top:10px;border:1px solid var(--border);border-radius:10px;padding:8px 10px;background:rgba(255,255,255,.4)}
.preview-lists summary{cursor:pointer;font-size:calc(12px * var(--fs-scale, 1));font-weight:600;color:var(--text-2)}
.preview-cols{display:grid;grid-template-columns:1fr 1fr;gap:14px;margin-top:10px}
.mini-table td,.mini-table th{font-size:calc(11.5px * var(--fs-scale, 1));padding:6px 8px}
.mini-table td:first-child{max-width:220px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}

/* 盘点诊断折叠 */
.diag-card{padding:0;margin-bottom:16px}
.diag-summary{display:flex;align-items:center;gap:12px;flex-wrap:wrap;padding:13px 18px;cursor:pointer;user-select:none;list-style:none}
.diag-summary::-webkit-details-marker{display:none}
.diag-summary b{font-size:calc(13.5px * var(--fs-scale, 1));font-weight:650}
.diag-more{margin-left:auto}
.diag-summary .diag-more::after{content:'▾';margin-left:4px}
.diag-card[open] .diag-summary .diag-more::after{content:'▴'}
.diag-body{padding:4px 18px 16px;border-top:1px solid var(--line-1);margin-top:2px}
.stats{display:grid;gap:10px;margin-bottom:0}
.kpi-row{grid-template-columns:repeat(4,minmax(0,1fr));margin-bottom:0}
.stat{padding:10px 12px;border:1px solid var(--border);border-radius:12px;background:rgba(255,255,255,.55);min-width:0}
.stat.hi{border-color:rgba(10,132,255,.28);background:rgba(10,132,255,.06)}
.stat.warn{border-color:rgba(255,159,10,.45);background:rgba(255,159,10,.08)}
.stat .k{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.stat .v{font-size:calc(21px * var(--fs-scale, 1));font-weight:650;letter-spacing:-.4px;line-height:1.3;margin-top:2px;font-variant-numeric:tabular-nums}
.stat .s{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-top:3px;line-height:1.4}
.smv{font-size:calc(15px * var(--fs-scale, 1))!important;padding-top:4px}
.sm-txt{font-size:calc(15px * var(--fs-scale, 1))!important;padding-top:4px}
.dist-block{margin-top:12px;padding:10px 12px;border:1px solid var(--border);border-radius:10px;background:rgba(255,255,255,.4)}
.dist-bar{display:flex;height:10px;border-radius:99px;overflow:hidden;background:rgba(0,0,0,.05)}
.dist-bar i{display:block;height:100%}
.seg-b1{background:#0a84ff}.seg-b2{background:#5ac8fa}.seg-b3{background:#30d158}.seg-b4{background:#ff9f0a}.seg-b5{background:#af52de}
.dist-legend{display:flex;flex-wrap:wrap;gap:6px 16px;margin-top:8px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2)}
.dist-legend span{display:inline-flex;align-items:center;gap:5px}
.dist-legend i{width:8px;height:8px;border-radius:3px;display:inline-block}
.inv-extra{margin-top:10px;display:flex;flex-direction:column;gap:8px}
.inv-tags{display:flex;flex-wrap:wrap;gap:6px}
.inv-details{border:1px solid var(--border);border-radius:10px;padding:8px 12px;background:rgba(255,255,255,.4)}
.inv-details summary{cursor:pointer;font-size:calc(12px * var(--fs-scale, 1));font-weight:600;color:var(--text-2)}
.audit-buckets{display:grid;grid-template-columns:repeat(5,minmax(0,1fr));gap:8px;margin-top:6px}
.audit-b{display:flex;flex-direction:column;gap:2px;border:1px solid var(--border);border-radius:9px;padding:7px 9px;background:rgba(255,255,255,.55);font-size:calc(11.5px * var(--fs-scale, 1))}

/* 样式库 */
.lib-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:16px}
.lib-card{border:1px solid var(--border);border-radius:15px;overflow:hidden;background:rgba(255,255,255,.65);display:flex;flex-direction:column;transition:all .18s var(--spring)}
.lib-card:hover{box-shadow:0 14px 32px -18px rgba(0,30,80,.3);transform:translateY(-1px)}
.lib-card.is-default{border-color:rgba(10,132,255,.45);box-shadow:0 0 0 3px rgba(10,132,255,.07)}
.lib-thumb-wrap{height:344px;display:flex;justify-content:center;align-items:flex-start;padding-top:14px;background:linear-gradient(180deg,#eef3fa,#e7edf7);border-bottom:1px solid var(--line-1);cursor:pointer;position:relative;overflow:hidden}
.lib-thumb-wrap .spf-wrap{box-shadow:0 18px 36px -20px rgba(0,20,50,.4)}
.lib-thumb-hover{position:absolute;bottom:12px;left:50%;transform:translateX(-50%) translateY(6px);background:rgba(20,25,35,.82);color:#fff;font-size:11.5px;padding:5px 12px;border-radius:99px;opacity:0;pointer-events:none;transition:all .18s;white-space:nowrap}
.lib-thumb-wrap:hover .lib-thumb-hover{opacity:1;transform:translateX(-50%) translateY(0)}
.lib-body{padding:13px 15px 14px;display:flex;flex-direction:column;gap:8px;flex:1}
.lib-title-row b{font-size:calc(14.5px * var(--fs-scale, 1));font-weight:650}
.lib-tags{display:flex;gap:5px;flex-wrap:wrap}
.lib-summary{margin:0;font-size:calc(12px * var(--fs-scale, 1));line-height:1.55;color:var(--text-2);min-height:38px}
.lib-brief{display:flex;align-items:center;gap:7px;flex-wrap:wrap;min-height:24px}
.brief-chip{display:inline-block;background:rgba(255,159,10,.13);color:#925700;border-radius:99px;padding:2px 9px;font-size:calc(11px * var(--fs-scale, 1))}
.brief-chip.kind{background:rgba(118,84,214,.11);color:#5a3ec8}
.lib-actions{display:flex;gap:6px;flex-wrap:wrap;margin-top:2px}
.asset-fold{margin-top:auto;padding-top:8px}
.tech-meta-line{margin-top:6px;word-break:break-all}
.asset-chlog{margin:6px 0;padding-left:16px;font-size:calc(11.5px * var(--fs-scale, 1));line-height:1.6;color:var(--text-2)}

/* 高级与备份 */
.maint-subnav{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;margin-bottom:12px}
.maint-seg{padding:4px}
.maint-seg button{padding:6px 16px}
.maint-seg button b{font-size:calc(11px * var(--fs-scale, 1))}
.plans-toolbar{display:flex;align-items:center;justify-content:space-between;gap:10px;flex-wrap:wrap;margin-top:16px}
.inner-result-card{background:rgba(255,255,255,.6)}
.tpl-plan{border:1px solid var(--border);border-radius:12px;padding:11px 13px;margin-top:10px;background:rgba(255,255,255,.5)}
.tpl-plan-hd{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:calc(13px * var(--fs-scale, 1))}
.plan-toggle-btn{margin-left:auto}
.tpl-note{margin-top:4px;line-height:1.5}
.tpl-map{display:flex;flex-wrap:wrap;gap:4px 14px;margin:6px 0 4px;color:var(--text-3)}
.tpl-map b{color:var(--text-1);font-weight:600}
.tpl-pair-grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px;margin-top:8px}
.tpl-col{display:flex;flex-direction:column;gap:4px;min-width:0}
.tpl-frame{width:100%;height:300px;border:1px solid var(--border);border-radius:12px;background:#fff}
.tpl-src{margin-top:4px}
.tpl-code{margin:4px 0 8px;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:rgba(0,0,0,.035);font-family:ui-monospace,Menlo,monospace;font-size:calc(10.5px * var(--fs-scale, 1));line-height:1.55;white-space:pre-wrap;word-break:break-word;max-height:160px;overflow:auto}
.keep-box{display:flex;align-items:center;gap:6px}
.keep-input{width:62px;height:30px;text-align:center;padding:0 6px}
.bak-tabs{display:inline-flex;margin-bottom:10px}
.backup-table td{font-size:calc(12px * var(--fs-scale, 1));padding:8px 10px}

/* 弹窗与确认框（保留原交互） */
.mask{position:fixed;inset:0;background:rgba(15,23,42,.38);backdrop-filter:blur(4px);z-index:100;display:flex;align-items:center;justify-content:center;padding:24px}
.modal{width:min(660px,94vw);max-height:88vh;overflow:auto;padding:18px 20px}
.modal-hd{display:flex;align-items:center;margin-bottom:12px}
.modal-hd h3{font-size:calc(16px * var(--fs-scale, 1));font-weight:650;margin:0}
.modal-hd .x{margin-left:auto;border:none;background:transparent;font-size:calc(15px * var(--fs-scale, 1));color:var(--text-3);cursor:pointer}
.modal-body{font-size:calc(12.5px * var(--fs-scale, 1));line-height:1.65;color:var(--text-2)}
.modal-ft{display:flex;align-items:center;justify-content:flex-end;gap:8px;margin-top:16px;flex-wrap:wrap}
.chk-inline{display:inline-flex;align-items:center;gap:6px;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2)}
.confirm-grid{display:grid;grid-template-columns:1fr 1fr;gap:8px 16px;font-size:calc(12px * var(--fs-scale, 1))}
.confirm-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.confirm-grid .k{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.confirm-grid b{font-weight:600;word-break:break-word}
.confirm-mode{display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:10px;padding:8px 10px;border-radius:9px;background:rgba(10,132,255,.07);font-size:calc(12px * var(--fs-scale, 1))}
.confirm-mode .k{color:var(--text-3)}
.confirm-mode b{font-weight:600;color:var(--text-1)}
.exec-steps{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-top:12px;padding:8px 10px;border-radius:10px;background:rgba(0,0,0,.03);font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.exec-steps span{background:#fff;padding:3px 9px;border-radius:7px;border:1px solid var(--line-1);color:var(--text-1);font-weight:500}
.exec-steps i{font-style:normal;opacity:.6}
.quick-actions{display:flex;align-items:center;gap:10px;flex-wrap:wrap;margin-top:14px}
.skill-pub-head{display:flex;align-items:center;gap:10px;flex-wrap:wrap}
.skill-pub-list{margin:6px 0 0;padding-left:18px;font-size:calc(12px * var(--fs-scale, 1));line-height:1.7;color:var(--text-2)}
.skill-pub-log{margin:0;max-height:280px;overflow:auto;padding:10px 12px;border:1px solid var(--border);border-radius:10px;background:rgba(0,0,0,.035);font-family:ui-monospace,Menlo,monospace;font-size:calc(11px * var(--fs-scale, 1));line-height:1.6;white-space:pre-wrap;word-break:break-word}
.empty{padding:16px;text-align:center;color:var(--text-3);font-size:calc(12px * var(--fs-scale, 1))}

@media (max-width:1240px){
  .work-grid{grid-template-columns:1fr}
  .work-config{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));align-items:start}
  .sh-side{min-width:230px}
}
@media (max-width:1000px){
  .lib-grid{grid-template-columns:1fr}
  .status-hero{grid-template-columns:1fr}
  .sh-side{border-left:none;border-top:1px solid var(--line-1);padding-left:0;padding-top:12px}
}
@media (max-width:900px){
  .work-config{grid-template-columns:1fr}
  .kpi-row{grid-template-columns:repeat(2,minmax(0,1fr))}
  .result-grid,.confirm-grid,.preview-cols,.tpl-pair-grid{grid-template-columns:1fr}
  .audit-buckets{grid-template-columns:repeat(2,minmax(0,1fr))}
  .legacy-sample-pair{grid-template-columns:1fr}
}
</style>
