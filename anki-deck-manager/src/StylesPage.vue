<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { message } from './ui'
import StylePreviewFrame from './components/StylePreviewFrame.vue'
import TweakModal from './components/TweakModal.vue'
import { STYLE_SAMPLES, STYLE_SAMPLE_MAP, buildPreviewDoc, stripStyles } from './styleSamples'

const emit = defineEmits(['changed'])

const loading = ref(false)
const err = ref('')
const catalog = ref({ assets: [], defaultAssetId: 'paper-sheet-v2', tweaks: {}, keepCount: 5, tweakDefaults: {} })
const inv = ref(null)
const styleTab = ref('quick')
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
const mockType = ref('qa') // qa / mcq / judge / cloze / code / all
const mockBase = ref('current') // current（库内当前样式）/ v1 / standard
const previewWidth = ref(390) // 390 | 768
const previewNight = ref(false)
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

async function refreshSample() {
  if (!activeAssetId.value) return
  const seq = ++sampleSeq
  sampleLoading.value = true
  sampleErr.value = ''
  try {
    const r = await invoke('style_real_card_sample', {
      assetId: activeAssetId.value,
      params: null,
      notetype: null,
    })
    if (seq !== sampleSeq) return
    sample.value = r
    if (!sample.value) previewTab.value = 'mock'
  } catch (e) {
    if (seq !== sampleSeq) return
    sample.value = null
    sampleErr.value = String(e)
    previewTab.value = 'mock'
  } finally {
    if (seq === sampleSeq) sampleLoading.value = false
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
watch(effectiveDefault, () => { refreshQuickSim() })
watch([scopeMode, selectedDecks], scheduleSim)
watch(scopeMode, () => { if (scopeMode.value === 'all') selectedDecks.value = new Set() })

// ---------------------------------------------------------------- 样式库操作

async function setDefault(id) {
  try {
    await invoke('style_set_default_asset', { assetId: id })
    catalog.value = { ...catalog.value, defaultAssetId: id }
    message.success('已设为默认样式（后续替换时默认选中）')
    await refreshQuickSim()
  } catch (e) { message.error(String(e)) }
}

// ---------------------------------------------------------------- 一键替换快捷操作

function openQuickPreview() {
  if (effectiveDefault.value) pickAsset(effectiveDefault.value)
  scopeMode.value = 'all'
  styleTab.value = 'sim'
}
function openQuickScope() { styleTab.value = 'scope' }
function openQuickTweak() { if (defaultAsset.value) openTweak(defaultAsset.value) }
function goBackups() { styleTab.value = 'bak' }
function goLibrary() { styleTab.value = 'lib' }
function retryQuickSim() { refreshQuickSim() }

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
      [id]: { params: view.params || {}, updatedAt: view.updatedAt, customized },
    },
  }
  tweak.value = { ...tweak.value, open: false }
  message.success(customized ? '微调已保存（尚未写入 Anki，替换后生效）' : '参数均为默认值，微调已清空')
  await refreshAllData()
}

async function onTweakReset() {
  const id = tweak.value.assetId
  const nextTweaks = { ...catalog.value.tweaks }
  delete nextTweaks[id]
  catalog.value = { ...catalog.value, tweaks: nextTweaks }
  tweak.value = { ...tweak.value, open: false }
  message.success('已恢复默认参数')
  await refreshAllData()
}

function tweakSummary(assetId) {
  const t = tweaks.value[assetId]
  if (!t || !t.params) return ''
  const items = (catalog.value.tweakSchema?.groups || []).flatMap(g => g.items || [])
  const map = Object.fromEntries(items.map(i => [i.key, i]))
  return Object.entries(t.params).map(([k, v]) => {
    const it = map[k]
    if (!it) return `${k}=${v}`
    if (it.control === 'select') {
      const o = (it.options || []).find(x => x.value === v)
      return `${it.label}=${o ? o.label : v}`
    }
    if (it.control === 'bool') return `${it.label}=${v ? '开启' : '关闭'}`
    return `${it.label}=${v}${it.unit || ''}`
  }).join(' · ')
}

// 默认样式当前已保存的微调摘要（用于一键替换 Hero）
const defaultTweak = computed(() => {
  const id = effectiveDefault.value
  const t = tweaks.value[id]
  return {
    customized: !!(t && t.params && Object.keys(t.params).length),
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
watch(styleTab, v => { if (v === 'skill' && !skillPub.value.loading) loadSkillStatus() })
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
        <button
          v-if="styleTab !== 'quick'"
          class="btn primary"
          :disabled="!quickReady || applying"
          :title="quickClean ? '全库笔记类型已是默认样式' : '按已设置的默认样式（含已保存微调）替换全库笔记样式'"
          @click="openQuickConfirm"
        >
          {{ applying ? '正在替换…' : (quickClean ? '全库已是默认样式' : (quickSimLoading ? '正在核对全库…' : '一键替换为默认样式')) }}
        </button>
        <button class="btn" :disabled="loading" @click="init()">刷新</button>
      </div>
    </div>

    <div class="tabs m-tabs" role="tablist" aria-label="笔记样式分区">
      <button role="tab" class="tab" :class="{ on: styleTab === 'quick' }" :aria-selected="styleTab === 'quick'" @click="styleTab = 'quick'">一键替换</button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'lib' }" :aria-selected="styleTab === 'lib'" @click="styleTab = 'lib'">样式库</button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'scope' }" :aria-selected="styleTab === 'scope'" @click="styleTab = 'scope'">替换范围</button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'sim' }" :aria-selected="styleTab === 'sim'" @click="styleTab = 'sim'">模拟对比与执行</button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'tpl' }" :aria-selected="styleTab === 'tpl'" @click="styleTab = 'tpl'">模板统一 <span v-if="inv?.nonSheetTypeCount" class="tab-n">{{ inv.nonSheetTypeCount }}</span></button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'bak' }" :aria-selected="styleTab === 'bak'" @click="styleTab = 'bak'">备份与记录 <span class="tab-n">{{ backupsData.backups.length }}</span></button>
      <button role="tab" class="tab" :class="{ on: styleTab === 'skill' }" :aria-selected="styleTab === 'skill'" @click="styleTab = 'skill'">技能发布</button>
    </div>

    <div v-if="err" class="note danger" style="margin-bottom:12px"><span>✕</span><span>{{ err }}</span></div>

    <!-- 执行进度（任意 Tab 可见） -->
    <div v-if="applying" class="progress-card shared-progress">
      <div class="sub-hd">{{ phaseLabel(progress?.phase) }}</div>
      <div class="bar-wrap"><i :style="{ width: progressPercent + '%' }"></i></div>
      <div class="progress-meta">
        <span>{{ progress?.message || '正在处理…' }}</span>
        <span>{{ progress?.total ? `${progress?.done || 0} / ${progress.total}` : '' }}</span>
      </div>
    </div>
    <div v-if="applyErr" class="note danger" style="margin-bottom:12px"><span>✕</span><span>{{ applyErr }}</span></div>

    <!-- 执行结果（任意 Tab 可见） -->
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
        <div v-if="applyResult.deleteButtonOn"><span class="k">删除按钮模板</span><b>已更新 {{ fmt(applyResult.templateWritten || 0) }} 个类型 · 模板备份 <span class="mono">{{ applyResult.templateBackupId || '—' }}</span></b></div>
        <div v-if="applyResult.compatEnabled"><span class="k">历史兼容层</span><b>已写入 v{{ applyResult.compatVersion }}（+{{ fmt(applyResult.compatChars) }} 字符）</b></div>
        <div v-if="applyResult.compatEnabled || applyResult.unifiedTemplateTypes"><span class="k">历史模板联动</span><b>{{ fmt(applyResult.unifiedTemplateTypes || 0) }} 个类型<template v-if="applyResult.unifiedEmptyTypes">（含空历史类型 {{ fmt(applyResult.unifiedEmptyTypes) }} 个）</template></b></div>
        <div v-if="applyResult.legacy"><span class="k">历史笔记修复范围</span><b>{{ fmt(applyResult.legacy.affectedNotes) }} / {{ fmt(applyResult.legacy.scannedNotes) }} 条（.b 冲突 {{ fmt(applyResult.legacy.patterns.bConflict) }} · 链接 {{ fmt(applyResult.legacy.patterns.mnappLinks) }} · 内联字号 {{ fmt(applyResult.legacy.patterns.inlineFontSize) }} · 旧容器 {{ fmt(applyResult.legacy.patterns.oldContainer) }}）</b></div>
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
          <button v-if="applyResult.sync && !applyResult.sync.ok" class="btn small" style="align-self:flex-start;margin-top:4px" :disabled="retryingApplySync" @click="retryApplySync">
            {{ retryingApplySync ? '正在同步…' : '关闭 Anki 浏览/编辑窗口后重试同步' }}
          </button>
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
      <div v-if="applyResult.compatEnabled" class="legacy-sample-wrap" style="margin-top:10px">
        <button class="btn small" :disabled="legacySampleLoading" @click="loadLegacySample">{{ legacySampleLoading ? '抽取中…' : '抽 1 张历史卡（MarginNote3New）看修复后效果' }}</button>
        <div v-if="legacySample" class="legacy-sample-pair">
          <div><div class="ptag">修复前（库内现行 CSS）</div><iframe class="phone-frame legacy-frame" sandbox="" :srcdoc="legacyBeforeDoc"></iframe></div>
          <div><div class="ptag after">修复后（含历史兼容层）</div><iframe class="phone-frame legacy-frame" sandbox="" :srcdoc="legacyAfterDoc"></iframe></div>
        </div>
      </div>
    </div>

    <div v-if="quickSim?.driftDetected" class="note warn drift-note">
      <span>!</span>
      <span><b>检测到样式漂移：</b>最近一次一键替换在 {{ quickSim.lastApply?.appliedAt || '—' }}，但当前有 <b>{{ fmt(quickSim.changeTypes) }} 个类型</b>（{{ fmt(quickSim.changeNotes) }} 条笔记）的 CSS 又偏离了「{{ defaultAsset?.shortName || effectiveDefault }}」默认样式（可能被历史导入或技能回写<template v-if="driftReasonText">；原因：{{ driftReasonText }}</template>）。点击「一键替换为默认样式」即可重新统一。</span>
    </div>

    <div class="tab-panels">

    <div v-show="styleTab === 'quick'" class="tab-panel">

    <!-- 0. 一键替换（按默认样式 · 全库） -->
    <div class="glass card quick-hero" style="margin-bottom:12px">
      <div class="card-head">
        <h3>按默认样式一键替换（全库）</h3>
        <span class="desc">目标固定为「已设置的默认样式 + 已保存微调」，一次替换库内全部有笔记的笔记类型</span>
        <div class="right">
          <button class="btn small" :disabled="quickSimLoading" @click="retryQuickSim">{{ quickSimLoading ? '核对中…' : '重新核对' }}</button>
        </div>
      </div>

      <div class="quick-style">
        <div class="quick-title">
          <span class="quick-dot"></span>
          <b>{{ defaultAsset?.name || effectiveDefault }}</b>
          <span v-if="defaultAsset?.shortName" class="tag blue">{{ defaultAsset.shortName }}</span>
          <span v-if="defaultTweak.customized" class="tag warn">已微调</span>
          <span v-else class="tag outline">未微调</span>
          <span v-if="inv?.defaultSource" class="muted small">{{ inv.defaultSource === 'user' ? '用户指定' : '清单默认' }}</span>
        </div>
        <div v-if="defaultTweak.customized" class="quick-tweak" :title="defaultTweak.summary">
          <span class="tag warn">微调生效中</span>
          <span class="mono muted small">{{ defaultTweak.summary || '—' }}</span>
        </div>
        <div class="quick-facts muted small">
          <label class="chk-inline compat-switch">
            <input type="checkbox" :checked="compatOn" :disabled="compatBusy || quickSimLoading" @change="toggleCompat" />
            <span>历史兼容层 <span class="mono">v{{ quickCompat?.version || 1 }}</span>{{ compatOn ? '（已追加到有效样式末尾）' : '（已关闭）' }}</span>
          </label>
          <span class="dot">·</span>
          <span>资产 <span class="mono">{{ effectiveDefault }}</span></span>
          <template v-if="quickSim">
            <span class="dot">·</span>
            <span>目标 CSS {{ fmt(quickSim.targetChars) }} 字符 · <span class="mono">md5 {{ (quickSim.targetMd5 || '').slice(0, 8) }}</span><template v-if="quickSim.tweakOverridden"> · 含微调参数</template></span>
          </template>
          <template v-else-if="defaultAsset">
            <span class="dot">·</span>
            <span>{{ fmt(defaultAsset.chars) }} 字符 · <span class="mono">md5 {{ defaultAsset.md5.slice(0, 8) }}</span></span>
          </template>
        </div>
      </div>

      <div v-if="quickSim && !quickSimErr" class="stats quick-kpis">
        <div class="stat hi"><div class="k">将替换</div><div class="v">{{ fmt(quickSim.changeTypes) }} <span class="unit">个类型</span></div><div class="s"><template v-if="quickSim.changeNotes > 0"><b>{{ fmt(quickSim.changeNotes) }}</b> 条笔记</template><template v-else>仅统一无笔记历史类型的 CSS</template></div></div>
        <div class="stat"><div class="k">已是当前默认样式（CSS 一致）</div><div class="v">{{ fmt(quickSim.alreadyTypes) }} <span class="unit">个类型</span></div><div class="s">{{ fmt(quickSim.alreadyNotes) }} 条笔记<template v-if="(quickSim.alreadyNonSheet?.typeCount || 0) > 0"> · <b class="warn-txt">{{ fmt(quickSim.alreadyNonSheet.typeCount) }} 个模板未统一</b></template></div></div>
        <div class="stat" :class="{ warn: ((quickSim.templateRisk?.typeCount || 0) + (quickSim.alreadyNonSheet?.typeCount || 0)) > 0 }"><div class="k">模板不含 sheet</div><div class="v">{{ fmt((quickSim.templateRisk?.typeCount || 0) + (quickSim.alreadyNonSheet?.typeCount || 0)) }} <span class="unit">个类型</span></div><div class="s">待替换 {{ fmt(quickSim.templateRisk?.typeCount || 0) }} 个 · CSS 已一致但模板未统一 {{ fmt(quickSim.alreadyNonSheet?.typeCount || 0) }} 个</div></div>
      </div>
      <div v-else-if="quickSimErr" class="note danger quick-note"><span>✕</span><span>全库核对失败：{{ quickSimErr }}</span><button class="btn small" style="margin-left:auto" :disabled="quickSimLoading" @click="retryQuickSim">重试</button></div>
      <div v-else class="stats quick-kpis quick-skel"><div class="stat"><div class="k">正在核对全库…</div><div class="v">—</div><div class="s">读取只读快照 · 计算将替换类型与模板兼容性</div></div></div>

      <div v-if="quickSim && histLegacy && histLegacy.affectedNotes > 0" class="note info quick-note hist-fix">
        <span>🩹</span>
        <div>
          <b>历史笔记修复（随本次一键替换生效）：</b>候选历史笔记 {{ fmt(histLegacy.scannedNotes) }} 条中命中 <b>{{ fmt(histLegacy.affectedNotes) }} 条</b>
          <div class="small hist-fix-list">
            <span v-for="r in legacyStatRows" :key="r.k" class="hist-fix-item">{{ r.label }} <b>{{ fmt(r.n) }}</b> 条</span>
            <span v-if="histLegacy.emptyHistoryTypes" class="hist-fix-item">空历史类型 <b>{{ fmt(histLegacy.emptyHistoryTypes) }}</b> 个</span>
            <span v-if="histLegacy.clozeNotes" class="hist-fix-item">含 cloze 标记 <b>{{ fmt(histLegacy.clozeNotes) }}</b> 条（仅统计，模板保留原文）</span>
          </div>
          <div class="small muted" style="margin-top:2px">历史兼容层 v{{ histLegacy.compatVersion }} · {{ compatOn ? '已纳入本次替换，无需额外操作' : '已关闭：历史笔记不会被修复，建议开启后再替换' }}</div>
        </div>
      </div>
      <div v-if="quickClean" class="note ok quick-note"><span>✓</span><span>全库笔记类型 CSS 已是当前默认样式（{{ fmt(quickSim.selectedTypes) }} 个类型 / {{ fmt(quickSim.selectedNotes) }} 条笔记），无需替换。</span></div>
      <div v-else-if="quickSim && (quickSim.templateRisk?.typeCount || 0) > 0" class="note warn quick-note">
        <span>!</span>
        <span>其中 <b>{{ fmt(quickSim.templateRisk.typeCount) }} 个模板不含 &lt;div class="sheet"&gt;（{{ fmt(quickSim.templateRisk.noteCount) }} 条笔记）</b>，替换后仅统一 CSS、不呈现双卡版式；确认替换时需勾选同意：{{ quickSim.templateRisk.typeNames?.join('、') }}</span>
      </div>
      <div v-if="quickSim && (quickSim.alreadyNonSheet?.typeCount || 0) > 0" class="note warn quick-note already-nonsheet">
        <span>!</span>
        <div>
          <b>CSS 已统一，但 {{ fmt(quickSim.alreadyNonSheet.typeCount) }} 个历史类型（{{ fmt(quickSim.alreadyNonSheet.noteCount) }} 条笔记）的模板仍不含 &lt;div class="sheet"&gt;，在 Anki 里看不到双卡 + 答案胶囊效果：</b>
          <div class="small" style="margin-top:2px">{{ quickSim.alreadyNonSheet.typeNames?.join('、') }}<template v-if="quickSim.alreadyNonSheet.typeCount > quickSim.alreadyNonSheet.typeNames.length"> 等</template></div>
          <div style="margin-top:6px"><button class="btn small primary" @click="styleTab = 'tpl'">去统一历史模板 →</button></div>
        </div>
      </div>
      <div v-else-if="quickSim?.emptyScope" class="note warn quick-note"><span>!</span><span>库内暂无可替换的笔记类型（请确认 Anki 集合可读取）。</span></div>

      <div v-if="quickSim?.deleteButtonOn" class="note quick-note" :class="quickDeleteInstalled ? 'info' : 'warn'">
        <span>🗑</span>
        <div>
          <b>已开启「删除此卡」按钮：</b>本次一键替换将写入按钮样式（微调覆盖层），并为 {{ fmt(quickSim.templateChangeTypes || 0) }} 个类型更新卡片模板（答案面末尾注入按钮标记）。
          <template v-if="!quickDeleteInstalled">
            <div class="small" style="margin-top:4px">尚未安装/更新配套 Anki 插件「{{ quickDeletePlug.data?.name || 'AnkiHub 一键删卡' }}」：按钮可见但点击无效，需安装并重启 Anki 后才能真正删除当前卡片。</div>
            <div style="margin-top:6px; display:flex; gap:8px; align-items:center; flex-wrap:wrap">
              <button class="btn small primary" :disabled="quickDeletePlug.installing" @click="installQuickDeleteAddon()">{{ quickDeletePlug.installing ? '安装中…' : (quickDeletePlug.data?.installed ? '更新配套插件' : '安装配套插件') }}</button>
              <span v-if="quickDeletePlug.err" class="small bad-txt">{{ quickDeletePlug.err }}</span>
              <span v-else class="small muted">目标目录：{{ quickDeletePlug.data?.dir || '—' }}</span>
            </div>
          </template>
          <div v-else class="small" style="margin-top:4px">配套插件已安装 v{{ quickDeletePlug.data?.version || '—' }}（需重启 Anki 加载新插件）。</div>
        </div>
      </div>

      <div class="quick-actions">
        <button class="btn primary quick-go" :disabled="!quickReady || applying" @click="openQuickConfirm">
          {{ applying ? '正在替换…' : (quickClean ? '全库已是默认样式' : (quickSimLoading ? '正在核对全库…' : '一键替换为默认样式…')) }}
        </button>
        <button class="btn" @click="openQuickPreview">先看替换前后对比</button>
        <button class="btn" :disabled="!defaultAsset" @click="openQuickTweak">微调默认样式</button>
        <button class="btn" @click="openQuickScope">只替换指定牌组</button>
        <button class="btn" @click="goLibrary">换默认样式</button>
      </div>
      <div class="quick-hint muted small">
        执行前自动保存样式备份与 Anki 整库备份 → 逐类型写入 → 回读校验 → 设为默认并自动同步；可在「备份与记录」一键回滚。
      </div>

      <div class="quick-recent">
        <template v-if="quickSim?.lastApply">
          <span>上次一键替换：<b>{{ quickSim.lastApply.appliedAt }}</b><template v-if="quickSim.lastApply.changedTypes != null"> · {{ fmt(quickSim.lastApply.changedTypes) }} 个类型</template><template v-if="quickSim.lastApply.changedNotes != null"> / {{ fmt(quickSim.lastApply.changedNotes) }} 条笔记</template></span>
          <span class="sp"></span>
        </template>
        <template v-if="latestBackup">
          <span>最近一次备份：<b>{{ latestBackup.createdAt }}</b> · {{ latestBackup.assetName }} · {{ fmt(latestBackup.totals?.notetypes) }} 个类型 / {{ fmt(latestBackup.totals?.notes) }} 条笔记</span>
          <span class="sp"></span>
          <button class="btn small" @click="goBackups">查看备份 / 回滚 →</button>
        </template>
        <template v-else>
          <span>还没有替换记录；首次替换会自动创建样式备份与 Anki 整库备份。</span>
        </template>
      </div>
    </div>

    <!-- 库内盘点 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>库内样式盘点</h3>
        <span class="desc">只读快照统计，不含任何写操作</span>
        <div class="right">
          <span class="muted small">{{ inv?.snapshotAt ? `快照 ${inv.snapshotAt}` : '' }}</span>
        </div>
      </div>
      <div v-if="inv" class="stats kpi-row">
        <div class="stat"><div class="k">笔记类型</div><div class="v">{{ fmt(inv.totalTypes) }}</div><div class="s">有笔记 {{ fmt(inv.typesWithNotes) }} · 无笔记历史类型 {{ fmt(inv.noNoteTypes) }} · paper-sheet 家族 {{ fmt(inv.paperTypes) }}</div></div>
        <div class="stat"><div class="k">笔记总数</div><div class="v">{{ fmt(inv.totalNotes) }}</div><div class="s">卡片 {{ fmt(inv.totalCards) }} · 牌组 {{ fmt(inv.deckCount) }}</div></div>
        <div class="stat hi"><div class="k">已是当前默认样式（CSS 一致）</div><div class="v">{{ fmt(inv.css?.target?.typeCount || 0) }} <span class="unit">/ {{ fmt(inv.totalTypes) }} 个类型</span></div><div class="s">{{ fmt(inv.css?.target?.noteCount || 0) }} 条笔记 · 模板也统一 {{ fmt(inv.unifiedTypes) }} 个类型 / {{ fmt(inv.unifiedNotes) }} 条笔记<template v-if="inv.pendingTypes > 0"> · <b class="warn-txt">未统一 {{ fmt(inv.pendingTypes) }} 个（{{ fmt(inv.pendingNotes) }} 条笔记）</b></template></div></div>
        <div class="stat" :class="{ warn: (inv.pendingTypes || 0) > 0 }"><div class="k">非当前默认样式（需替换）</div><div class="v">{{ fmt((inv.css?.paper-sheet-v2?.typeCount || 0) + (inv.css?.['paper-sheet-compact-v1']?.typeCount || 0) + (inv.css?.['paper-sheet-standard']?.typeCount || 0) + (inv.css?.legacyTweak?.typeCount || 0) + (inv.css?.other?.typeCount || 0)) }} <span class="unit">个类型</span></div><div class="s">v2 基础 {{ fmt(inv.css?.paper-sheet-v2?.typeCount || 0) }} · v1 {{ fmt(inv.css?.['paper-sheet-compact-v1']?.typeCount || 0) }} · 标准 {{ fmt(inv.css?.['paper-sheet-standard']?.typeCount || 0) }} · 旧微调 {{ fmt(inv.css?.legacyTweak?.typeCount || 0) }} · 其他 {{ fmt(inv.css?.other?.typeCount || 0) }}</div></div>
      </div>
      <div v-if="inv" class="inv-extra">
        <div class="inv-tags">
          <span class="tag" :class="inv.noNoteTypesNonTarget ? 'warn' : 'green'">无笔记历史类型 {{ fmt(inv.noNoteTypes) }} 个（CSS 未统一 {{ fmt(inv.noNoteTypesNonTarget) }} 个）</span>
          <span v-if="inv.nonSheetTypeCount" class="tag warn">模板不含 sheet {{ fmt(inv.nonSheetTypeCount) }} 个 / {{ fmt(inv.nonSheetNoteCount) }} 条笔记</span>
          <span v-if="inv.missingFieldTypes?.length" class="tag warn">模板引用缺失字段 {{ fmt(inv.missingFieldTypes.length) }} 个类型</span>
          <span v-if="inv.otherTypeCount" class="tag">非 paper 家族 {{ fmt(inv.otherTypeCount) }} 个类型（已纳入全库替换）</span>
          <span class="tag outline">当前默认 {{ inv.targetAssetId }} · md5 {{ (inv.targetMd5 || '').slice(0, 8) }}<template v-if="inv.tweakOverridden"> · 含微调</template></span>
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
                <td>
                  <span v-for="r in p.reasons" :key="r" class="tag" :class="r === 'css' ? 'warn' : 'blue'" style="margin-right:4px">{{ r === 'css' ? 'CSS≠默认' : '模板无 sheet' }}</span>
                </td>
                <td>{{ p.group }}</td>
              </tr>
              <tr v-if="!invPending.length"><td colspan="4" class="empty">没有待统一类型</td></tr>
            </tbody>
          </table>
          <div v-if="invPending.length > 40" class="muted small" style="margin-top:4px">仅展示前 40 个；完整清单见「模板统一」页或导出审计。</div>
        </details>

        <details class="inv-details" @toggle="e => { if (e.target.open && !legacyScan) loadLegacyScan() }">
          <summary>历史笔记（只读扫描{{ histLegacy ? ` · ${fmt(histLegacy.affectedNotes)} 条命中` : '' }}）</summary>
          <template v-if="histLegacy">
            <div class="small muted" style="margin-top:6px">候选历史类型 {{ fmt(histLegacy.candidateTypes) }} 个 / 扫描 {{ fmt(histLegacy.scannedNotes) }} 条笔记；命中任一历史形态 <b>{{ fmt(histLegacy.affectedNotes) }}</b> 条（历史兼容层 v{{ histLegacy.compatVersion }}，{{ histLegacy.compatEnabled ? '已开启' : '已关闭' }}）</div>
            <table class="table mini-table" style="margin-top:6px">
              <thead><tr><th>历史形态</th><th class="num">命中笔记</th><th>修复方式</th></tr></thead>
              <tbody>
                <tr v-for="r in legacyStatRows" :key="r.k"><td>{{ r.label }}</td><td class="num">{{ fmt(r.n) }}</td><td>历史兼容层</td></tr>
                <tr><td>空历史类型（模板不含 sheet）</td><td class="num">{{ fmt(histLegacy.emptyHistoryTypes) }} 个类型</td><td>一键替换时可选统一模板</td></tr>
              </tbody>
            </table>
            <div class="small muted" style="margin-top:4px">题答同文（摘录卡 Front≈Back）属数据结构，不在样式修复范围。</div>
          </template>
          <div v-else class="muted small" style="margin-top:6px">加载中…</div>
        </details>

        <details class="inv-details">
          <summary>只读审计（A/B/C/D/E 分桶{{ tpl.audit ? ' · 已加载' : '' }}）</summary>
          <div style="margin:8px 0"><button class="btn small" :disabled="tpl.auditLoading" @click="loadAudit">{{ tpl.auditLoading ? '审计中…' : (tpl.audit ? '重新审计' : '运行只读审计') }}</button></div>
          <template v-if="tpl.audit">
            <div class="audit-buckets">
              <div v-for="k in ['a','b','c','d','e']" :key="k" class="audit-b">
                <b>{{ k.toUpperCase() }} 桶</b>
                <span>{{ fmt(tpl.audit.buckets?.[k]?.typeCount) }} 个类型<template v-if="tpl.audit.buckets?.[k]?.noteCount"> / {{ fmt(tpl.audit.buckets[k].noteCount) }} 条笔记</template></span>
                <span class="muted small">{{ tpl.audit.buckets?.[k]?.label }}</span>
              </div>
            </div>
            <details v-if="tpl.audit.cTypes?.length" class="inv-details">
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
      <div v-else class="empty">加载中…</div>
    </div>

    </div>

    <div v-show="styleTab === 'lib'" class="tab-panel">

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

    </div>
    <div v-show="styleTab === 'scope'" class="tab-panel">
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
        <span>全量范围 = 库内<strong>全部笔记类型</strong>（当前共 {{ fmt(inv?.totalTypes || 0) }} 个：有笔记 {{ fmt(inv?.typesWithNotes || 0) }} 个 / {{ fmt(inv?.totalNotes || 0) }} 条笔记，另含无笔记历史类型 {{ fmt(inv?.noNoteTypes || 0) }} 个，CSS 一并统一为当前默认样式）。模板不含 <code>&lt;div class="sheet"&gt;</code> 的历史类型会在模拟/确认步骤单独列出，并可在「模板统一」页补齐双卡结构。</span>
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

    </div>
    <div v-show="styleTab === 'sim'" class="tab-panel tab-panel-sim">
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
          <span>本次范围包含 <b>{{ fmt(sim.nonPaperTypes) }} 个非 paper-sheet 家族类型（{{ fmt(sim.nonPaperNotes) }} 条笔记）</b>：替换后会统一为当前默认 CSS（全库替换已包含无笔记历史类型）；其中模板不含 <code>&lt;div class="sheet"&gt;</code> 的类型在替换后仍只统一 CSS，可在「模板统一」页查看清单并补齐双卡结构。</span>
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
          <div class="mock-toolbar">
            <div class="mock-tabs">
              <button v-for="t in mockTypes" :key="t.k" class="btn small" :class="{ primary: mockType === t.k }" @click="mockType = t.k">{{ t.label }}</button>
            </div>
            <div class="mock-opts">
              <label class="opt-l">替换前（基准）
                <select class="sel" v-model="mockBase">
                  <option value="current">库内当前样式（默认）</option>
                  <option value="v1">上一代紧凑版 v1</option>
                  <option value="standard">标准版（宽屏）</option>
                </select>
              </label>
              <label class="opt-l">宽度
                <select class="sel" v-model.number="previewWidth">
                  <option :value="390">手机 390</option>
                  <option :value="768">桌面 768</option>
                </select>
              </label>
              <label class="chk-inline"><input type="checkbox" v-model="previewNight" /><span>夜间</span></label>
            </div>
          </div>

          <template v-if="mockType !== 'all'">
            <div class="pair-grid">
              <div class="phone-col">
                <div class="phone-hd"><span class="tag outline">替换前（示意）</span><span class="muted small">{{ mockBaseLabel }}</span></div>
                <StylePreviewFrame :css="mockBeforeCss" :body="curMockSample.body" :width="previewWidth" :height="mockPairHeight" :scale="mockPairScale" :night="previewNight" />
              </div>
              <div class="phone-col">
                <div class="phone-hd"><span class="tag green">替换后</span><span class="muted small">{{ activeAsset?.shortName }} · md5 {{ sim.targetMd5.slice(0, 8) }}<template v-if="sim.tweakOverridden"> · 含微调</template></span></div>
                <StylePreviewFrame :css="sim.targetCss || ''" :body="afterBody(curMockSample.body)" :width="previewWidth" :height="mockPairHeight" :scale="mockPairScale" :night="previewNight" />
              </div>
            </div>
            <div class="mock-tip">该题型最能看出：{{ curMockSample.highlights.join(' · ') }}</div>
          </template>

          <template v-else>
            <div class="all-grid">
              <div v-for="s in STYLE_SAMPLES" :key="s.id" class="all-row">
                <div class="all-lbl">
                  <b>{{ s.label }}</b>
                  <span class="muted small">{{ s.highlights.join(' · ') }}</span>
                </div>
                <div class="all-frames">
                  <div class="af"><span class="tag outline">替换前</span><StylePreviewFrame :css="mockBeforeCss" :body="s.body" :width="390" :height="480" :scale="mockAllScale" :night="previewNight" /></div>
                  <div class="af"><span class="tag green">替换后</span><StylePreviewFrame :css="sim.targetCss || ''" :body="afterBody(s.body)" :width="390" :height="480" :scale="mockAllScale" :night="previewNight" /></div>
                </div>
              </div>
            </div>
            <div class="mock-tip">「全部题型」按手机 390 宽度缩略展示 6 类样卡（问答 / 单选 / 判断 / 填空 / 代码 / 综合排版）；上方「宽度」选择仅作用于单题型视图。</div>
          </template>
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
      </template>
      <div v-else-if="!simLoading" class="empty">选择样式与范围后自动模拟</div>
    </div>

    </div>
    <div v-show="styleTab === 'tpl'" class="tab-panel">
    <!-- 历史模板统一（B 桶） -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>历史模板统一（未替换掉的历史类型）</h3>
        <span class="desc">CSS 已是当前默认样式，但模板仍不含 &lt;div class="sheet"&gt;（如 MarginNote）的类型：按字段自动适配成「题面双卡 + 答案胶囊 + 条件块」结构，缺字段按条件块简化，仅保留有内容的块</span>
        <div class="right">
          <button class="btn small" :disabled="tpl.loading || tpl.running" @click="loadTemplateData">{{ tpl.loading ? '干跑中…' : '重新干跑' }}</button>
        </div>
      </div>
      <div v-if="tpl.err" class="note danger"><span>✕</span><span>{{ tpl.err }}</span></div>
      <div v-if="tpl.errApply" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ tpl.errApply }}</span></div>
      <div v-if="tpl.loading && !tpl.plan" class="empty">正在生成模板统一干跑方案…</div>
      <template v-else-if="tpl.plan">
        <div class="stats kpi-row">
          <div class="stat hi"><div class="k">待统一类型</div><div class="v">{{ fmt(tpl.plan.changeTypes) }} <span class="unit">个类型</span></div><div class="s">{{ fmt(tpl.plan.changeNotes) }} 条笔记</div></div>
          <div class="stat"><div class="k">需人工确认</div><div class="v">{{ fmt(tpl.plan.confirmTypes) }} <span class="unit">个类型</span></div><div class="s">{{ tpl.plan.confirmTypes > 0 ? '字段名未识别，执行前需人工确认' : '字段均可自动识别' }}</div></div>
          <div class="stat"><div class="k">目标 CSS（沿用当前默认）</div><div class="v smv mono">{{ (tpl.plan.targetMd5 || '').slice(0, 8) }}</div><div class="s">{{ tpl.plan.targetAssetId }} · 模板统一只改模板文本，不改 CSS</div></div>
          <div class="stat"><div class="k">集合 scm</div><div class="v smv mono">{{ tpl.plan.scm }}</div><div class="s">干跑快照 {{ tpl.plan.snapshotAt }}</div></div>
        </div>

        <div v-if="!tplPlans.length" class="note ok" style="margin-top:10px"><span>✓</span><span>库内所有有笔记的笔记类型都已具备双卡模板，无需统一。</span></div>
        <template v-else>
          <div class="quick-actions">
            <button class="btn primary" :disabled="tpl.running || tpl.loading" @click="tpl.confirmOpen = true">{{ tpl.running ? '正在统一模板…' : '执行模板统一…' }}</button>
            <span class="muted small">执行前自动备份模板（可回滚）并创建 Anki 整库备份；逐类型写入模板 → 回读校验双卡结构 → 自动同步</span>
          </div>
          <div v-if="tpl.running" class="note info" style="margin-top:10px"><span>↻</span><span>正在备份并写入模板，请稍候（多数类型约 1–2 秒/个）…</span></div>

          <div v-if="tpl.result" class="glass card" style="margin-top:12px">
            <div class="card-head">
              <h3>模板统一结果</h3>
              <span class="desc">{{ tpl.result.appliedAt }} · 耗时 {{ (tpl.result.durationMs / 1000).toFixed(1) }} s</span>
              <div class="right">
                <span class="tag" :class="(tpl.result.failed?.length || tpl.result.verifyMismatch?.length) ? 'warn' : 'green'">{{ (tpl.result.failed?.length || tpl.result.verifyMismatch?.length) ? '部分失败' : '全部完成' }}</span>
              </div>
            </div>
            <div class="result-grid">
              <div><span class="k">已统一类型</span><b>{{ fmt(tpl.result.updatedTypes) }} / 计划 {{ fmt(tpl.result.plannedTypes) }} 个</b></div>
              <div><span class="k">影响笔记</span><b>{{ fmt(tpl.result.plannedNotes) }} 条</b></div>
              <div><span class="k">回读校验（双卡 + CSS）</span><b :class="(tpl.result.verifyMismatch?.length || 0) ? 'bad-txt' : 'ok-txt'">{{ fmt(tpl.result.verifyOk) }} / {{ fmt(tpl.result.plannedTypes) }} 一致</b></div>
              <div><span class="k">模板备份</span><b class="mono">{{ tpl.result.backupId || '—' }}</b></div>
              <div><span class="k">Anki 自带备份</span><b class="mono">{{ tpl.result.ankiBackup || (tpl.result.ankiBackupError ? '创建失败' : '—') }}</b></div>
              <div><span class="k">scm</span><b :class="tpl.result.scmUnchanged ? 'ok-txt' : 'bad-txt'">{{ tpl.result.scmBefore }} → {{ tpl.result.scmAfter }}（{{ tpl.result.scmUnchanged ? '未变' : '有变化' }}）</b></div>
              <div class="span-all"><span class="k">自动同步</span>
                <b v-if="tpl.result.sync" :class="tpl.result.sync.ok ? 'ok-txt' : 'bad-txt'">{{ tpl.result.sync.ok ? `已同步 · ${tpl.result.sync.message}` : `同步失败（模板已写入）· ${tpl.result.sync.message}` }}</b>
                <b v-else class="muted">{{ tpl.result.syncSkippedReason || '未触发同步' }}</b>
                <button v-if="tpl.result.sync && !tpl.result.sync.ok" class="btn small" style="align-self:flex-start;margin-top:4px" :disabled="retryingTplSync" @click="retryTplSync">
                  {{ retryingTplSync ? '正在同步…' : '关闭 Anki 浏览/编辑窗口后重试同步' }}
                </button>
              </div>
              <div v-if="tpl.result.ankiBackupError" class="span-all"><span class="k">Anki 备份说明</span><b class="bad-txt">{{ tpl.result.ankiBackupError }}</b></div>
            </div>
            <div v-if="tpl.result.failed?.length" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ tpl.result.failed.map(f => `${f.name}：${f.error}`).join('；') }}</span></div>
            <div v-if="tpl.result.verifyMismatch?.length" class="note warn" style="margin-top:8px"><span>!</span><span>回读不一致：{{ tpl.result.verifyMismatch.join('、') }}</span></div>
          </div>

          <div v-for="p in tplPlans" :key="p.mid" class="tpl-plan">
            <div class="tpl-plan-hd">
              <b>{{ p.name }}</b>
              <span class="tag blue">{{ fmt(p.noteCount) }} 条笔记</span>
              <span class="tag">{{ p.group }}</span>
              <span v-if="p.isCloze" class="tag outline">cloze</span>
              <span class="tag" :class="p.needsConfirm ? 'warn' : 'green'">{{ p.needsConfirm ? '需人工确认' : '自动适配' }}</span>
              <span class="tag" :class="p.cssIsTarget ? 'green' : 'warn'">{{ p.cssIsTarget ? 'CSS 已是默认' : 'CSS 将一并校正' }}</span>
              <span class="tag outline">模板 {{ p.templates.length }} 个</span>
              <span class="muted small mono">mid {{ p.mid }}</span>
            </div>
            <div class="tpl-note muted small">{{ p.note }}</div>
            <div class="tpl-map small">
              <span>题面字段：<b>{{ p.mapping?.front || '—' }}</b><template v-if="p.mapping?.frontFallbacks?.length">（回退 {{ p.mapping.frontFallbacks.join(' / ') }}）</template></span>
              <span>答案字段：<b>{{ p.mapping?.back || '—' }}</b><template v-if="p.mapping?.backFallbacks?.length">（回退 {{ p.mapping.backFallbacks.join(' / ') }}）</template></span>
              <span>字段：<span class="mono">{{ (p.fields || []).join(' / ') }}</span></span>
            </div>
            <div class="tpl-pair-grid">
              <div class="tpl-col">
                <div class="phone-hd"><span class="tag outline">题面 · 改前</span></div>
                <iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewBeforeQ)"></iframe>
              </div>
              <div class="tpl-col">
                <div class="phone-hd"><span class="tag green">题面 · 改后（双卡）</span></div>
                <iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewAfterQ)"></iframe>
              </div>
              <div class="tpl-col">
                <div class="phone-hd"><span class="tag outline">答案 · 改前</span></div>
                <iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewBeforeA)"></iframe>
              </div>
              <div class="tpl-col">
                <div class="phone-hd"><span class="tag green">答案 · 改后（答案胶囊）</span></div>
                <iframe class="tpl-frame" sandbox="" :srcdoc="tplDoc(tpl.plan.targetCss, p.previewAfterA)"></iframe>
              </div>
            </div>
            <details class="inv-details">
              <summary>查看改后模板原文（{{ p.templates.map(t => t.name).join('、') }}）</summary>
              <div v-for="t in p.templates" :key="t.ord" class="tpl-src">
                <div class="sub-hd" style="margin-top:8px">模板「{{ t.name }}」<span class="muted small">（{{ t.changed ? '将改写' : '无需改动' }}）</span></div>
                <div class="muted small">题面</div>
                <pre class="tpl-code">{{ t.afterQfmt }}</pre>
                <div class="muted small">答案</div>
                <pre class="tpl-code">{{ t.afterAfmt }}</pre>
              </div>
            </details>
          </div>
          <div class="muted small" style="margin-top:8px">预览为取每个类型第一条真实笔记做的简化渲染（只读，不写入 Anki）；「改前」使用同一份默认 CSS，差异即模板结构本身。</div>
        </template>
      </template>
    </div>

    <div class="glass card">
      <div class="card-head">
        <h3>模板备份与回滚</h3>
        <span class="desc">每次模板统一前自动保存所有被改类型的改前模板原文；回滚会写回 Anki 并回读校验</span>
        <div class="right"><span class="muted small">保留份数沿用「{{ tpl.backups.keepCount || inv?.keepCount || 5 }}」</span></div>
      </div>
      <table class="table backup-table">
        <thead><tr><th>时间</th><th class="num">类型</th><th class="num">笔记</th><th>备份目录</th><th>状态</th><th style="width:96px">操作</th></tr></thead>
        <tbody>
          <tr v-for="b in tpl.backups.backups" :key="b.id">
            <td>{{ b.createdAt }}<div class="muted small mono">{{ b.id }}</div></td>
            <td class="num">{{ fmt(b.notetypes) }}</td>
            <td class="num">{{ fmt(b.notes) }}</td>
            <td class="mono small" style="word-break:break-all">{{ b.dir }}</td>
            <td><span v-if="b.restoredAt" class="tag outline">已回滚 {{ b.restoredAt }}</span><span v-else class="tag green">可回滚</span></td>
            <td><button class="btn small" @click="openTplRollback(b)">回滚</button></td>
          </tr>
          <tr v-if="!(tpl.backups.backups || []).length"><td colspan="6" class="empty">还没有模板备份。首次执行模板统一时会自动创建。</td></tr>
        </tbody>
      </table>
    </div>
    </div>

    <div v-show="styleTab === 'bak'" class="tab-panel">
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

    </div>

    <div v-show="styleTab === 'skill'" class="tab-panel">
    <!-- 7. 技能发布（仅用户手动触发） -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>同步并发布技能</h3>
        <span class="desc">客户端保存的微调只是本机草稿：不会自动同步到技能仓库，也不会自动发版；只有你点击按钮并在确认框确认后才会发布</span>
        <div class="right">
          <button class="btn small" :disabled="skillPub.loading || skillPublish.running" @click="loadSkillStatus">{{ skillPub.loading ? '检查中…' : '刷新状态' }}</button>
        </div>
      </div>
      <div v-if="skillPub.err" class="note danger"><span>✕</span><span>{{ skillPub.err }}</span></div>
      <div v-else-if="!skillPub.data && skillPub.loading" class="empty">正在检查技能仓库与 AnkiHub 当前样式的差异…</div>
      <template v-else-if="skillPub.data">
        <div class="skill-pub-head">
          <span class="tag" :class="skillPub.data.inSync ? 'green' : 'warn'">{{ skillPub.data.inSync ? '已同步到位（无待发布改动）' : '有未发布改动（等待你手动发布）' }}</span>
          <span class="muted small mono">{{ skillPub.data.skillDir }}</span>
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
          <ul class="skill-pub-list">
            <li v-for="(r, i) in skillPub.data.status?.reasons || []" :key="i">{{ r }}</li>
          </ul>
          <table v-if="skillPub.data.status?.paramDiff?.length" class="table backup-table" style="margin-top:8px">
            <thead><tr><th>微调参数</th><th>技能当前值</th><th>AnkiHub 当前值</th></tr></thead>
            <tbody>
              <tr v-for="d in skillPub.data.status.paramDiff" :key="d.key">
                <td class="mono">{{ d.key }}</td>
                <td>{{ d.old === null || d.old === undefined ? '∅（未设置）' : d.old }}</td>
                <td>{{ d.new === null || d.new === undefined ? '∅（移除）' : d.new }}</td>
              </tr>
            </tbody>
          </table>
        </template>
        <div class="note info" style="margin-top:12px">
          <span>i</span>
          <div>
            保存微调 / 切换默认资产 / 一键替换 <b>都不会</b>触发本操作。一次发布吸收截至当前的全部累积改动，按改动类型自动决定版本号（仅微调变化 → patch，默认资产 / 基础 CSS / 资产版本变化或首次 → minor）。
          </div>
        </div>
        <div class="quick-actions">
          <button class="btn primary" :disabled="skillPub.data.inSync || skillPublish.running || skillPub.loading" @click="openSkillPublishConfirm">
            {{ skillPublish.running ? '正在发布…' : '同步并发布技能…' }}
          </button>
          <span class="muted small">{{ skillPub.data.inSync ? '当前已一致，无需发布' : '点击后先弹出确认框；确认前不会改动任何文件' }}</span>
        </div>
      </template>
    </div>

    <div v-if="skillPublish.running || skillPublish.log.length || skillPublish.result || skillPublish.err" class="glass card">
      <div class="card-head">
        <h3>发布日志与结果</h3>
        <span class="desc">{{ skillPublish.running ? '正在执行发布（门禁 / 提交打标 / 同步运行副本 / 推送）…' : '已完成' }}</span>
      </div>
      <div v-if="skillPublish.err" class="note danger" style="margin-bottom:8px"><span>✕</span><span>{{ skillPublish.err }}</span></div>
      <div v-if="skillPublish.result && skillPublish.result.ok" class="note ok" style="margin-bottom:8px">
        <span>✓</span>
        <div>
          <b v-if="skillPublish.result.noop">已一致，无待发布改动：{{ skillPublish.result.message }}</b>
          <b v-else>已发布 {{ skillPublish.result.tag }}（{{ skillPublish.result.bump }}：{{ skillPublish.result.bumpReason }}）</b>
          <div v-if="skillPublish.result.pushed && skillPublish.result.push" class="small">
            远端推送：{{ skillPublish.result.push.ok ? '成功' : '部分失败' }} · GitHub Release：{{ skillPublish.result.push.githubRelease?.ok ? '已发布' : (skillPublish.result.push.githubRelease?.reason || '未确认') }}
          </div>
        </div>
      </div>
      <pre v-if="skillPublish.log.length" class="skill-pub-log">{{ skillPublish.log.join('\n') }}</pre>
    </div>

    </div>
    </div>

    <!-- 微调弹窗（左参数 / 右实时前后对比） -->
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
            <div><span class="k">目标 CSS</span><b class="mono">{{ fmt(confirmSim.targetChars) }} 字符 · md5 {{ confirmSim.targetMd5.slice(0, 8) }} · sha1 {{ confirmSim.targetSha1_8 }}</b></div>
            <div><span class="k">样式备份保留</span><b>{{ confirmSim.keepCount }} 份（超出清理最旧）</b></div>
            <div v-if="confirmSim.deleteButtonOn"><span class="k">删除按钮</span><b>写入按钮样式 · 更新 {{ fmt(confirmSim.templateChangeTypes || 0) }} 个类型模板</b></div>
            <div v-if="confirmSim.compat?.enabled"><span class="k">历史兼容层</span><b>v{{ confirmSim.compat.version }} · +{{ fmt(confirmSim.compat.chars) }} 字符（随 CSS 一并写入）</b></div>
            <div v-if="confirmSim.legacy"><span class="k">历史笔记修复</span><b>{{ fmt(confirmSim.legacy.affectedNotes) }} 条（.b 冲突 {{ fmt(confirmSim.legacy.patterns.bConflict) }} · 链接 {{ fmt(confirmSim.legacy.patterns.mnappLinks) }} · 内联字号 {{ fmt(confirmSim.legacy.patterns.inlineFontSize) }}）</b></div>
          </div>

          <div v-if="confirmSim.deleteButtonOn && quickDeleteNeedsInstall" class="note warn" style="margin-top:10px">
            <span>!</span>
            <div>
              <b>尚未安装/更新配套 Anki 插件「{{ quickDeletePlug.data?.name || 'AnkiHub 一键删卡' }}」</b>：不安装则按钮点击无反应。
              <label class="chk-inline" style="margin-top:6px">
                <input type="checkbox" v-model="installPluginChecked" />
                <span>替换成功后同时安装配套 Anki 插件（写入 Anki addons21，需重启 Anki 生效）</span>
              </label>
            </div>
          </div>
          <div v-else-if="confirmSim.deleteButtonOn && quickDeleteInstalled" class="note info" style="margin-top:10px">
            <span>✓</span>
            <span>配套插件已安装 v{{ quickDeletePlug.data?.version || '—' }}；本次会同步写入按钮样式与模板标记，关闭开关后再一键替换会自动清理。</span>
          </div>

          <template v-if="confirmSim.groups?.length">
            <div class="sub-hd" style="margin-top:12px">将变更分组</div>
            <div class="group-row">
              <span v-for="g in confirmSim.groups" :key="g.label" class="tag" :class="g.label === 'paper-sheet 家族' ? 'green' : 'warn'">{{ g.label }} · {{ fmt(g.typeCount) }} 个类型 / {{ fmt(g.noteCount) }} 条笔记</span>
            </div>
          </template>

          <div v-if="(confirmSim.crossDeck?.typeCount || 0) > 0" class="note warn" style="margin-top:10px">
            <span>⇄</span>
            <span>跨牌组连带：{{ fmt(confirmSim.crossDeck.typeCount) }} 个类型在范围外还有 {{ fmt(confirmSim.crossDeck.outsideNotes) }} 条笔记 / {{ fmt(confirmSim.crossDeck.outsideCards) }} 张卡片会一并变化。</span>
          </div>

          <div v-if="(confirmSim.templateRisk?.typeCount || 0) > 0" class="note danger" style="margin-top:10px">
            <span>!</span>
            <div>
              <b>{{ fmt(confirmSim.templateRisk.typeCount) }} 个类型的模板不含 &lt;div class="sheet"&gt;（{{ fmt(confirmSim.templateRisk.noteCount) }} 条笔记）</b>，替换后不会呈现双卡版式，只会统一 CSS。
              <div class="small" style="margin-top:4px">{{ confirmSim.templateRisk.typeNames.join('、') }}<template v-if="confirmSim.templateRisk.typeCount > confirmSim.templateRisk.typeNames.length"> 等</template></div>
              <label class="chk-inline" style="margin-top:8px"><input type="checkbox" v-model="riskChecked" /><span>我已知悉并同意包含这些非 sheet 模板类型</span></label>
            </div>
          </div>

          <div v-if="applyCtx.quick && histTpl && histTplEligible > 0" class="note info" style="margin-top:10px">
            <span>🧩</span>
            <div>
              <b>同时统一 {{ fmt(histTplEligible) }} 个可自动适配的历史模板：</b>
              <div class="small">
                <template v-if="histTpl.eligibleEmpty">空历史类型 {{ fmt(histTpl.eligibleEmpty) }} 个（0 条笔记：{{ (histTpl.eligibleEmptyNames || []).slice(0, 6).join('、') }}<template v-if="histTpl.eligibleEmpty > 6"> 等</template>）</template>
                <template v-if="histTpl.withNotesEligible">；有笔记类型 {{ fmt(histTpl.withNotesEligible) }} 个 / {{ fmt(histTpl.withNotesNotes) }} 条笔记（{{ (histTpl.withNotesNames || []).join('、') }}）</template>
              </div>
              <label class="chk-inline" style="margin-top:6px"><input type="checkbox" v-model="unifyHistTpl" /><span>一并统一为 paper-sheet 双卡模板（写入前自动保存模板备份，可回滚）</span></label>
              <div v-if="histTpl.needsConfirmEmpty" class="small muted" style="margin-top:2px">另有 {{ fmt(histTpl.needsConfirmEmpty) }} 个空历史类型需人工确认，不随一键替换改动（可在「模板统一」页处理）。</div>
            </div>
          </div>

          <div class="note info" style="margin-top:10px">
            <span>↺</span>
            <span>执行顺序：保存样式备份 → Anki 整库备份 → 逐类型写入 CSS（含历史兼容层；每类型失败自动重试 1 次）→（可选）统一历史模板 → 回读校验 CSS / 模板 / scm / notes·cards 行数 → 设为默认样式 → 自动同步。中途失败不会回滚，可在下方备份区手动回滚。</span>
          </div>

          <label class="chk-inline" style="margin-top:10px">
            <input type="checkbox" v-model="syncAfter" />
            <span>替换完成后自动同步 Anki（推荐；同步失败不影响已写入的样式）</span>
          </label>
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
              <span>将写回 <b>{{ rb.preview.diff }}</b> 个类型；<b>{{ rb.preview.same }}</b> 个已与备份一致（跳过）<template v-if="rb.preview.missing">；<b>{{ rb.preview.missing }}</b> 个类型在当前库中已不存在（跳过）</template>。回滚成功后会恢复替换前的默认样式与微调参数<template v-if="rb.preview.templateBackupId">，并一并回滚同次替换写入的模板变更（删除按钮注入/清理）</template>，并按需触发 Anki 同步。</span>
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
                <div class="small" v-if="rb.result.templateBackupId">删除按钮模板：已恢复 {{ fmt(rb.result.templatesRestored) }} 个类型（模板备份 {{ rb.result.templateBackupId }}）</div>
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

    <!-- 模板统一确认弹窗 -->
    <div v-if="tpl.confirmOpen && tpl.plan" class="mask" @click.self="tpl.confirmOpen = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd">
          <h3>确认执行历史模板统一</h3>
          <span class="tag blue" style="margin-left:8px">模板统一</span>
          <button class="x" @click="tpl.confirmOpen = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">将统一类型</span><b>{{ fmt(tpl.plan.changeTypes) }} 个类型 / {{ fmt(tpl.plan.changeNotes) }} 条笔记</b></div>
            <div><span class="k">目标 CSS</span><b class="mono">{{ tpl.plan.targetAssetId }} · md5 {{ (tpl.plan.targetMd5 || '').slice(0, 8) }}</b></div>
            <div><span class="k">需人工确认类型</span><b>{{ fmt(tpl.plan.confirmTypes) }} 个（自动跳过，不会写入）</b></div>
            <div><span class="k">集合 scm（当前）</span><b class="mono">{{ tpl.plan.scm }}</b></div>
          </div>
          <div class="note info" style="margin-top:10px">
            <span>↺</span>
            <span>将改写的类型：{{ tplPlans.map(p => `${p.name}（${fmt(p.noteCount)}）`).join('、') }}。执行顺序：保存模板备份 → Anki 整库备份 → updateModelTemplates（失败重试 1 次）→ 回读快照校验双卡结构 → 自动同步。可在「模板备份与回滚」一键还原。</span>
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
        <div class="modal-hd">
          <h3>回滚模板备份</h3>
          <button class="x" @click="tplRb.open = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">备份</span><b class="mono">{{ tplRb.meta?.id }}</b></div>
            <div><span class="k">备份时间</span><b>{{ tplRb.meta?.createdAt }}</b></div>
            <div><span class="k">包含类型</span><b>{{ fmt(tplRb.preview?.notetypes) }} 个</b></div>
            <div><span class="k">内容</span><b>{{ (tplRb.preview?.items || []).map(i => i.name).join('、') || '—' }}</b></div>
          </div>
          <div v-if="tplRb.loading" class="muted small" style="margin-top:10px">正在读取模板备份…</div>
          <div v-if="tplRb.result" class="note" :class="(tplRb.result.failed?.length || tplRb.result.verifyMismatch?.length) ? 'danger' : 'info'" style="margin-top:10px">
            <span>{{ (tplRb.result.failed?.length || tplRb.result.verifyMismatch?.length) ? '✕' : '✓' }}</span>
            <div>
              <b>已回滚 {{ fmt(tplRb.result.restored) }} / 计划 {{ fmt(tplRb.result.planned) }} 个类型</b>
              <div class="small" v-if="tplRb.result.verifyMismatch?.length">回读不一致：{{ tplRb.result.verifyMismatch.join('、') }}</div>
              <div class="small" v-for="f in tplRb.result.failed || []" :key="f.name">失败：{{ f.name }} — {{ f.error }}</div>
              <div class="small" v-if="tplRb.result.sync">同步：{{ tplRb.result.sync.ok ? `已同步（${tplRb.result.sync.message}）` : `失败（${tplRb.result.sync.message}）` }}</div>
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

    <!-- 技能发布确认弹窗（唯一会触发同步并发布技能的地方） -->
    <div v-if="skillPublish.confirmOpen && skillPub.data" class="mask" @click.self="skillPublish.confirmOpen = false">
      <div class="glass modal confirm-modal">
        <div class="modal-hd">
          <h3>确认同步并发布技能</h3>
          <span class="tag blue" style="margin-left:8px">{{ skillPub.data.status?.autoBump }} 版本</span>
          <button class="x" @click="skillPublish.confirmOpen = false">✕</button>
        </div>
        <div class="modal-body">
          <div class="confirm-grid">
            <div><span class="k">版本变化</span><b>v{{ skillPub.data.status?.skillVersion }} → v{{ skillPub.data.status?.nextVersion }}</b></div>
            <div><span class="k">版本判定依据</span><b>{{ skillPub.data.status?.autoBump }}：{{ skillPub.data.status?.autoBumpReason }}</b></div>
            <div><span class="k">目标资产</span><b>{{ skillPub.data.status?.assetId }} · v{{ skillPub.data.status?.assetVersion }}</b></div>
            <div><span class="k">目标样式</span><b class="mono">md5 {{ (skillPub.data.status?.targetMd5 || '').slice(0, 8) }}… · 微调 {{ skillPub.data.status?.tweakParamCount }} 项</b></div>
            <div class="span-all"><span class="k">将执行</span><b>写入 styles/paper/style.css 与升级说明 → 跑门禁（语法 / 单测 / 冒烟 / 样式矩阵）→ git commit + tag v{{ skillPub.data.status?.nextVersion }} → 备份并更新运行副本</b></div>
            <div class="span-all"><span class="k">技能仓库</span><b class="mono">{{ skillPub.data.skillDir }}</b></div>
          </div>
          <label class="chk-inline" style="margin-top:12px;align-items:flex-start">
            <input type="checkbox" v-model="skillPublish.pushRemote" />
            <span>本地发布后推送到 <b>GitHub / Gitee</b> 并等待 GitHub Release（默认勾选；取消则只做本地发布，之后可手动推送）</span>
          </label>
          <div class="muted small" style="margin-top:8px">只有点「确认发布」才会执行；点「取消」不会改动任何文件、版本号或远端。</div>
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
.styles-page{max-width:1360px}
.muted{color:var(--text-3)}
.small{font-size:calc(11px * var(--fs-scale, 1))}
.mono{font-family:ui-monospace,Menlo,monospace}
.stats{display:grid;gap:10px;margin-bottom:0}
.kpi-row{grid-template-columns:repeat(4,minmax(0,1fr));margin-bottom:0}
.stat{padding:9px 12px;border:1px solid var(--border);border-radius:12px;background:rgba(255,255,255,.55);min-width:0}
.stat .k{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.stat .v{font-size:calc(21px * var(--fs-scale, 1));font-weight:650;letter-spacing:-.4px;line-height:1.25;margin-top:1px;font-variant-numeric:tabular-nums}
.stat .s{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);margin-top:2px;line-height:1.4}
.unit{font-size:calc(11px * var(--fs-scale, 1));font-weight:500;color:var(--text-3)}
.smv{font-size:calc(15px * var(--fs-scale, 1))!important;padding-top:4px}
.sub-hd{font-size:calc(12px * var(--fs-scale, 1));font-weight:650;margin-bottom:6px}
.asset-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:12px}
.asset-card{border:1px solid var(--border);border-radius:13px;padding:12px 13px;background:rgba(255,255,255,.55);display:flex;flex-direction:column;gap:6px;cursor:pointer;transition:all .15s var(--spring)}
.asset-card:hover{background:#fff}
.asset-card.on{border-color:rgba(10,132,255,.55);background:rgba(10,132,255,.06);box-shadow:0 0 0 3px rgba(10,132,255,.08)}
.asset-title{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:calc(13px * var(--fs-scale, 1))}
.asset-sub{display:flex;gap:6px;align-items:center;font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-top:4px}
.dot{opacity:.5}
.asset-summary{font-size:calc(12px * var(--fs-scale, 1));line-height:1.5;color:var(--text-2);min-height:0}
.asset-meta{display:flex;flex-direction:column;gap:2px;font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.asset-more{font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2)}
.asset-more summary{cursor:pointer;color:var(--text-3);outline:none}
.asset-more ul{margin:6px 0;padding-left:16px;line-height:1.65}
.asset-tweak{display:flex;gap:6px;align-items:flex-start}
.asset-tweak .mono{word-break:break-all;line-height:1.5}
.asset-actions{display:flex;gap:6px;flex-wrap:wrap;margin-top:auto;padding-top:4px}
.scope-grid{display:grid;grid-template-columns:minmax(0,1.15fr) minmax(0,.85fr);gap:14px}
.pick-bar{display:flex;gap:8px;margin-bottom:8px}
.pick-bar .input{flex:1;height:34px}
.deck-list{border:1px solid var(--border);border-radius:10px;max-height:300px;overflow:auto;background:rgba(255,255,255,.55)}
.deck-row{display:flex;align-items:center;gap:8px;padding:5px 10px;font-size:calc(12px * var(--fs-scale, 1));cursor:pointer;border-bottom:1px solid rgba(0,0,0,.035)}
.deck-row:hover{background:rgba(10,132,255,.06)}
.deck-row.on{background:rgba(10,132,255,.10)}
.deck-nm{white-space:nowrap}
.deck-path{flex:1;min-width:0;font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.deck-cnt{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);font-variant-numeric:tabular-nums}
.scope-tips{border:1px solid var(--border);border-radius:10px;padding:12px;background:rgba(255,255,255,.4);font-size:calc(12px * var(--fs-scale, 1));line-height:1.75;color:var(--text-2)}
.scope-tips ul{margin:0;padding-left:18px}
.picked-chips{display:flex;flex-wrap:wrap;gap:6px;margin-top:8px}
.chip{font-size:calc(11px * var(--fs-scale, 1));background:rgba(10,132,255,.11);color:#0057c2;border-radius:20px;padding:3px 9px;cursor:pointer}
.chip:hover{background:rgba(255,69,58,.14);color:#c0271f}
.sim-kpi .stat.hi{border-color:rgba(200,146,63,.45);background:rgba(253,243,221,.65)}
.sim-kpi .stat.warn{border-color:rgba(255,159,10,.45);background:rgba(255,159,10,.08)}
.sim-facts{display:flex;flex-wrap:wrap;gap:6px 18px;font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin:2px 0 4px}
.group-row{display:flex;flex-wrap:wrap;gap:6px;align-items:center;margin-top:8px;font-size:calc(11.5px * var(--fs-scale, 1))}
.group-title{color:var(--text-3)}
.preview-lists{margin-top:10px;border:1px solid var(--border);border-radius:10px;padding:10px 12px;background:rgba(255,255,255,.4)}
.preview-lists summary{cursor:pointer;font-size:calc(12px * var(--fs-scale, 1));font-weight:600;color:var(--text-2)}
.preview-cols{display:grid;grid-template-columns:1fr 1fr;gap:14px;margin-top:10px}
.mini-table td,.mini-table th{font-size:calc(11.5px * var(--fs-scale, 1));padding:6px 8px}
.mini-table td:first-child{max-width:240px;overflow:hidden;text-overflow:ellipsis}
.preview-hd{display:flex;align-items:center;gap:10px;margin:14px 0 8px;flex-wrap:wrap}
.preview-hd .sub-hd{margin:0}
.pair-grid{display:grid;grid-template-columns:1fr 1fr;gap:14px}
.phone-col{display:flex;flex-direction:column;gap:6px;min-width:0}
.phone-hd{display:flex;align-items:center;gap:8px}
.phone-frame{width:100%;max-width:392px;height:640px;border:1px solid var(--border);border-radius:18px;background:#fff;box-shadow:0 10px 30px -18px rgba(0,20,50,.4)}
.mock-tabs{display:flex;gap:6px;flex-wrap:wrap;margin-bottom:10px}
.exec-bar{position:sticky;bottom:8px;z-index:5;display:flex;align-items:center;gap:14px;padding:12px 16px;margin-top:14px;border-radius:14px;box-shadow:0 10px 30px -12px rgba(0,30,80,.35);flex-wrap:wrap}
.exec-info{flex:1;min-width:240px;display:flex;flex-direction:column;gap:2px;font-size:calc(12.5px * var(--fs-scale, 1))}
.progress-card{margin-top:12px;border:1px solid var(--border);border-radius:12px;padding:12px 14px;background:rgba(255,255,255,.55)}
.bar-wrap{height:6px;border-radius:99px;background:rgba(0,0,0,.07);overflow:hidden;margin:6px 0}
.bar-wrap i{display:block;height:100%;border-radius:99px;background:#0a84ff;transition:width .2s ease}
.progress-meta{display:flex;justify-content:space-between;gap:10px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);margin-top:6px}
.result-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:8px 16px;font-size:calc(12px * var(--fs-scale, 1))}
.result-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.result-grid .k{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.result-grid b{font-weight:600;word-break:break-word}
.result-grid .span-all{grid-column:1 / -1}
.ok-txt{color:#1c8a3e}.bad-txt{color:#c0271f}
.keep-box{display:flex;align-items:center;gap:6px}
.keep-input{width:64px;height:30px;text-align:center;padding:0 6px}
.backup-table td{font-size:calc(12px * var(--fs-scale, 1));padding:8px 10px}
.note.ok{background:rgba(48,209,88,.10);color:#1c8a3e}
.mask{position:fixed;inset:0;background:rgba(15,23,42,.38);backdrop-filter:blur(4px);z-index:100;display:flex;align-items:center;justify-content:center;padding:24px}
.modal{width:min(640px,94vw);max-height:88vh;overflow:auto;padding:18px 20px}
.tweak-modal{width:min(720px,94vw)}
.modal-hd{display:flex;align-items:center;margin-bottom:12px}
.modal-hd h3{font-size:calc(15px * var(--fs-scale, 1));font-weight:650}
.modal-hd .x{margin-left:auto;border:none;background:transparent;font-size:calc(15px * var(--fs-scale, 1));color:var(--text-3);cursor:pointer}
.modal-body{font-size:calc(12.5px * var(--fs-scale, 1));line-height:1.7;color:var(--text-2)}
.modal-ft{display:flex;align-items:center;justify-content:flex-end;gap:8px;margin-top:16px;flex-wrap:wrap}
.preset-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-bottom:10px}
.tweak-group{border-top:1px solid var(--border);padding-top:10px;margin-top:10px}
.tweak-rows{display:flex;flex-direction:column;gap:8px}
.tweak-row{display:grid;grid-template-columns:150px minmax(0,1fr) 64px 62px;align-items:center;gap:10px;font-size:calc(12px * var(--fs-scale, 1))}
.tweak-row .tweak-hint{grid-column:2 / -1}
.tweak-label{color:var(--text-2)}
.range{width:100%;accent-color:#0a84ff}
.num-val{text-align:right;font-size:calc(12px * var(--fs-scale, 1))}
.range-lim{font-size:calc(10.5px * var(--fs-scale, 1));white-space:nowrap}
.color-input{width:44px;height:26px;padding:0;border:1px solid var(--border);border-radius:6px;background:transparent;cursor:pointer}
.chk-inline{display:inline-flex;align-items:center;gap:6px;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2)}
.confirm-grid{display:grid;grid-template-columns:1fr 1fr;gap:8px 16px;font-size:calc(12px * var(--fs-scale, 1))}
.confirm-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.confirm-grid .k{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.confirm-grid b{font-weight:600;word-break:break-word}
.mock-toolbar{display:flex;flex-direction:column;gap:8px;margin-bottom:10px}
.mock-opts{display:flex;align-items:center;gap:12px;flex-wrap:wrap}
.opt-l{display:inline-flex;align-items:center;gap:6px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.sel{height:28px;border:1px solid var(--border);border-radius:7px;padding:0 6px;font-size:calc(12px * var(--fs-scale, 1));background:#fff;color:var(--text-1)}
.mock-tip{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-top:8px;line-height:1.6}
.all-grid{display:flex;flex-direction:column;gap:10px}
.all-row{display:flex;gap:12px;align-items:flex-start;border:1px solid var(--border);border-radius:12px;padding:10px 12px;background:rgba(255,255,255,.45)}
.all-lbl{flex:0 0 120px;display:flex;flex-direction:column;gap:4px;font-size:calc(12px * var(--fs-scale, 1));line-height:1.5}
.all-frames{display:flex;gap:10px;flex-wrap:wrap}
.af{display:flex;flex-direction:column;gap:4px;align-items:flex-start}
/* ---- 一键替换（默认样式 · 全库）Hero ---- */
.quick-hero{display:flex;flex-direction:column}
.quick-style{display:flex;flex-direction:column;gap:6px;padding:12px 14px;border:1px solid var(--border);border-radius:12px;background:linear-gradient(180deg,rgba(10,132,255,.055),rgba(255,255,255,.35))}
.quick-title{display:flex;align-items:center;gap:8px;flex-wrap:wrap;font-size:calc(15px * var(--fs-scale, 1))}
.quick-title b{font-weight:650;letter-spacing:-.2px}
.quick-dot{width:8px;height:8px;border-radius:99px;background:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.16);flex:0 0 auto}
.quick-tweak{display:flex;align-items:flex-start;gap:8px;min-width:0}
.quick-tweak .mono{word-break:break-all;line-height:1.55}
.quick-facts{display:flex;flex-wrap:wrap;align-items:center;gap:4px 6px;line-height:1.6}
.quick-kpis{grid-template-columns:repeat(3,minmax(0,1fr));margin-top:12px;margin-bottom:0}
.quick-kpis .stat .s{font-size:calc(11.5px * var(--fs-scale, 1))}
.quick-kpis .stat.hi{border-color:rgba(200,146,63,.45);background:rgba(253,243,221,.65)}
.quick-kpis .stat.warn{border-color:rgba(255,159,10,.45);background:rgba(255,159,10,.08)}
.quick-skel .stat{opacity:.75}
.quick-note{margin-top:10px;align-items:flex-start}
.quick-actions{display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-top:14px}
.quick-go{min-width:188px;height:36px;font-weight:600}
.quick-hint{margin-top:8px;line-height:1.6}
.quick-recent{display:flex;align-items:center;gap:10px;flex-wrap:wrap;margin-top:12px;padding-top:10px;border-top:1px dashed var(--line-2);font-size:calc(12px * var(--fs-scale, 1));color:var(--text-3)}
.quick-recent .sp{flex:1;min-width:0}
.shared-progress{margin:0 0 12px}
.confirm-mode{display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-bottom:10px;padding:8px 10px;border-radius:9px;background:rgba(10,132,255,.07);font-size:calc(12px * var(--fs-scale, 1))}
.confirm-mode .k{color:var(--text-3)}
.confirm-mode b{font-weight:600;color:var(--text-1)}
.skill-pub-head{display:flex;align-items:center;gap:10px;flex-wrap:wrap}
.skill-pub-list{margin:6px 0 0;padding-left:18px;font-size:calc(12px * var(--fs-scale, 1));line-height:1.7;color:var(--text-2)}
.skill-pub-log{margin:0;max-height:280px;overflow:auto;padding:10px 12px;border:1px solid var(--border);border-radius:10px;background:rgba(0,0,0,.035);font-family:ui-monospace,Menlo,monospace;font-size:calc(11px * var(--fs-scale, 1));line-height:1.6;white-space:pre-wrap;word-break:break-word}

.warn-txt{color:#b25000}
.drift-note{margin-bottom:10px;align-items:flex-start}
.inv-extra{margin-top:10px;display:flex;flex-direction:column;gap:8px}
.inv-tags{display:flex;flex-wrap:wrap;gap:6px}
.inv-details{border:1px solid var(--border);border-radius:10px;padding:8px 12px;background:rgba(255,255,255,.4)}
.inv-details summary{cursor:pointer;font-size:calc(12px * var(--fs-scale, 1));font-weight:600;color:var(--text-2)}
.audit-buckets{display:grid;grid-template-columns:repeat(5,minmax(0,1fr));gap:8px;margin-top:6px}
.audit-b{display:flex;flex-direction:column;gap:2px;border:1px solid var(--border);border-radius:9px;padding:7px 9px;background:rgba(255,255,255,.55);font-size:calc(11.5px * var(--fs-scale, 1))}
.audit-b b{font-weight:650}
.tpl-plan{border:1px solid var(--border);border-radius:12px;padding:10px 12px;margin-top:12px;background:rgba(255,255,255,.45)}
.tpl-plan-hd{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:calc(13px * var(--fs-scale, 1))}
.tpl-note{margin-top:4px;line-height:1.6}
.tpl-map{display:flex;flex-wrap:wrap;gap:4px 14px;margin:6px 0 8px;color:var(--text-3)}
.tpl-map b{color:var(--text-1);font-weight:600}
.tpl-pair-grid{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px}
.tpl-col{display:flex;flex-direction:column;gap:4px;min-width:0}
.tpl-frame{width:100%;height:300px;border:1px solid var(--border);border-radius:12px;background:#fff}
.tpl-src{margin-top:4px}
.tpl-code{margin:4px 0 8px;padding:8px 10px;border:1px solid var(--border);border-radius:8px;background:rgba(0,0,0,.035);font-family:ui-monospace,Menlo,monospace;font-size:calc(10.5px * var(--fs-scale, 1));line-height:1.55;white-space:pre-wrap;word-break:break-word;max-height:160px;overflow:auto}
@media (max-width:1100px){
  .asset-grid{grid-template-columns:1fr}
  .scope-grid,.pair-grid,.preview-cols{grid-template-columns:1fr}
  .kpi-row{grid-template-columns:repeat(2,minmax(0,1fr))}
  .result-grid,.confirm-grid{grid-template-columns:1fr 1fr}
}
.hist-fix-list{display:flex;flex-wrap:wrap;gap:4px 12px;margin-top:4px}
.hist-fix-item{white-space:nowrap}
.compat-switch{margin-right:2px}
.legacy-sample-pair{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:10px;margin-top:8px;max-width:820px}
.legacy-frame{height:360px}
@media (max-width:760px){
  .legacy-sample-pair{grid-template-columns:1fr}
  .quick-kpis{grid-template-columns:1fr}
  .tpl-pair-grid,.audit-buckets{grid-template-columns:1fr}
}
</style>