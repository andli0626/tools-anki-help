<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { PhysicalPosition } from '@tauri-apps/api/dpi'
import { listen } from '@tauri-apps/api/event'
import { getVersion } from '@tauri-apps/api/app'
import { check as checkForUpdate } from '@tauri-apps/plugin-updater'
import { relaunch } from '@tauri-apps/plugin-process'
import { open as openFolderDialog } from '@tauri-apps/plugin-dialog'
import { message, dialog } from './ui'
import OptimizePage from './OptimizePage.vue'
import SyncServerPage from './SyncServerPage.vue'
import ClassifyPage from './ClassifyPage.vue'
import StylesPage from './StylesPage.vue'
import AbnormalNotesPanel from './components/AbnormalNotesPanel.vue'
import NoteBatchDeletePanel from './components/NoteBatchDeletePanel.vue'
import { useAutoSyncAfterManage } from './syncSettings.js'
import { useUiPrefs, setUiScale, stepUiScale, resetUiFont, SCALE_PRESETS, scaleText } from './uiPrefs'

const uiFont = useUiPrefs()
const showAa = ref(false)
const logsTab = ref('cfg')
// 侧栏只保留高频入口；体检压缩 / 同步服务 / 备份与日志 收进「设置」的一级 Tab
const SETTINGS_TABS = ['general', 'optimize', 'sync', 'backup']
const LEGACY_SETTINGS_TAB = { optimize: 'optimize', selfsync: 'sync', logs: 'backup' }
const settingsTab = ref('general')
const NAV_GROUPS = [
  { t: '工作流', ks: ['overview', 'status', 'styles', 'move', 'classify'] },
  { t: '内容与牌组', ks: ['rename', 'delete'] },
  { t: '系统', ks: ['settings'] },
]
const navByKey = k => NAV.find(n => n.k === k) || { k, n: k, i: '' }

const appWin = getCurrentWindow()

const initParams = new URLSearchParams(location.search)
const initView = initParams.get('v') || 'overview'
const view = ref(LEGACY_SETTINGS_TAB[initView] ? 'settings' : initView)
if (LEGACY_SETTINGS_TAB[initView]) settingsTab.value = LEGACY_SETTINGS_TAB[initView]
else if (initView === 'settings' && SETTINGS_TABS.includes(initParams.get('s'))) settingsTab.value = initParams.get('s')
const decks = ref([])
const open = ref(new Set())
const selected = ref(new Set())
// 状态设置的选择范围默认折叠，只展开用户点开的子树
const statusOpen = ref(new Set())
// 选择范围筛选：关键词（匹配完整路径）+ 仅看有卡牌
const statusQuery = ref('')
const statusOnlyCards = ref(false)
const health = ref({ connected: false, api: 0, collection: '', endpoint: '127.0.0.1:8765' })
// 自建同步服务状态（全局联动：侧栏连接卡 / 标题栏胶囊 / 概览环境与安全 / 牌组页脚）
const selfsync = ref(null)
const targetInfo = computed(() => selfsync.value?.current_target || null)
const targetKind = computed(() => targetInfo.value?.kind || 'unknown')
const isSelfHostedTarget = computed(() => targetKind.value === 'local' || targetKind.value === 'third_party')
const targetShortLabel = computed(() => {
  const k = targetKind.value
  if (k === 'ankiweb') return 'AnkiWeb'
  if (k === 'local') return '本机自建'
  if (k === 'third_party') return (targetInfo.value?.label || '三方自建').replace('三方自建 · ', '三方 · ')
  if (k === 'other') return '自定义目标'
  return '同步目标'
})
const syncOn = computed(() => targetKind.value === 'local')
const syncAlive = computed(() => !!selfsync.value?.service?.alive)
const syncActive = computed(() => isSelfHostedTarget.value)
const syncTagMeta = computed(() => {
  const k = targetKind.value
  if (k === 'local') return { text: '本机自建', cls: 'green' }
  if (k === 'third_party') return { text: '三方自建', cls: 'green' }
  if (k === 'ankiweb') return { text: 'AnkiWeb', cls: 'blue' }
  if (k === 'other') return { text: '自定义地址', cls: 'warn' }
  return { text: '未检测', cls: 'outline' }
})
const syncShortLabel = computed(() => targetShortLabel.value)
// 侧栏显示的目标地址：本机托管显示回环地址，三方/其他显示实际服务地址
const syncAddr = computed(() => {
  if (targetKind.value === 'third_party' || targetKind.value === 'other') {
    return String(targetInfo.value?.url || '').replace(/^https?:\/\//, '').replace(/\/$/, '')
  }
  const host = String(selfsync.value?.service?.host || '')
  const shown = !host || host === '0.0.0.0' || host === '::' ? '127.0.0.1' : host
  return `${shown}:${selfsync.value?.service?.port || 27701}`
})
const autoSyncState = useAutoSyncAfterManage()
const autoSyncAfterManage = autoSyncState.enabled
const syncingTarget = ref(false)
let autoSyncTimer = null

async function syncNowToTarget(silent = false) {
  if (syncingTarget.value) return
  syncingTarget.value = true
  try {
    const r = await invoke('sync_server_sync_now')
    if (r?.ok) {
      if (!silent) message.success(`已同步到${r.target_label || '当前服务'}`)
      await refreshDecks()
    } else if (silent) {
      message.warning(`自动同步未完成：${r?.message || '请稍后手动点击「同步到当前服务」'}`)
    } else {
      message.warning(r?.message || '同步未完成')
    }
    await loadSelfSync()
  } catch (e) {
    if (!silent) message.error(String(e))
  } finally {
    syncingTarget.value = false
  }
}
const loading = ref(false)
const run = ref(null)
const logs = ref([])
const backups = ref([])
const backupRoot = ref('')
const backupDir = ref({ path: '', source: 'default', default_path: '', custom_path: null, env_path: null, editable: true })
const savingBackupDir = ref(false)
const backupDirSourceLabel = computed(() => {
  if (backupDir.value.source === 'env') return '环境变量覆盖'
  if (backupDir.value.source === 'custom') return '自定义'
  return '默认'
})
const backupTotal = computed(() => backups.value.reduce((n, b) => n + Number(b.size || 0), 0))
// 备份保留份数（默认最多 3 份，超出自动删除较早备份）
const backupKeep = ref(3)
const backupKeepSaved = ref(3)
const backupKeepMin = ref(1)
const backupKeepMax = ref(50)
const backupKeepDefault = ref(3)
const backupKeepDirty = computed(() => Number(backupKeep.value) !== Number(backupKeepSaved.value))
const savingKeep = ref(false)
// 操作日志保留天数（默认 7 天，可手动设置）
const retentionDays = ref(7)
const retentionSaved = ref(7)
const retentionMin = ref(1)
const retentionMax = ref(365)
const retentionDefault = ref(7)
const retentionDirty = computed(() => Number(retentionDays.value) !== Number(retentionSaved.value))
const savingRetention = ref(false)
const clearing = ref(false)
const syncing = ref(false)
const lastSync = ref(null)

const op = ref('easy')
const batch = ref(60)
const cardKind = ref('new')
// 随机排期（随机学习周期）：按随机区间设置到期日，走 Anki 原生 setDueDate
const spreadMin = ref(1)
const spreadMax = ref(30)
const spreadReset = ref(false)
const spreadMode = ref('random')
// 今日复习卡片：从目标牌组的未来复习卡固定新增 N 张，到期日改为今天
const todayCount = ref(100)
const todayTargetMode = ref('selected') // selected=跟随当前勾选 | custom=自定义目标牌组
const todayDecks = ref(new Set())
const todayDeckOpen = ref(false)
const todayDeckSearch = ref('')
const todayDeckDraft = ref(new Set())
// 全部一级牌组被选中时，默认按每个一级牌组分别抽 N 张（可取消改为合并抽取）
const todayPerDeck = ref(true)
// 今日新增卡片随机排期：默认全部今日卡片（全库 added:1），也可切到指定目标牌组（独立于左侧随机排期勾选）
const todayAddedScopeMode = ref('all') // 'all' | 'custom'
const todayAddedDecks = ref(new Set())
const todayAddedTotalAll = ref(0)
const todayAddedCustomCount = ref(0)
const todayAddedAllReady = ref(false)
const todayAddedCustomReady = ref(false)
const todayAddedAllLoading = ref(false)
const todayAddedCustomLoading = ref(false)
const taDeckOpen = ref(false)
const taDeckSearch = ref('')
const taDeckDraft = ref(new Set())
// 从今日新增生成今日复习卡片：默认 100 张，范围跟随上方 todayAddedScopeMode / todayAddedDecks
const taTodayCount = ref(100)
const taTodayPoolCount = ref(0)
const taTodayPoolReady = ref(false)
const taTodayPoolLoading = ref(false)
let taPoolSeq = 0
let taAllSeq = 0
let taCustomSeq = 0
let taCountTimer = null
// 今日新增随机排期：自动跳过今日已排期过的卡片（默认开启；本机台账记录 card ID，不加 Anki 标签）
const taSpreadSkipDone = ref(true)
const taSpreadPreview = ref({ total: 0, skipped: 0, remaining: 0, recordedTotal: 0 })
const taSpreadPreviewReady = ref(false)
const taSpreadPreviewLoading = ref(false)
const taSkipBusy = ref(false)
let taSpreadSeq = 0
// 状态设置方案 A：统一动作选择（与现有 op / doDrawToday* 分支映射，不改后端契约）
const uiAction = ref('easy') // 'easy' | 'forget' | 'random' | 'mix' | 'spread' | 'draw_today'
const kindHintOpen = ref(false)
const dockAdvOpen = ref(false)
const kindScopeMemory = new Map() // 按处理对象记忆同一棵勾选树的 selected 集合
let lastTaReadonlyTip = 0

const groupMode = ref('cards')
const moveSel = ref(new Set())
const moveType = ref('new')
const moveTarget = ref('')
const mountSel = ref('')
const mountParent = ref('')
const mergeSel = ref('')
const mergeTarget = ref('')
// 来源列表筛选与目标牌组可搜索下拉
const moveQuery = ref('')
const moveOnlyCards = ref(false)
const mountQuery = ref('')
const mergeQuery = ref('')
const mountSearch = ref('')
const mergeSearch = ref('')
const mountOpen = ref(false)
const mergeOpen = ref(false)

const delSel = ref(new Set())

const renameDeck = ref('')
const renameNew = ref('')
const renameMode = ref('online')
const renameBusy = ref(false)

// —— 版本更新 ——
const appVersion = ref('—')
const autoUpdate = ref(localStorage.getItem('ankihub:auto-update') !== '0')
const updateProxy = ref(localStorage.getItem('ankihub:update-proxy') || '')
const proxyDraft = ref(updateProxy.value)
const upd = ref({
  checking: false, downloading: false, available: false, installed: false,
  version: '', notes: '', date: '', total: 0, progress: 0, lastCheck: null, error: '',
})
let updateHandle = null
const updPercent = computed(() => {
  const u = upd.value
  if (u.installed) return 100
  if (!u.total) return 0
  return Math.min(100, Math.round(u.progress / u.total * 100))
})
const RELEASES_URL = 'https://github.com/andli0626/tools-anki-help/releases'

const NAV = [
  { k: 'overview', n: '概览', i: '◎' },
  { k: 'status', n: '状态设置', i: '⇅' },
  { k: 'styles', n: '笔记样式', i: '◈' },
  { k: 'move', n: '分组管理', i: '⇄' },
  { k: 'classify', n: '分类调整', i: '⇉' },
  { k: 'rename', n: '牌组命名', i: '✎' },
  { k: 'delete', n: '牌组删除', i: '⌫' },
  // 以下三项不再出现在侧栏，仅保留定义供设置页分区与旧深链映射复用
  { k: 'optimize', n: '体检压缩', i: '✚' },
  { k: 'logs', n: '备份与日志', i: '⤓' },
  { k: 'selfsync', n: '同步服务', i: '⟳' },
  { k: 'settings', n: '设置', i: '⚙' },
]
const fmt = n => Number(n || 0).toLocaleString('en-US')
const fmtTime = d => d ? new Date(d).toLocaleTimeString('zh-CN', { hour12: false }) : '—'
const fmtBytes = n => {
  const v = Number(n || 0)
  if (v >= 1024 * 1024 * 1024) return (v / 1024 / 1024 / 1024).toFixed(2) + ' GB'
  if (v >= 1024 * 1024) return (v / 1024 / 1024).toFixed(1) + ' MB'
  if (v >= 1024) return (v / 1024).toFixed(0) + ' KB'
  return v + ' B'
}

function flatten(nodes) {
  const out = []
  const go = ns => { for (const n of ns) { out.push(n); go(n.children || []) } }
  go(nodes)
  return out
}
function deckMap() {
  const m = new Map()
  for (const r of flatten(decks.value)) m.set(r.full, { new: r.new, learn: r.learn, due: r.due, total: r.total })
  return m
}

function walk(nodes, depth, out) {
  for (const n of nodes) {
    out.push({ ...n, depth })
    if (open.value.has(n.id)) walk(n.children || [], depth + 1, out)
  }
  return out
}
const allRows = computed(() => walk(decks.value, 0, []))
const treeRows = computed(() => allRows.value)
const flatAll = computed(() => {
  const out = []
  const go = nodes => { for (const n of nodes) { out.push(n); go(n.children || []) } }
  go(decks.value)
  return out
})
const deckCount = computed(() => flatAll.value.length)
// 状态设置的选择范围：整棵树平铺（默认折叠），可勾选任意层级；
// 筛选时自动展开匹配分支，并保留祖先路径作为层级上下文（ctx 行不参与全选/反选）
const statusFlatRows = computed(() => {
  const out = []
  const go = (ns, depth) => {
    for (const n of ns) {
      out.push({ ...n, depth })
      go(n.children || [], depth + 1)
    }
  }
  go(decks.value, 0)
  return out
})
const statusFiltering = computed(() => !!statusQuery.value.trim() || statusOnlyCards.value)
const statusRows = computed(() => {
  if (!statusFiltering.value) {
    const out = []
    const go = (ns, depth) => {
      for (const n of ns) {
        out.push({ ...n, depth, ctx: false })
        if (statusOpen.value.has(n.id)) go(n.children || [], depth + 1)
      }
    }
    go(decks.value, 0)
    return out
  }
  const k = statusQuery.value.trim().toLocaleLowerCase('zh-CN')
  const only = statusOnlyCards.value
  const rows = statusFlatRows.value
  const matched = rows.filter(r =>
    (!k || r.full.toLocaleLowerCase('zh-CN').includes(k)) &&
    (!only || (cardKind.value === 'today_added' ? (r.today_added || 0) > 0 : ((r.new + r.due_today) > 0 || (cardKind.value === 'review_all' && r.due > 0))))
  )
  const matchedSet = new Set(matched.map(r => r.full))
  const keep = new Set(matchedSet)
  for (const f of matchedSet) {
    const parts = f.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      keep.add(prefix)
    }
  }
  return rows.filter(r => keep.has(r.full)).map(r => ({ ...r, ctx: !matchedSet.has(r.full) }))
})
const statusPickRows = computed(() => statusRows.value.filter(r => !r.ctx))
const subtreeCount = full => 1 + flatAll.value.filter(r => r.full.startsWith(full + '::')).length
// 「全选」展示的数量：未筛选时为全部牌组；筛选时为匹配行数（勾选父级会连带其子牌组）
const statusPickCount = computed(() => statusFiltering.value ? statusPickRows.value.length : deckCount.value)

const stats = computed(() => {
  const s = { n: 0, l: 0, r: 0, rt: 0, s: 0, t: 0 }
  for (const d of decks.value) {
    s.n += d.new; s.l += d.learn; s.r += d.due; s.rt += d.due_today; s.s += d.susp; s.t += d.total
  }
  return s
})

const selectedRoots = computed(() => {
  const all = flatAll.value.filter(d => selected.value.has(d.full))
  // 同时勾选父级与子级时只按父级计一次，避免同一张卡重复累加
  return all.filter(d => {
    const parts = d.full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      if (selected.value.has(prefix)) return false
    }
    return true
  })
})
// 父级被选中时其子孙行显示为「已覆盖」（不能再单独取消，点击可改选该子级）
const coveredSet = computed(() => {
  const s = new Set(selected.value)
  for (const d of flatAll.value) {
    if (s.has(d.full)) continue
    const parts = d.full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      if (selected.value.has(prefix)) { s.add(d.full); break }
    }
  }
  return s
})
const pickedNew = computed(() => selectedRoots.value.reduce((a, d) => a + d.new, 0))
const pickedDueToday = computed(() => selectedRoots.value.reduce((a, d) => a + d.due_today, 0))
// 全部复习卡：queue=2 的全部复习卡（含未来到期，不含学习中/重学中）
const pickedReviewAll = computed(() => selectedRoots.value.reduce((a, d) => a + d.due, 0))
const isTodayAdded = computed(() => cardKind.value === 'today_added')
const todayAddedCustomRoots = computed(() => {
  const fullSet = new Set(flatAll.value.map(d => d.full))
  const s = dedupeSelection(new Set([...todayAddedDecks.value].filter(f => fullSet.has(f))))
  return flatAll.value.filter(d => s.has(d.full))
})
const todayAddedCustomNames = computed(() => todayAddedCustomRoots.value.map(d => d.full))
const todayAddedCoveredSet = computed(() => coveredBySet(todayAddedDecks.value))
const taRawCount = computed(() => todayAddedScopeMode.value === 'all' ? todayAddedTotalAll.value : todayAddedCustomCount.value)
const taSpreadEffectiveCount = computed(() => {
  if (!taSpreadSkipDone.value) return taRawCount.value
  if (!taSpreadPreviewReady.value) return taRawCount.value
  return taSpreadPreview.value.remaining
})
const pickedCount = computed(() => {
  if (cardKind.value === 'today_added') return taSpreadEffectiveCount.value
  if (cardKind.value === 'new') return pickedNew.value
  if (cardKind.value === 'review') return pickedDueToday.value
  if (cardKind.value === 'review_all') return pickedReviewAll.value
  return pickedNew.value + pickedDueToday.value
})
const kindLabel = computed(() => cardKind.value === 'today_added' ? '今日新增卡片' : cardKind.value === 'new' ? '新卡' : cardKind.value === 'review' ? '今日到期复习卡' : cardKind.value === 'review_all' ? '全部复习卡' : '新卡 + 复习卡')
const kindShort = computed(() => cardKind.value === 'new' ? '新卡' : (cardKind.value === 'mixed' || cardKind.value === 'today_added') ? '张' : '复习卡')
const selectedLabel = computed(() => {
  if (cardKind.value === 'today_added') {
    if (todayAddedScopeMode.value === 'all') return '全库全部牌组'
    if (!todayAddedCustomRoots.value.length) return '未选择目标牌组'
    return todayAddedCustomRoots.value.length === 1 ? todayAddedCustomRoots.value[0].full : `${todayAddedCustomRoots.value.length} 个目标牌组`
  }
  if (selectedRoots.value.length === 0) return '未选择'
  if (selectedRoots.value.length === 1) return selectedRoots.value[0].full
  return `${selectedRoots.value.length} 个牌组`
})

// —— 随机排期参数校验与预估 ——
const spreadErr = computed(() => {
  const a = spreadMin.value, b = spreadMax.value
  if (a === '' || b === '' || !Number.isInteger(a) || !Number.isInteger(b) || a < 0 || b < 0) return '请输入 0–3650 的整数天数'
  if (a > b) return `最早天数不能大于最晚天数（${a} > ${b}）`
  if (b > 3650) return '最晚天数不能超过 3650 天'
  return ''
})
const spreadValid = computed(() => !spreadErr.value)
const spreadSpan = computed(() => spreadValid.value ? (spreadMax.value - spreadMin.value + 1) : 0)
const spreadPerDay = computed(() => spreadValid.value ? pickedCount.value / Math.max(1, spreadSpan.value) : 0)
// 复习卡（今日到期 / 全部复习卡）可勾选 `!` 连间隔一起重置；新卡不需要，Anki 会自动按随机天数设初始间隔
const spreadHasReset = computed(() => cardKind.value === 'review' || cardKind.value === 'review_all' || cardKind.value === 'today_added')

// —— 今日复习卡片：目标牌组解析与校验 ——
const todayCustomRoots = computed(() => {
  const fullSet = new Set(flatAll.value.map(d => d.full))
  const s = dedupeSelection(new Set([...todayDecks.value].filter(f => fullSet.has(f))))
  return flatAll.value.filter(d => s.has(d.full))
})
const todayTargetRoots = computed(() => todayTargetMode.value === 'custom' ? todayCustomRoots.value : selectedRoots.value)
const todayTargetNames = computed(() => todayTargetRoots.value.map(d => d.full))
const todayTopRoots = computed(() => todayTargetRoots.value.filter(d => !d.full.includes('::')))
const todayPerDeckRoots = computed(() => todayTopRoots.value.filter(d => Math.max(0, d.due - d.due_today) > 0))
// 「勾选了全部」：目标范围覆盖了所有有未来复习卡的一级牌组（左侧全选 / 弹层全选 / 手动选满一级牌组）
const todayAllScope = computed(() => {
  if (!todayTopRoots.value.length) return false
  const names = new Set(todayTargetNames.value)
  const tops = decks.value.filter(d => Math.max(0, d.due - d.due_today) > 0)
  return tops.length > 0 && tops.every(d => names.has(d.full))
})
const todayPerDeckActive = computed(() => todayAllScope.value && todayPerDeck.value)
const todayTargetLabel = computed(() => todayAllScope.value ? '全部一级牌组' : (todayTargetMode.value === 'custom' ? '指定牌组' : '跟随当前勾选'))
const todayNum = computed(() => {
  const n = Number(todayCount.value)
  return todayCount.value !== '' && todayCount.value !== null && Number.isInteger(n) && n >= 1 && n <= 1000 ? n : 0
})
const todayPerDeckExpected = computed(() => todayPerDeckRoots.value.reduce(
  (a, d) => a + Math.min(todayNum.value, Math.max(0, d.due - d.due_today)), 0
))
const todayShortDecks = computed(() => todayPerDeckRoots.value.filter(
  d => Math.max(0, d.due - d.due_today) < todayNum.value
).length)
const todayReviewAll = computed(() => todayTargetRoots.value.reduce((a, d) => a + d.due, 0))
const todayDueToday = computed(() => todayTargetRoots.value.reduce((a, d) => a + d.due_today, 0))
const pickedReviewFuture = computed(() => Math.max(0, todayReviewAll.value - todayDueToday.value))
const todayTargetErr = computed(() => todayTargetRoots.value.length ? '' : '请选择目标牌组')
const todayCountErr = computed(() => {
  const n = todayCount.value
  if (n === '' || n === null || !Number.isInteger(n) || n < 1 || n > 1000) return '今日数量需为 1–1000 的整数'
  return ''
})
const todayErr = computed(() => {
  if (todayTargetErr.value) return todayTargetErr.value
  if (todayCountErr.value) return todayCountErr.value
  if (pickedReviewFuture.value <= 0) return '目标牌组没有未来到期复习卡可抽'
  return ''
})
const todayValid = computed(() => !todayErr.value)
const todayBtnText = computed(() => {
  if (run.value && run.value.active && run.value.title && run.value.title.startsWith('生成今日复习')) {
    return `生成中 ${fmt(run.value.done)} / ${fmt(run.value.total)}…`
  }
  if (todayPerDeckActive.value) {
    return `按一级牌组生成今日卡片（每组 ${fmt(todayNum.value)} 张 · 预计 ${fmt(todayPerDeckExpected.value)} 张）`
  }
  return `生成今日复习卡片 ${fmt(todayNum.value)} 张`
})

// 目标牌组弹层：草稿、可见行、父子覆盖去重
const todayDraftRoots = computed(() => {
  const fullSet = new Set(flatAll.value.map(d => d.full))
  const s = dedupeSelection(new Set([...todayDeckDraft.value].filter(f => fullSet.has(f))))
  return flatAll.value.filter(d => s.has(d.full))
})
const todayDraftFuture = computed(() => todayDraftRoots.value.reduce((a, d) => a + Math.max(0, d.due - d.due_today), 0))
const todayDraftCoveredSet = computed(() => {
  const s = new Set(todayDeckDraft.value)
  for (const d of flatAll.value) {
    if (s.has(d.full)) continue
    const parts = d.full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      if (todayDeckDraft.value.has(prefix)) { s.add(d.full); break }
    }
  }
  return s
})
const todayDeckRows = computed(() => {
  const k = todayDeckSearch.value.trim().toLocaleLowerCase('zh-CN')
  if (!k) return statusFlatRows.value
  return statusFlatRows.value.filter(d => d.full.toLocaleLowerCase('zh-CN').includes(k))
})

// 处理动作：Easy 适合「确实太简单」的卡；清到期复习卡积压用「重置为新卡」——
// 只把卡退回未学习队列，不写 revlog、不打 ease=4，不会把间隔放大 4 倍、也不污染记忆曲线。
// 随机排期：走 Anki 原生「更改到期日」语义——新卡转复习卡、初始间隔=随机天数；复习卡默认只改到期日。
const opLabel = computed(() => op.value === 'forget' ? '重置为新卡' : op.value === 'mix' ? '混合处理' : op.value === 'random' ? '随机评分' : op.value === 'spread' ? '随机排期' : '标记简单')
const opStep = computed(() => {
  if (op.value === 'spread') {
    if (!spreadValid.value) return '随机排期（区间无效）'
    const modeTxt = spreadMode.value === 'balanced' ? '均衡铺开' : '均匀随机'
    const resetTxt = spreadReset.value && spreadHasReset.value ? ' · 重置间隔' : ''
    return `随机排期（${spreadMin.value}–${spreadMax.value} 天 · ${modeTxt}${resetTxt}）`
  }
  return op.value === 'forget' ? '重置为新卡（forgetCards）' : op.value === 'mix' ? '新卡 Easy · 复习卡随机' : op.value === 'random' ? '随机评分（困难 / 良好 / 简单；老笔记不含简单）' : '简单 Easy（ease=4）'
})
const opDoneStep = computed(() => {
  if (op.value === 'spread') return cardKind.value === 'new' ? '转为复习卡' : ((spreadReset.value && spreadHasReset.value) ? '重排到期日 + 重置间隔' : '重排到期日')
  return op.value === 'forget' ? '回到未学习队列' : op.value === 'mix' ? '写入 revlog（混合评分）' : op.value === 'random' ? '写入 revlog（随机评分）' : '排入复习队列'
})
const opReason = computed(() => {
  if (op.value === 'spread') {
    if (cardKind.value === 'today_added') {
      if (spreadReset.value) return '已勾选重置间隔（!）：这批今日新增卡多为已学复习卡，到期日与间隔会一起改成随机天数，可能偏离原记忆曲线；不写 revlog、排除暂停与埋藏卡。'
      return '今日新增按创建时间（Anki added:1）匹配，含已学成复习卡的今日新增（不叠加 is:new）；默认保留原间隔、只改到期日，不写 revlog，自动排除暂停与埋藏卡。'
    }
    if (cardKind.value === 'new') return '新卡会转为复习卡：初始间隔=随机天数，不写 revlog；之后占「每日复习上限」，建议同步调低牌组每日复习上限。'
    if (spreadReset.value) return '间隔也重置为随机天数（!），更接近重新洗牌、会偏离原记忆曲线；建议只用于积压 / 低间隔卡。'
    return '只改到期日、不改间隔；不写 revlog、复习历史保留。勾选「同时重置间隔（!）」才会连间隔一起改写。'
  }
  return op.value === 'forget'
    ? '只把卡片退回未学习队列，不写 revlog、不打分；它们会按新卡上限重新排队，到期积压立即清零。'
    : op.value === 'mix'
      ? '新卡统一按 Easy 送入复习队列；复习卡随机取困难 / 良好 / 简单（笔记新增超过 1 年的成熟卡只在困难 / 良好中随机），不含「重来」，避免刚处理完又落回今日队列。全部评分写入 revlog。'
      : op.value === 'random'
        ? '按随机评分作答：困难(2) / 良好(3) / 简单(4)，不含「重来」；笔记新增超过 1 年的成熟卡只在困难(2) / 良好(3) 中随机，避免把间隔继续放大。评分写入 revlog，等同一次真实作答。'
        : '按时写入 revlog、等同一次真实作答；复习卡间隔按 Easy 系数放大，且不可静默撤销。'
})
const opTitle = computed(() => `${opLabel.value} · ${kindLabel.value}`)
const isOpRun = r => !!r && (r.title.startsWith('标记简单') || r.title.startsWith('重置为新卡') || r.title.startsWith('混合处理') || r.title.startsWith('随机评分') || r.title.startsWith('随机排期') || r.title.startsWith('生成今日复习'))
// 切换处理对象 / 勾选牌组时清掉上一轮结果，避免「已完成 77 / 77」和新命中数同屏被误读
function clearRun () {
  if (run.value && !run.value.active) run.value = null
}
function setKind (k) {
  if (cardKind.value === k) return
  // 记忆离开对象时的勾选范围，切回时恢复同一棵树的各自范围
  kindScopeMemory.set(cardKind.value, new Set(selected.value))
  cardKind.value = k
  // 「全部复习卡」与「今日新增卡片」只开放随机排期 / 生成今日复习，避免误评分 / 误重置
  op.value = k === 'mixed' ? 'mix' : k === 'review_all' || k === 'today_added' ? 'spread' : k === 'review' ? 'random' : 'easy'
  uiAction.value = op.value
  if (k === 'today_added') spreadReset.value = false // 推荐默认：保留原间隔
  const saved = kindScopeMemory.get(k)
  if (saved) selected.value = new Set(saved)
  if (k === 'today_added') todayAddedDecks.value = new Set(selected.value)
  kindHintOpen.value = false
  dockAdvOpen.value = false
  clearRun()
  if (k === 'today_added') scheduleTodayAddedCounts(true)
}

// —— 今日新增卡片：精确计数（AnkiConnect findCards 只读）与目标牌组选择 ——
function coveredBySet(set) {
  const s = new Set(set)
  for (const d of flatAll.value) {
    if (s.has(d.full)) continue
    const parts = d.full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      if (s.has(prefix)) { s.add(d.full); break }
    }
  }
  return s
}
async function fetchTodayAddedAllCount() {
  const seq = ++taAllSeq
  todayAddedAllLoading.value = true
  try {
    const n = await invoke('find_today_added_count', { decks: null })
    if (seq === taAllSeq) { todayAddedTotalAll.value = Number(n || 0); todayAddedAllReady.value = true }
  } catch (_) { /* 未连接 AnkiConnect 时保留上次值 */ }
  finally { if (seq === taAllSeq) todayAddedAllLoading.value = false }
}
async function fetchTodayAddedCustomCount() {
  const seq = ++taCustomSeq
  const names = [...todayAddedCustomNames.value]
  if (!names.length) {
    todayAddedCustomCount.value = 0
    todayAddedCustomReady.value = false
    todayAddedCustomLoading.value = false
    return
  }
  todayAddedCustomLoading.value = true
  todayAddedCustomReady.value = false
  try {
    const n = await invoke('find_today_added_count', { decks: names })
    if (seq === taCustomSeq) { todayAddedCustomCount.value = Number(n || 0); todayAddedCustomReady.value = true }
  } catch (_) {
    if (seq === taCustomSeq) { todayAddedCustomCount.value = 0; todayAddedCustomReady.value = false }
  } finally { if (seq === taCustomSeq) todayAddedCustomLoading.value = false }
}
async function fetchTodayAddedSpreadPreview() {
  const seq = ++taSpreadSeq
  const isCustom = todayAddedScopeMode.value === 'custom'
  const names = isCustom ? [...todayAddedCustomNames.value] : []
  if (isCustom && !names.length) {
    taSpreadPreview.value = { total: 0, skipped: 0, remaining: 0, recordedTotal: taSpreadPreview.value.recordedTotal }
    taSpreadPreviewReady.value = false
    taSpreadPreviewLoading.value = false
    return
  }
  taSpreadPreviewLoading.value = true
  try {
    const p = await invoke('find_today_added_spread_preview', {
      decks: isCustom ? names : null,
      scope: todayAddedScopeMode.value,
      skipDone: taSpreadSkipDone.value,
    })
    if (seq === taSpreadSeq) {
      taSpreadPreview.value = {
        total: Number(p.total || 0),
        skipped: Number(p.skipped || 0),
        remaining: Number(p.remaining || 0),
        recordedTotal: Number(p.recordedTotal || 0),
      }
      taSpreadPreviewReady.value = true
    }
  } catch (_) {
    if (seq === taSpreadSeq) taSpreadPreviewReady.value = false
  } finally {
    if (seq === taSpreadSeq) taSpreadPreviewLoading.value = false
  }
}
function scheduleTodayAddedCounts(immediate = false) {
  if (taCountTimer) { clearTimeout(taCountTimer); taCountTimer = null }
  const runQ = () => {
    taCountTimer = null
    fetchTodayAddedAllCount()
    if (cardKind.value === 'today_added' && todayAddedScopeMode.value === 'custom') fetchTodayAddedCustomCount()
    if (cardKind.value === 'today_added') {
      fetchTodayAddedPoolCount()
      fetchTodayAddedSpreadPreview()
    }
  }
  if (immediate) runQ()
  else taCountTimer = setTimeout(runQ, 200)
}

// —— 从今日新增生成今日复习卡片（抽未来到期的今日新增复习卡 → 设为今天到期）——
async function fetchTodayAddedPoolCount() {
  const seq = ++taPoolSeq
  const isCustom = todayAddedScopeMode.value === 'custom'
  const names = isCustom ? [...todayAddedCustomNames.value] : []
  if (isCustom && !names.length) {
    taTodayPoolCount.value = 0
    taTodayPoolReady.value = false
    taTodayPoolLoading.value = false
    return
  }
  taTodayPoolLoading.value = true
  taTodayPoolReady.value = false
  try {
    const n = await invoke('find_today_added_count', {
      decks: isCustom ? names : null,
      pool: 'future_review',
    })
    if (seq === taPoolSeq) { taTodayPoolCount.value = Number(n || 0); taTodayPoolReady.value = true }
  } catch (_) {
    if (seq === taPoolSeq) { taTodayPoolCount.value = 0; taTodayPoolReady.value = false }
  } finally { if (seq === taPoolSeq) taTodayPoolLoading.value = false }
}
const taTodayCountErr = computed(() => {
  const n = taTodayCount.value
  if (n === '' || n === null || !Number.isInteger(n) || n < 1 || n > 1000) return '今日数量需为 1–1000 的整数'
  return ''
})
const taTodayScopeErr = computed(() => {
  if (todayAddedScopeMode.value === 'custom' && !todayAddedCustomRoots.value.length) {
    return '请先在上方「1 · 选择范围」选择目标牌组，或切回「全部今日卡片」'
  }
  return ''
})
const taTodayNum = computed(() => taTodayCountErr.value ? 0 : Number(taTodayCount.value))
const taTodayExpected = computed(() => taTodayNum.value ? Math.min(taTodayNum.value, taTodayPoolCount.value) : 0)
const taTodayErr = computed(() => {
  if (taTodayScopeErr.value) return taTodayScopeErr.value
  if (taTodayCountErr.value) return taTodayCountErr.value
  if (taTodayPoolReady.value && !taTodayPoolLoading.value && taTodayPoolCount.value <= 0) {
    return '当前范围没有未来到期的今日新增复习卡可抽（今天已到期或已抽完）'
  }
  return ''
})
const taTodayValid = computed(() => !taTodayErr.value && taTodayPoolReady.value && !taTodayPoolLoading.value)
const taTodayBtnText = computed(() => {
  if (run.value && run.value.active && run.value.title && run.value.title.startsWith('生成今日复习卡片 · 今日新增')) {
    return `生成中 ${fmt(run.value.done)} / ${fmt(run.value.total)}…`
  }
  if (taTodayPoolLoading.value) return '正在查询可抽卡片数量…'
  return `生成今日复习卡片 ${fmt(taTodayExpected.value)} 张`
})
async function doDrawTodayAdded() {
  if (run.value && run.value.active) return
  if (!taTodayValid.value) return message.warning(taTodayErr.value || '正在查询可抽卡片数量，请稍候')
  const isCustom = todayAddedScopeMode.value === 'custom'
  const names = [...todayAddedCustomNames.value]
  const targetDecks = isCustom ? names : []
  const n = taTodayNum.value
  const pool = taTodayPoolCount.value
  const expected = taTodayExpected.value
  const batches = Math.max(1, Math.ceil(expected / 500))
  const preview = names.slice(0, 3).join('、')
  const scopeDesc = isCustom
    ? `目标牌组 ${names.length} 个（${preview}${names.length > 3 ? ' 等' : ''}）`
    : '全部今日卡片（全库）'
  const confirmText = `范围：${scopeDesc}。从今日新增的未到期复习卡（可抽 ${fmt(pool)} 张）中随机抽取 ${fmt(n)} 张（不足取全部，预计实际抽取 ${fmt(expected)} 张），到期日改为今天（按笔记新增时间分档设当前间隔：≤30天 1–30天随机且原间隔在范围内保留；31–364天 180天；≥365天 封顶180天；不写 revlog、复习历史保留），分 ${batches} 批执行，执行前自动整库备份。`
  const ok = await confirm('生成今日复习卡片 · 今日新增卡片', confirmText, false)
  if (!ok) return
  run.value = { active: true, done: 0, total: expected, failed: 0, title: '生成今日复习卡片 · 今日新增卡片' }
  try {
    const r = await invoke('draw_today', {
      decks: targetDecks,
      count: n,
      perDeck: false,
      fromTodayAdded: true,
      todayAddedScope: todayAddedScopeMode.value,
    })
    run.value.active = false
    const done = Number((r && r.done) || 0)
    const failed = Number((r && r.failed) || 0)
    const matched = Number((r && r.matched) || 0)
    let msg = `完成：从今日新增中新增今日到期 ${fmt(done)} 张`
    if (matched < n) msg += `（可抽未到期复习卡仅 ${fmt(matched)} 张，已全抽）`
    if (failed) msg += `，失败 ${fmt(failed)} 张`
    message.success(msg)
    await refreshDecks()
    scheduleTodayAddedCounts(true)
  } catch (e) {
    run.value.active = false
    message.error(String(e))
  }
}
watch([todayAddedScopeMode, todayAddedDecks], () => {
  if (cardKind.value === 'today_added') scheduleTodayAddedCounts(false)
})
// 今日新增 custom 与页面唯一勾选树 selected 同步（selected 为主源，todayAddedDecks 供后端参数镜像）
watch(selected, s => {
  if (cardKind.value === 'today_added') todayAddedDecks.value = new Set(s)
}, { flush: 'sync' })
watch(taSpreadSkipDone, () => {
  if (cardKind.value === 'today_added') scheduleTodayAddedCounts(false)
})

function setTodayAddedScopeMode(mode) {
  if (mode !== 'all' && mode !== 'custom') return
  todayAddedScopeMode.value = mode
  clearRun()
  scheduleTodayAddedCounts(false)
}
function toggleTodayAddedTarget(full) {
  if (todayAddedScopeMode.value !== 'custom') return
  toggleSelect(full)
}
// 左侧范围树行点击：仅 custom 可勾选；all 模式纯只读分布预览，绝不静默改范围
function onScopeRowClick(full) {
  if (cardKind.value === 'today_added' && todayAddedScopeMode.value !== 'custom') {
    const now = Date.now()
    if (now - lastTaReadonlyTip > 3000) {
      lastTaReadonlyTip = now
      message.info('「全部今日卡片」下列表仅作分布预览；如需按牌组圈定，请切到上方「指定目标牌组」')
    }
    return
  }
  toggleSelect(full)
}
function taSelectAllVisible() {
  if (todayAddedScopeMode.value !== 'custom') return
  const names = statusPickRows.value.filter(d => !d.ctx && (d.today_added || 0) > 0).map(d => d.full)
  selected.value = dedupeSelection(new Set(names))
  clearRun()
}
function taSelectInvertVisible() {
  if (todayAddedScopeMode.value !== 'custom') return
  setRootsSelection('invert')
}
function taSelectNone() {
  if (todayAddedScopeMode.value !== 'custom') return
  selected.value = new Set()
  clearRun()
}

// 目标牌组弹层（草稿独立于正式已选）
const taDraftRoots = computed(() => {
  const fullSet = new Set(flatAll.value.map(d => d.full))
  const s = dedupeSelection(new Set([...taDeckDraft.value].filter(f => fullSet.has(f))))
  return flatAll.value.filter(d => s.has(d.full))
})
const taDraftCoveredSet = computed(() => coveredBySet(taDeckDraft.value))
const taDeckRows = computed(() => {
  const k = taDeckSearch.value.trim().toLocaleLowerCase('zh-CN')
  if (!k) return statusFlatRows.value
  return statusFlatRows.value.filter(d => d.full.toLocaleLowerCase('zh-CN').includes(k))
})
function openTaDeckPicker() {
  const fullSet = new Set(flatAll.value.map(d => d.full))
  taDeckDraft.value = dedupeSelection(new Set([...todayAddedDecks.value].filter(f => fullSet.has(f))))
  taDeckSearch.value = ''
  taDeckOpen.value = true
}
function taDeckToggle(full) {
  const node = flatAll.value.find(d => d.full === full)
  if (!node || (node.today_added || 0) <= 0) return
  const s = new Set(taDeckDraft.value)
  if (s.has(full)) s.delete(full)
  else {
    for (const f of [...s]) if (f.startsWith(full + '::')) s.delete(f)
    const parts = full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      s.delete(prefix)
    }
    s.add(full)
  }
  taDeckDraft.value = s
}
function applyTodayAddedCustom(names) {
  const fullSet = new Set(flatAll.value.map(d => d.full))
  const s = dedupeSelection(new Set(names.filter(f => fullSet.has(f))))
  if (!s.size) return false
  selected.value = new Set(s)
  todayAddedScopeMode.value = 'custom'
  clearRun()
  return true
}
function taDeckUseLeft() {
  const okFull = new Set(flatAll.value.filter(d => (d.today_added || 0) > 0).map(d => d.full))
  taDeckDraft.value = dedupeSelection(new Set([...selected.value].filter(f => okFull.has(f))))
  if (!taDeckDraft.value.size) message.warning('当前尚未勾选今日有新增的牌组')
}
function taDeckAll() {
  taDeckDraft.value = dedupeSelection(new Set(taDeckRows.value.filter(d => (d.today_added || 0) > 0).map(d => d.full)))
}
function taDeckClear() {
  taDeckDraft.value = new Set()
}
function taDeckConfirm() {
  if (!applyTodayAddedCustom([...taDeckDraft.value])) return message.warning('请至少选择 1 个今日有新增的牌组')
  taDeckOpen.value = false
}
async function refreshTaCountsAndTree() {
  await refreshDecks()
  scheduleTodayAddedCounts(true)
}

// —— 今日复习卡片：目标牌组选择弹层与执行 ——
function openTodayDeckPicker() {
  const src = todayTargetMode.value === 'custom' ? todayDecks.value : selected.value
  const fullSet = new Set(flatAll.value.map(d => d.full))
  todayDeckDraft.value = dedupeSelection(new Set([...src].filter(f => fullSet.has(f))))
  todayDeckSearch.value = ''
  todayDeckOpen.value = true
}
function todayDeckToggle(full) {
  const node = flatAll.value.find(d => d.full === full)
  if (!node || node.due <= 0) return
  const s = new Set(todayDeckDraft.value)
  if (s.has(full)) {
    s.delete(full)
  } else {
    // 父子互斥：选父级清掉子孙，选子级清掉祖先，避免重复计数
    for (const f of [...s]) if (f.startsWith(full + '::')) s.delete(f)
    const parts = full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      s.delete(prefix)
    }
    s.add(full)
  }
  todayDeckDraft.value = s
}
function todayDeckUseLeft() {
  todayTargetMode.value = 'selected'
  todayDeckOpen.value = false
  clearRun()
}
function todayDeckAll() {
  const names = todayDeckRows.value.filter(d => d.due > 0).map(d => d.full)
  todayDeckDraft.value = dedupeSelection(new Set(names))
}
function todayDeckClear() {
  todayDeckDraft.value = new Set()
}
function todayDeckConfirm() {
  const s = dedupeSelection(new Set(todayDeckDraft.value))
  if (!s.size) return
  todayDecks.value = new Set(s)
  todayTargetMode.value = 'custom'
  todayDeckOpen.value = false
  clearRun()
}
async function doDrawToday() {
  if (run.value && run.value.active) return
  if (todayErr.value) return message.warning(todayErr.value)
  const perDeck = todayPerDeckActive.value
  const targetDecks = perDeck ? todayPerDeckRoots.value.map(d => d.full) : [...todayTargetNames.value]
  const n = Number(todayCount.value)
  const future = pickedReviewFuture.value
  const expected = perDeck ? todayPerDeckExpected.value : Math.min(n, future)
  const shortDecks = perDeck ? todayShortDecks.value : 0
  const batches = Math.max(1, Math.ceil(expected / 100))
  const preview = targetDecks.slice(0, 3).join('、')
  const extra = targetDecks.length > 3 ? ` 等 ${targetDecks.length} 个` : ''
  const targetNote = todayTargetMode.value === 'custom' ? `（${preview}${extra}）` : ''
  const confirmText = perDeck
    ? `按一级牌组分别生成：共 ${targetDecks.length} 个一级牌组${targetDecks.length > 3 ? `（${preview}${extra}）` : ''}，每个一级牌组随机抽取 ${fmt(n)} 张（不足取全部${shortDecks ? `，${shortDecks} 个一级牌组可抽不足` : ''}，预计共 ${fmt(expected)} 张），到期日改为今天（按笔记新增时间分档设当前间隔：≤30天 1–30天随机且原间隔在范围内保留；31–364天 180天；≥365天 封顶180天；不写 revlog、复习历史保留），分 ${batches} 批执行，执行前自动整库备份。`
    : `从目标牌组 ${targetDecks.length} 个${targetNote}（可抽未来复习卡 ${fmt(future)} 张）中随机抽取 ${fmt(n)} 张，到期日改为今天（按笔记新增时间分档设当前间隔：≤30天 1–30天随机且原间隔在范围内保留；31–364天 180天；≥365天 封顶180天；不写 revlog、复习历史保留），分 ${batches} 批执行，执行前自动整库备份。`
  const ok = await confirm('生成今日复习卡片', confirmText, false)
  if (!ok) return
  run.value = { active: true, done: 0, total: expected, failed: 0, title: '生成今日复习卡片 · 全部复习卡' }
  try {
    const r = await invoke('draw_today', { decks: targetDecks, count: n, perDeck })
    run.value.active = false
    const done = Number((r && r.done) || 0)
    const failed = Number((r && r.failed) || 0)
    const matched = Number((r && r.matched) || 0)
    let msg = perDeck
      ? `完成：${fmt(targetDecks.length)} 个一级牌组共新增今日到期 ${fmt(done)} 张（每组目标 ${fmt(n)} 张）`
      : `完成：新增今日到期 ${fmt(done)} 张`
    if (perDeck && shortDecks) msg += `，${shortDecks} 个一级牌组可抽不足`
    if (!perDeck && matched < n) msg += `（目标牌组可抽未来复习卡仅 ${fmt(matched)} 张）`
    if (failed) msg += `，失败 ${fmt(failed)} 张`
    message.success(msg)
    await refreshDecks()
  } catch (e) {
    run.value.active = false
    message.error(String(e))
  }
}

function findNode(full, nodes = decks.value) {
  for (const n of nodes) {
    if (n.full === full) return n
    const c = findNode(full, n.children || [])
    if (c) return c
  }
  return null
}
// 卡片移动的来源不再限定根牌组：完整树（含子分组）平铺 + 缩进，筛选按完整路径匹配。
const moveAllRows = computed(() => {
  const out = []
  const go = (ns, depth) => { for (const n of ns) { out.push({ ...n, depth }); go(n.children || [], depth + 1) } }
  go(decks.value, 0)
  return out
})
const moveRows = computed(() => {
  const k = moveQuery.value.trim().toLocaleLowerCase('zh-CN')
  const only = moveOnlyCards.value
  return moveAllRows.value.filter(d => {
    if (k && !(d.full || '').toLocaleLowerCase('zh-CN').includes(k)) return false
    if (!only) return true
    // 「仅看有卡牌」跟随当前卡片类型：新卡 / 学习中 / 待复习 / 全部
    const n = { new: d.new, learn: d.learn, due: d.due, all: d.total }[moveType.value] || 0
    return n > 0
  })
})
const moveSelList = computed(() => moveAllRows.value.filter(d => moveSel.value.has(d.full)))
// 父级被选中时其子孙行显示为「已覆盖」（点击可改选该子级）
const moveCoveredSet = computed(() => {
  const s = new Set(moveSel.value)
  for (const d of moveAllRows.value) {
    if (s.has(d.full)) continue
    const parts = d.full.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      if (moveSel.value.has(prefix)) { s.add(d.full); break }
    }
  }
  return s
})
// 选择时父级与子孙互斥，所以直接把各来源的子树汇总相加即可，不会重复计数。
const moveAgg = computed(() => {
  const a = { new: 0, learn: 0, due: 0, total: 0 }
  for (const d of moveSelList.value) {
    a.new += d.new; a.learn += d.learn; a.due += d.due; a.total += d.total
  }
  return a
})
const moveCount = computed(() =>
  ({ new: moveAgg.value.new, learn: moveAgg.value.learn, due: moveAgg.value.due, all: moveAgg.value.total }[moveType.value] || 0)
)
const moveSelLabel = computed(() => {
  const n = moveSelList.value.length
  if (!n) return '未选择'
  if (n === 1) return moveSelList.value[0].full
  return `${n} 个来源分组`
})
const moveTargetSame = computed(() => !!moveTarget.value.trim() && moveSelList.value.some(d => d.full === moveTarget.value.trim()))
const moveTargetInside = computed(() => {
  const t = moveTarget.value.trim()
  return !!t && moveSelList.value.some(d => t.startsWith(d.full + '::'))
})

function toggleMove(full) {
  const s = new Set(moveSel.value)
  if (s.has(full)) {
    s.delete(full)
    moveSel.value = s
    return
  }
  // 选中父级时清掉子孙、选中子孙时清掉祖先，避免同一张卡被算两次。
  for (const f of [...s]) if (f.startsWith(full + '::')) s.delete(f)
  const parts = full.split('::')
  let prefix = ''
  for (let i = 0; i < parts.length - 1; i++) {
    prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
    s.delete(prefix)
  }
  s.add(full)
  moveSel.value = s
}
const mountNode = computed(() => findNode(mountSel.value))
const mergeNode = computed(() => findNode(mergeSel.value))
const mountLeaf = computed(() => (mountSel.value || '').split('::').pop() || '')
const mountPreview = computed(() => mountParent.value.trim()
  ? `${mountParent.value.trim()}::${mountLeaf.value}`
  : mountLeaf.value)
const mountParentInvalid = computed(() => !!mountParent.value && (
  mountParent.value === mountSel.value || mountParent.value.startsWith(mountSel.value + '::')
))
const mountConflict = computed(() => {
  if (!mountSel.value) return false
  const preview = mountPreview.value
  if (preview === mountSel.value) return false
  return flatAll.value.some(d => d.full === preview && !d.full.startsWith(mountSel.value + '::'))
})
const mountValid = computed(() => !!mountNode.value && !!mountSel.value &&
  mountPreview.value !== mountSel.value && !mountParentInvalid.value && !mountConflict.value)
const mountSubCount = computed(() => mountSel.value ? subtreeCount(mountSel.value) - 1 : 0)
// 下拉候选直接沿用 Anki 牌组树的顺序（flatAll 已是按名称排序的前序遍历），
// 不再用 localeCompare 重排，避免出现与 Anki 不一致的拼音顺序。
const mountParentOptions = computed(() => flatAll.value
  .filter(d => d.full !== mountSel.value && !d.full.startsWith(mountSel.value + '::')))

const mergeTargetOptions = computed(() => flatAll.value
  .filter(d => d.full !== mergeSel.value && !d.full.startsWith(mergeSel.value + '::')))
const mergeSubCount = computed(() => mergeSel.value ? subtreeCount(mergeSel.value) - 1 : 0)
const mergeValid = computed(() => !!mergeNode.value && !!mergeTarget.value &&
  mergeNode.value.total > 0)

function filterRoots(list, q) {
  const k = (q || '').trim().toLocaleLowerCase('zh-CN')
  if (!k) return list
  return list.filter(d => (d.full || '').toLocaleLowerCase('zh-CN').includes(k))
}
const mountRoots = computed(() => filterRoots(decks.value, mountQuery.value))
const mergeRoots = computed(() => filterRoots(decks.value, mergeQuery.value))

const mountFiltered = computed(() => {
  const k = mountSearch.value === mountParent.value ? '' : mountSearch.value.trim().toLocaleLowerCase('zh-CN')
  return mountParentOptions.value
    .filter(d => !k || d.full.toLocaleLowerCase('zh-CN').includes(k))
    .slice(0, 80)
})
const mergeFiltered = computed(() => {
  const k = mergeSearch.value === mergeTarget.value ? '' : mergeSearch.value.trim().toLocaleLowerCase('zh-CN')
  return mergeTargetOptions.value
    .filter(d => !k || d.full.toLocaleLowerCase('zh-CN').includes(k))
    .slice(0, 80)
})

function pickMountSource(d) {
  mountSel.value = d.full
  mountParent.value = ''
  mountSearch.value = ''
  mountOpen.value = false
}
function onMountInput(e) {
  mountSearch.value = e.target.value
  mountParent.value = ''
  mountOpen.value = true
}
function pickMountParent(p) {
  mountParent.value = p.full
  mountSearch.value = p.full
  mountOpen.value = false
}
function pickMountRoot() {
  mountParent.value = ''
  mountSearch.value = '根级 · 直接放在顶层'
  mountOpen.value = false
}
function pickMergeSource(d) {
  mergeSel.value = d.full
  mergeTarget.value = ''
  mergeSearch.value = ''
  mergeOpen.value = false
}
function onMergeInput(e) {
  mergeSearch.value = e.target.value
  mergeTarget.value = ''
  mergeOpen.value = true
}
function pickMergeTarget(d) {
  mergeTarget.value = d.full
  mergeSearch.value = d.full
  mergeOpen.value = false
}

const runLabel = computed(() => (run.value && ['分组变更', '牌组挂载', '整组合并'].includes(run.value.title)) ? run.value.title : '')

const allDeckNames = computed(() => flatAll.value.map(r => r.full))
const delCards = computed(() => decks.value.filter(d => delSel.value.has(d.full)).reduce((a, d) => a + d.total, 0))
const delSelectedList = computed(() => [...delSel.value])

// 刷新牌组要复制整库，重复触发毫无意义，还会把「读取失败」弹两次；
// 单飞：同一时刻只跑一次，后来的调用直接复用这次结果。
let refreshInFlight = null
function refreshDecks () {
  if (!refreshInFlight) {
    refreshInFlight = doRefreshDecks().finally(() => { refreshInFlight = null })
  }
  return refreshInFlight
}
async function doRefreshDecks() {
  loading.value = true
  try {
    const data = await invoke('deck_tree')
    const prevOpen = new Set(open.value)
    const prevSelected = new Set(selected.value)
    const prevDel = new Set(delSel.value)
    decks.value = data
    const flat = flatten(data)
    const fullSet = new Set(flat.map(r => r.full))
    const idSet = new Set(flat.map(r => r.id))
    const best = [...data].sort((a, b) => b.new - a.new)[0]

    open.value = new Set([...prevOpen].filter(id => idSet.has(id)))
    if (!open.value.size && data.length) {
      const top = [...data].sort((a, b) => b.total - a.total)[0]
      open.value = new Set([top.id])
    }
    // 状态设置的选择树保持用户手动展开的状态，默认不展开任何子树
    statusOpen.value = new Set([...statusOpen.value].filter(id => idSet.has(id)))
    selected.value = dedupeSelection(new Set([...prevSelected].filter(f => fullSet.has(f))))
    if (!selected.value.size && best) selected.value = new Set([best.full])
    todayDecks.value = new Set([...todayDecks.value].filter(f => fullSet.has(f)))
    todayDeckDraft.value = new Set([...todayDeckDraft.value].filter(f => fullSet.has(f)))
    todayAddedDecks.value = cardKind.value === 'today_added'
      ? new Set(selected.value)
      : new Set([...todayAddedDecks.value].filter(f => fullSet.has(f)))
    taDeckDraft.value = new Set([...taDeckDraft.value].filter(f => fullSet.has(f)))
    delSel.value = new Set([...prevDel].filter(f => fullSet.has(f)))

    moveSel.value = new Set([...moveSel.value].filter(f => fullSet.has(f)))
    if (!moveSel.value.size) moveSel.value = new Set([best ? best.full : ''])
    if (!fullSet.has(mountSel.value)) mountSel.value = best ? best.full : ''
    if (!fullSet.has(mergeSel.value)) mergeSel.value = best ? best.full : ''
    if (mountParent.value && (!fullSet.has(mountParent.value) ||
      mountParent.value === mountSel.value || mountParent.value.startsWith(mountSel.value + '::'))) {
      mountParent.value = ''
      mountSearch.value = ''
    }
    if (mergeTarget.value && (!fullSet.has(mergeTarget.value) ||
      mergeTarget.value === mergeSel.value || mergeTarget.value.startsWith(mergeSel.value + '::'))) {
      mergeTarget.value = ''
      mergeSearch.value = ''
    }
    if (!fullSet.has(renameDeck.value)) {
      const first = data[0]
      if (first) { renameDeck.value = first.full; renameNew.value = first.full }
    }
    if (moveTarget.value && !fullSet.has(moveTarget.value)) moveTarget.value = ''
    lastSync.value = new Date()
    return true
  } catch (e) {
    message.error('读取牌组失败：' + String(e))
    return false
  } finally {
    loading.value = false
  }
}

const lastSyncText = computed(() => lastSync.value
  ? lastSync.value.toLocaleTimeString('zh-CN', { hour12: false })
  : '未同步')

async function syncDecks() {
  if (syncing.value) return
  syncing.value = true
  const before = deckMap()
  try {
    const ok = await refreshDecks()
    if (!ok) return
    await refreshHealth()
    const after = deckMap()
    let added = 0, removed = 0, changed = 0
    for (const [name, stats] of after) {
      const old = before.get(name)
      if (!old) added++
      else if (old.new !== stats.new || old.learn !== stats.learn || old.due !== stats.due || old.total !== stats.total) changed++
    }
    for (const name of before.keys()) if (!after.has(name)) removed++
    if (!after.size) {
      message.error('未读取到牌组，请确认 Anki 已打开并完成同步')
    } else if (!added && !removed && !changed) {
      message.success(`已是最新：${after.size} 个牌组`)
    } else {
      const parts = []
      if (added) parts.push(`新增 ${added} 个`)
      if (removed) parts.push(`移除 ${removed} 个`)
      if (changed) parts.push(`更新 ${changed} 个统计`)
      message.success(`已同步最新牌组：${parts.join(' · ')}`)
    }
  } finally {
    syncing.value = false
  }
}

function onDocClick(e) {
  const t = e.target
  if (!(t instanceof Element)) return
  if (!t.closest('.kind-pop-wrap')) kindHintOpen.value = false
  if (!t.closest('.dock-adv-wrap')) dockAdvOpen.value = false
}
function onKeydown(e) {
  if (e.key === 'Escape' && kindHintOpen.value) { kindHintOpen.value = false; return }
  if (e.key === 'Escape' && dockAdvOpen.value) { dockAdvOpen.value = false; return }
  if (e.key === 'Escape' && taDeckOpen.value) { taDeckOpen.value = false; return }
  if (e.key === 'Escape' && todayDeckOpen.value) { todayDeckOpen.value = false; return }
  if (e.key === 'Escape' && showAa.value) { showAa.value = false; return }
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'r') {
    e.preventDefault()
    syncDecks()
    return
  }
  if (!(e.metaKey || e.ctrlKey) || e.altKey) return
  const tag = (e.target && e.target.tagName || '').toLowerCase()
  if (tag === 'input' || tag === 'textarea' || tag === 'select' || (e.target && e.target.isContentEditable)) return
  const k = e.key
  if (k === '=' || k === '+') {
    e.preventDefault(); stepUiScale(0.05)
  } else if (k === '-' || k === '_') {
    e.preventDefault(); stepUiScale(-0.05)
  } else if (k === '0') {
    e.preventDefault(); resetUiFont()
  }
}

async function refreshHealth() {
  try {
    const h = await invoke('health')
    health.value = { connected: true, api: h.api_version, collection: h.collection, endpoint: h.endpoint || health.value.endpoint }
  } catch (e) {
    health.value = { connected: false, api: 0, collection: health.value.collection, endpoint: health.value.endpoint }
  }
}

// 轻量轮询 AnkiConnect：只调 version（1.5s 超时、不生成集合快照），
// 避免 Anki 启动较慢 / 重开 Anki 后一直停在过期的「未连接」状态。
// 断连时每 4 秒探测一次，已连接时每 15 秒确认一次；连接状态变化时刷新完整 health 与同步目标状态。
let healthPollTimer = null
async function pollHealth() {
  const was = health.value.connected
  try {
    const api = await invoke('ankiconnect_ping')
    const apiVer = Number(api) || health.value.api
    if (was && apiVer === health.value.api) return
    await refreshHealth()
    if (!health.value.connected) health.value = { ...health.value, connected: true, api: apiVer }
    await loadSelfSync()
  } catch (e) {
    if (was) {
      health.value = { ...health.value, connected: false, api: 0 }
      await loadSelfSync()
    }
  }
}
function scheduleHealthPoll() {
  if (healthPollTimer) clearTimeout(healthPollTimer)
  healthPollTimer = setTimeout(async () => {
    healthPollTimer = null
    if (document.visibilityState === 'visible') await pollHealth()
    scheduleHealthPoll()
  }, health.value.connected ? 15000 : 4000)
}
async function onVisibilityChange() {
  // 从后台切回前台时立刻探测一次，不等下一轮定时
  if (document.visibilityState !== 'visible') return
  if (healthPollTimer) { clearTimeout(healthPollTimer); healthPollTimer = null }
  await pollHealth()
  scheduleHealthPoll()
}

// 读取自建同步服务状态（脚本缺失 / 未部署时 Rust 侧返回 undeployed 载荷）
async function loadSelfSync() {
  try {
    const r = await invoke('sync_server_status')
    selfsync.value = r || null
  } catch (e) {
    selfsync.value = null
  }
}

// 等 AnkiConnect 就绪：开启/关闭自建同步会重开或打开 Anki，需要给它几秒到十几秒
async function waitAnkiConnected(maxSec = 45) {
  const deadline = Date.now() + maxSec * 1000
  for (;;) {
    try {
      await invoke('ankiconnect_ping')
      await refreshHealth()
      return health.value.connected
    } catch (e) {}
    if (Date.now() >= deadline) return false
    await new Promise(r => setTimeout(r, 1500))
  }
}

// SyncServerPage 操作完成后的全局联动：刷新自建同步状态；Anki 被重开/新开时等它连上再刷牌组
async function onSelfSyncChanged(payload = {}) {
  await loadSelfSync()
  if (payload && payload.anki) {
    const ok = await waitAnkiConnected(45)
    if (ok) {
      await refreshDecks()
      await loadSelfSync()
    }
  } else {
    await refreshHealth()
  }
}

async function loadLogs() {
  try { logs.value = await invoke('logs', { limit: 100 }) } catch (e) { logs.value = [] }
}

async function loadBackupDirInfo() {
  try {
    const info = await invoke('backup_dir_info')
    backupDir.value = info
    backupRoot.value = info.path || ''
  } catch (e) {
    try { backupRoot.value = await invoke('backup_root_path') } catch (_) { backupRoot.value = '' }
  }
}

async function loadBackups() {
  try { backups.value = await invoke('backups') } catch (e) { backups.value = [] }
  await loadBackupDirInfo()
}

async function applyBackupDir(path) {
  savingBackupDir.value = true
  try {
    const info = await invoke('set_backup_dir', { path })
    backupDir.value = info
    backupRoot.value = info.path || ''
    await Promise.all([loadBackups(), loadLogs()])
    message.success(path ? `备份目录已切换为 ${info.path}` : `已恢复默认备份目录：${info.path}`)
  } catch (e) {
    message.error(String(e))
  } finally {
    savingBackupDir.value = false
  }
}

async function chooseBackupDir() {
  if (!backupDir.value.editable || savingBackupDir.value) return
  try {
    const picked = await openFolderDialog({
      directory: true,
      multiple: false,
      title: '选择备份目录',
      defaultPath: backupDir.value.path || undefined,
    })
    if (!picked) return
    const path = Array.isArray(picked) ? picked[0] : picked
    if (!path || path === backupDir.value.path) return
    await applyBackupDir(path)
  } catch (e) {
    message.error(String(e))
  }
}

async function restoreDefaultBackupDir() {
  if (!backupDir.value.editable || savingBackupDir.value) return
  await applyBackupDir(null)
}

async function loadRetention() {
  try {
    const r = await invoke('retention_settings')
    backupKeepSaved.value = r.keep_count
    backupKeep.value = r.keep_count
    backupKeepDefault.value = r.default_keep_count
    backupKeepMin.value = r.min_keep_count
    backupKeepMax.value = r.max_keep_count
    retentionSaved.value = r.days
    retentionDays.value = r.days
    retentionDefault.value = r.default_days
    retentionMin.value = r.min_days
    retentionMax.value = r.max_days
  } catch (e) { /* 读取失败时保持默认 3 份 / 7 天 */ }
}

async function reloadLogsPage() {
  await Promise.all([loadRetention(), loadLogs(), loadBackups()])
}

async function saveBackupKeep() {
  const count = Math.round(Number(backupKeep.value))
  if (!Number.isFinite(count) || count < backupKeepMin.value || count > backupKeepMax.value) {
    message.warning(`备份保留份数需在 ${backupKeepMin.value}–${backupKeepMax.value} 份之间`)
    backupKeep.value = backupKeepSaved.value
    return
  }
  savingKeep.value = true
  try {
    const r = await invoke('set_backup_keep_count', { count })
    backupKeepSaved.value = r.keep_count
    backupKeep.value = r.keep_count
    await Promise.all([loadLogs(), loadBackups()])
    message.success(r.removed_backups
      ? `已保存：备份最多保留 ${r.keep_count} 份，清理了 ${r.removed_backups} 个较早备份`
      : `已保存：备份最多保留 ${r.keep_count} 份`)
  } catch (e) {
    message.error(String(e))
  } finally {
    savingKeep.value = false
  }
}

async function saveRetention() {
  const days = Math.round(Number(retentionDays.value))
  if (!Number.isFinite(days) || days < retentionMin.value || days > retentionMax.value) {
    message.warning(`日志保留天数需在 ${retentionMin.value}–${retentionMax.value} 天之间`)
    retentionDays.value = retentionSaved.value
    return
  }
  savingRetention.value = true
  try {
    const r = await invoke('set_retention_days', { days })
    retentionSaved.value = r.days
    retentionDays.value = r.days
    await Promise.all([loadLogs(), loadBackups()])
    message.success(r.removed_logs
      ? `已保存：操作日志保留最近 ${r.days} 天，清理了 ${r.removed_logs} 条过期日志`
      : `已保存：操作日志保留最近 ${r.days} 天`)
  } catch (e) {
    message.error(String(e))
  } finally {
    savingRetention.value = false
  }
}

async function clearAllData() {
  if (clearing.value) return
  const nB = backups.value.length
  const nL = logs.value.length
  if (!nB && !nL) return message.info('当前没有可清空的备份或日志')
  const ok = await confirm(
    '清空所有备份与日志',
    `将永久删除全部 ${nB} 个备份（约 ${fmtBytes(backupTotal.value)}）和全部操作日志。该操作不可撤销，当前 Anki 集合不受影响。`,
    true
  )
  if (!ok) return
  clearing.value = true
  try {
    const r = await invoke('clear_all_backups_and_logs')
    await Promise.all([loadLogs(), loadBackups()])
    message.success(`已清空 ${r.backups} 个备份、${r.logs} 条日志，释放 ${fmtBytes(r.freed)}`)
  } catch (e) {
    message.error(String(e))
  } finally {
    clearing.value = false
  }
}

async function openBackup(path) {
  try { await invoke('open_backup_dir', { path }) }
  catch (e) { message.error(String(e)) }
}

function toggleOpen(id) {
  const s = new Set(open.value)
  s.has(id) ? s.delete(id) : s.add(id)
  open.value = s
}
function expandAll(v) { open.value = v ? new Set(allRows.value.map(r => r.id)) : new Set() }
function toggleStatusOpen(id) {
  const s = new Set(statusOpen.value)
  s.has(id) ? s.delete(id) : s.add(id)
  statusOpen.value = s
}
function expandStatusAll(v) {
  statusOpen.value = v ? new Set(flatAll.value.map(r => r.id)) : new Set()
}
function toggleSelect(full) {
  const s = new Set(selected.value)
  if (s.has(full)) { s.delete(full); selected.value = s; clearRun(); return }
  // 父级与子级互斥：选中父级时清掉子孙，选中子级时清掉祖先，避免重复计数
  for (const f of [...s]) if (f.startsWith(full + '::')) s.delete(f)
  const parts = full.split('::')
  let prefix = ''
  for (let i = 0; i < parts.length - 1; i++) {
    prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
    s.delete(prefix)
  }
  s.add(full)
  selected.value = s
  clearRun()
}
// 选择范围常见操作：全选 / 反选 / 全不选（作用于当前可见的可选行；筛选时仅作用于筛选结果）
function setRootsSelection(mode) {
  const rows = statusPickRows.value
  if (mode === 'all') {
    selected.value = dedupeSelection(new Set(rows.map(d => d.full)))
  } else if (mode === 'none') {
    selected.value = new Set()
  } else {
    const s = new Set(selected.value)
    const rowSet = new Set(rows.map(d => d.full))
    const coverOf = full => {
      if (s.has(full)) return full
      const parts = full.split('::')
      let prefix = ''
      for (let i = 0; i < parts.length - 1; i++) {
        prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
        if (s.has(prefix)) return prefix
      }
      return ''
    }
    // 只翻转最上层的可见行，避免父子同时参与反选导致结果难以预期
    const topRows = rows.filter(d => {
      const parts = d.full.split('::')
      let prefix = ''
      for (let i = 0; i < parts.length - 1; i++) {
        prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
        if (rowSet.has(prefix)) return false
      }
      return true
    })
    for (const d of topRows) {
      const cover = coverOf(d.full)
      if (cover) {
        s.delete(cover)
      } else {
        for (const f of [...s]) if (f.startsWith(d.full + '::')) s.delete(f)
        s.add(d.full)
      }
    }
    selected.value = dedupeSelection(s)
  }
  clearRun()
}
function clearStatusQuery () {
  statusQuery.value = ''
  statusOnlyCards.value = false
}
// 去掉被祖先覆盖的子项，避免同一张卡被重复计入
function dedupeSelection(set) {
  for (const f of [...set]) {
    const parts = f.split('::')
    let prefix = ''
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
      if (set.has(prefix)) { set.delete(f); break }
    }
  }
  return set
}
// 卡片移动的来源支持全选/反选/全不选，仅作用于当前筛选结果；
// 反选只翻转最上层的可见行，避免父子同时参与导致结果难以预期
function setMoveSelection(mode) {
  const rows = moveRows.value
  if (mode === 'all') {
    moveSel.value = dedupeSelection(new Set(rows.map(d => d.full)))
  } else if (mode === 'none') {
    moveSel.value = new Set()
  } else {
    const s = new Set(moveSel.value)
    const rowSet = new Set(rows.map(d => d.full))
    const coverOf = full => {
      if (s.has(full)) return full
      const parts = full.split('::')
      let prefix = ''
      for (let i = 0; i < parts.length - 1; i++) {
        prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
        if (s.has(prefix)) return prefix
      }
      return ''
    }
    const topRows = rows.filter(d => {
      const parts = d.full.split('::')
      let prefix = ''
      for (let i = 0; i < parts.length - 1; i++) {
        prefix = prefix ? `${prefix}::${parts[i]}` : parts[i]
        if (rowSet.has(prefix)) return false
      }
      return true
    })
    for (const d of topRows) {
      const cover = coverOf(d.full)
      if (cover) {
        s.delete(cover)
      } else {
        for (const f of [...s]) if (f.startsWith(d.full + '::')) s.delete(f)
        s.add(d.full)
      }
    }
    moveSel.value = dedupeSelection(s)
  }
}
function rootOf(full) { return full.split('::')[0] }
function pick(full) { selected.value = new Set([rootOf(full)]); view.value = 'status' }
function toggleDel(full) {
  const s = new Set(delSel.value)
  s.has(full) ? s.delete(full) : s.add(full)
  delSel.value = s
}
function setDelSelection(mode) {
  if (mode === 'all') delSel.value = new Set(decks.value.map(d => d.full))
  else if (mode === 'none') delSel.value = new Set()
  else delSel.value = new Set(decks.value.filter(d => !delSel.value.has(d.full)).map(d => d.full))
}
function setSettingsTab(tab) {
  if (!SETTINGS_TABS.includes(tab)) tab = 'general'
  settingsTab.value = tab
  if (tab === 'backup') reloadLogsPage()
}
function go(k, sub) {
  todayDeckOpen.value = false
  showAa.value = false
  if (LEGACY_SETTINGS_TAB[k]) {
    view.value = 'settings'
    settingsTab.value = LEGACY_SETTINGS_TAB[k]
  } else {
    view.value = k
    if (k === 'settings') settingsTab.value = SETTINGS_TABS.includes(sub) ? sub : 'general'
  }
  if (view.value === 'settings' && settingsTab.value === 'backup') reloadLogsPage()
}
const settingsDesc = computed(() => ({
  general: '界面字体与版本更新 · 更新包从 GitHub Releases 获取并校验签名',
  optimize: '低频维护入口 · 体检压缩（侧栏不再单列）',
  sync: '低频维护入口 · 同步服务（侧栏不再单列）',
  backup: '低频维护入口 · 备份与日志（侧栏不再单列）',
}[settingsTab.value] || '界面偏好与低频维护入口'))

function confirm(title, content, danger = false) {
  return new Promise(resolve => {
    dialog[danger ? 'error' : 'warning']({
      title, content, positiveText: '继续', negativeText: '取消',
      onPositiveClick: () => resolve(true),
      onNegativeClick: () => resolve(false),
      onClose: () => resolve(false),
      onMaskClick: () => resolve(false),
    })
  })
}

const kindHintText = computed(() =>
  cardKind.value === 'new' ? '未学习卡（queue=0，is:new）：支持简单 Easy、随机排期、重置为新卡；随机评分仅限复习卡。' :
  cardKind.value === 'review' ? '今日到期复习卡：queue=2 且到期日 ≤ 今天（Anki is:due，不含学习中卡），未来到期卡不受影响；支持简单 Easy、随机评分、重置为新卡、随机排期。' :
  cardKind.value === 'review_all' ? '全部复习卡：queue=2，is:review -is:learn，含未来到期；仅开放「随机排期」与「生成今日复习卡片」，不评分、不重置，避免误改未来复习计划。' :
  cardKind.value === 'today_added' ? '今日新增：按创建时间匹配（Anki added:1 调度日历口径，含已学成复习卡的，不叠加 is:new），排除暂停与埋藏；默认全部今日卡片，也可切到「指定目标牌组」；支持随机排期（默认自动跳过今日已排期卡片）与生成今日复习卡片。' :
  '新卡 + 复习卡：新卡按 Easy（ease=4），今日到期复习卡随机困难/良好/简单（>1年老笔记不含简单），评分写入 revlog。'
)
const availableActions = computed(() => {
  if (cardKind.value === 'today_added') return [
    { key: 'spread', name: '随机排期', sub: '随机改到期日 · 默认保留间隔' },
    { key: 'draw_today', name: '生成今日复习', sub: '抽 N 张设为今天到期 · 分档设间隔' },
  ]
  if (cardKind.value === 'review_all') return [
    { key: 'spread', name: '随机排期', sub: '随机改到期日 · 默认保留间隔' },
    { key: 'draw_today', name: '生成今日复习', sub: '抽 N 张设为今天到期 · 分档设间隔' },
  ]
  if (cardKind.value === 'mixed') return [
    { key: 'mix', name: '混合随机', sub: '新卡按 Easy · 复习卡随机（老笔记不含简单）' },
  ]
  const list = [
    { key: 'easy', name: '简单 Easy', sub: 'ease=4 · 间隔放大' },
  ]
  if (cardKind.value === 'review') list.push({ key: 'random', name: '随机评分', sub: '困难/良好/简单 · 老笔记不含简单' })
  list.push(
    { key: 'spread', name: '随机排期', sub: cardKind.value === 'new' ? '设随机初始间隔转复习卡' : '改到期日 · 默认保留间隔' },
    { key: 'forget', name: '重置为新卡', sub: '退回未学习队列 · 不写 revlog' },
  )
  return list
})
const activeActionName = computed(() => {
  if (uiAction.value === 'draw_today') return '生成今日复习'
  if (uiAction.value === 'spread') return '随机排期'
  if (uiAction.value === 'mix') return '混合随机'
  return opLabel.value
})
function setUiAction(a) {
  if (!availableActions.value.some(x => x.key === a)) return
  uiAction.value = a
  op.value = a === 'draw_today' ? 'spread' : a
  clearRun()
}
const taTreeEditable = computed(() => cardKind.value === 'today_added' && todayAddedScopeMode.value === 'custom')
const taTreeReadonly = computed(() => cardKind.value === 'today_added' && todayAddedScopeMode.value === 'all')
const activeScopeSummary = computed(() => {
  if (cardKind.value === 'today_added') {
    return todayAddedScopeMode.value === 'all' ? '全部今日卡片' : (todayAddedCustomRoots.value.length ? `目标牌组 ${todayAddedCustomRoots.value.length} 个` : '未选目标牌组')
  }
  return selectedRoots.value.length ? `已选 ${selectedRoots.value.length} 个牌组` : '尚未选择牌组'
})
const drawExpectedCount = computed(() => {
  if (cardKind.value === 'today_added') return taTodayExpected.value
  if (todayPerDeckActive.value) return todayPerDeckExpected.value
  return Math.min(todayNum.value, pickedReviewFuture.value)
})
const dockActionSummary = computed(() => {
  if (uiAction.value === 'draw_today') {
    if (cardKind.value === 'review_all' && todayPerDeckActive.value) return `按一级牌组各抽 ${fmt(todayNum.value)} 张今日复习`
    return `生成今日复习 ${fmt(drawExpectedCount.value)} 张（保留间隔）`
  }
  if (uiAction.value === 'spread') return opStep.value
  return opLabel.value
})
const dockErrText = computed(() => {
  if (uiAction.value === 'draw_today') {
    if (cardKind.value === 'today_added') {
      if (taTodayPoolLoading.value) return '正在查询可抽未到期复习卡数量…'
      return taTodayErr.value || ''
    }
    return todayErr.value || ''
  }
  if (uiAction.value === 'spread' && spreadErr.value) return spreadErr.value
  if (cardKind.value === 'today_added') {
    if (todayAddedScopeMode.value === 'custom' && !todayAddedDecks.value.size) return '请在左侧勾选目标牌组，或切回「全部今日卡片」'
    if (todayAddedCustomLoading.value || todayAddedAllLoading.value || taSpreadPreviewLoading.value) return '正在向 Anki 查询当前范围今日新增与已排期跳过张数…'
    if (taSpreadSkipDone.value && taRawCount.value > 0 && pickedCount.value === 0) return `今日新增均已排期过（已自动跳过 ${fmt(taSpreadPreview.value.skipped)} 张）；如需重排可关闭「自动跳过」`
    if (pickedCount.value === 0) return '当前范围没有可排期的今日新增卡片（已排除暂停/埋藏）'
    return ''
  }
  if (!selectedRoots.value.length) return '先在左侧列表勾选牌组，勾选父级即包含全部子牌组'
  if (pickedCount.value === 0) return `所选牌组没有符合条件${kindLabel.value}`
  return ''
})
const dockBtnText = computed(() => {
  if (run.value && run.value.active && isOpRun(run.value)) return `执行中 ${fmt(run.value.done)} / ${fmt(run.value.total)}…`
  if (uiAction.value === 'draw_today') {
    if (cardKind.value === 'today_added' && taTodayPoolLoading.value) return '查询可抽数量…'
    return `生成今日复习 ${fmt(drawExpectedCount.value)} 张`
  }
  return `${opLabel.value} ${fmt(pickedCount.value)} 张`
})
const execDisabled = computed(() => {
  if (run.value && run.value.active) return true
  if (uiAction.value === 'draw_today') {
    return cardKind.value === 'today_added' ? !taTodayValid.value : !todayValid.value
  }
  if (op.value === 'spread' && !spreadValid.value) return true
  if (cardKind.value === 'today_added') {
    if (taSpreadPreviewLoading.value || !taSpreadPreviewReady.value) return true
    if (todayAddedScopeMode.value === 'custom') {
      return !todayAddedDecks.value.size || todayAddedCustomLoading.value || !todayAddedCustomReady.value || pickedCount.value === 0
    }
    return todayAddedAllLoading.value || !todayAddedAllReady.value || pickedCount.value === 0
  }
  return pickedCount.value === 0
})

async function doRunTodayAddedSpread() {
  if (execDisabled.value) {
    if (!spreadValid.value) return message.warning(spreadErr.value || '请检查随机区间')
    if (todayAddedScopeMode.value === 'custom' && !todayAddedDecks.value.size) return message.warning('请选择目标牌组，或切回「全部今日卡片」')
    if (todayAddedCustomLoading.value || todayAddedAllLoading.value || taSpreadPreviewLoading.value) return message.warning('正在查询今日新增精确张数与已排期名单，请稍候')
    if (taSpreadSkipDone.value && taRawCount.value > 0 && taSpreadEffectiveCount.value === 0) {
      return message.warning('当前范围今日新增均已排期过，已自动跳过；如需重排可取消勾选「自动跳过」或清空跳过记录')
    }
    return message.warning('当前范围没有可排期的今日新增卡片（或已排除暂停/埋藏卡）')
  }
  const isCustom = todayAddedScopeMode.value === 'custom'
  const raw = taRawCount.value
  const count = taSpreadEffectiveCount.value
  const skipped = taSpreadSkipDone.value ? taSpreadPreview.value.skipped : 0
  const names = todayAddedCustomNames.value
  const preview = names.slice(0, 3).join('、')
  const scopeDesc = isCustom
    ? `目标牌组 ${names.length} 个（${preview}${names.length > 3 ? ' 等' : ''}）`
    : '全部今日卡片（全库）'
  const skipTxt = taSpreadSkipDone.value
    ? `，已自动跳过今日已排期 ${fmt(skipped)} 张（本次只排未排过的 ${fmt(count)} 张）`
    : '（未开启自动跳过，将重排全部命中卡片）'
  const modeTxt = spreadMode.value === 'balanced' ? '均衡铺开（每天最多差 1 张）' : '均匀随机'
  const resetTxt = spreadReset.value && spreadHasReset.value ? '，同时重置当前间隔为随机天数（!）' : '，保留原复习间隔'
  const tail = `在 ${spreadMin.value}–${spreadMax.value} 天内重排到期日（${modeTxt}${resetTxt}）`
  const ok = await confirm(
    '随机排期 · 今日新增卡片',
    `范围：${scopeDesc}，今日新增共 ${fmt(raw)} 张${skipTxt}。${tail}；按 Anki added:1 匹配今日新增，排除暂停与埋藏卡，不写 revlog、复习历史保留，分 ${Math.max(1, Math.ceil(count / Math.max(1, batch.value || 60)))} 批执行，执行前自动整库备份。执行成功后自动记入今日已排期名单。`,
    false
  )
  if (!ok) return
  run.value = { active: true, done: 0, total: count, failed: 0, title: '随机排期 · 今日新增卡片' }
  try {
    const args = {
      decks: isCustom ? names : [],
      batch: batch.value,
      cardType: 'today_added',
      op: 'spread',
      minDays: spreadMin.value,
      maxDays: spreadMax.value,
      resetInterval: spreadReset.value && spreadHasReset.value,
      spreadMode: spreadMode.value,
      todayAddedScope: todayAddedScopeMode.value,
      skipTodaySpread: taSpreadSkipDone.value,
    }
    const r = await invoke('run_easy', args)
    run.value.active = false
    const skipSuffix = Number(r.skipped || 0) ? `，已自动跳过今日已排期 ${fmt(r.skipped)} 张` : ''
    message.success(`完成：本次新排期成功 ${fmt(r.done)} 张${r.failed ? `，失败 ${fmt(r.failed)} 张` : ''}${skipSuffix}`)
    await refreshDecks()
    scheduleTodayAddedCounts(true)
  } catch (e) {
    run.value.active = false
    message.error(String(e))
  }
}

async function markFutureTaAsSpread() {
  if (taSkipBusy.value || (run.value && run.value.active)) return
  const isCustom = todayAddedScopeMode.value === 'custom'
  const names = todayAddedCustomNames.value
  if (isCustom && !names.length) return message.warning('请先选择目标牌组，或切回「全部今日卡片」')
  const scopeDesc = isCustom ? `当前指定的 ${names.length} 个目标牌组` : '全库范围'
  const ok = await confirm(
    '补记当前未来到期卡',
    `将把${scopeDesc}内「已排到未来日期的今日新增复习卡」全部记入本机今日已排期跳过名单（适合把本次功能上线前已手动排期过的卡片一并纳入跳过）。只写本机名单文件，不改动卡片到期日、不加 Anki 标签。是否继续？`,
    false
  )
  if (!ok) return
  taSkipBusy.value = true
  try {
    const total = await invoke('mark_future_today_added_spread', {
      decks: isCustom ? names : null,
      scope: todayAddedScopeMode.value,
    })
    message.success(`已更新跳过名单：今日累计记录 ${fmt(total)} 张已排期卡片`)
    scheduleTodayAddedCounts(true)
  } catch (e) {
    message.error(String(e))
  } finally {
    taSkipBusy.value = false
  }
}

async function resetTaSpreadLedger() {
  if (taSkipBusy.value || (run.value && run.value.active)) return
  const ok = await confirm(
    '清空今日跳过记录',
    '仅清除本机记录的今日已排期跳过名单，不会改动任何卡片的到期日或复习记录。清空后若重新执行随机排期，将再次处理范围内全部今日新增卡片。确定清空？',
    true
  )
  if (!ok) return
  taSkipBusy.value = true
  try {
    await invoke('clear_today_added_spread_ledger')
    message.success('已清空今日跳过记录')
    scheduleTodayAddedCounts(true)
  } catch (e) {
    message.error(String(e))
  } finally {
    taSkipBusy.value = false
  }
}

async function doRunAction() {
  if (uiAction.value === 'draw_today') {
    return cardKind.value === 'today_added' ? doDrawTodayAdded() : doDrawToday()
  }
  if (cardKind.value === 'today_added') return doRunTodayAddedSpread()
  return doRunOp()
}

async function doRunOp() {
  if (pickedCount.value === 0) return message.warning(`所选牌组没有${kindLabel.value}`)
  const act = cardKind.value === 'mixed' ? 'mix' : op.value
  if (act === 'spread' && !spreadValid.value) return message.warning(spreadErr.value || '请检查随机区间')
  let tail
  if (act === 'spread') {
    const modeTxt = spreadMode.value === 'balanced' ? '，均衡铺开（每天最多差 1 张）' : '，均匀随机'
    if (cardKind.value === 'new') {
      tail = `按 ${spreadMin.value}–${spreadMax.value} 天随机排期${modeTxt}：转为复习卡、初始间隔=随机到的天数，不写 revlog`
    } else {
      tail = `在 ${spreadMin.value}–${spreadMax.value} 天内随机重排到期日${modeTxt}${spreadReset.value ? '，并同时把当前间隔重置为随机天数（!）' : '，保留原复习间隔'}（不写 revlog、复习历史保留）`
    }
  } else {
    tail = act === 'forget'
      ? '重置为新卡（不写 revlog、不打分）'
      : act === 'mix'
        ? '（新卡按 Easy、复习卡随机困难/良好/简单）'
        : act === 'random'
          ? '（随机困难 / 良好 / 简单）'
          : '按 Easy 送入复习队列'
  }
  const ok = await confirm(`批量${opLabel.value}`, `将 ${fmt(pickedCount.value)} 张${kindLabel.value}${tail}，分 ${Math.ceil(pickedCount.value / Math.max(1, batch.value || 0))} 批执行，执行前自动整库备份。`, false)
  if (!ok) return
  run.value = { active: true, done: 0, total: pickedCount.value, failed: 0, title: opTitle.value }
  try {
    const args = { decks: [...selected.value], batch: batch.value, cardType: cardKind.value, op: act }
    if (act === 'spread') {
      args.minDays = spreadMin.value
      args.maxDays = spreadMax.value
      args.resetInterval = spreadReset.value && spreadHasReset.value
      args.spreadMode = spreadMode.value
    }
    const r = await invoke('run_easy', args)
    run.value.active = false
    message.success(`完成：成功 ${fmt(r.done)} 张${r.failed ? `，失败 ${fmt(r.failed)} 张` : ''}`)
    await refreshDecks()
  } catch (e) {
    run.value.active = false
    message.error(String(e))
  }
}

async function doMove() {
  if (!moveSelList.value.length) return message.warning('请先选择来源牌组')
  if (!moveTarget.value.trim()) return message.warning('请填写目标牌组')
  if (moveTargetSame.value) return message.error('目标牌组不能是来源牌组本身')
  if (moveCount.value === 0) return message.warning('所选类型没有卡片')
  const target = moveTarget.value.trim()
  const srcLabel = moveSelList.value.length === 1
    ? `「${moveSelList.value[0].full}」`
    : `${moveSelList.value.length} 个来源分组`
  const extra = moveTargetInside.value ? '（目标在来源分组的子树内，移动后卡片仍属于该分组）' : ''
  const ok = await confirm('确认移动卡片', `将${srcLabel}的 ${fmt(moveCount.value)} 张卡片移动到「${target}」${extra}。`, false)
  if (!ok) return
  run.value = { active: true, done: 0, total: moveCount.value, failed: 0, title: '分组变更' }
  try {
    const r = await invoke('move_cards', {
      decks: moveSelList.value.map(d => d.full),
      target,
      cardType: moveType.value,
    })
    run.value.active = false
    message.success(`移动完成：${fmt(r.done)} 张${r.failed ? `，失败 ${fmt(r.failed)}` : ''}`)
    await refreshDecks()
  } catch (e) {
    run.value.active = false
    message.error(String(e))
  }
}


async function doMount() {
  if (!mountValid.value) {
    if (mountParentInvalid.value) return message.warning('不能挂到它自己的子牌组下面')
    if (mountConflict.value) return message.warning(`目标位置已有同名「${mountPreview.value}」`)
    return message.warning(mountPreview.value === mountSel.value ? '已经在该分组下' : '请先选择要挂载的牌组和分组')
  }
  const ok = await confirm(
    '挂载牌组到分组',
    `将「${mountSel.value}」连同 ${mountSubCount.value} 个子牌组、${fmt(mountNode.value.total)} 张卡片挂到「${mountParent.value || '根级'}」下，新名称为「${mountPreview.value}」。原位置会删除空壳牌组，学习进度与 revlog 保留。`,
    false
  )
  if (!ok) return
  run.value = { active: true, done: 0, total: mountNode.value.total, failed: 0, title: '牌组挂载' }
  try {
    const r = await invoke('mount_deck', { deck: mountSel.value, parent: mountParent.value.trim() })
    run.value.active = false
    message.success(`挂载完成：迁移 ${fmt(r.done)} 张卡片，原牌组空壳已删除`)
    await refreshDecks()
  } catch (e) {
    run.value.active = false
    message.error(String(e))
    await refreshDecks()
  }
}

async function doMerge() {
  if (!mergeTarget.value) return message.warning('请选择目标牌组')
  if (!mergeNode.value || mergeNode.value.total === 0) return message.warning('源分组没有卡片可合并')
  const ok = await confirm(
    '合并整组并删除原牌组',
    `将「${mergeSel.value}」及其 ${mergeSubCount.value} 个子牌组下的 ${fmt(mergeNode.value.total)} 张卡片全部移动到「${mergeTarget.value}」，保留学习进度与 revlog；确认源分组已空后，删除原牌组。执行前自动备份。`,
    true
  )
  if (!ok) return
  run.value = { active: true, done: 0, total: mergeNode.value.total, failed: 0, title: '整组合并' }
  try {
    const r = await invoke('merge_group', { source: mergeSel.value, target: mergeTarget.value.trim() })
    run.value.active = false
    message.success(`合并完成：${fmt(r.done)} 张卡片已并入「${mergeTarget.value}」，原分组已删除`)
    mergeTarget.value = ''
    mergeSearch.value = ''
    await refreshDecks()
  } catch (e) {
    run.value.active = false
    message.error(String(e))
    await refreshDecks()
  }
}

async function doDelete() {
  if (!delSel.value.size) return
  const ok = await confirm('不可撤销：删除牌组', `将删除 ${delSel.value.size} 个牌组、连带 ${fmt(delCards.value)} 张卡片与复习历史。执行前会自动备份 collection.anki2。`, true)
  if (!ok) return
  try {
    await invoke('delete_decks', { decks: [...delSel.value], cardsToo: true })
    delSel.value = new Set()
    message.success('已删除所选牌组')
    await refreshDecks()
  } catch (e) { message.error(String(e)) }
}

async function doRename() {
  if (!renameDeck.value) return message.warning('请先选择牌组')
  if (!renameNew.value.trim()) return message.warning('请填写新名称')
  if (renameMode.value === 'offline') {
    const ok = await confirm('离线精确改名', '需要 Anki 完全退出。将先备份 collection.anki2，再修改 decks.name（含子牌组前缀）。', true)
    if (!ok) return
  }
  renameBusy.value = true
  try {
    if (renameMode.value === 'online') {
      const ok = await confirm('在线迁移改名', `将「${renameDeck.value}」及其子牌组迁移到「${renameNew.value}」，卡片进度保留，牌组选项回退默认。`)
      if (!ok) { renameBusy.value = false; return }
      const r = await invoke('rename_online', { old: renameDeck.value, new: renameNew.value.trim() })
      message.success(`改名完成，迁移 ${fmt(r.done)} 张卡片`)
    } else {
      await invoke('rename_offline', { old: renameDeck.value, new: renameNew.value.trim() })
      message.success('改名完成，请重新打开 Anki 校验')
    }
    await refreshDecks()
  } catch (e) { message.error(String(e)) } finally { renameBusy.value = false }
}

async function doBackup() {
  try {
    const p = await invoke('make_backup')
    message.success('已备份到 ' + p)
    await Promise.all([loadBackups(), loadLogs()])
  } catch (e) { message.error(String(e)) }
}

function useRename(full) {
  renameDeck.value = full
  renameNew.value = full
  view.value = 'rename'
}

// —— 版本更新 ——
// 更新源为 GitHub Release 的 latest.json，更新包由 CI 用 minisign 私钥签名，
// 客户端用 tauri.conf.json 里的公钥校验，签名不匹配会拒绝安装。
function toggleAutoUpdate(v) {
  autoUpdate.value = v
  localStorage.setItem('ankihub:auto-update', v ? '1' : '0')
  message.success(v ? '已开启：启动时自动检查并下载更新' : '已关闭：启动时不再自动检查更新')
}

function saveUpdateProxy() {
  const v = proxyDraft.value.trim()
  if (v && !/^(http|https)://i.test(v)) {
    message.warning('代理地址需以 http:// 或 https:// 开头，例如 http://127.0.0.1:7890')
    return
  }
  updateProxy.value = v
  localStorage.setItem('ankihub:update-proxy', v)
  message.success(v ? `已保存更新代理：${v}` : '已清空更新代理，将使用系统网络')
}

function updErrText(e) {
  const s = String(e || '')
  if (/valid release JSON|Could not fetch|404/i.test(s)) {
    return '未获取到可用的更新清单（latest.json）：GitHub 尚未发布该版本，或当前网络无法访问 GitHub。'
  }
  if (/timed out|timeout|超时/i.test(s)) {
    return '连接超时：当前网络无法访问 GitHub 更新服务（国内网络常见），可在下方配置 HTTP 代理后重试。'
  }
  if (/signature|verif/i.test(s)) return '更新包签名校验失败，已拒绝安装。'
  return s
}

function updAvailableLabel() {
  if (upd.value.checking) return '检查中…'
  if (upd.value.error) return '检查失败'
  if (upd.value.available) return upd.value.installed ? '待重启' : '可更新'
  return upd.value.lastCheck ? '已是最新' : '未检查'
}

async function checkAppUpdate(opts = {}) {
  const auto = !!opts.auto
  if (upd.value.checking || upd.value.downloading) return
  upd.value.checking = true
  upd.value.error = ''
  try {
    const opts = { timeout: 25000 }
    if (updateProxy.value.trim()) opts.proxy = updateProxy.value.trim()
    const u = await checkForUpdate(opts)
    upd.value.lastCheck = new Date()
    if (u) {
      updateHandle = u
      upd.value.available = true
      upd.value.installed = false
      upd.value.version = u.version || ''
      upd.value.notes = u.body || ''
      upd.value.date = u.date || ''
      if (autoUpdate.value) await downloadAppUpdate()
      else if (!auto) message.info(`发现新版本 v${u.version}，可在「设置」中下载安装`)
    } else {
      updateHandle = null
      upd.value.available = false
      upd.value.version = ''
      if (!auto) message.success(`已是最新版本 v${appVersion.value}`)
    }
  } catch (e) {
    upd.value.error = String(e)
    if (!auto) message.error(updErrText(e))
  } finally {
    upd.value.checking = false
  }
}

async function downloadAppUpdate() {
  if (!updateHandle || upd.value.downloading) return
  upd.value.downloading = true
  upd.value.progress = 0
  upd.value.total = 0
  upd.value.error = ''
  try {
    await updateHandle.downloadAndInstall(ev => {
      const d = ev.data || {}
      if (ev.event === 'Started') upd.value.total = d.contentLength || 0
      else if (ev.event === 'Progress') upd.value.progress += d.chunkLength || 0
      else if (ev.event === 'Finished') upd.value.progress = upd.value.total
    }, { timeout: 300000 })
    upd.value.installed = true
    message.success(`v${upd.value.version} 已下载并安装，重启后生效`)
  } catch (e) {
    upd.value.error = String(e)
    message.error('更新下载失败：' + updErrText(e))
  } finally {
    upd.value.downloading = false
  }
}

async function restartToUpdate() {
  try { await relaunch() } catch (e) { message.error('重启失败：' + String(e)) }
}

async function initUpdater() {
  try { appVersion.value = await getVersion() } catch (e) { console.warn('read version failed', e) }
  if (!autoUpdate.value) return
  // 等首屏数据加载完再检查，避免和 AnkiConnect 请求抢带宽
  setTimeout(() => { checkAppUpdate({ auto: true }) }, 2500)
}

let unlisten = []

// —— 标题栏拖拽 ——
// Tauri 内置 data-tauri-drag-region 依赖事件队列里的 NSEvent，异步 IPC 时拿不到有效
// mouseDown，系统会丢弃拖拽（日志 "Window move completed without beginning"），表现为
// 按住标题栏拖不动窗口。这里自行接管：按下记录光标与窗口位置，移动时按光标位移重设
// 窗口坐标；窗口始终跟随光标，光标不会离开窗口，事件流也就不会断。
const isMac = navigator.userAgent.includes('Macintosh')
const NO_DRAG = 'button, a, input, select, textarea, label, summary, .meta, .pill'
let lastDown = { t: 0, x: 0, y: 0 }
let dragCtx = null

function onTitleDown(e) {
  if (!isMac) return
  if (e.button !== 0) return
  if (e.target.closest(NO_DRAG)) return

  const now = Date.now()
  // 双击标题栏：最大化 / 还原（误差 8px 内视为双击）
  if (now - lastDown.t < 320 && Math.abs(e.screenX - lastDown.x) < 8 && Math.abs(e.screenY - lastDown.y) < 8) {
    lastDown.t = 0
    appWin.isMaximized().then(m => (m ? appWin.unmaximize() : appWin.maximize())).catch(() => {})
    return
  }
  lastDown = { t: now, x: e.screenX, y: e.screenY }
  prepareDrag(e)
}

async function prepareDrag(e) {
  try {
    const scale = await appWin.scaleFactor()
    const pos = await appWin.outerPosition()
    dragCtx = {
      scale,
      origin: pos,
      startX: e.screenX,
      startY: e.screenY,
      grabX: e.screenX - pos.x / scale,
      grabY: e.screenY - pos.y / scale,
      wasMax: await appWin.isMaximized(),
      moved: false,
      busy: false,
      frame: 0,
      pending: null,
    }
    window.addEventListener('mousemove', onTitleMove, true)
    window.addEventListener('mouseup', stopDrag, true)
    window.addEventListener('blur', stopDrag)
    document.addEventListener('mouseleave', stopDrag)
  } catch (err) {
    console.warn('prepare drag failed', err)
  }
}

function onTitleMove(ev) {
  const ctx = dragCtx
  if (!ctx) return
  if (ev.buttons === 0) { stopDrag(); return }
  if (ctx.busy) return

  if (!ctx.moved) {
    if (Math.abs(ev.screenX - ctx.startX) < 3 && Math.abs(ev.screenY - ctx.startY) < 3) return
    ctx.moved = true
    // 最大化窗口开始拖动时先还原，并把标题栏重新贴到光标下方，避免窗口跳走
    if (ctx.wasMax) {
      ctx.wasMax = false
      ctx.busy = true
      const sx = ev.screenX, sy = ev.screenY
      appWin.unmaximize()
        .then(() => appWin.setPosition(new PhysicalPosition(
          Math.round(sx * ctx.scale - ctx.grabX * ctx.scale),
          Math.round(sy * ctx.scale - ctx.grabY * ctx.scale)
        )))
        .then(() => appWin.outerPosition())
        .then(pos => {
          ctx.origin = pos
          ctx.startX = sx
          ctx.startY = sy
        })
        .catch(err => console.warn('restore while dragging failed', err))
        .finally(() => { ctx.busy = false })
      return
    }
  }

  ctx.pending = new PhysicalPosition(
    Math.round(ctx.origin.x + (ev.screenX - ctx.startX) * ctx.scale),
    Math.round(ctx.origin.y + (ev.screenY - ctx.startY) * ctx.scale)
  )
  if (!ctx.frame) ctx.frame = requestAnimationFrame(flushDrag)
}

function flushDrag() {
  const ctx = dragCtx
  if (!ctx) return
  ctx.frame = 0
  if (ctx.pending) appWin.setPosition(ctx.pending).catch(() => {})
}

function stopDrag() {
  const ctx = dragCtx
  dragCtx = null
  window.removeEventListener('mousemove', onTitleMove, true)
  window.removeEventListener('mouseup', stopDrag, true)
  window.removeEventListener('blur', stopDrag)
  document.removeEventListener('mouseleave', stopDrag)
  if (ctx && ctx.frame) cancelAnimationFrame(ctx.frame)
}
onMounted(async () => {
  unlisten.push(await listen('op-progress', e => { if (run.value) Object.assign(run.value, e.payload) }))
  unlisten.push(await listen('deck-refresh', () => {
    refreshDecks()
    if (cardKind.value === 'today_added') scheduleTodayAddedCounts(true)
    if (autoSyncTimer) { clearTimeout(autoSyncTimer); autoSyncTimer = null }
    if (autoSyncAfterManage.value && ['ankiweb', 'local', 'third_party'].includes(targetKind.value)) {
      autoSyncTimer = setTimeout(() => {
        autoSyncTimer = null
        syncNowToTarget(true)
      }, 3000)
    }
  }))
  window.addEventListener('keydown', onKeydown)
  document.addEventListener('click', onDocClick)
  document.addEventListener('visibilitychange', onVisibilityChange)
  scheduleHealthPoll()
  await Promise.all([refreshDecks(), refreshHealth(), loadSelfSync(), loadLogs(), loadBackups(), loadRetention()])
  fetchTodayAddedAllCount()
  initUpdater()
})
onUnmounted(() => {
  if (taCountTimer) clearTimeout(taCountTimer)
  if (autoSyncTimer) clearTimeout(autoSyncTimer)
  if (healthPollTimer) clearTimeout(healthPollTimer)
  document.removeEventListener('visibilitychange', onVisibilityChange)
  document.removeEventListener('click', onDocClick)
  unlisten.forEach(f => f())
  window.removeEventListener('keydown', onKeydown)
})
</script>

<template>
<div class="app">
  <div class="titlebar" :data-tauri-drag-region="isMac ? null : 'deep'" @mousedown="onTitleDown">
    <div class="t">AnkiHub</div>
    <div class="meta">
      <span v-if="health.connected || !syncActive" class="pill"><span class="dot" :class="health.connected ? '' : 'off'"></span>{{ health.connected ? `AnkiConnect v${health.api}` : '未连接' }}</span>
      <span v-if="targetInfo" class="pill" :class="{ ok: isSelfHostedTarget }" :title="`当前同步目标：${targetInfo.display_url || targetShortLabel}，点击查看同步服务`" @click="go('settings', 'sync')"><span class="dot" :class="{ warn: targetKind === 'other' }"></span>{{ targetShortLabel }}</span>
      <span v-if="upd.downloading" class="pill upd" @click="go('settings')">更新下载 {{ updPercent }}%</span>
      <span v-else-if="upd.available" class="pill upd" @click="go('settings')">{{ upd.installed ? '待重启更新' : `发现 v${upd.version}` }}</span>
      <span class="pill aa-btn" title="界面字体缩放（⌘/Ctrl + + − 0）" @mousedown.stop @click.stop="showAa = !showAa">Aa</span>
      <span class="ver" title="版本与更新设置" @click="go('settings')">v{{ appVersion }}</span>
    </div>
    <div v-if="showAa" class="aa-pop glass" @mousedown.stop @click.stop>
      <div class="aa-head"><b>界面字体</b><span class="tag blue">{{ uiFont.mode === 'auto' ? '跟随分辨率推荐' : '自定义' }}</span></div>
      <div class="aa-meta">检测到 {{ uiFont.screenW }} × {{ uiFont.screenH }}（{{ uiFont.dpr }}×）· 推荐基准 {{ uiFont.recommended }}px</div>
      <div class="chips aa-chips">
        <button v-for="p in SCALE_PRESETS" :key="p" class="chip" :class="{ on: Math.abs(uiFont.scale - p) < 0.001 }" @click="setUiScale(p)">
          {{ p === 1 ? '标准 100%' : (p === 0.9 ? '小 90%' : p === 1.1 ? '大 110%' : p === 1.25 ? '特大 125%' : '超大 140%') }}
        </button>
      </div>
      <div class="aa-slider"><input type="range" min="0.85" max="1.5" step="0.05" :value="uiFont.scale" @input="setUiScale(Number($event.target.value))" /><span class="num">{{ scaleText() }}</span></div>
      <div class="aa-foot"><button class="btn small" @click="resetUiFont">恢复推荐</button><span class="muted small">仅影响 AnkiHub 界面文字</span></div>
    </div>
  </div>

  <div class="shell">
    <aside class="sidebar">
      <div class="glass conn clickable" :title="'查看同步服务（当前目标：' + (targetInfo?.display_url || targetShortLabel) + '）'" @click="go('settings', 'sync')">
        <div class="row">
          <span class="dot" :class="health.connected || syncActive ? '' : 'off'"></span>
          <span class="lbl">{{ health.connected ? '已连接' : (syncActive ? syncShortLabel : '未连接') }}</span>
        </div>
        <div class="sub">{{ health.connected ? `AnkiConnect v${health.api} · ${health.endpoint}` : (syncActive ? (selfsync?.anki_running ? 'Anki 已运行 · 等待 AnkiConnect 就绪…' : 'Anki 未运行 · 打开 Anki 后可写入并同步') : '请启动 Anki + AnkiConnect') }}</div>
        <div class="sub" style="cursor:pointer">同步目标：{{ targetShortLabel }}<template v-if="syncActive"> · {{ syncAddr }}</template></div>
        <div class="sub">牌组 {{ deckCount }} 个 · 卡片 {{ fmt(stats.t) }} 张</div>
      </div>

      <div class="glass nav nav-grouped">
        <template v-for="g in NAV_GROUPS" :key="g.t">
          <div class="nav-grp">{{ g.t }}</div>
          <div v-for="k in g.ks" :key="k" class="nav-item" :class="{ on: view === k }" @click="go(k)">
            <span class="ico">{{ navByKey(k).i }}</span><span>{{ navByKey(k).n }}</span>
            <span v-if="k === 'status'" class="cnt">{{ fmt(stats.n) }}</span>
            <span v-else-if="k === 'delete'" class="cnt">{{ decks.length }}</span>
          </div>
        </template>
      </div>

      <div v-if="view !== 'status'" class="glass deckbox">
        <div class="hd"><span>牌组 · {{ decks.length }} 根 / {{ deckCount }} 个</span><span class="lnk" @click="syncDecks">{{ syncing ? '同步中…' : '同步' }}</span></div>
        <div class="tree">
          <div v-for="r in treeRows" :key="r.id" class="tree-row" :class="{ sub: r.depth > 0 }" :style="{ paddingLeft: (8 + r.depth * 13) + 'px' }" @click="pick(r.full)" :title="r.full">
            <span class="caret" :class="{ open: open.has(r.id), blank: !r.children.length }" @click.stop="toggleOpen(r.id)">{{ r.children.length ? '›' : '' }}</span>
            <span class="nm">{{ r.name }}</span>
            <span class="cnt" :class="{ zero: !r.new }">{{ r.new ? fmt(r.new) : '0' }}</span>
          </div>
          <div v-if="!treeRows.length" class="empty">加载中…</div>
        </div>
        <div class="side-foot"><span>{{ health.connected ? '已连接' : (syncActive ? '同步服务在线' : '离线') }}</span><span>同步 {{ lastSyncText }}</span></div>
      </div>
      <div v-else class="glass status-tree-off">
        <div class="sto-t">范围选择已集中</div>
        <p>牌组勾选统一在右侧「1 · 选择范围」完成，切换处理对象时各自记忆、互不覆盖。</p>
        <div class="side-foot"><span>{{ health.connected ? '已连接' : (syncActive ? '同步服务在线' : '离线') }}</span><span>同步 {{ lastSyncText }}</span></div>
      </div>
    </aside>

    <main class="main">
      <!-- 概览 -->
      <template v-if="view === 'overview'">
        <div class="page-hd">
          <div><h1>概览</h1><div class="desc">Anki 账户 1 · {{ fmt(stats.t) }} 张卡片 / {{ deckCount }} 个牌组</div></div>
          <div class="right">
            <button class="btn sync" :disabled="syncing" @click="syncDecks" :title="'读取 Anki 本地集合的最新牌组（当前同步目标：' + (targetInfo?.display_url || targetShortLabel) + '）。快捷键 ⌘R'">
              <span class="sync-ico" :class="{ spin: syncing }">⟳</span>{{ syncing ? '同步中…' : '同步最新牌组' }}
            </button>
            <button class="btn sync" :disabled="syncingTarget || !health.connected" @click="syncNowToTarget(false)" :title="'把本机改动同步到当前同步目标（' + (targetInfo?.display_url || targetShortLabel) + '）'">
              <span class="sync-ico" :class="{ spin: syncingTarget }">⇅</span>{{ syncingTarget ? '同步服务中…' : '同步到当前服务' }}
            </button>
            <button class="btn" @click="doBackup">立即备份</button>
            <button class="btn" @click="go('settings', 'optimize')">体检压缩</button>
            <button class="btn primary" @click="go('status')">一键处理（Easy）</button>
          </div>
        </div>

        <div v-if="upd.available" class="glass upd-banner">
          <div class="ub-ico">↑</div>
          <div class="ub-txt">
            <b>发现新版本 v{{ upd.version }}</b>
            <span>{{ upd.downloading ? `正在后台下载 ${updPercent}%` : upd.installed ? '已下载完成，重启后即生效' : '可从 GitHub 下载并自动安装' }}</span>
            <div v-if="upd.total" class="pbar ub-bar"><i :style="{ width: updPercent + '%' }"></i></div>
          </div>
          <div class="ub-act">
            <button v-if="upd.installed" class="btn primary small" @click="restartToUpdate">立即重启</button>
            <button v-else-if="!upd.downloading" class="btn primary small" @click="downloadAppUpdate">下载并安装</button>
            <button class="btn small" @click="go('settings')">更新设置</button>
          </div>
        </div>

        <div class="stats">
          <div class="glass stat new"><div class="lb">未学习 · New</div><div class="no">{{ fmt(stats.n) }}</div><div class="sub">queue=0，可直接按 Easy 送入复习</div></div>
          <div class="glass stat learn"><div class="lb">学习中 · Learning</div><div class="no">{{ fmt(stats.l) }}</div><div class="sub">当前无学习中的卡片</div></div>
          <div class="glass stat rev"><div class="lb">今日到期 · Due Today</div><div class="no">{{ fmt(stats.rt) }}</div><div class="sub">共 {{ fmt(stats.r) }} 张复习卡（含未来）· 暂停 {{ fmt(stats.s) }}</div></div>
          <div class="glass stat"><div class="lb">卡片总数</div><div class="no">{{ fmt(stats.t) }}</div><div class="sub">{{ decks.length }} 个根牌组 · 共 {{ deckCount }} 个</div></div>
        </div>

        <div class="grid-2">
          <div class="glass card">
            <div class="card-head"><h3>牌组总览</h3><span class="desc">统计含子树汇总</span>
              <div class="right"><span class="tag outline">{{ deckCount }} 个牌组</span>
                <button class="btn small" @click="expandAll(true)">全部展开</button>
                <button class="btn small" @click="expandAll(false)">收起</button>
              </div>
            </div>
            <table class="table">
              <thead><tr><th>牌组</th><th class="num">未学习</th><th class="num">学习中</th><th class="num">今日到期</th><th class="num">总数</th><th>新卡占比</th><th></th></tr></thead>
              <tbody>
                <tr v-for="r in treeRows" :key="r.id" :class="{ 'sub-row': r.depth > 0 }">
                  <td class="name">
                    <span style="display:inline-flex;align-items:center;gap:4px">
                      <span class="caret" :class="{ open: open.has(r.id), blank: !r.children.length }" @click.stop="toggleOpen(r.id)">{{ r.children.length ? '›' : '' }}</span>
                      <span :style="{ paddingLeft: (r.depth * 14) + 'px' }">{{ r.name }}</span>
                    </span>
                  </td>
                  <td class="num" style="color:#0a84ff;font-weight:600">{{ fmt(r.new) }}</td>
                  <td class="num">{{ fmt(r.learn) }}</td>
                  <td class="num" :title="`复习卡共 ${fmt(r.due)} 张`">{{ fmt(r.due_today) }}</td>
                  <td class="num">{{ fmt(r.total) }}</td>
                  <td><span class="bar"><i :style="{ width: Math.round(r.new / Math.max(1, r.total) * 100) + '%' }"></i></span> <span class="muted" style="font-size:calc(10.5px * var(--fs-scale, 1))">{{ Math.round(r.new / Math.max(1, r.total) * 100) }}%</span></td>
                  <td><button class="btn small" @click="useRename(r.full)">重命名</button></td>
                </tr>
              </tbody>
            </table>
          </div>

          <div class="glass card">
            <div class="card-head"><h3>环境与安全</h3></div>
            <div class="kv">
              <div class="kv-row"><span class="k">AnkiConnect</span><span class="v"><span class="tag" :class="health.connected ? 'green' : 'red'">{{ health.connected ? '已连接' : '未连接' }}</span></span></div>
              <div class="kv-row">
                <span class="k">同步目标</span>
                <span class="v">
                  <span class="tag" :class="syncTagMeta.cls">{{ targetShortLabel }}</span>
                  <span style="font-size:calc(10.5px * var(--fs-scale, 1));margin-left:6px;color:var(--text-3)" :title="targetInfo?.display_url">{{ targetKind === 'local' ? syncAddr : '' }}</span>
                  <span class="lnk" style="margin-left:8px;color:var(--primary);cursor:pointer" @click="go('settings', 'sync')">管理 ›</span>
                </span>
              </div>
              <div class="kv-row">
                <span class="k">管理后自动同步</span>
                <span class="v"><label style="cursor:pointer;font-size:calc(11px * var(--fs-scale, 1))"><input type="checkbox" :checked="autoSyncAfterManage" @change="e => autoSyncState.set(e.target.checked)" /> 写操作后自动同步到当前目标</label></span>
              </div>
              <div class="kv-row"><span class="k">集合路径</span><span class="v" style="font-size:calc(10.5px * var(--fs-scale, 1));word-break:break-all">{{ health.collection || '—' }}</span></div>
              <div class="kv-row"><span class="k">牌组 / 卡片</span><span class="v">{{ deckCount }} 个 / {{ fmt(stats.t) }} 张</span></div>
              <div class="kv-row"><span class="k">写操作前备份</span><span class="v"><span class="tag green">已开启</span></span></div>
            </div>
            <div class="note info" style="margin-top:12px"><span>ⓘ</span><span>删除与离线改名会先复制 collection.anki2 及 -wal/-shm 到 {{ backupRoot || '备份目录' }}。</span></div>
          </div>
        </div>
      </template>

      <!-- 状态设置 -->
      <template v-else-if="view === 'status'">
        <div class="status-page">
          <div class="page-hd status-hd">
            <div><h1>状态设置</h1><div class="desc">选对象 → 选范围 → 调参数 → 一键执行；写操作前自动整库备份</div></div>
            <div class="right"><button class="btn small" @click="go('settings', 'backup')">操作日志</button></div>
          </div>

          <div class="kind-tabs-wrap">
            <div class="kind-tabs-row">
              <button type="button" class="kind-card kc-new" :class="{ on: cardKind === 'new' }" :title="'新卡 · ' + kindHintText" @click="setKind('new')">
                <span class="kc-ico" aria-hidden="true">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3l1.9 4.6L18.5 9.5l-4.6 1.9L12 16l-1.9-4.6L5.5 9.5l4.6-1.9L12 3z"/><path d="M19 14v6M16 17h6"/></svg>
                </span>
                <span class="kc-txt"><span class="kc-nm">新卡</span><b class="kc-num">{{ fmt(pickedNew) }}</b></span>
              </button>
              <button type="button" class="kind-card kc-review" :class="{ on: cardKind === 'review' }" :title="'今日到期复习卡 · ' + kindHintText" @click="setKind('review')">
                <span class="kc-ico" aria-hidden="true">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="5" width="17" height="15.5" rx="3"/><path d="M8 3v4M16 3v4M3.5 10h17"/><path d="M9 15l2 2 4-4"/></svg>
                </span>
                <span class="kc-txt"><span class="kc-nm">今日到期复习</span><b class="kc-num">{{ fmt(pickedDueToday) }}</b></span>
              </button>
              <button type="button" class="kind-card kc-review-all" :class="{ on: cardKind === 'review_all' }" :title="'全部复习卡 · ' + kindHintText" @click="setKind('review_all')">
                <span class="kc-ico" aria-hidden="true">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3.5l8.5 4.5L12 12.5 3.5 8 12 3.5z"/><path d="M3.5 12.5L12 17l8.5-4.5"/><path d="M3.5 16.5L12 21l8.5-4.5"/></svg>
                </span>
                <span class="kc-txt"><span class="kc-nm">全部复习卡</span><b class="kc-num">{{ fmt(pickedReviewAll) }}</b></span>
              </button>
              <button type="button" class="kind-card kc-mixed" :class="{ on: cardKind === 'mixed' }" title="新卡按 Easy，今日到期复习卡随机困难/良好/简单" @click="setKind('mixed')">
                <span class="kc-ico" aria-hidden="true">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7h3.5c4.5 0 6.5 10 11 10H21"/><path d="M3 17h3.5c1.6 0 2.9-1.3 4-3M14.5 9c.9-1.2 1.9-2 3-2H21"/><path d="M18.5 4.5L21 7l-2.5 2.5M18.5 14.5L21 17l-2.5 2.5"/></svg>
                </span>
                <span class="kc-txt"><span class="kc-nm">新卡 + 复习</span><b class="kc-num">{{ fmt(pickedNew + pickedDueToday) }}</b></span>
              </button>
              <button type="button" class="kind-card kc-today-added" :class="{ on: cardKind === 'today_added' }" :title="'今日新增卡片 · ' + kindHintText" @click="setKind('today_added')">
                <span class="kc-ico" aria-hidden="true">
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 17l5.5-5.5 3.5 3.5L20 7"/><path d="M14.5 7H20v5.5"/><path d="M3 21h18"/></svg>
                </span>
                <span class="kc-txt"><span class="kc-nm">今日新增</span><b class="kc-num">{{ todayAddedAllLoading && !todayAddedAllReady ? '…' : fmt(todayAddedTotalAll) }}</b></span>
              </button>
            </div>
            <div class="kind-pop-wrap">
              <button type="button" class="btn mini kind-info-btn" :aria-expanded="kindHintOpen" @click.stop="kindHintOpen = !kindHintOpen">ⓘ 口径说明</button>
              <div v-if="kindHintOpen" class="kind-pop" role="dialog" aria-label="当前处理对象口径说明" @click.stop>
                <div class="kp-title">当前口径 · {{ kindLabel }}</div>
                <p>{{ kindHintText }}</p>
                <p class="kp-safe">安全规则：写操作前自动整库备份；切换处理对象时勾选树各自记忆、互不覆盖。</p>
              </div>
            </div>
          </div>

          <div v-if="isOpRun(run)" class="glass progress status-progress">
            <div class="top"><span>{{ run.title }} · 已完成 {{ fmt(run.done) }} / {{ fmt(run.total) }}</span><span v-if="run.failed" style="color:#c0271e">失败 {{ fmt(run.failed) }}</span></div>
            <div class="pbar"><i :style="{ width: Math.round(run.done / Math.max(1, run.total) * 100) + '%' }"></i></div>
          </div>

          <div class="status-grid">
            <div class="glass card scope-card">
              <div class="card-head">
                <h3>1 · 选择范围</h3>
                <span class="desc">{{ cardKind === 'today_added' ? (todayAddedScopeMode === 'all' ? '全库分布预览 · 只读' : '指定牌组可勾选') : '勾选父级即含全部子牌组' }}</span>
                <div class="right">
                  <span v-if="cardKind === 'today_added'" class="tag" :class="todayAddedScopeMode === 'all' ? 'blue' : 'green'">{{ todayAddedScopeMode === 'all' ? '全部今日卡片' : `目标牌组 ${todayAddedCustomRoots.length} 个` }}</span>
                  <span v-else class="tag" :class="selectedRoots.length ? 'blue' : 'outline'">已选 {{ selectedRoots.length }} / {{ deckCount }}</span>
                </div>
              </div>

              <div v-if="cardKind === 'today_added'" class="ta-scope-bar">
                <div class="ta-scope-bar-main">
                  <span class="lb">目标范围</span>
                  <div class="seg ta-scope-seg">
                    <button type="button" :class="{ on: todayAddedScopeMode === 'all' }" @click="setTodayAddedScopeMode('all')">全部今日卡片</button>
                    <button type="button" :class="{ on: todayAddedScopeMode === 'custom' }" @click="setTodayAddedScopeMode('custom')">指定目标牌组</button>
                  </div>
                  <button v-if="todayAddedScopeMode === 'custom'" type="button" class="btn small ta-pick-btn" @click="openTaDeckPicker">挑选牌组（已选 {{ todayAddedCustomRoots.length }}）</button>
                  <button type="button" class="btn mini ta-refresh-btn" title="重新查询牌组树与 Anki 今日新增精确张数" :disabled="todayAddedAllLoading" @click="refreshTaCountsAndTree">⟳</button>
                </div>
                <div class="ta-scope-note" :class="{ ro: todayAddedScopeMode === 'all' }">
                  <template v-if="todayAddedScopeMode === 'all'">全库今日新增 <b>{{ todayAddedAllLoading ? '…' : fmt(todayAddedTotalAll) }}</b> 张（已排除暂停/埋藏）· 下方为只读分布预览，点击不改动范围</template>
                  <template v-else>点击下方列表行或「挑选牌组」勾选目标牌组 · 父子牌组自动去重，切到其他对象再回来仍保留本范围</template>
                </div>
              </div>

              <div class="scope-tools">
                <div class="filter-row">
                  <input class="input filter" v-model="statusQuery" placeholder="筛选牌组，支持完整路径，如 AI全栈交付::04…" />
                  <button v-if="statusQuery || statusOnlyCards" class="btn mini" @click="clearStatusQuery">清除筛选</button>
                  <button class="btn small chip" :class="{ on: statusOnlyCards }" :title="cardKind === 'today_added' ? '只显示今日有新增卡的牌组' : cardKind === 'review_all' ? '只显示有复习卡的牌组（含未来到期）' : '只显示有新卡或今日到期复习卡的牌组'" @click="statusOnlyCards = !statusOnlyCards">{{ cardKind === 'today_added' ? '仅看今日有新增' : '仅看有卡牌' }}</button>
                  <span class="filter-count">{{ statusPickCount }} / {{ deckCount }}</span>
                </div>
              </div>

              <div class="sel-bar" :title="statusFiltering ? '批量操作仅作用于当前筛选匹配结果' : '父子牌组勾选互斥、不重复计数'">
                <template v-if="cardKind === 'today_added'">
                  <template v-if="todayAddedScopeMode === 'custom'">
                    <button class="btn small" :disabled="!statusPickRows.some(r => !r.ctx && (r.today_added || 0) > 0)" @click="taSelectAllVisible">全选有新增</button>
                    <button class="btn small" :disabled="!statusPickRows.length" @click="taSelectInvertVisible">反选</button>
                    <button class="btn small" :disabled="!selected.size" @click="taSelectNone">清空</button>
                  </template>
                </template>
                <template v-else>
                  <button class="btn small" :disabled="!statusPickRows.length" @click="setRootsSelection('all')">全选 {{ statusPickCount }}</button>
                  <button class="btn small" :disabled="!selectedRoots.length" @click="setRootsSelection('invert')">反选</button>
                  <button class="btn small" :disabled="!selectedRoots.length" @click="setRootsSelection('none')">清空</button>
                </template>
                <button v-if="!statusFiltering" class="btn small" @click="expandStatusAll(!statusOpen.size)">{{ statusOpen.size ? '收起全部' : '展开全部' }}</button>
                <span class="scope-hit" v-if="cardKind === 'today_added'">
                  <template v-if="todayAddedScopeMode === 'all'">全库 <b>{{ todayAddedAllLoading ? '…' : fmt(todayAddedTotalAll) }}</b> 张</template>
                  <template v-else-if="todayAddedCustomLoading">精确张数查询中…</template>
                  <template v-else-if="todayAddedCustomRoots.length">精确命中 <b>{{ todayAddedCustomReady ? fmt(todayAddedCustomCount) : '—' }}</b> 张</template>
                  <template v-else>未选目标牌组</template>
                </span>
                <span class="scope-hit" v-else>命中 <b>{{ fmt(pickedCount) }}</b> 张</span>
              </div>

              <div class="scope-thead" :class="cardKind === 'today_added' ? 'cols-3' : 'cols-4'">
                <span class="th-name">牌组</span>
                <template v-if="cardKind === 'today_added'">
                  <span class="th-num">今日新增</span><span class="th-num">总卡数</span>
                </template>
                <template v-else>
                  <span class="th-num">新卡</span>
                  <span class="th-num">{{ cardKind === 'review_all' ? '复习卡' : '今日到期' }}</span>
                  <span class="th-num">总卡数</span>
                </template>
              </div>
              <div class="scope-list scope-xl" :class="{ 'is-preview': taTreeReadonly }">
                <div v-for="d in statusRows" :key="d.id" class="scope-row"
                  :class="[
                    cardKind === 'today_added' ? 'cols-3' : 'cols-4',
                    { on: !taTreeReadonly && selected.has(d.full), covered: !taTreeReadonly && !selected.has(d.full) && coveredSet.has(d.full), sub: d.depth > 0, ctx: d.ctx, readonly: taTreeReadonly }
                  ]"
                  :title="taTreeReadonly ? `${d.full}\n今日新增 ${d.today_added || 0} / 总 ${d.total}（占全库今日新增 ${todayAddedTotalAll ? ((d.today_added || 0) / todayAddedTotalAll * 100).toFixed(1) : '0.0'}%）\n只读预览：切到上方「指定目标牌组」才可勾选` : (taTreeEditable ? `${d.full}（点击勾选 / 取消目标牌组）` : d.full)"
                  @click="onScopeRowClick(d.full)">
                  <span class="c-name" :style="{ paddingLeft: (d.depth * 16) + 'px' }">
                    <span class="caret" :class="{ open: statusOpen.has(d.id) || statusFiltering, blank: !d.children.length }" @click.stop="toggleStatusOpen(d.id)">{{ d.children.length ? '›' : '' }}</span>
                    <span v-if="!taTreeReadonly" class="chk" :class="{ on: selected.has(d.full) || coveredSet.has(d.full) }"></span>
                    <span class="nm" :title="d.full">{{ d.name }}</span>
                  </span>
                  <template v-if="cardKind === 'today_added'">
                    <span class="c-num hl">{{ fmt(d.today_added || 0) }}</span><span class="c-num muted">{{ fmt(d.total) }}</span>
                  </template>
                  <template v-else>
                    <span class="c-num">{{ fmt(d.new) }}</span>
                    <span class="c-num">{{ fmt(cardKind === 'review_all' ? d.due : d.due_today) }}</span>
                    <span class="c-num muted">{{ fmt(d.total) }}</span>
                  </template>
                </div>
                <div v-if="!statusRows.length" class="scope-empty">没有匹配的牌组，试试换个关键词或关闭「仅看有卡牌」</div>
              </div>

              <div class="scope-foot" :class="{ 'is-preview-foot': taTreeReadonly }">
                <template v-if="cardKind === 'today_added'">
                  <div v-if="todayAddedScopeMode === 'all'" class="sf-empty">当前作用于全库全部今日卡片（不勾选牌组）· 下方列表仅展示各牌组分布</div>
                  <template v-else-if="todayAddedCustomRoots.length">
                    <span class="sf-title">已选目标 <b>{{ todayAddedCustomRoots.length }}</b> 个</span>
                    <div class="sf-chips">
                      <span v-for="d in todayAddedCustomRoots" :key="d.full" class="sel-chip" :title="`${d.full} · 点击移除`" @click="toggleTodayAddedTarget(d.full)">
                        <span class="chip-nm">{{ d.full }}</span><i>×</i>
                      </span>
                    </div>
                    <button class="btn mini sf-clear" @click="taSelectNone">清空</button>
                  </template>
                  <div v-else class="sf-empty">尚未选择目标牌组 · 点击列表行勾选，或切回「全部今日卡片」</div>
                </template>
                <template v-else>
                  <template v-if="selectedRoots.length">
                    <span class="sf-title">已选 <b>{{ selectedRoots.length }}</b> 个</span>
                    <span class="sf-num">新卡 <b>{{ fmt(pickedNew) }}</b> · 到期 <b>{{ fmt(pickedDueToday) }}</b></span>
                    <div class="sf-chips">
                      <span v-for="d in selectedRoots" :key="d.full" class="sel-chip" :title="`${d.full} · 点击移除`" @click="toggleSelect(d.full)">
                        <span class="chip-nm">{{ d.full }}</span><i>×</i>
                      </span>
                    </div>
                    <button class="btn mini sf-clear" @click="setRootsSelection('none')">清空</button>
                  </template>
                  <div v-else class="sf-empty">尚未选择牌组 · 点击列表任意一行勾选，勾选父级即包含其全部子牌组</div>
                </template>
              </div>
            </div>

            <div class="status-side">
              <div class="glass card ops-v2" role="radiogroup" aria-label="选择操作">
                <div class="card-head"><h3>2 · 选择操作</h3><span class="desc">选动作后在下方调参数</span></div>
                <div class="act-grid">
                  <button
                    v-for="a in availableActions" :key="a.key" type="button"
                    class="act-card" :class="{ on: uiAction === a.key, full: availableActions.length === 1 }"
                    role="radio" :aria-checked="uiAction === a.key" @click="setUiAction(a.key)"
                  >
                    <span class="act-t"><i class="act-dot"></i>{{ a.name }}</span>
                    <span class="act-s">{{ a.sub }}</span>
                  </button>
                </div>

                <div class="param-panel">
                  <div class="param-hd">参数设置 · <b>{{ activeActionName }}</b></div>

                  <!-- 随机排期参数（固定位置，替代原顶部 spreadbar） -->
                  <div v-if="uiAction === 'spread'" class="param-body spread-param">
                    <div class="p-row range-row">
                      <span class="p-lb">随机区间</span>
                      <input class="input sp-in" :class="{ err: !!spreadErr }" v-model.number="spreadMin" type="number" min="0" max="3650" aria-label="最早天数" />
                      <span class="sp-dash">—</span>
                      <input class="input sp-in" :class="{ err: !!spreadErr }" v-model.number="spreadMax" type="number" min="0" max="3650" aria-label="最晚天数" />
                      <span class="p-u">天后</span>
                      <span v-if="spreadValid" class="sb-est-inline" :title="`${fmt(pickedCount)} 张 ÷ ${spreadSpan} 天`">日均 ≈ <b>{{ spreadPerDay.toFixed(1) }}</b></span>
                      <span v-else class="p-err">{{ spreadErr }}</span>
                    </div>
                    <div class="p-row">
                      <span class="p-lb">快捷区间</span>
                      <div class="p-chips">
                        <button v-for="p in [[1, 7], [1, 14], [1, 30], [1, 60]]" :key="p[0] + '-' + p[1]" type="button" class="btn chip sp-chip" :class="{ on: spreadMin === p[0] && spreadMax === p[1] }" @click="spreadMin = p[0]; spreadMax = p[1]">{{ p[0] }}–{{ p[1] }}</button>
                      </div>
                    </div>
                    <div class="p-row">
                      <span class="p-lb">分布方式</span>
                      <div class="seg sp-seg">
                        <button type="button" :class="{ on: spreadMode === 'random' }" @click="spreadMode = 'random'">均匀随机</button>
                        <button type="button" :class="{ on: spreadMode === 'balanced' }" @click="spreadMode = 'balanced'">均衡铺开</button>
                      </div>
                    </div>
                    <div class="param-sub">{{ spreadMode === 'balanced' ? '均衡铺开：均分到每一天，每天张数最多差 1' : '均匀随机：每张卡在区间内独立随机落点' }}</div>

                    <label v-if="spreadHasReset" class="sb-check p-reset-check">
                      <input type="checkbox" v-model="spreadReset" />同时重置间隔（!）
                    </label>
                    <div v-if="spreadHasReset" class="param-sub" :class="{ warn: spreadReset }">{{ spreadReset ? '注意：间隔也会改为随机天数，可能偏离原记忆曲线' : '保留原间隔，只改到期日（推荐）' }}</div>

                    <div v-if="cardKind === 'today_added'" class="sb-skip-box">
                      <div class="sb-skip-row">
                        <label class="sb-check" title="只对本机记录中今日已经排过期、或本次补记过的卡片生效；跨天自动失效">
                          <input type="checkbox" v-model="taSpreadSkipDone" />自动跳过今日已排期
                        </label>
                        <span class="sb-skip-stat">
                          <template v-if="taSpreadPreviewLoading && !taSpreadPreviewReady">核对已排名单中…</template>
                          <template v-else-if="taSpreadSkipDone">待排 <b class="blue">{{ fmt(taSpreadEffectiveCount) }}</b><template v-if="taSpreadPreview.skipped > 0"> · 跳过 <b class="skip-n">{{ fmt(taSpreadPreview.skipped) }}</b></template></template>
                          <template v-else>重排全部 <b class="blue">{{ fmt(taRawCount) }}</b></template>
                        </span>
                      </div>
                      <div class="sb-skip-acts-row">
                        <span class="skip-unit">单位：张</span>
                        <span class="ta-skip-acts">
                          <button type="button" class="btn mini" :disabled="!!(run && run.active) || taSkipBusy" title="把当前范围内已排到未来日期的今日新增复习卡记入跳过名单（适合把本次功能上线前已手动排过的卡片纳入跳过）" @click="markFutureTaAsSpread">补记当前未来到期卡</button>
                          <button type="button" class="btn mini ghost" :disabled="!!(run && run.active) || taSkipBusy || taSpreadPreview.recordedTotal === 0" title="清除本机今日已排期名单，不改卡片到期日" @click="resetTaSpreadLedger">清空跳过记录</button>
                        </span>
                      </div>
                    </div>
                    <div v-else class="param-note" :class="{ warn: spreadReset && spreadHasReset }">{{ opReason }}</div>
                  </div>

                  <!-- 今日新增 · 生成今日复习 -->
                  <div v-else-if="uiAction === 'draw_today' && cardKind === 'today_added'" class="param-body">
                    <div class="p-row">
                      <span class="p-lb">抽取数量</span>
                      <input class="input today-in" :class="{ err: !!taTodayCountErr }" v-model.number="taTodayCount" type="number" min="1" max="1000" aria-label="今日新增抽卡数量" />
                      <span class="p-u">张</span>
                      <div class="p-chips">
                        <button v-for="c in [50, 100, 200, 500]" :key="c" type="button" class="btn chip sp-chip" :class="{ on: taTodayCount === c }" @click="taTodayCount = c">{{ c }}</button>
                      </div>
                    </div>
                    <div class="pool-info">
                      <template v-if="taTodayPoolLoading">可抽未到期复习卡查询中…</template>
                      <template v-else>可抽未到期复习卡 <b>{{ fmt(taTodayPoolCount) }}</b> 张 · 本次预计抽 <b class="blue">{{ fmt(taTodayExpected) }}</b> 张</template>
                    </div>
                    <div v-if="taTodayPoolReady && !taTodayPoolLoading && taTodayPoolCount < taTodayNum" class="param-sub">可抽池不足 {{ fmt(taTodayNum) }} 张，将抽完全部可抽卡</div>
                    <div v-if="taTodayErr" class="p-err-block">{{ taTodayErr }}</div>
                    <div class="tag-row"><span class="mini-ok">按新增时间分档设间隔</span><span class="mini-ok">不写 revlog</span><span class="mini-ok">已今天到期不重复抽</span></div>
                    <div class="param-note">从当前范围内「今日新增且未今天到期的复习卡」中随机抽取，到期日改为今天，并按笔记新增时间分档设置当前间隔。</div>
                  </div>

                  <!-- 全部复习卡 · 生成今日复习（原 today-box 并入固定参数面板，移除自带主按钮） -->
                  <div v-else-if="uiAction === 'draw_today' && cardKind === 'review_all'" class="param-body">
                    <div class="p-row">
                      <span class="p-lb">目标牌组</span>
                      <b class="p-target-nm" :title="todayTargetNames.join('\n')">{{ todayTargetLabel }}（{{ todayAllScope ? todayPerDeckRoots.length : todayTargetRoots.length }} 个）</b>
                      <button type="button" class="btn mini p-right-btn" @click="openTodayDeckPicker">更改</button>
                    </div>
                    <div v-if="todayAllScope" class="param-check-line">
                      <label class="sb-check"><input type="checkbox" v-model="todayPerDeck" />按一级牌组分别生成</label>
                      <span class="param-sub">{{ todayPerDeck ? '每个一级牌组独立分配名额' : '所有牌组合并为一个池抽取' }}</span>
                    </div>
                    <div class="p-row">
                      <span class="p-lb">{{ todayPerDeckActive ? '每组新增' : '抽取数量' }}</span>
                      <input class="input today-in" :class="{ err: !!todayCountErr }" v-model.number="todayCount" type="number" min="1" max="1000" aria-label="今日复习新增数量" />
                      <span class="p-u">张</span>
                      <div class="p-chips">
                        <button v-for="c in [50, 100, 200, 500]" :key="c" type="button" class="btn chip sp-chip" :class="{ on: todayCount === c }" @click="todayCount = c">{{ c }}</button>
                      </div>
                    </div>
                    <div class="pool-info">
                      <template v-if="todayPerDeckActive">{{ todayPerDeckRoots.length }} 个一级牌组 · 预计 <b class="blue">{{ fmt(todayPerDeckExpected) }}</b> 张<span v-if="todayShortDecks">（{{ todayShortDecks }} 个不足）</span></template>
                      <template v-else>可抽未来复习卡 ≈ <b>{{ fmt(pickedReviewFuture) }}</b> 张 · 预计抽 <b class="blue">{{ fmt(Math.min(todayNum, pickedReviewFuture)) }}</b> 张</template>
                    </div>
                    <div v-if="todayErr" class="p-err-block">{{ todayErr }}</div>
                    <div class="tag-row"><span class="mini-ok">按新增时间分档设间隔</span><span class="mini-ok">不写 revlog</span><span class="mini-ok">到期日改为今天</span></div>
                  </div>

                  <!-- 其他评分 / 重置 / 混合动作 -->
                  <div v-else class="param-body">
                    <div class="other-summary">
                      <b>{{ opDoneStep }}</b>
                      <span class="tag" :class="uiAction === 'forget' || uiAction === 'spread' ? 'green' : 'warn'">{{ uiAction === 'forget' ? '不写 revlog' : '写入 revlog' }}</span>
                    </div>
                    <div class="param-note">{{ opReason }}</div>
                  </div>
                </div>
              </div>
            </div>
          </div>

          <div class="exec-dock">
            <div class="exec-dock-info">
              <b>{{ activeScopeSummary }}<span class="dock-arrow">→</span>{{ dockActionSummary }}</b>
              <span class="exec-dock-sub" :class="{ 'is-err': !!(dockErrText && !(run && run.active)) }">
                <template v-if="!(run && run.active) && dockErrText">{{ dockErrText }}</template>
                <template v-else-if="uiAction === 'draw_today'">本次预计抽取 <b>{{ fmt(drawExpectedCount) }}</b> 张 · 执行前自动整库备份 · 按新增时间分档设间隔 · 不写 revlog</template>
                <template v-else>命中 <b>{{ fmt(pickedCount) }}</b> 张 · 执行前自动整库备份 · 每批 {{ batch }} 张<span v-if="uiAction === 'spread' || uiAction === 'forget'"> · 不写 revlog</span><span v-else> · 写入 revlog</span></template>
              </span>
            </div>
            <div class="exec-dock-ctl">
              <div class="dock-adv-wrap">
                <button type="button" class="btn small adv-btn" :aria-expanded="dockAdvOpen" title="批量执行批次大小（默认 60）" @click.stop="dockAdvOpen = !dockAdvOpen">高级设置 ⌄</button>
                <div v-if="dockAdvOpen" class="dock-adv-pop" @click.stop>
                  <label class="adv-batch-label"><span>每批张数</span><input class="input" v-model.number="batch" type="number" min="1" max="500" /><span>张</span></label>
                  <p>默认 60，范围 1–500；只影响单批提交量，不改总张数</p>
                </div>
              </div>
              <button class="btn primary exec-dock-btn" :disabled="execDisabled" @click="doRunAction">{{ dockBtnText }}</button>
            </div>
          </div>
        </div>
      </template>

      <!-- 分组管理 -->
      <template v-else-if="view === 'move'">
        <div class="group-page">
          <div class="page-hd">
            <div><h1>分组管理</h1><div class="desc">卡片批量移动（支持子分组）· 牌组整棵挂载 · 整组合并并删除原牌组，所有写操作前自动备份</div></div>
          </div>

          <div class="modes glass">
            <div class="mode" :class="{ on: groupMode === 'cards' }" @click="groupMode = 'cards'">
              <span class="m-ico">⇄</span>
              <span><b>卡片移动</b><em>按新卡 / 学习中 / 待复习筛选，可细分到子分组，移动到目标牌组</em></span>
            </div>
            <div class="mode" :class="{ on: groupMode === 'mount' }" @click="groupMode = 'mount'">
              <span class="m-ico">↳</span>
              <span><b>牌组挂到分组</b><em>整棵子树挂到指定父组，保留进度与 revlog</em></span>
            </div>
            <div class="mode" :class="{ on: groupMode === 'merge' }" @click="groupMode = 'merge'">
              <span class="m-ico">⊟</span>
              <span><b>整组合并</b><em>整组卡片并入目标牌组，确认已空后删除原牌组</em></span>
            </div>
          </div>

          <div v-if="runLabel" class="glass progress">
            <div class="top"><span>{{ runLabel }} · 已完成 {{ fmt(run.done) }} / {{ fmt(run.total) }}</span><span v-if="run.failed" style="color:#c0271e">失败 {{ fmt(run.failed) }}</span></div>
            <div class="pbar"><i :style="{ width: Math.round(run.done / Math.max(1, run.total) * 100) + '%' }"></i></div>
          </div>

          <!-- 卡片移动 -->
          <div v-if="groupMode === 'cards'" class="group-grid">
            <div class="glass card scope-card">
              <div class="card-head"><h3>1 · 来源</h3><span class="desc">可勾选子分组；勾选即含其全部子牌组</span>
                <div class="right"><span class="tag" :class="moveSelList.length ? 'blue' : 'outline'">已选 {{ moveSelList.length }} / {{ moveAllRows.length }}</span></div></div>

              <div class="scope-tools">
                <div class="filter-row">
                  <input class="input filter" v-model="moveQuery" placeholder="筛选牌组，支持完整路径，如 AI解读::04…" />
                  <button v-if="moveQuery || moveOnlyCards" class="btn mini" @click="moveQuery = ''; moveOnlyCards = false">清除筛选</button>
                  <button class="btn small chip" :class="{ on: moveOnlyCards }" :title="`只显示有${ { new: '新卡', learn: '学习中卡片', due: '待复习卡片', all: '卡片' }[moveType] }的牌组`" @click="moveOnlyCards = !moveOnlyCards">仅看有卡牌</button>
                  <span class="filter-count">{{ moveRows.length }} / {{ moveAllRows.length }}</span>
                </div>
              </div>

              <div class="sel-bar">
                <button class="btn small" :disabled="!moveRows.length" @click="setMoveSelection('all')">全选 {{ moveRows.length }}</button>
                <button class="btn small" :disabled="!moveSelList.length" @click="setMoveSelection('invert')">反选</button>
                <button class="btn small" :disabled="!moveSelList.length" @click="setMoveSelection('none')">全不选</button>
                <span class="sel-hint">{{ moveQuery.trim() || moveOnlyCards ? '仅作用于当前筛选结果' : `共 ${moveAllRows.length} 个来源 · 勾选即含全部子牌组` }}</span>
              </div>

              <div class="scope-list scope-xl">
                <div v-for="d in moveRows" :key="d.id" class="scope-row"
                  :class="{ on: moveSel.has(d.full), covered: !moveSel.has(d.full) && moveCoveredSet.has(d.full), sub: d.depth > 0 }"
                  :style="{ paddingLeft: (14 + d.depth * 18) + 'px' }" :title="d.full" @click="toggleMove(d.full)">
                  <span class="chk" :class="{ on: moveSel.has(d.full) || moveCoveredSet.has(d.full) }"></span>
                  <span class="nm" :style="{ fontWeight: d.depth === 0 ? 600 : 400 }">{{ d.name }}</span>
                  <span v-if="d.children.length" class="mini-tag">含 {{ subtreeCount(d.full) - 1 }} 组</span>
                  <span class="meta"><b class="m-new">{{ fmt(d.new) }}</b> 新 · 共 {{ fmt(d.total) }}</span>
                </div>
                <div v-if="!moveRows.length" class="scope-empty">没有匹配的牌组，试试换个关键词或关闭「仅看有卡牌」</div>
              </div>

              <div class="type-row">
                <span class="muted" style="font-size:calc(11px * var(--fs-scale, 1))">卡片类型</span>
                <div class="seg">
                  <button :class="{ on: moveType === 'new' }" @click="moveType = 'new'">新卡 <b>{{ fmt(moveAgg.new) }}</b></button>
                  <button :class="{ on: moveType === 'learn' }" @click="moveType = 'learn'">学习中 <b>{{ fmt(moveAgg.learn) }}</b></button>
                  <button :class="{ on: moveType === 'due' }" @click="moveType = 'due'">待复习（全部） <b>{{ fmt(moveAgg.due) }}</b></button>
                  <button :class="{ on: moveType === 'all' }" @click="moveType = 'all'">全部 <b>{{ fmt(moveAgg.total) }}</b></button>
                </div>
              </div>

              <div class="scope-foot">
                <template v-if="moveSelList.length">
                  <span class="sf-title">已选 <b>{{ moveSelList.length }}</b> 个来源</span>
                  <span class="sf-num">共 <b>{{ fmt(moveAgg.total) }}</b> 张</span>
                  <div class="sf-chips">
                    <span v-for="d in moveSelList" :key="d.full" class="sel-chip" :title="`${d.full} · 点击移除`" @click="toggleMove(d.full)">
                      <span class="chip-nm">{{ d.full }}</span><i>×</i>
                    </span>
                  </div>
                  <button class="btn mini sf-clear" @click="setMoveSelection('none')">清空</button>
                </template>
                <div v-else class="sf-empty">尚未选择来源 · 点击列表任意一行勾选，勾选父级即包含其全部子牌组</div>
              </div>
            </div>

            <div class="group-side">
              <div class="glass card">
                <div class="card-head"><h3>2 · 目标牌组</h3><span class="desc">输入 :: 自动创建层级</span></div>
                <input class="input" v-model="moveTarget" list="deck-targets" placeholder="例如 全栈开发::03-开发" />
                <datalist id="deck-targets"><option v-for="n in allDeckNames" :key="n" :value="n"></option></datalist>
                <div style="display:flex;gap:6px;flex-wrap:wrap;margin-top:10px">
                  <span v-for="t in allDeckNames.slice(0, 4)" :key="t" class="tag outline" style="cursor:pointer" @click="moveTarget = t">{{ t }}</span>
                </div>
                <div class="note info" style="margin-top:12px"><span>ⓘ</span><span>移动保留 queue、type、interval、factor、reps 与 revlog。</span></div>
                <div v-if="moveTargetSame" class="note danger" style="margin-top:8px"><span>⚠</span><span>目标牌组不能是来源牌组本身。</span></div>
                <div v-else-if="moveTargetInside" class="note warn" style="margin-top:8px"><span>⚠</span><span>目标在来源分组的子树内，移动后这些卡片仍属于该分组。</span></div>
              </div>

              <div class="glass card">
                <div class="card-head"><h3>3 · 执行摘要</h3></div>
                <div class="kv">
                  <div class="kv-row"><span class="k">来源</span><span class="v" style="word-break:break-all" :title="moveSelList.map(d => d.full).join('\n')">{{ moveSelLabel }}</span></div>
                  <div class="kv-row"><span class="k">目标</span><span class="v" style="word-break:break-all">{{ moveTarget || '未填写' }}</span></div>
                  <div class="kv-row"><span class="k">类型</span><span class="v">{{ { new: '新卡', learn: '学习中', due: '待复习', all: '全部' }[moveType] }}</span></div>
                  <div class="kv-row"><span class="k">将移动</span><span class="v">{{ fmt(moveCount) }} 张</span></div>
                  <div class="kv-row"><span class="k">备份</span><span class="v"><span class="tag green">执行前自动</span></span></div>
                </div>
              </div>
            </div>
          </div>

          <!-- 牌组挂载 -->
          <div v-else-if="groupMode === 'mount'" class="group-grid">
            <div class="glass card scope-card">
              <div class="card-head"><h3>1 · 要挂载的牌组</h3><span class="desc">整棵子树一起移动</span>
                <div class="right"><span class="tag" :class="mountSel ? 'blue' : 'outline'">已选 {{ mountSel ? 1 : 0 }} / {{ decks.length }}</span></div></div>
              <div class="scope-tools">
                <div class="filter-row">
                  <input class="input filter" v-model="mountQuery" placeholder="筛选牌组，输入关键词…" />
                  <button v-if="mountQuery" class="btn mini" @click="mountQuery = ''">清除</button>
                  <span class="filter-count">{{ mountRoots.length }} / {{ decks.length }}</span>
                </div>
              </div>
              <div class="scope-list scope-xl">
                <div v-for="d in mountRoots" :key="d.id" class="scope-row" :class="{ on: mountSel === d.full }" :title="d.full" @click="pickMountSource(d)">
                  <span class="chk" :class="{ on: mountSel === d.full }"></span>
                  <span class="nm" style="font-weight:600">{{ d.name }}</span>
                  <span v-if="d.children.length" class="mini-tag">含 {{ subtreeCount(d.full) - 1 }} 组</span>
                  <span class="meta">{{ fmt(d.total) }} 张</span>
                </div>
                <div v-if="!mountRoots.length" class="scope-empty">没有匹配的牌组</div>
              </div>
              <div class="scope-foot">
                <template v-if="mountSel">
                  <div class="sf-head">
                    <span class="sf-title">已选牌组</span>
                    <span class="sf-num" style="word-break:break-all">{{ mountSel }} · {{ fmt(mountNode?.total || 0) }} 张</span>
                  </div>
                </template>
                <div v-else class="sf-empty">尚未选择牌组 · 点击列表中的根牌组，整棵子树一起挂载</div>
              </div>
            </div>

            <div class="group-side">
              <div class="glass card">
                <div class="card-head"><h3>2 · 挂到哪个分组下</h3><span class="desc">选择父牌组，或放回根级</span></div>
                <div class="combo">
                  <input class="input" :value="mountSearch" @input="onMountInput" @focus="mountOpen = true" @blur="mountOpen = false"
                    placeholder="根级 / 输入关键词筛选父分组…" />
                  <span class="combo-caret">⌄</span>
                  <div v-if="mountOpen" class="combo-menu">
                    <div class="combo-opt" @mousedown.prevent="pickMountRoot">
                      <span class="opt-name">根级 · 直接放在顶层</span>
                      <span class="opt-meta">不放进任何分组</span>
                    </div>
                    <div v-for="p in mountFiltered" :key="p.full" class="combo-opt" @mousedown.prevent="pickMountParent(p)">
                      <span class="opt-name">{{ p.full }}</span>
                      <span class="opt-meta">{{ fmt(p.total) }} 张</span>
                    </div>
                    <div v-if="!mountFiltered.length" class="combo-empty">没有匹配的分组</div>
                  </div>
                </div>
                <div class="mount-preview">
                  <span class="muted">挂载后</span>
                  <b>{{ mountPreview || '—' }}</b>
                  <span v-if="mountConflict" class="tag red">同名冲突</span>
                  <span v-else-if="mountPreview === mountSel" class="tag warn">已在当前位置</span>
                  <span v-else class="tag green">可挂载</span>
                </div>
                <div class="note info" style="margin-top:12px"><span>ⓘ</span><span>保留子牌组结构与全部卡片进度；原位置会删除空壳牌组，不会创建同名副本。</span></div>
                <div v-if="mountParentInvalid" class="note danger" style="margin-top:8px"><span>⚠</span><span>不能把牌组挂到它自己或它的子牌组下面。</span></div>
              </div>

              <div class="glass card">
                <div class="card-head"><h3>3 · 挂载摘要</h3></div>
                <div class="kv">
                  <div class="kv-row"><span class="k">原牌组</span><span class="v">{{ mountSel || '未选择' }}</span></div>
                  <div class="kv-row"><span class="k">挂到</span><span class="v">{{ mountParent || '根级' }}</span></div>
                  <div class="kv-row"><span class="k">新名称</span><span class="v" style="word-break:break-all">{{ mountPreview || '—' }}</span></div>
                  <div class="kv-row"><span class="k">子牌组</span><span class="v">{{ fmt(mountSubCount) }} 个</span></div>
                  <div class="kv-row"><span class="k">卡片</span><span class="v">{{ fmt(mountNode?.total || 0) }} 张</span></div>
                  <div class="kv-row"><span class="k">备份</span><span class="v"><span class="tag green">执行前自动</span></span></div>
                </div>
              </div>
            </div>
          </div>

          <!-- 整组合并 -->
          <div v-else class="group-grid">
            <div class="glass card scope-card">
              <div class="card-head"><h3>1 · 源分组</h3><span class="desc">含全部子牌组，卡片全部合并</span>
                <div class="right"><span class="tag" :class="mergeSel ? 'blue' : 'outline'">已选 {{ mergeSel ? 1 : 0 }} / {{ decks.length }}</span></div></div>
              <div class="scope-tools">
                <div class="filter-row">
                  <input class="input filter" v-model="mergeQuery" placeholder="筛选源分组，输入关键词…" />
                  <button v-if="mergeQuery" class="btn mini" @click="mergeQuery = ''">清除</button>
                  <span class="filter-count">{{ mergeRoots.length }} / {{ decks.length }}</span>
                </div>
              </div>
              <div class="scope-list scope-xl">
                <div v-for="d in mergeRoots" :key="d.id" class="scope-row" :class="{ on: mergeSel === d.full }" :title="d.full" @click="pickMergeSource(d)">
                  <span class="chk" :class="{ on: mergeSel === d.full }"></span>
                  <span class="nm" style="font-weight:600">{{ d.name }}</span>
                  <span v-if="d.children.length" class="mini-tag">含 {{ subtreeCount(d.full) - 1 }} 组</span>
                  <span class="meta">{{ fmt(d.total) }} 张</span>
                </div>
                <div v-if="!mergeRoots.length" class="scope-empty">没有匹配的牌组</div>
              </div>
              <div class="scope-foot">
                <template v-if="mergeSel">
                  <div class="sf-head">
                    <span class="sf-title">已选源分组</span>
                    <span class="sf-num" style="word-break:break-all">{{ mergeSel }} · {{ fmt(mergeNode?.total || 0) }} 张</span>
                  </div>
                </template>
                <div v-else class="sf-empty">尚未选择源分组 · 合并会连同全部子牌组一起并入目标牌组</div>
              </div>
            </div>

            <div class="group-side">
              <div class="glass card">
                <div class="card-head"><h3>2 · 目标牌组</h3><span class="desc">合并后删除源分组</span></div>
                <div class="combo">
                  <input class="input" :value="mergeSearch" @input="onMergeInput" @focus="mergeOpen = true" @blur="mergeOpen = false"
                    placeholder="输入关键词筛选，如 全栈 / 03…" />
                  <span class="combo-caret">⌄</span>
                  <div v-if="mergeOpen" class="combo-menu">
                    <div v-for="t in mergeFiltered" :key="t.full" class="combo-opt" @mousedown.prevent="pickMergeTarget(t)">
                      <span class="opt-name">{{ t.full }}</span>
                      <span class="opt-meta">{{ fmt(t.total) }} 张</span>
                    </div>
                    <div v-if="!mergeFiltered.length" class="combo-empty">没有匹配的牌组</div>
                  </div>
                </div>
                <div class="note danger" style="margin-top:12px"><span>⚠</span><span><b>不可撤销：</b>卡片全部迁走后，源分组及其子牌组会被删除；删除前会自动备份，并再次查询确认源分组已空。</span></div>
              </div>

              <div class="glass card">
                <div class="card-head"><h3>3 · 合并摘要</h3></div>
                <div class="kv">
                  <div class="kv-row"><span class="k">源分组</span><span class="v">{{ mergeSel || '未选择' }}</span></div>
                  <div class="kv-row"><span class="k">目标牌组</span><span class="v" style="word-break:break-all">{{ mergeTarget || '未选择' }}</span></div>
                  <div class="kv-row"><span class="k">子牌组</span><span class="v">{{ fmt(mergeSubCount) }} 个</span></div>
                  <div class="kv-row"><span class="k">将合并</span><span class="v">{{ fmt(mergeNode?.total || 0) }} 张</span></div>
                  <div class="kv-row"><span class="k">原牌组</span><span class="v"><span class="tag red">合并后删除</span></span></div>
                  <div class="kv-row"><span class="k">备份</span><span class="v"><span class="tag green">执行前自动</span></span></div>
                </div>
              </div>
            </div>
          </div>

          <div v-if="groupMode === 'cards'" class="exec-dock">
            <div class="exec-dock-info">
              <b>
                {{ moveSelLabel }}<span class="dock-arrow">→</span>{{ moveTarget || '未填写目标牌组' }}<span class="dock-arrow">→</span>将移动 {{ fmt(moveCount) }} 张卡片
              </b>
              <span class="exec-dock-sub">
                <template v-if="!(run && run.active) && !moveSelList.length">先在上方列表勾选来源分组，勾选父级即包含其全部子牌组</template>
                <template v-else-if="!(run && run.active) && !moveTarget">填写目标牌组（输入 :: 自动创建层级）</template>
                <template v-else-if="!(run && run.active) && moveTargetSame">目标牌组不能是来源牌组本身</template>
                <template v-else-if="!(run && run.active) && !moveCount">所选来源没有当前类型的卡片</template>
                <template v-else>执行前自动整库备份 · 保留 queue、type、interval、factor、reps 与 revlog</template>
              </span>
            </div>
            <div class="exec-dock-ctl">
              <button class="btn primary exec-dock-btn" :disabled="!!(run && run.active) || !moveTarget || !moveSelList.length || !moveCount || moveTargetSame" @click="doMove">
                移动 {{ fmt(moveCount) }} 张卡片
              </button>
            </div>
          </div>
          <div v-else-if="groupMode === 'mount'" class="exec-dock">
            <div class="exec-dock-info">
              <b>
                {{ mountSel || '未选择牌组' }}<span class="dock-arrow">→</span>{{ mountPreview || '—' }}<span class="dock-arrow">→</span>子牌组 {{ fmt(mountSubCount) }} 个 · 卡片 {{ fmt(mountNode?.total || 0) }} 张
              </b>
              <span class="exec-dock-sub">
                <template v-if="!(run && run.active) && !mountSel">先在上方列表点击要挂载的根牌组</template>
                <template v-else-if="!(run && run.active) && mountParentInvalid">不能把牌组挂到它自己或它的子牌组下面</template>
                <template v-else-if="!(run && run.active) && mountConflict">目标路径已有同名牌组，请换一个父分组</template>
                <template v-else-if="!(run && run.active) && mountPreview === mountSel">已在当前位置，无需挂载</template>
                <template v-else>执行前自动整库备份 · 保留子牌组结构与全部卡片进度</template>
              </span>
            </div>
            <div class="exec-dock-ctl">
              <button class="btn primary exec-dock-btn" :disabled="!!(run && run.active) || !mountValid" @click="doMount">
                挂载到该分组
              </button>
            </div>
          </div>
          <div v-else class="exec-dock">
            <div class="exec-dock-info">
              <b>
                {{ mergeSel || '未选择源分组' }}<span class="dock-arrow">→</span>{{ mergeTarget || '未选择目标牌组' }}<span class="dock-arrow">→</span>合并 {{ fmt(mergeNode?.total || 0) }} 张并删除原分组
              </b>
              <span class="exec-dock-sub">
                <template v-if="!(run && run.active) && !mergeSel">先在上方列表点击源分组（含全部子牌组）</template>
                <template v-else-if="!(run && run.active) && !mergeTarget">选择要合并进去的目标牌组</template>
                <template v-else-if="!(run && run.active) && !mergeValid">源分组没有卡片，不能合并</template>
                <template v-else>不可撤销 · 合并后源分组及子牌组会被删除 · 执行前自动整库备份</template>
              </span>
            </div>
            <div class="exec-dock-ctl">
              <button class="btn danger exec-dock-btn" :disabled="!!(run && run.active) || !mergeValid" @click="doMerge">
                合并 {{ fmt(mergeNode?.total || 0) }} 张并删除原分组
              </button>
            </div>
          </div>
        </div>
      </template>

      <!-- 牌组删除 -->
      <template v-else-if="view === 'delete'">
        <div class="page-hd">
          <div><h1>牌组删除</h1><div class="desc">删除牌组及其全部卡片，操作前自动备份并二次确认</div></div>
        </div>
        <div class="note danger" style="margin-bottom:14px"><span>⚠</span><span><b>不可撤销：</b>删除会连同卡片、复习历史与 revlog 一并移除，执行前自动备份到 {{ backupRoot || '备份目录' }}。</span></div>

        <div class="glass card">
          <div class="card-head"><h3>选择要删除的牌组</h3><span class="desc">勾选根牌组将连带其子牌组</span>
            <div class="right"><span class="tag outline">勾选 {{ delSel.size }} 个</span></div></div>
          <table class="table">
            <thead><tr><th></th><th>牌组</th><th>子树</th><th class="num">未学习</th><th class="num">卡片数</th><th>状态</th></tr></thead>
            <tbody>
              <tr v-for="d in decks" :key="d.id">
                <td style="width:34px"><span class="chk" :class="{ on: delSel.has(d.full) }" @click="toggleDel(d.full)"></span></td>
                <td class="name">{{ d.name }}</td>
                <td><span class="tag outline">{{ subtreeCount(d.full) }} 个</span></td>
                <td class="num">{{ fmt(d.new) }}</td>
                <td class="num">{{ fmt(d.total) }}</td>
                <td><span class="tag" :class="d.new ? 'warn' : 'outline'">{{ d.new ? '有新卡' : '无新卡' }}</span></td>
              </tr>
            </tbody>
          </table>
        </div>

        <NoteBatchDeletePanel :decks="delSelectedList" @changed="refreshDecks" />

        <AbnormalNotesPanel :decks="delSelectedList" @changed="refreshDecks" />

        <div class="exec-dock">
          <div class="exec-dock-info">
            <b>已选 {{ delSel.size }} 个牌组<span class="dock-arrow">→</span>连带 {{ fmt(delCards) }} 张卡片</b>
            <span class="exec-dock-sub">{{ delSel.size ? '删除会连同卡片、复习历史与 revlog 一并移除 · 执行前自动整库备份' : '先在上方表格勾选要删除的根牌组（勾选即连带其子牌组）' }}</span>
          </div>
          <div class="exec-dock-ctl">
            <button class="btn small" :disabled="!decks.length" @click="setDelSelection('all')">全选 {{ decks.length }}</button>
            <button class="btn small" :disabled="!delSel.size" @click="setDelSelection('invert')">反选</button>
            <button class="btn small" :disabled="!delSel.size" @click="setDelSelection('none')">全不选</button>
            <button class="btn danger exec-dock-btn" :disabled="!delSel.size" @click="doDelete">删除所选牌组</button>
          </div>
        </div>
      </template>

      <!-- 牌组命名 -->
      <template v-else-if="view === 'rename'">
        <div class="page-hd">
          <div><h1>牌组命名</h1><div class="desc">AnkiConnect 不支持原生改名，这里提供「在线迁移」与「离线精确改名」两种方式</div></div>
          <div class="right"><button class="btn" @click="renameMode = 'offline'">离线模式说明</button></div>
        </div>

        <div class="grid-2b">
          <div class="glass card">
            <div class="card-head"><h3>牌组列表</h3><span class="desc">点击行载入右侧</span></div>
            <table class="table">
              <thead><tr><th>牌组</th><th class="num">卡片</th><th>子树</th><th class="num">未学习</th><th></th></tr></thead>
              <tbody>
                <tr v-for="d in decks" :key="d.id" :class="{ 'sub-row': renameDeck === d.full }" style="cursor:pointer" @click="renameDeck = d.full; renameNew = d.full">
                  <td class="name">{{ d.name }}</td>
                  <td class="num">{{ fmt(d.total) }}</td>
                  <td><span class="tag outline">{{ subtreeCount(d.full) }} 个</span></td>
                  <td class="num">{{ fmt(d.new) }}</td>
                  <td><button class="btn small" @click.stop="renameDeck = d.full; renameNew = d.full">选择</button></td>
                </tr>
              </tbody>
            </table>
          </div>

          <div class="glass card">
            <div class="card-head"><h3>重命名</h3><div class="right"><span class="tag outline">{{ renameMode === 'online' ? '在线迁移' : '离线改名' }}</span></div></div>
            <div class="muted" style="font-size:calc(11px * var(--fs-scale, 1));margin-bottom:4px">当前牌组</div>
            <input class="input" :value="renameDeck" readonly />
            <div class="muted" style="font-size:calc(11px * var(--fs-scale, 1));margin:12px 0 4px">新名称</div>
            <input class="input" v-model="renameNew" placeholder="例如 全栈开发::03-开发" />
            <div class="muted" style="font-size:calc(10.5px * var(--fs-scale, 1));margin-top:6px">名字里的层级用 <b>::</b> 表达；含 :: 的新名称会同时移动子树。</div>

            <div style="display:flex;gap:10px;margin-top:14px">
              <div class="op" :class="{ on: renameMode === 'online' }" style="flex:1" @click="renameMode = 'online'">
                <div class="t"><span class="chk" :class="{ on: renameMode === 'online' }"></span><span>在线迁移</span></div>
                <div class="s">建新牌组 → 移卡 → 删除空壳，不中断 Anki。</div>
              </div>
              <div class="op" :class="{ on: renameMode === 'offline' }" style="flex:1" @click="renameMode = 'offline'">
                <div class="t"><span class="chk" :class="{ on: renameMode === 'offline' }"></span><span>离线精确改名</span></div>
                <div class="s">需退出 Anki，直接改 decks 表，保留 ID 与配置。</div>
              </div>
            </div>

            <div class="note warn" style="margin-top:12px"><span>⚠</span><span>离线模式会先备份 collection.anki2 及其 -wal/-shm；请从 Anki 菜单正常退出。</span></div>
            <button class="btn primary" style="width:100%;margin-top:12px;height:34px" :disabled="renameBusy || !renameDeck || !renameNew" @click="doRename">
              {{ renameMode === 'online' ? '开始在线迁移' : '开始离线改名' }}
            </button>
          </div>
        </div>
      </template>

      <!-- 分类调整 -->
      <template v-else-if="view === 'classify'">
        <ClassifyPage @changed="refreshDecks" />
      </template>

      <!-- 笔记样式 -->
      <template v-else-if="view === 'styles'">
        <StylesPage @changed="refreshDecks" />
      </template>

      <!-- 设置 · 通用 / 体检压缩 / 同步服务 / 备份与日志 -->
      <template v-else-if="view === 'settings'">
        <div class="page-hd">
          <div><h1>设置</h1><div class="desc">{{ settingsDesc }}</div></div>
          <div v-if="settingsTab === 'general'" class="right">
            <button class="btn" :disabled="upd.checking || upd.downloading" @click="checkAppUpdate()">
              {{ upd.checking ? '检查中…' : '检查更新' }}
            </button>
          </div>
        </div>

        <div class="tabs m-tabs settings-tabs" role="tablist" aria-label="设置分区">
          <button role="tab" class="tab" :class="{ on: settingsTab === 'general' }" :aria-selected="settingsTab === 'general'" @click="setSettingsTab('general')">通用</button>
          <button role="tab" class="tab" :class="{ on: settingsTab === 'optimize' }" :aria-selected="settingsTab === 'optimize'" @click="setSettingsTab('optimize')">体检压缩</button>
          <button role="tab" class="tab" :class="{ on: settingsTab === 'sync' }" :aria-selected="settingsTab === 'sync'" @click="setSettingsTab('sync')">同步服务</button>
          <button role="tab" class="tab" :class="{ on: settingsTab === 'backup' }" :aria-selected="settingsTab === 'backup'" @click="setSettingsTab('backup')">备份与日志 <span class="tab-n">{{ backups.length }}</span></button>
        </div>

        <div class="tab-panels settings-panels">
        <div v-if="settingsTab === 'optimize'" class="tab-panel settings-embed">
          <OptimizePage embedded @changed="refreshDecks" />
        </div>
        <div v-else-if="settingsTab === 'sync'" class="tab-panel settings-embed">
          <SyncServerPage embedded @changed="onSelfSyncChanged" />
        </div>
        <div v-else-if="settingsTab === 'backup'" class="tab-panel">
        <div class="page-hd settings-subhd">
          <div class="desc">整库备份默认最多保留最近 {{ backupKeepSaved }} 份，超出自动删除较早备份；操作日志默认保留最近 {{ retentionSaved }} 天</div>
          <div class="right">
            <button class="btn" @click="reloadLogsPage">刷新</button>
            <button class="btn" @click="doBackup">立即备份</button>
            <button class="btn danger-soft" :disabled="clearing || (!backups.length && !logs.length)" @click="clearAllData">{{ clearing ? '清空中…' : '清空全部' }}</button>
          </div>
        </div>

        <div class="tabs m-tabs" role="tablist" aria-label="备份与日志分区">
          <button role="tab" class="tab" :class="{ on: logsTab === 'cfg' }" :aria-selected="logsTab === 'cfg'" @click="logsTab = 'cfg'">备份与清理</button>
          <button role="tab" class="tab" :class="{ on: logsTab === 'bak' }" :aria-selected="logsTab === 'bak'" @click="logsTab = 'bak'">整库备份 <span class="tab-n">{{ backups.length }}</span></button>
          <button role="tab" class="tab" :class="{ on: logsTab === 'log' }" :aria-selected="logsTab === 'log'" @click="logsTab = 'log'">操作日志 <span class="tab-n">{{ logs.length }}</span></button>
        </div>
        <div class="tab-panels">
        <div v-show="logsTab === 'cfg'" class="tab-panel">
        <div class="glass card retention-card" style="margin-bottom:14px">
          <div class="card-head">
            <h3>备份目录</h3>
            <span class="desc">整库备份、操作日志与体检压缩备份的存放位置 · 每台电脑可分别设置</span>
            <div class="right"><span class="tag" :class="backupDir.source === 'env' ? 'warn' : backupDir.source === 'custom' ? 'blue' : 'green'">{{ backupDirSourceLabel }}</span></div>
          </div>
          <div class="retention-row">
            <span class="backup-dir-path">{{ backupDir.path || backupRoot || '—' }}</span>
            <div class="backup-dir-actions">
              <button class="btn small" :disabled="!backupDir.editable || savingBackupDir" @click="chooseBackupDir">{{ savingBackupDir ? '保存中…' : '更改目录…' }}</button>
              <button class="btn small" :disabled="!backupDir.editable || savingBackupDir || backupDir.source !== 'custom'" @click="restoreDefaultBackupDir">恢复默认</button>
              <button v-if="backups.length" class="btn small" @click="openBackup(backupDir.path || backupRoot)">打开目录</button>
            </div>
          </div>
          <div v-if="backupDir.source === 'env'" class="note warn" style="margin-top:10px"><span>⚠</span><span>当前由环境变量 <b>ANKIHUB_BACKUP_DIR</b> 指定，界面内暂不能修改；移除该变量后可按默认或自定义目录执行。</span></div>
          <div v-else class="note info" style="margin-top:10px"><span>ⓘ</span><span>默认目录：{{ backupDir.default_path || '—' }}。切换目录不会自动搬运历史备份，旧目录里的备份仍保留在原处，如需保留请手动复制。</span></div>
        </div>

        <div class="glass card retention-card" style="margin-bottom:14px">
          <div class="card-head">
            <h3>自动清理</h3>
            <span class="desc">循环保存与删除 · 每次备份后及打开本页时自动清理超出份数的旧备份与过期日志</span>
            <div class="right"><span class="tag blue">备份保留 {{ backupKeepSaved }} 份</span></div>
          </div>
          <div class="retention-row">
            <span class="muted" style="font-size:calc(11.5px * var(--fs-scale, 1))">备份最多保留</span>
            <input class="input retention-input" type="number" :min="backupKeepMin" :max="backupKeepMax" v-model.number="backupKeep" @keyup.enter="saveBackupKeep" />
            <span class="muted" style="font-size:calc(11.5px * var(--fs-scale, 1))">份</span>
            <div class="preset-days">
              <button v-for="n in [3, 5, 7, 10]" :key="n" class="btn small chip" :class="{ on: Number(backupKeep) === n }" @click="backupKeep = n">{{ n }} 份</button>
            </div>
            <button class="btn primary small" :disabled="!backupKeepDirty || savingKeep" @click="saveBackupKeep">{{ savingKeep ? '保存中…' : '保存份数' }}</button>
            <span class="retention-hint">默认 {{ backupKeepDefault }} 份 · 可设 {{ backupKeepMin }}–{{ backupKeepMax }} 份 · 超出后自动删除最早的备份</span>
          </div>
          <div class="retention-row" style="margin-top:10px">
            <span class="muted" style="font-size:calc(11.5px * var(--fs-scale, 1))">操作日志保留</span>
            <input class="input retention-input" type="number" :min="retentionMin" :max="retentionMax" v-model.number="retentionDays" @keyup.enter="saveRetention" />
            <span class="muted" style="font-size:calc(11.5px * var(--fs-scale, 1))">天</span>
            <div class="preset-days">
              <button v-for="d in [3, 7, 14, 30]" :key="d" class="btn small chip" :class="{ on: Number(retentionDays) === d }" @click="retentionDays = d">{{ d }} 天</button>
            </div>
            <button class="btn small" :disabled="!retentionDirty || savingRetention" @click="saveRetention">{{ savingRetention ? '保存中…' : '保存天数' }}</button>
            <span class="retention-hint">默认 {{ retentionDefault }} 天 · 可设 {{ retentionMin }}–{{ retentionMax }} 天 · 保存后立即清理过期日志</span>
          </div>
        </div>

        </div>
        <div v-show="logsTab === 'bak'" class="tab-panel">
        <div class="glass card">
          <div class="card-head">
            <h3>整库备份</h3>
            <span class="desc">{{ backupRoot || '备份目录' }} · 共 {{ backups.length }} 个 · 合计 {{ fmtBytes(backupTotal) }}</span>
            <div class="right"><span class="tag outline">最多保留 {{ backupKeepSaved }} 份</span></div>
          </div>
          <div class="table-scroll backup-scroll">
            <table class="table backup-table">
              <thead><tr><th>备份时间</th><th>目录</th><th class="num">大小</th><th class="num">文件</th><th>内容</th><th></th></tr></thead>
              <tbody>
                <tr v-for="(b, i) in backups" :key="b.path">
                  <td class="muted">{{ b.created }}</td>
                  <td><span class="name">{{ b.name }}</span><span v-if="i === 0" class="tag blue" style="margin-left:8px">最新</span></td>
                  <td class="num">{{ fmtBytes(b.size) }}</td>
                  <td class="num">{{ b.files }}</td>
                  <td><span class="tag green">collection.anki2</span><span v-if="b.has_wal" class="tag outline" style="margin-left:6px">+ WAL</span></td>
                  <td><button class="btn mini" @click="openBackup(b.path)">打开目录</button></td>
                </tr>
                <tr v-if="!backups.length"><td colspan="6" class="empty">暂无备份，点右上角「立即备份」生成第一份</td></tr>
              </tbody>
            </table>
          </div>
          <div class="note info" style="margin-top:12px"><span>ⓘ</span><span>备份包含 collection.anki2 与 -wal / -shm；超出保留份数的较早备份会在下次备份或打开本页时自动删除，这里不会覆盖当前集合。</span></div>
        </div>
        </div>
        <div v-show="logsTab === 'log'" class="tab-panel">
        <div class="glass card">
          <div class="card-head"><h3>操作日志</h3><span class="desc">本地 JSONL · 最近 100 条 · 自动保留最近 {{ retentionSaved }} 天</span></div>
          <div class="table-scroll log-scroll">
            <table class="table log-table">
              <thead><tr><th>时间</th><th>动作</th><th>范围</th><th class="num">数量</th><th>结果</th></tr></thead>
              <tbody>
                <tr v-for="(l, i) in logs" :key="i">
                  <td class="muted">{{ l.time }}</td>
                  <td><span class="tag blue">{{ l.action }}</span></td>
                  <td>{{ l.scope }}</td>
                  <td class="num">{{ fmt(l.count) }}</td>
                  <td><span class="tag green">{{ l.result }}</span></td>
                </tr>
                <tr v-if="!logs.length"><td colspan="5" class="empty">暂无操作日志</td></tr>
              </tbody>
            </table>
          </div>
        </div>
        </div>
        </div>
        </div>
        <div v-else class="tab-panel">
        <div class="glass card font-card">
          <div class="card-head">
            <h3>界面字体</h3>
            <span class="tag blue">{{ uiFont.mode === 'auto' ? '跟随分辨率推荐' : '自定义' }}</span>
            <span class="desc">显示器 {{ uiFont.screenW }} × {{ uiFont.screenH }} · {{ uiFont.dpr }}× · 推荐基准 {{ uiFont.recommended }}px</span>
            <div class="right"><span class="muted small">仅影响 AnkiHub 界面文字，不改 Anki 卡片样式</span></div>
          </div>
          <div class="font-grid">
            <div class="font-ctl">
              <div class="chips">
                <button v-for="p in SCALE_PRESETS" :key="p" class="chip" :class="{ on: Math.abs(uiFont.scale - p) < 0.001 }" @click="setUiScale(p)">
                  {{ p === 1 ? '标准 100% · 推荐' : (p === 0.9 ? '小 90%' : p === 1.1 ? '大 110%' : p === 1.25 ? '特大 125%' : '超大 140%') }}
                </button>
              </div>
              <div class="font-slider">
                <span class="muted small">精细调整 85%–150%</span>
                <input type="range" min="0.85" max="1.5" step="0.05" :value="uiFont.scale" @input="setUiScale(Number($event.target.value))" />
                <span class="readout num">{{ scaleText() }}</span>
              </div>
              <div class="font-actions">
                <button class="btn small" @click="resetUiFont">恢复推荐</button>
                <span class="muted small">快捷键 ⌘/Ctrl + + / − / 0，或点击顶栏「Aa」随时调整</span>
              </div>
            </div>
            <div class="font-pv">
              <div class="muted small" style="margin-bottom:6px">实时预览</div>
              <b class="pv-title">卡片标题 · 界面文字示例</b>
              <div class="pv-body">正文文字用来预览当前缩放后的阅读效果：字号随基准字号与缩放比例联动。</div>
              <div class="pv-sub muted">辅助信息：来源 · 生成时间 · 分类</div>
              <div class="pv-btns"><button class="btn primary small">主按钮</button><button class="btn small">次按钮</button><span class="tag">标签</span></div>
            </div>
          </div>
        </div>

        <div class="grid-2">
          <div class="glass card">
            <div class="card-head">
              <h3>版本更新</h3>
              <div class="right">
                <span class="tag" :class="upd.installed ? 'warn' : upd.available ? 'blue' : upd.error ? 'red' : upd.lastCheck ? 'green' : 'outline'">{{ updAvailableLabel() }}</span>
              </div>
            </div>
            <div class="kv">
              <div class="kv-row"><span class="k">当前版本</span><span class="v">v{{ appVersion }}</span></div>
              <div class="kv-row"><span class="k">最新版本</span><span class="v">{{ upd.version ? 'v' + upd.version : '—' }}</span></div>
              <div class="kv-row"><span class="k">上次检查</span><span class="v">{{ upd.lastCheck ? fmtTime(upd.lastCheck) : '—' }}</span></div>
              <div class="kv-row"><span class="k">更新源</span><span class="v" style="font-size:calc(10.5px * var(--fs-scale, 1))">GitHub · andli0626/tools-anki-help</span></div>
            </div>

            <div v-if="upd.available" style="margin-top:12px">
              <div class="rel-head">
                <span>v{{ upd.version }} {{ upd.date ? '· ' + upd.date.slice(0, 10) : '' }}</span>
                <span v-if="upd.downloading" class="muted">{{ fmtBytes(upd.progress) }} / {{ upd.total ? fmtBytes(upd.total) : '—' }}</span>
              </div>
              <div class="pbar" :class="{ on: upd.downloading || upd.installed }"><i :style="{ width: updPercent + '%' }"></i></div>
              <div v-if="upd.notes" class="release-notes">{{ upd.notes }}</div>

              <div style="display:flex;gap:8px;margin-top:12px">
                <button v-if="upd.installed" class="btn primary" style="flex:1" @click="restartToUpdate">立即重启完成更新</button>
                <button v-else class="btn primary" style="flex:1" :disabled="upd.downloading" @click="downloadAppUpdate">
                  {{ upd.downloading ? `正在下载 ${updPercent}%` : '下载并安装' }}
                </button>
                <button v-if="upd.installed" class="btn" :disabled="upd.downloading" @click="downloadAppUpdate">重新下载</button>
              </div>
            </div>

            <div v-if="!upd.available && upd.lastCheck && !upd.error" class="note info" style="margin-top:12px">
              <span>ⓘ</span><span>当前已是最新版本 v{{ appVersion }}，无需更新。</span>
            </div>
            <div v-if="upd.error" class="note danger" style="margin-top:12px;word-break:break-all">
              <span>!</span><span>{{ updErrText(upd.error) }}</span>
            </div>
            <div class="note info" style="margin-top:12px">
              <span>ⓘ</span><span>下载完成后点击「立即重启」完成安装；macOS 会原地替换应用，Windows 会静默运行安装程序。</span>
            </div>
          </div>

          <div class="glass card">
            <div class="card-head"><h3>更新设置</h3></div>
            <div class="set-row">
              <div>
                <div class="t">启动时自动检查并下载更新</div>
                <div class="s">启动 2.5 秒后静默检查 GitHub 最新版本，有更新则在后台下载，完成后提示重启。</div>
              </div>
              <div class="switch" :class="{ on: autoUpdate }" role="switch" :aria-checked="autoUpdate" @click="toggleAutoUpdate(!autoUpdate)">
                <i></i>
              </div>
            </div>
            <div class="set-row" style="cursor:default">
              <div>
                <div class="t">手动更新</div>
                <div class="s">随时点击右上角「检查更新」，或前往 GitHub Releases 手动下载对应的 dmg / exe 安装包。</div>
              </div>
              <span class="tag outline">v{{ appVersion }}</span>
            </div>

            <div class="set-row" style="display:block">
              <div class="t">更新代理（可选）</div>
              <div class="s">国内网络直连 GitHub Release 资源常超时，可填本机 HTTP 代理；留空则使用系统网络。</div>
              <div style="display:flex;gap:8px;margin-top:8px">
                <input class="input" v-model="proxyDraft" placeholder="http://127.0.0.1:7890" @keyup.enter="saveUpdateProxy" />
                <button class="btn" style="flex:none" @click="saveUpdateProxy">保存</button>
              </div>
              <div class="muted" style="font-size:calc(10.5px * var(--fs-scale, 1));margin-top:6px">当前：{{ updateProxy || '未设置（直连）' }}</div>
            </div>

            <div class="kv" style="margin-top:14px">
              <div class="kv-row"><span class="k">更新清单</span><span class="v" style="font-size:calc(10.5px * var(--fs-scale, 1));word-break:break-all">latest.json</span></div>
              <div class="kv-row"><span class="k">签名校验</span><span class="v"><span class="tag green">minisign 公钥内置</span></span></div>
              <div class="kv-row"><span class="k">安装方式</span><span class="v">原地替换 · 重启生效</span></div>
            </div>

            <div class="note info" style="margin-top:12px">
              <span>ⓘ</span><span>更新包必须由发布流程的私钥签名，客户端校验不通过会直接拒绝安装，避免下载到被篡改的文件。</span>
            </div>
            <div class="note warn" style="margin-top:8px">
              <span>⚠</span><span>当前安装包未做 Apple / Windows 代码签名，系统首次运行仍可能提示「未验证的开发者」，与自动更新无关。</span>
            </div>
            <div class="muted" style="margin-top:12px;font-size:calc(10.5px * var(--fs-scale, 1));word-break:break-all">{{ RELEASES_URL }}</div>
          </div>
        </div>
        </div>
        </div>
      </template>
    </main>
  </div>

  <!-- 今日复习目标牌组弹层 -->
  <div v-if="todayDeckOpen" class="opt-modal-mask today-deck-mask" @click.self="todayDeckOpen = false">
    <div class="opt-modal opt-deck-modal today-deck-modal" role="dialog" aria-modal="true" aria-labelledby="today-deck-title">
      <div class="opt-modal-head">
        <div>
          <h3 id="today-deck-title">选择今日复习目标牌组</h3>
          <p>仅从目标牌组的未来复习卡中随机抽取；勾选父级即包含其全部子牌组，父子自动去重；<b>全选时默认按每个一级牌组分别生成今日卡片（每组数量可调）</b>，自定义选择独立于左侧随机排期勾选</p>
        </div>
        <button type="button" class="opt-modal-close" aria-label="关闭" @click="todayDeckOpen = false">×</button>
      </div>
      <div class="opt-modal-body opt-deck-modal-body">
        <div class="today-deck-tools">
          <input class="input opt-deck-search today-deck-search" v-model="todayDeckSearch" placeholder="搜索牌组完整名称…" />
          <span class="today-deck-count">{{ todayDeckRows.length }} / {{ deckCount }} 个</span>
          <button type="button" class="btn small" @click="todayDeckUseLeft">跟随当前勾选</button>
          <button type="button" class="btn small" :disabled="!todayDeckRows.some(d => d.due > 0)" @click="todayDeckAll">全选</button>
          <button type="button" class="btn small" :disabled="!todayDeckDraft.size" @click="todayDeckClear">清空</button>
        </div>
        <div class="today-deck-summary">
          <span>已选 <b>{{ todayDraftRoots.length }}</b> 个牌组</span>
          <span>可抽未来 <b>{{ fmt(todayDraftFuture) }}</b> 张</span>
          <span v-if="todayDeckDraft.size !== todayDraftRoots.length" class="muted">父子已去重</span>
        </div>
        <div class="today-deck-list">
          <div v-for="d in todayDeckRows" :key="d.id" class="today-deck-row"
            :class="{ on: todayDeckDraft.has(d.full), covered: !todayDeckDraft.has(d.full) && todayDraftCoveredSet.has(d.full), off: d.due <= 0 }"
            :style="{ paddingLeft: (12 + d.depth * 18) + 'px' }" :title="d.full" @click="todayDeckToggle(d.full)">
            <span class="chk" :class="{ on: todayDeckDraft.has(d.full) || todayDraftCoveredSet.has(d.full) }"></span>
            <span class="nm">{{ d.full }}</span>
            <span class="meta">复习卡 <b>{{ fmt(d.due) }}</b> · 今日到期 {{ fmt(d.due_today) }}</span>
          </div>
          <div v-if="!todayDeckRows.length" class="scope-empty">没有匹配的牌组，试试换个关键词</div>
        </div>
      </div>
      <div class="opt-modal-foot today-deck-foot">
        <button type="button" class="btn" @click="todayDeckOpen = false">取消</button>
        <button type="button" class="btn primary" :disabled="!todayDraftRoots.length" @click="todayDeckConfirm">确定（已选 {{ todayDraftRoots.length }} 个）</button>
      </div>
    </div>
  </div>

  <!-- 今日新增随机排期 · 目标牌组选择弹层（独立于左侧普通勾选） -->
  <div v-if="taDeckOpen" class="opt-modal-mask today-deck-mask" @click.self="taDeckOpen = false">
    <div class="opt-modal opt-deck-modal today-deck-modal" role="dialog" aria-modal="true" aria-labelledby="ta-deck-title">
      <div class="opt-modal-head">
        <div>
          <h3 id="ta-deck-title">选择今日新增目标牌组</h3>
          <p>作用于所选牌组内今日新增的卡片（Anki added:1，排除暂停/埋藏）；勾选父级即包含其全部子牌组，父子自动去重；今日新增为 0 的牌组已置灰。与页面勾选树按处理对象各自记忆，确认后统一写回。</p>
        </div>
        <button type="button" class="opt-modal-close" aria-label="关闭" @click="taDeckOpen = false">×</button>
      </div>
      <div class="opt-modal-body opt-deck-modal-body">
        <div class="today-deck-tools">
          <input class="input opt-deck-search today-deck-search" v-model="taDeckSearch" placeholder="搜索牌组完整名称…" />
          <span class="today-deck-count">{{ taDeckRows.length }} / {{ deckCount }} 个</span>
          <button type="button" class="btn small" @click="taDeckUseLeft">复制当前勾选</button>
          <button type="button" class="btn small" :disabled="!taDeckRows.some(d => (d.today_added || 0) > 0)" @click="taDeckAll">全选有新增</button>
          <button type="button" class="btn small" :disabled="!taDeckDraft.size" @click="taDeckClear">清空</button>
        </div>
        <div class="today-deck-summary">
          <span>已选 <b>{{ taDraftRoots.length }}</b> 个牌组</span>
          <span>今日新增（快照合计）<b>{{ fmt(taDraftRoots.reduce((a, d) => a + (d.today_added || 0), 0)) }}</b> 张</span>
          <span v-if="taDeckDraft.size !== taDraftRoots.length" class="muted">父子已去重</span>
        </div>
        <div class="today-deck-list">
          <div v-for="d in taDeckRows" :key="d.id" class="today-deck-row"
            :class="{ on: taDeckDraft.has(d.full), covered: !taDeckDraft.has(d.full) && taDraftCoveredSet.has(d.full), off: (d.today_added || 0) <= 0 }"
            :style="{ paddingLeft: (12 + d.depth * 18) + 'px' }" :title="d.full" @click="taDeckToggle(d.full)">
            <span class="chk" :class="{ on: taDeckDraft.has(d.full) || taDraftCoveredSet.has(d.full) }"></span>
            <span class="nm">{{ d.full }}</span>
            <span class="meta">今日新增 <b>{{ fmt(d.today_added || 0) }}</b></span>
          </div>
          <div v-if="!taDeckRows.length" class="scope-empty">没有匹配的牌组，试试换个关键词</div>
        </div>
      </div>
      <div class="opt-modal-foot today-deck-foot">
        <button type="button" class="btn" @click="taDeckOpen = false">取消</button>
        <button type="button" class="btn primary" :disabled="!taDraftRoots.length" @click="taDeckConfirm">确定（已选 {{ taDraftRoots.length }} 个）</button>
      </div>
    </div>
  </div>
</div>
</template>
