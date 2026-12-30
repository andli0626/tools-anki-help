<script setup>
import { ref, shallowRef, computed, onMounted, onUnmounted, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open as openDialog, save as saveDialog } from '@tauri-apps/plugin-dialog'
import { message } from './ui'

const emit = defineEmits(['changed'])

const loading = ref(false)
const err = ref('')
const ruleSets = ref([])
const currentId = ref('')
const ruleSet = ref(null)
const dirty = ref(false)
const deckTree = ref([])
const deckList = ref([])
const selectedDecks = ref(new Set())
const includeChildren = ref(false)
const scopeMode = ref('all') // 'all' | 'custom'
const deckQuery = ref('')
const historyList = ref([])
const preview = ref(null)
const previewKeyAt = ref('')
const previewing = ref(false)
const rowPage = ref({ total: 0, page: 1, page_size: 50, rows: [] })
const rowFilter = ref({ target_deck: '', rule_id: '', pool: '', keyword: '' })
const rowLoading = ref(false)
const verifyResult = ref(null)
const lastRecord = ref(null)
const executing = ref(false)
const rollingBack = ref(false)
const busyKind = ref('')
const progress = ref(null)
const syncAfter = ref(false)
const confirmState = ref(null)
let confirmResolve = null
const ruleEditor = ref(null)
const unlisteners = []

// 页面折叠与展示状态
const showRules = ref(false)
const showProtected = ref(false)
const showLedger = ref(false)
const reclassifyHistory = ref(false)
const ledgerStats = ref(null)
const ledgerBusy = ref(false)
const showDetail = ref(false)
const historyExpanded = ref(false)
const previewRef = ref(null)
const allRows = shallowRef([])
const selectedNids = ref(new Set())
const targetOverrides = ref({})
const allRowsLoading = ref(false)
const ledgerDetail = ref({ total: 0, page: 1, page_size: 50, rows: [] })
const ledgerFilter = ref({ kind: '', locked_only: true, keyword: '' })
const ledgerDetailLoading = ref(false)
const showLedgerDetail = ref(false)
const showTester = ref(false)
const tester = ref({ question: '', answer: '', category: '', tags: '', deck: '', note_type: '', options: '', batchText: '' })
const testerBusy = ref(false)
const testerRes = ref(null)
const testerBatchRes = ref(null)
const lastRollback = ref(null)
const cleanupBusy = ref(false)

const fmt = n => Number(n || 0).toLocaleString('en-US')
const pct = (part, total) => {
  const t = Number(total || 0)
  if (!t) return 0
  return Math.max(0, Math.min(100, Math.round((Number(part || 0) / t) * 100)))
}
const shortTarget = t => (t === '__keep__' ? '保留原位' : (t || '—'))

function flatten(nodes, depth = 0, out = []) {
  for (const n of nodes || []) {
    out.push({ full: n.full, name: n.name, depth, total: n.total || 0, new: n.new || 0, children: n.children || [] })
    flatten(n.children || [], depth + 1, out)
  }
  return out
}
const filteredDecks = computed(() => {
  const q = deckQuery.value.trim().toLowerCase()
  if (!q) return deckList.value
  return deckList.value.filter(d => d.full.toLowerCase().includes(q))
})
const selectedCount = computed(() => selectedDecks.value.size)
const allDecks = computed(() => (deckTree.value || []).map(n => n.full).filter(Boolean))
const allDeckCount = computed(() => deckList.value.length)
const allCardsTotal = computed(() => (deckTree.value || []).reduce((sum, n) => sum + Number(n.total || 0), 0))
const effectiveDecks = computed(() => (scopeMode.value === 'all' ? allDecks.value : [...selectedDecks.value]))
const effectiveIncludeChildren = computed(() => (scopeMode.value === 'all' ? true : includeChildren.value))
const activeRuleCount = computed(() => (ruleSet.value?.rules || []).filter(r => r.enabled !== false).length)
const protectedPrefixes = computed(() => ruleSet.value?.defaults?.protected_deck_prefixes || [])
const ledgerSummary = computed(() => {
  const st = ledgerStats.value
  if (!st || !st.total) return '台账为空（可执行一次迁移自动入账，或锁定当前位置）'
  return `台账 ${fmt(st.total)} 条 · 手动确认/外部移动保护 ${fmt((st.manual_confirmed ?? st.baseline) + (st.manual_external || 0))} 条（手动确认 ${fmt(st.manual_confirmed ?? st.baseline)} · 外部移动 ${fmt(st.manual_external || 0)}）· 规则迁移 ${fmt(st.rule_moved)} 条 · 规则保留 ${fmt(st.rule_kept)} 条 · 缓存未命中 ${fmt(st.cache_unmatched || 0)} 条`
})
const isLegacyExample = computed(() => currentId.value === 'builtin-example')
const schemeLabel = r => (r.id === 'builtin-example' ? '旧版示例（历史高风险，不推荐执行）' : (r.name || r.id))
const protectedCoverage = computed(() => {
  const list = protectedPrefixes.value || []
  return list.map(p => {
    const hits = deckList.value.filter(d => d.full === p || d.full.startsWith(p + '::'))
    return { prefix: p, decks: hits.length, cards: hits.reduce((s, d) => s + Number(d.total || 0), 0), exists: hits.length > 0 }
  })
})
const protectedMissing = computed(() => protectedCoverage.value.filter(x => !x.exists))
const protectedCoverageText = computed(() => {
  const cov = protectedCoverage.value
  if (!cov.length) return '尚未设置保护前缀'
  return `覆盖 ${cov.reduce((s, x) => s + x.decks, 0)} 个牌组 · ${fmt(cov.reduce((s, x) => s + x.cards, 0))} 张卡片`
})
const rowTargetValue = row => targetOverrides.value[row.nid] ?? row.target_deck
const effectiveTargetOf = row => rowTargetValue(row) === '__keep__' ? '__keep__' : rowTargetValue(row)
const selectedRows = computed(() => allRows.value.filter(r => selectedNids.value.has(r.nid)))
const approvedRows = computed(() => selectedRows.value
  .filter(r => effectiveTargetOf(r) !== '__keep__')
  .map(r => ({ ...r, effective_target: effectiveTargetOf(r) })))
const approvedKeepCount = computed(() => selectedRows.value.filter(r => effectiveTargetOf(r) === '__keep__').length)
const approvedCards = computed(() => approvedRows.value.reduce((s, r) => s + Number(r.cards || 0), 0))
const approvedNoteCount = computed(() => approvedRows.value.length)
const approvedReviewCount = computed(() => approvedRows.value.filter(r => r.pool === 'review').length)
const approvedAutoCount = computed(() => approvedRows.value.filter(r => r.pool !== 'review').length)
const approvedByTarget = computed(() => {
  const m = new Map()
  for (const r of approvedRows.value) {
    const x = m.get(r.effective_target) || { target_deck: r.effective_target, notes: 0, cards: 0 }
    x.notes += 1; x.cards += Number(r.cards || 0)
    m.set(r.effective_target, x)
  }
  return [...m.values()].sort((a, b) => b.notes - a.notes)
})
const approvedReviewRows = computed(() => approvedRows.value.filter(r => r.pool === 'review'))

const scopeSummary = computed(() => {
  if (scopeMode.value === 'all') return `全部牌组 · ${fmt(allDeckCount.value)} 个牌组 · ${fmt(allCardsTotal.value)} 张卡片`
  return `自选范围 · ${fmt(selectedCount.value)} 个源牌组${includeChildren.value ? '（含子牌组）' : '（仅直属）'}`
})

const previewKey = computed(() => {
  if (!ruleSet.value) return ''
  return JSON.stringify({
    scope_mode: scopeMode.value,
    decks: [...effectiveDecks.value].sort(),
    include_children: effectiveIncludeChildren.value,
    rule_set: ruleSet.value,
    reclassify_history: reclassifyHistory.value,
  })
})
const previewStale = computed(() => !!preview.value && previewKey.value !== previewKeyAt.value)
const isBusy = computed(() => previewing.value || executing.value || rollingBack.value)
const canPreview = computed(() => !!ruleSet.value && effectiveDecks.value.length > 0 && !isBusy.value)
const canExecute = computed(() => !!preview.value && !previewStale.value && !isBusy.value
  && preview.value.to_move_notes > 0
  && approvedNoteCount.value > 0
  && approvedMissingTargets.value.length === 0)

const missingTargets = computed(() => preview.value?.missing_targets || [])
// 扫描期自动适配的改名牌组映射（规则方案里写了旧牌组名，但当前集合中能唯一匹配到新名）
const deckRenames = computed(() => preview.value?.deck_renames || [])
const unmatchedMissingCount = computed(() => Number(preview.value?.invalid_target_notes || 0))
const existingDeckSet = computed(() => new Set(deckList.value.map(d => d.full)))
// 仅当「已勾选批准」的笔记里有人指向缺失目标时才阻止执行；未勾选的缺失目标笔记不影响其他笔记执行
const approvedMissingTargets = computed(() => approvedByTarget.value
  .map(t => t.target_deck)
  .filter(t => !existingDeckSet.value.has(t)))
function mapDeckByRenames(name, renames) {
  const raw = String(name || '')
  for (const rn of renames || []) {
    if (!rn?.from || !rn?.to) continue
    if (raw === rn.from) return rn.to
    if (raw.startsWith(rn.from + '::')) return rn.to + raw.slice(rn.from.length)
  }
  return raw
}
async function writeBackDeckRenames() {
  if (!ruleSet.value || !deckRenames.value.length) return
  const renames = deckRenames.value
  const rs = JSON.parse(JSON.stringify(ruleSet.value))
  rs.rules = (rs.rules || []).map(r => {
    const out = { ...r }
    if (out.target_deck && out.target_deck !== '__keep__') out.target_deck = mapDeckByRenames(out.target_deck, renames)
    if (out.match) {
      out.match = {
        ...out.match,
        exclude_deck_prefixes: (out.match.exclude_deck_prefixes || []).map(p => mapDeckByRenames(p, renames)),
        source_deck_prefixes: (out.match.source_deck_prefixes || []).map(p => mapDeckByRenames(p, renames)),
      }
    }
    return out
  })
  rs.defaults = {
    ...(rs.defaults || {}),
    protected_deck_prefixes: ((rs.defaults || {}).protected_deck_prefixes || []).map(p => mapDeckByRenames(p, renames)),
  }
  try {
    const saved = await invoke('classify_rule_set_save', { ruleSet: rs })
    const idx = ruleSets.value.findIndex(x => x.id === saved.id)
    if (idx >= 0) ruleSets.value.splice(idx, 1, saved)
    else ruleSets.value.push(saved)
    ruleSets.value = [...ruleSets.value]
    ruleSet.value = JSON.parse(JSON.stringify(saved))
    currentId.value = saved.id
    dirty.value = false
    message.success(`已把改名牌组映射写回规则方案（${renames.length} 组），正在重新扫描…`)
    await runPreview()
  } catch (e) {
    message.error(String(e))
  }
}
const extraWarnings = computed(() => {
  const list = preview.value?.warnings || []
  // 缺失目标已有红色主提示，去掉后端重复的“存在 N 个缺失目标牌组”告警行
  if (!missingTargets.value.length) return list
  return list.filter(w => !String(w).includes('缺失目标牌组'))
})
const progressPct = computed(() => {
  const p = progress.value
  if (!p) return 0
  if (p.phase === 'backup') return 8
  if (p.phase === 'preflight') return 3
  if (p.phase === 'verify') return 97
  if (p.phase === 'done') return 100
  const total = Number(p.total || 0)
  if (!total) return 0
  return Math.max(10, Math.min(96, Math.round(10 + (Number(p.done || 0) / total) * 85)))
})
const rowTotalPages = computed(() => Math.max(1, Math.ceil((rowPage.value.total || 0) / (rowPage.value.page_size || 50))))
const ledgerTotalPages = computed(() => Math.max(1, Math.ceil((ledgerDetail.value.total || 0) / (ledgerDetail.value.page_size || 50))))
const ledgerKindLabel = k => ({ manual_confirmed: '手动确认', manual_external: '外部移动保护', rule_moved: '规则迁移', rule_kept: '规则保留', baseline: '手动基线(旧)' }[k] || k || '—')

const statusMeta = s => ({
  success: { label: '成功', cls: 'green' },
  partial: { label: '部分完成', cls: 'warn' },
  cancelled: { label: '已取消', cls: 'warn' },
  failed: { label: '失败', cls: 'red' },
}[s] || { label: s || '—', cls: '' })

const heroState = computed(() => {
  if (loading.value) return { label: '正在加载…', tone: 'muted', hint: '正在读取规则方案、牌组与运行历史' }
  if (previewing.value) return { label: '只读扫描中…', tone: 'info', hint: scopeMode.value === 'all' ? '正在扫描全部牌组，不会修改任何笔记' : '正在扫描所选牌组，不会修改任何笔记' }
  if (executing.value) return { label: '正在执行…', tone: 'info', hint: progress.value?.message || '备份 → 迁移 → 自动校验' }
  if (rollingBack.value) return { label: '正在回滚…', tone: 'warn', hint: progress.value?.message || '按快照把卡片迁回原牌组' }
  if (preview.value && previewStale.value) return { label: '预览已过期', tone: 'warn', hint: '规则、范围或保护前缀已变化，请重新扫描' }
  if (preview.value && missingTargets.value.length) {
    if (preview.value.to_move_notes > 0) {
      return { label: '部分笔记未纳入迁移', tone: 'warn', hint: `有 ${fmt(unmatchedMissingCount.value)} 条笔记因目标牌组缺失未纳入迁移；已勾选批准的 ${fmt(approvedNoteCount.value)} 条可正常执行` }
    }
    return { label: '存在缺失目标', tone: 'danger', hint: `有 ${fmt(unmatchedMissingCount.value)} 条笔记的目标牌组不存在：${missingTargets.value.join('、')}` }
  }
  if (preview.value && preview.value.to_move_notes === 0) return { label: '无需迁移', tone: 'muted', hint: '扫描完成，当前范围内没有需要迁移的笔记' }
  if (isLegacyExample.value) return { label: '旧版示例高风险', tone: 'warn', hint: '当前是旧版示例方案：历史样本风险高，不推荐执行；如仍要执行会额外二次确认' }
  if (preview.value) return { label: '扫描完成', tone: 'success', hint: `拟迁移 ${fmt(preview.value.to_move_notes)} 条笔记 / ${fmt(preview.value.to_move_cards)} 张卡片；已勾选批准 ${fmt(approvedNoteCount.value)} 条 / ${fmt(approvedCards.value)} 张，可执行批准子集` }
  if (!ruleSet.value || effectiveDecks.value.length === 0) return { label: '等待配置', tone: 'muted', hint: '请先选择规则方案与扫描范围' }
  return { label: '准备就绪', tone: 'muted', hint: scopeMode.value === 'all' ? '点击「一键扫描全部」只读预览，确认后再执行' : '点击扫描按钮只读预览所选范围' }
})

const primaryLabel = computed(() => {
  if (loading.value) return '正在加载…'
  if (previewing.value) return scopeMode.value === 'all' ? '正在扫描全部牌组…' : '正在扫描…'
  if (executing.value) return '正在执行…'
  if (rollingBack.value) return '正在回滚…'
  if (preview.value && previewStale.value) return scopeMode.value === 'all' ? '重新扫描全部' : '重新扫描'
  if (preview.value && canExecute.value) return `执行已勾选 ${fmt(approvedNoteCount.value)} 条`
  if (preview.value && !canExecute.value) return '执行已勾选'
  return scopeMode.value === 'all' ? '一键扫描全部' : '扫描选中范围'
})
const primaryDisabled = computed(() => {
  if (loading.value || isBusy.value) return true
  if (!ruleSet.value || effectiveDecks.value.length === 0) return true
  if (preview.value && !previewStale.value && !canExecute.value) return true
  return false
})
const primaryIcon = computed(() => {
  if (isBusy.value || loading.value) return 'spinner'
  if (preview.value && !previewStale.value && canExecute.value) return 'play'
  return 'scan'
})

const phaseList = computed(() => {
  if (busyKind.value === 'rollback') return ['准备回滚', '迁回原牌组', '完成']
  return ['备份快照', '分批迁移', '自动校验']
})
const phaseIndex = computed(() => {
  const p = progress.value?.phase
  if (busyKind.value === 'rollback') {
    if (p === 'done') return 3
    return 1
  }
  if (p === 'preflight' || p === 'backup') return 0
  if (p === 'verify') return 2
  if (p === 'done') return 3
  return 1
})

const visibleHistory = computed(() => historyExpanded.value ? historyList.value : historyList.value.slice(0, 5))

// ---------------- 初始化 ----------------
async function loadDecks() {
  const data = await invoke('deck_tree')
  deckTree.value = data
  deckList.value = flatten(data)
}
async function loadRuleSets(selectId = '') {
  const list = await invoke('classify_rule_sets')
  ruleSets.value = list
  let target = selectId ? list.find(r => r.id === selectId) : null
  if (!target) target = list.find(r => r.id === 'builtin-v3')
  if (!target) target = list.find(r => r.id === 'builtin-v2')
  if (!target) target = list.find(r => r.id !== 'builtin-example') || list[0]
  if (target) {
    applyRuleSet(target)
  } else {
    newRuleSet()
  }
}
function applyRuleSet(rs) {
  currentId.value = rs.id || ''
  ruleSet.value = JSON.parse(JSON.stringify(rs))
  dirty.value = false
  preview.value = null
  previewKeyAt.value = ''
  rowPage.value = { total: 0, page: 1, page_size: 50, rows: [] }
  allRows.value = []
  selectedNids.value = new Set()
  targetOverrides.value = {}
  verifyResult.value = null
  lastRecord.value = null
  showDetail.value = false
}
async function loadHistory() {
  historyList.value = await invoke('classify_history')
}
async function loadConfig() {
  try {
    const cfg = await invoke('classify_config_get')
    reclassifyHistory.value = !!cfg?.reclassify_history
  } catch (_) {
    reclassifyHistory.value = false
  }
}
async function loadLedgerStats() {
  try {
    ledgerStats.value = await invoke('classify_ledger_stats')
  } catch (e) {
    ledgerStats.value = null
  }
}
async function init() {
  loading.value = true
  err.value = ''
  try {
    await Promise.all([loadDecks(), loadRuleSets(), loadHistory(), loadConfig(), loadLedgerStats()])
  } catch (e) {
    err.value = String(e)
  } finally {
    loading.value = false
  }
}

// ---------------- 方案管理 ----------------
function markDirty() {
  dirty.value = true
}
function onSchemeChange(id) {
  if (dirty.value && currentId.value && id !== currentId.value) {
    message.warning('当前方案有未保存修改，已切换（如需保留请先保存）')
  }
  const rs = ruleSets.value.find(r => r.id === id)
  if (rs) applyRuleSet(rs)
}
function newRuleSet() {
  currentId.value = ''
  ruleSet.value = {
    schema_version: 2,
    id: '',
    name: '新方案',
    description: '',
    defaults: { protected_deck_prefixes: [], keep_unmatched: true },
    rules: [],
    created_at: '',
    updated_at: '',
  }
  dirty.value = true
  preview.value = null
  previewKeyAt.value = ''
  showRules.value = true
}
function duplicateRuleSet() {
  if (!ruleSet.value) return
  const copy = JSON.parse(JSON.stringify(ruleSet.value))
  copy.id = ''
  copy.name = `${copy.name || '方案'} 副本`
  copy.created_at = ''
  copy.updated_at = ''
  currentId.value = ''
  ruleSet.value = copy
  dirty.value = true
  message.info('已复制为本地副本，保存后生效')
}
async function saveRuleSet() {
  if (!ruleSet.value) return
  try {
    const saved = await invoke('classify_rule_set_save', { ruleSet: ruleSet.value })
    const idx = ruleSets.value.findIndex(r => r.id === saved.id)
    if (idx >= 0) ruleSets.value.splice(idx, 1, saved)
    else ruleSets.value.push(saved)
    ruleSets.value = [...ruleSets.value]
    ruleSet.value = JSON.parse(JSON.stringify(saved))
    currentId.value = saved.id
    dirty.value = false
    message.success('方案已保存')
  } catch (e) {
    message.error(String(e))
  }
}
async function deleteRuleSet() {
  if (!ruleSet.value) return
  if (!currentId.value) {
    if (ruleSets.value.length) applyRuleSet(ruleSets.value[0])
    else newRuleSet()
    dirty.value = false
    return
  }
  const ok = await askConfirm({
    title: '删除规则方案',
    message: `确定删除方案「${ruleSet.value.name}」？删除后不影响已有运行历史与备份。`,
    confirmText: '删除',
    danger: true,
  })
  if (!ok) return
  try {
    await invoke('classify_rule_set_delete', { id: currentId.value })
    message.success('方案已删除')
    await loadRuleSets()
  } catch (e) {
    message.error(String(e))
  }
}
async function importRuleSet() {
  try {
    const path = await openDialog({
      multiple: false,
      filters: [{ name: '规则方案 JSON', extensions: ['json'] }],
    })
    if (!path) return
    const rs = await invoke('classify_rule_set_import_file', { path: String(path) })
    await loadRuleSets(rs.id)
    message.success(`已导入方案「${rs.name}」`)
  } catch (e) {
    message.error(String(e))
  }
}
async function exportRuleSet() {
  if (!ruleSet.value) return
  if (!currentId.value) {
    message.warning('请先保存方案再导出')
    return
  }
  try {
    const path = await saveDialog({
      defaultPath: `${ruleSet.value.name || '规则方案'}.json`,
      filters: [{ name: '规则方案 JSON', extensions: ['json'] }],
    })
    if (!path) return
    await invoke('classify_rule_set_export_file', { id: currentId.value, path: String(path) })
    message.success(`已导出到 ${path}`)
  } catch (e) {
    message.error(String(e))
  }
}

// ---------------- 规则编辑 ----------------
function summarizeRule(r) {
  const m = r.match || {}
  const parts = []
  if (m.stem_regex) parts.push(`题干主干 /${m.stem_regex}/`)
  if (m.stem_terms_any?.length) parts.push(`主干关键词任一：${m.stem_terms_any.join(' / ')}`)
  if (m.stem_context_all?.length) parts.push(`语境全含：${m.stem_context_all.join(' + ')}`)
  if (m.category_regex) parts.push(`分类 /${m.category_regex}/`)
  if (m.question_regex) parts.push(`题干 /${m.question_regex}/`)
  if (m.text_regex) parts.push(`全文 /${m.text_regex}/`)
  if (m.deck_regex) parts.push(`当前牌组 /${m.deck_regex}/`)
  if (m.note_type_regex) parts.push(`类型 /${m.note_type_regex}/`)
  if (m.tags_any?.length) parts.push(`标签任一：${m.tags_any.join('、')}`)
  if (m.tags_all?.length) parts.push(`标签全部：${m.tags_all.join('、')}`)
  if (m.source_deck_prefixes?.length) parts.push(`来源前缀：${m.source_deck_prefixes.join('、')}`)
  if (m.exclude_deck_prefixes?.length) parts.push(`排除来源前缀：${m.exclude_deck_prefixes.join('、')}`)
  if (m.exclude_regex) parts.push(`排除(${m.exclude_regex_scope || 'full'}) /${m.exclude_regex}/`)
  if (m.exclude_stem_regex) parts.push(`排除题干主干 /${m.exclude_stem_regex}/`)
  if (m.exclude_category_regex) parts.push(`排除分类 /${m.exclude_category_regex}/`)
  if (m.exclude_stem_terms?.length) parts.push(`排除主干词：${m.exclude_stem_terms.join('、')}`)
  return parts.length ? parts.join(' 且 ') : '未设置条件'
}
function defaultRuleMatch() {
  return {
    deck_regex: '', category_regex: '', question_regex: '', text_regex: '',
    exclude_regex: '', exclude_regex_scope: 'full', note_type_regex: '',
    stem_regex: '', stem_terms_any: [], stem_context_all: [],
    exclude_stem_regex: '', exclude_category_regex: '', exclude_stem_terms: [],
    exclude_deck_prefixes: [], source_deck_prefixes: [],
    tags_any: [], tags_all: [],
  }
}
function openRuleEditor(rule = null, index = -1) {
  const base = rule
    ? JSON.parse(JSON.stringify(rule))
    : {
        id: `local-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
        name: '',
        enabled: true,
        target_deck: '__keep__',
        match: defaultRuleMatch(),
        meta: { axis: '', pool: 'auto', priority_rank: index >= 0 ? index + 1 : undefined, rationale: '' },
        note: '',
      }
  base.match = { ...defaultRuleMatch(), ...(base.match || {}) }
  base.meta = { axis: '', pool: 'auto', rationale: '', ...(base.meta || {}) }
  ruleEditor.value = {
    index,
    data: base,
    tagsAnyText: (base.match.tags_any || []).join(', '),
    tagsAllText: (base.match.tags_all || []).join(', '),
    stemTermsText: (base.match.stem_terms_any || []).join(', '),
    stemContextText: (base.match.stem_context_all || []).join(', '),
    excludeStemTermsText: (base.match.exclude_stem_terms || []).join(', '),
    excludeDeckPrefixesText: (base.match.exclude_deck_prefixes || []).join('\n'),
    sourceDeckPrefixesText: (base.match.source_deck_prefixes || []).join('\n'),
    err: '',
  }
}
function splitTags(s) {
  return String(s || '').split(/[\s,，、]+/).map(x => x.trim()).filter(Boolean)
}
function splitLines(s) {
  return String(s || '').split(/[\n,，]+/).map(x => x.trim()).filter(Boolean)
}
function saveRuleEditor() {
  const ed = ruleEditor.value
  if (!ed) return
  const r = ed.data
  if (!String(r.name || '').trim()) { ed.err = '请填写规则名称'; return }
  if (!String(r.target_deck || '').trim()) { ed.err = '请选择目标牌组'; return }
  r.match = r.match || {}
  r.match.tags_any = splitTags(ed.tagsAnyText)
  r.match.tags_all = splitTags(ed.tagsAllText)
  r.match.stem_terms_any = splitTags(ed.stemTermsText)
  r.match.stem_context_all = splitTags(ed.stemContextText)
  r.match.exclude_stem_terms = splitTags(ed.excludeStemTermsText)
  r.match.exclude_deck_prefixes = splitLines(ed.excludeDeckPrefixesText)
  r.match.source_deck_prefixes = splitLines(ed.sourceDeckPrefixesText)
  for (const k of ['deck_regex', 'category_regex', 'question_regex', 'text_regex', 'exclude_regex', 'exclude_regex_scope', 'note_type_regex', 'stem_regex', 'exclude_stem_regex', 'exclude_category_regex']) {
    r.match[k] = String(r.match[k] || '').trim()
  }
  if (!r.match.exclude_regex_scope) r.match.exclude_regex_scope = 'full'
  const positive = ['deck_regex', 'category_regex', 'question_regex', 'text_regex', 'stem_regex', 'note_type_regex']
    .filter(k => r.match[k])
  const hasCond = positive.length || r.match.tags_any.length || r.match.tags_all.length
    || r.match.stem_terms_any.length || r.match.stem_context_all.length
    || r.match.source_deck_prefixes.length
  if (!hasCond) { ed.err = '至少填写一个正向匹配条件（排除条件不算条件）'; return }
  if (positive.length === 1 && positive[0] === 'note_type_regex' && !r.match.tags_any.length && !r.match.tags_all.length) {
    ed.err = '不可仅用「笔记类型」作为正向条件（会误伤全部同类型笔记），请增加题干/分类/标签等条件'; return
  }
  r.meta = r.meta || {}
  if (r.meta.axis) r.meta.axis = String(r.meta.axis).trim()
  if (r.meta.rationale) r.meta.rationale = String(r.meta.rationale).trim()
  if (r.meta.pool !== 'review') r.meta.pool = 'auto'
  if (ed.index >= 0) ruleSet.value.rules.splice(ed.index, 1, r)
  else ruleSet.value.rules.push(r)
  ruleSet.value.rules = [...ruleSet.value.rules]
  ruleEditor.value = null
  markDirty()
}
async function deleteRule(index) {
  const r = ruleSet.value.rules[index]
  const ok = await askConfirm({
    title: '删除规则',
    message: `确定删除规则「${r.name || '未命名'}」？`,
    confirmText: '删除',
    danger: true,
  })
  if (!ok) return
  ruleSet.value.rules.splice(index, 1)
  ruleSet.value.rules = [...ruleSet.value.rules]
  markDirty()
}
function moveRule(index, delta) {
  const j = index + delta
  if (j < 0 || j >= ruleSet.value.rules.length) return
  const arr = [...ruleSet.value.rules]
  const tmp = arr[index]
  arr[index] = arr[j]
  arr[j] = tmp
  ruleSet.value.rules = arr
  markDirty()
}
function toggleRule(index) {
  ruleSet.value.rules[index].enabled = !ruleSet.value.rules[index].enabled
  markDirty()
}
function ruleStatFor(ruleId) {
  return (preview.value?.by_rule || []).find(r => r.rule_id === ruleId) || null
}
function ruleOverlap(ruleId) {
  const st = ruleStatFor(ruleId)
  if (!st) return 0
  return Math.max(0, Number(st.matched_notes || 0) - Number(st.notes || 0))
}
function addProtectedPrefix(full) {
  if (!full) return
  ruleSet.value.defaults = ruleSet.value.defaults || { protected_deck_prefixes: [], keep_unmatched: true }
  const arr = ruleSet.value.defaults.protected_deck_prefixes || []
  if (!arr.includes(full)) {
    ruleSet.value.defaults.protected_deck_prefixes = [...arr, full]
    markDirty()
  }
}
function removeProtectedPrefix(p) {
  ruleSet.value.defaults = ruleSet.value.defaults || { protected_deck_prefixes: [], keep_unmatched: true }
  ruleSet.value.defaults.protected_deck_prefixes = (ruleSet.value.defaults.protected_deck_prefixes || []).filter(x => x !== p)
  markDirty()
}
function onProtectedInput(e) {
  const raw = e.target.value
  ruleSet.value.defaults = ruleSet.value.defaults || { protected_deck_prefixes: [], keep_unmatched: true }
  ruleSet.value.defaults.protected_deck_prefixes = raw.split(/[\n,，]+/).map(s => s.trim()).filter(Boolean)
  markDirty()
}
async function restoreBuiltinV3() {
  const ok = await askConfirm({
    title: '恢复内置 v3.1 精度优先校准版',
    message: '将把内置方案「精准归类 v3」重置为 v3.1 精度优先校准版（18 条规则：8 条高置信 auto 迁移 + 1 条显式保留 + 3 条启用但默认不勾选的复核规则 + 6 条默认停用规则；保护 14 个当前专题前缀，含 AI Native）。\n\n不会删除任何自建方案；当前未保存修改会被放弃。',
    confirmText: '恢复 v3.1 精度优先版',
    danger: false,
  })
  if (!ok) return
  try {
    const saved = await invoke('classify_rule_set_restore_builtin', { id: 'builtin-v3' })
    const idx = ruleSets.value.findIndex(r => r.id === saved.id)
    if (idx >= 0) ruleSets.value.splice(idx, 1, saved)
    else ruleSets.value.push(saved)
    ruleSets.value = [...ruleSets.value]
    applyRuleSet(saved)
    message.success('已恢复内置 v3.1 精度优先校准版，自建方案保持不变')
  } catch (e) {
    message.error(String(e))
  }
}

// ---------------- 规则试炼台 ----------------
function openTester() {
  showTester.value = !showTester.value
  if (showTester.value) {
    testerRes.value = null
    testerBatchRes.value = null
  }
}
function parseBatchSamples(text) {
  const samples = []
  const errors = []
  String(text || '').split(/\r?\n/).forEach((line, i) => {
    const t = line.trim()
    if (!t || t.startsWith('#')) return
    const parts = t.includes('\t') ? t.split('\t') : t.split('|')
    const [question, answer, category, tags, deck, note_type, options] = parts.map(x => String(x || '').trim())
    if (!question) { errors.push(`第 ${i + 1} 行缺少题干`); return }
    samples.push({ question, answer: answer || '', category: category || '', tags: tags || '', deck: deck || '', note_type: note_type || '', options: options || '' })
  })
  return { samples, errors }
}
async function runRuleTest(single = true) {
  if (!ruleSet.value) return
  testerBusy.value = true
  try {
    const deck_names = deckList.value.map(d => d.full)
    if (single) {
      const t = tester.value
      if (!String(t.question || '').trim()) { message.warning('请先填写题干（或主干）'); return }
      const res = await invoke('classify_rule_test', {
        req: {
          rule_set: ruleSet.value,
          samples: [{
            question: t.question, answer: t.answer, category: t.category, tags: t.tags,
            deck: t.deck, note_type: t.note_type, options: t.options,
          }],
          deck_names,
        },
      })
      testerRes.value = res?.results?.[0] ? { ...res.results[0], warnings: res.warnings || [] } : { decision: '未命中', traces: [], warnings: res?.warnings || [] }
    } else {
      const { samples, errors } = parseBatchSamples(tester.value.batchText)
      if (!samples.length) { message.warning('请粘贴批量样本（每行：题干|答案|分类|标签|当前牌组）'); return }
      const res = await invoke('classify_rule_test', { req: { rule_set: ruleSet.value, samples, deck_names } })
      const results = res?.results || []
      const hit = results.filter(r => r.winner_rule_id).length
      let move = 0
      let keep = 0
      let invalid = 0
      let miss = 0
      for (const r of results) {
        const d = String(r.decision || '')
        if (d.startsWith('move')) move += 1
        else if (d.startsWith('keep')) keep += 1
        else if (d.startsWith('invalid')) invalid += 1
        else miss += 1
      }
      testerBatchRes.value = {
        total: samples.length, matched: hit, move, keep, invalid, miss, parseErrors: errors,
        results: results.map((r, i) => ({ ...r, input: samples[i] })),
        warnings: res?.warnings || [],
      }
    }
  } catch (e) {
    message.error(String(e))
  } finally {
    testerBusy.value = false
  }
}
function testerDecisionLabel(d) {
  return d || '—'
}
function testerDecisionTone(d) {
  const x = String(d || '')
  if (x.startsWith('move')) return 'blue'
  if (x.startsWith('keep')) return 'green'
  if (x.startsWith('invalid')) return 'red'
  return 'warn'
}

// ---------------- 历史笔记 / 分类台账 ----------------
async function onReclassifyHistoryChange(checked) {
  reclassifyHistory.value = !!checked
  try {
    const saved = await invoke('classify_config_set', { config: { reclassify_history: reclassifyHistory.value } })
    reclassifyHistory.value = !!saved?.reclassify_history
    message.info(reclassifyHistory.value
      ? '已开启：重新分类历史笔记（忽略规则台账重评；保护牌组与手动锁定仍会跳过）'
      : '已关闭：已明确分类的笔记按分类台账默认跳过')
  } catch (e) {
    message.error(String(e))
  }
}
async function snapshotBaseline() {
  const ok = await askConfirm({
    title: '将当前位置全部锁定为人工确认',
    message: '将读取当前 Anki 集合（临时快照，不改任何笔记），把所有有卡笔记此刻所在的牌组写成「手动确认」并锁定（会覆盖旧台账）。\n\n之后扫描时这些笔记始终跳过（即使开启「重新分类历史笔记」也不重评）；用于冻结存量错迁。如只需保护被手动移动的笔记，请改用「仅锁定当前手动移动笔记」。',
    confirmText: '全部锁定为人工确认',
    danger: false,
  })
  if (!ok) return
  ledgerBusy.value = true
  try {
    const st = await invoke('classify_ledger_snapshot_baseline')
    ledgerStats.value = st
    if (showLedgerDetail.value) await loadLedgerList(1)
    message.success(`已锁定 ${fmt(st.total)} 条笔记为人工确认`)
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}
async function lockExternal() {
  ledgerBusy.value = true
  try {
    const res = await invoke('classify_ledger_lock_external')
    if (res?.stats) ledgerStats.value = res.stats
    message.success(res.affected ? `已锁定 ${fmt(res.affected)} 条当前被手动/外部移动的笔记` : '没有检测到需要锁定的外部移动笔记')
    if (showLedgerDetail.value) await loadLedgerList(1)
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}
async function exportLockedCsv() {
  ledgerBusy.value = true
  try {
    const path = await invoke('classify_ledger_export_locked')
    message.success(`锁定清单已导出：${path}`)
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}
async function loadLedgerList(page = 1) {
  ledgerDetailLoading.value = true
  try {
    const res = await invoke('classify_ledger_list', {
      filter: {
        page,
        page_size: 50,
        kind: ledgerFilter.value.kind || null,
        locked: ledgerFilter.value.locked_only ? true : null,
        keyword: ledgerFilter.value.keyword || null,
      },
    })
    ledgerDetail.value = res
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerDetailLoading.value = false
  }
}
function toggleLedgerDetail() {
  showLedgerDetail.value = !showLedgerDetail.value
  if (showLedgerDetail.value) loadLedgerList(1)
}
async function unlockOne(row) {
  ledgerBusy.value = true
  try {
    const res = await invoke('classify_ledger_unlock', { req: { nids: [row.nid], unlock_all: false } })
    if (res?.stats) ledgerStats.value = res.stats
    message.success(`已解锁 nid ${row.nid}（下次扫描会重新参与规则匹配）`)
    await loadLedgerList(ledgerDetail.value.page || 1)
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}
async function unlockAllLedger() {
  const ok = await askConfirm({
    title: '解锁全部台账行',
    message: '将删除全部锁定（手动确认/外部移动）记录，下次扫描所有笔记重新参与规则匹配。\n\n不会修改任何笔记或牌组。',
    confirmText: '全部解锁',
    danger: true,
  })
  if (!ok) return
  ledgerBusy.value = true
  try {
    const res = await invoke('classify_ledger_unlock', { req: { nids: [], unlock_all: true } })
    if (res?.stats) ledgerStats.value = res.stats
    message.success(`已解锁 ${fmt(res.affected)} 条台账记录`)
    await loadLedgerList(1)
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}
async function clearLedger() {
  const ok = await askConfirm({
    title: '清空分类台账与扫描缓存',
    message: '清空后不会修改任何笔记；只是让所有笔记在下次扫描时重新参与规则匹配（缓存也会清空）。',
    confirmText: '清空台账',
    danger: true,
  })
  if (!ok) return
  ledgerBusy.value = true
  try {
    await invoke('classify_ledger_clear')
    await loadLedgerStats()
    if (showLedgerDetail.value) await loadLedgerList(1)
    message.success('分类台账已清空')
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}

// ---------------- 牌组选择 ----------------
function toggleDeck(full) {
  const s = new Set(selectedDecks.value)
  if (s.has(full)) s.delete(full)
  else s.add(full)
  selectedDecks.value = s
}
function selectAllFiltered() {
  const s = new Set(selectedDecks.value)
  for (const d of filteredDecks.value) s.add(d.full)
  selectedDecks.value = s
}
function clearDecks() {
  selectedDecks.value = new Set()
}
function setScopeMode(mode) {
  if (isBusy.value || mode === scopeMode.value) return
  scopeMode.value = mode
  if (mode === 'custom' && !selectedDecks.value.size && deckList.value.length) {
    // 不默认全选，避免用户误以为只需改少量范围；保留空选提示
  }
}

// ---------------- 预览 ----------------
function initSelectionFromPreview(res) {
  selectedNids.value = new Set((res?.auto_nids || []).map(Number))
  targetOverrides.value = {}
}
async function loadAllRows(jobId) {
  if (!jobId) { allRows.value = []; return }
  allRowsLoading.value = true
  try {
    allRows.value = await invoke('classify_job_entries', { jobId })
  } catch (e) {
    allRows.value = []
    message.error(`读取确认清单失败：${e}`)
  } finally {
    allRowsLoading.value = false
  }
}
function filteredAllRows() {
  const target = (rowFilter.value.target_deck || '').trim()
  const ruleId = (rowFilter.value.rule_id || '').trim()
  const pool = (rowFilter.value.pool || '').trim()
  const kw = (rowFilter.value.keyword || '').trim().toLowerCase()
  return allRows.value.filter(r => {
    if (target && r.target_deck !== target) return false
    if (ruleId && r.rule_id !== ruleId) return false
    if (pool && r.pool !== pool) return false
    if (!kw) return true
    return [r.question, r.stem, r.category, r.current_deck, r.target_deck, r.answer_preview, r.tags, r.source_text, r.reason]
      .some(x => String(x || '').toLowerCase().includes(kw))
  })
}
function toggleRow(nid) {
  const st = new Set(selectedNids.value)
  if (st.has(nid)) st.delete(nid); else st.add(nid)
  selectedNids.value = st
}
function selectCurrentFilter() {
  const st = new Set(selectedNids.value)
  for (const r of filteredAllRows()) st.add(r.nid)
  selectedNids.value = st
}
function clearCurrentFilter() {
  const st = new Set(selectedNids.value)
  for (const r of filteredAllRows()) st.delete(r.nid)
  selectedNids.value = st
}
function selectPage() {
  const st = new Set(selectedNids.value)
  for (const r of rowPage.value.rows || []) st.add(r.nid)
  selectedNids.value = st
}
function selectAutoPool() {
  selectedNids.value = new Set((preview.value?.auto_nids || []).map(Number))
}
function clearSelection() {
  selectedNids.value = new Set()
}
function setRowTarget(row, value) {
  const ov = { ...targetOverrides.value }
  if (!value || value === row.target_deck) delete ov[row.nid]
  else ov[row.nid] = value
  targetOverrides.value = ov
}
function rowCheckState(row) {
  return selectedNids.value.has(row.nid)
}
function keepRuleForRow(row) {
  const orig = (ruleSet.value?.rules || []).find(r => r.id === row.rule_id)
  if (!orig) {
    message.warning('未找到该条明细对应的规则（可能来自旧预览），请重新扫描或手动在规则方案中新增保留规则')
    return
  }
  const draft = JSON.parse(JSON.stringify(orig))
  draft.id = `keep-${row.rule_id}-${Date.now().toString(36)}`
  draft.name = `保留：${orig.name || row.rule_name}（草稿）`
  draft.enabled = true
  draft.target_deck = '__keep__'
  draft.meta = { ...(orig.meta || {}), pool: 'auto', rationale: `由确认范围一键生成：命中「${orig.name || row.rule_name}」的此类笔记保留原位（待审阅）` }
  draft.note = `由确认范围一键生成（nid ${row.nid}）：此类保留原位，待审阅`
  const rules = [...(ruleSet.value.rules || [])]
  const idx = rules.findIndex(r => r.id === orig.id)
  rules.splice(idx >= 0 ? idx : 0, 0, draft)
  ruleSet.value.rules = rules
  markDirty()
  message.info('已生成「保留原位」草稿规则并置于原规则之前；请展开规则方案审阅并保存，随后重新扫描生效')
}
async function runPreview() {
  if (!ruleSet.value) {
    message.warning('请先选择或新建规则方案')
    return
  }
  if (effectiveDecks.value.length === 0) {
    message.warning(scopeMode.value === 'all' ? '当前没有可扫描的牌组' : '请先选择源牌组')
    return
  }
  previewing.value = true
  err.value = ''
  verifyResult.value = null
  lastRecord.value = null
  showDetail.value = false
  try {
    const res = await invoke('classify_preview', {
      req: {
        decks: effectiveDecks.value,
        include_children: effectiveIncludeChildren.value,
        rule_set: ruleSet.value,
        reclassify_history: reclassifyHistory.value,
      },
    })
    preview.value = res
    previewKeyAt.value = previewKey.value
    rowFilter.value = { target_deck: '', rule_id: '', pool: '', keyword: '' }
    initSelectionFromPreview(res)
    await Promise.all([loadRows(1), loadAllRows(res.job_id)])
    message.success(`扫描完成：扫描 ${fmt(res.scanned_notes)} 条笔记，拟迁移 ${fmt(res.to_move_notes)} 条（自动池 ${fmt(res.auto_pool_notes)} 已默认勾选，复核池 ${fmt(res.review_pool_notes)} 默认不勾选${res.auto_demoted_notes ? `，其中 ${fmt(res.auto_demoted_notes)} 条被安全护栏降级` : ''}${res.ledger_stale_rechecked_notes ? `；规则版本更新自动重评 ${fmt(res.ledger_stale_rechecked_notes)} 条` : ''}）`)
    await nextTick()
    previewRef.value?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  } catch (e) {
    err.value = String(e)
    message.error(String(e))
  } finally {
    previewing.value = false
  }
}
function primaryAction() {
  if (primaryDisabled.value) return
  if (preview.value && !previewStale.value && canExecute.value) {
    askExecute()
    return
  }
  runPreview()
}
async function loadRows(page = 1) {
  if (!preview.value?.job_id) return
  rowLoading.value = true
  try {
    const res = await invoke('classify_job_rows', {
      jobId: preview.value.job_id,
      filter: {
        page,
        page_size: 50,
        target_deck: rowFilter.value.target_deck || null,
        rule_id: rowFilter.value.rule_id || null,
        pool: rowFilter.value.pool || null,
        keyword: rowFilter.value.keyword || null,
      },
    })
    rowPage.value = res
  } catch (e) {
    message.error(String(e))
  } finally {
    rowLoading.value = false
  }
}
function resetRowFilter() {
  rowFilter.value = { target_deck: '', rule_id: '', pool: '', keyword: '' }
  loadRows(1)
}
function openDetailForTarget(deck) {
  rowFilter.value.target_deck = deck
  showDetail.value = true
  loadRows(1)
  nextTick(() => {
    document.getElementById('classify-detail-anchor')?.scrollIntoView({ behavior: 'smooth', block: 'start' })
  })
}
async function exportPlanCsv() {
  if (!preview.value?.job_id) return
  if (!selectedNids.value.size) { message.warning('请先在明细里勾选要导出的笔记'); return }
  try {
    const path = await invoke('classify_export_plan_approved', {
      jobId: preview.value.job_id,
      includedNids: [...selectedNids.value],
    })
    message.success(`批准子集计划已导出（${fmt(selectedNids.value.size)} 条）：${path}`)
  } catch (e) {
    message.error(String(e))
  }
}
function scrollToPreview() {
  previewRef.value?.scrollIntoView({ behavior: 'smooth', block: 'start' })
}

// ---------------- 执行 / 校验 / 回滚 ----------------
function askConfirm(opts) {
  return new Promise(resolve => {
    confirmResolve = resolve
    confirmState.value = opts
  })
}
function closeConfirm(ok) {
  confirmState.value = null
  if (confirmResolve) {
    confirmResolve(ok)
    confirmResolve = null
  }
}
function fmtBytes(n) {
  const x = Number(n || 0)
  if (x >= 1024 ** 3) return `${(x / 1024 ** 3).toFixed(2)} GB`
  if (x >= 1024 ** 2) return `${(x / 1024 ** 2).toFixed(1)} MB`
  if (x >= 1024) return `${(x / 1024).toFixed(1)} KB`
  return `${x} B`
}
async function askExecute() {
  if (!canExecute.value) return
  if (isLegacyExample.value) {
    const risk = await askConfirm({
      title: '旧版示例方案 · 高风险警告',
      message: '当前选择的是「旧版示例（历史高风险，不推荐执行）」：该方案使用旧口径（题干含选项、全文排除词等），历史上曾产生大量误迁，仅用于兼容演示。\n\n建议改用内置「精准归类 v3.1（精度优先校准）」。如仍要执行，请继续下一步确认。',
      confirmText: '我已了解风险，继续',
      danger: true,
    })
    if (!risk) return
  }
  const byTarget = approvedByTarget.value.map(t => `${t.target_deck}（${fmt(t.notes)} 条 / ${fmt(t.cards)} 卡）`).join('\n')
  askConfirm({
    title: isLegacyExample.value ? '执行旧版示例（二次确认）' : '执行已勾选的批准子集',
    message: `本次只迁移你已勾选的 ${fmt(approvedNoteCount.value)} 条笔记（${fmt(approvedCards.value)} 张卡片），目标牌组 ${approvedByTarget.value.length} 个：\n${byTarget}\n\n${approvedKeepCount.value ? `另有 ${fmt(approvedKeepCount.value)} 条已勾选但改为「保留原位」，不执行迁移。\n` : ''}${approvedReviewCount.value ? `其中复核池 ${fmt(approvedReviewCount.value)} 条（默认不勾选，你已手动选中，请确认）。\n` : ''}未勾选的 ${fmt(Math.max(0, (preview.value?.to_move_notes || 0) - approvedNoteCount.value))} 条不会被执行。\n\n执行前自动整库备份（SQLite Backup API 一致性快照）并保存卡片级快照；不动笔记正文/调度字段，不删除或改名牌组。执行后自动校验，支持按快照回滚。`,
    confirmText: isLegacyExample.value ? '仍要执行旧版示例' : '备份并执行已勾选',
    danger: isLegacyExample.value,
    kind: 'execute',
  })
}
async function onConfirmClick() {
  if (!confirmState.value) return
  const kind = confirmState.value.kind
  if (kind === 'rollback') {
    const target = confirmState.value.rollbackTarget
    closeConfirm(true)
    await doRollback(target)
    return
  }
  if (kind === 'cleanup') {
    const keep = confirmState.value.keep || 5
    closeConfirm(true)
    await doCleanup(keep)
    return
  }
  closeConfirm(true)
  if (kind === 'execute') await doExecute()
}
async function doExecute() {
  if (!preview.value?.job_id) return
  const included = [...selectedNids.value]
  const overrides = {}
  for (const [k, v] of Object.entries(targetOverrides.value)) {
    if (selectedNids.value.has(Number(k)) && v) overrides[k] = v
  }
  executing.value = true
  busyKind.value = 'execute'
  progress.value = { phase: 'preflight', done: 0, total: approvedCards.value, failed: 0, message: '准备执行已批准子集…' }
  verifyResult.value = null
  lastRollback.value = null
  try {
    const rec = await invoke('classify_execute', {
      req: {
        job_id: preview.value.job_id,
        sync_after: syncAfter.value,
        included_nids: included,
        excluded_nids: [],
        target_overrides: overrides,
      },
    })
    lastRecord.value = rec
    if (rec.status === 'success') message.success(`执行完成：${fmt(rec.done_cards)} 张卡片已迁移（批准 ${fmt(rec.approved_notes ?? approvedNoteCount.value)} 条）`)
    else if (rec.status === 'cancelled') message.warning('执行已取消，已完成部分可在运行历史中回滚')
    else message.error(rec.error || '执行未完全成功，请在运行历史中查看并处理')
    preview.value = null
    previewKeyAt.value = ''
    rowPage.value = { total: 0, page: 1, page_size: 50, rows: [] }
    allRows.value = []
    selectedNids.value = new Set()
    targetOverrides.value = {}
    showDetail.value = false
    await Promise.all([loadHistory(), loadDecks(), loadLedgerStats()])
    emit('changed')
  } catch (e) {
    err.value = String(e)
    message.error(String(e))
  } finally {
    executing.value = false
    busyKind.value = ''
  }
}
async function cancelExecute() {
  try {
    await invoke('classify_cancel')
    message.info('已请求取消，等待当前批次结束…')
  } catch (e) {
    message.error(String(e))
  }
}
async function verifyRun(runId) {
  try {
    const res = await invoke('classify_verify', { runId })
    verifyResult.value = res
    if (res.ok) message.success(res.summary)
    else message.error(res.summary)
    await loadHistory()
    return res
  } catch (e) {
    message.error(String(e))
  }
}
function askRollback(run) {
  if (run.snapshot_available === false) {
    message.error('该次运行快照缺失，不可回滚；可点「重关联」选择仍保留的备份目录')
    return
  }
  askConfirm({
    title: '回滚分类调整',
    message: `将按快照把本次运行涉及的 ${fmt(run.snapshot_cards || run.planned_cards || run.done_cards)} 张卡片移回原牌组（已完成 ${fmt(run.done_cards)} 张）。\n\n回滚前逐卡预检：只回滚当前仍在该次目标牌组的卡片；后来被手动/外部移动或已不存在的卡片会跳过并列出清单。回滚只改卡片牌组映射，不改笔记正文与调度字段，并恢复本轮写入前的台账记录。`,
    confirmText: '回滚到原牌组',
    danger: true,
    kind: 'rollback',
    rollbackTarget: run,
  })
}
async function doRollback(run) {
  rollingBack.value = true
  busyKind.value = 'rollback'
  progress.value = { phase: 'rollback', done: 0, total: run.snapshot_cards || run.planned_cards || run.done_cards, failed: 0, message: '回滚预检中…' }
  try {
    const res = await invoke('classify_rollback', { runId: run.run_id, syncAfter: false })
    lastRollback.value = { run_id: run.run_id, at: new Date().toLocaleString(), ...res }
    if (res.failed_cards === 0 && !res.error) message.success(res.summary)
    else message.error(res.error || res.summary)
    verifyResult.value = null
    await Promise.all([loadHistory(), loadLedgerStats()])
    emit('changed')
  } catch (e) {
    message.error(String(e))
  } finally {
    rollingBack.value = false
    busyKind.value = ''
  }
}
async function relinkRun(run) {
  try {
    const dir = await openDialog({ directory: true, multiple: false, title: '选择该次运行的备份目录（含 snapshot.jsonl）' })
    if (!dir) return
    const rec = await invoke('classify_history_relink', { runId: run.run_id, dir: String(dir) })
    await loadHistory()
    if (rec?.snapshot_available) message.success(`已重新关联并校验快照：${fmt(rec.snapshot_cards || 0)} 张卡片`)
    else message.warning('已保存目录，但该目录下没有有效 snapshot.jsonl（需非空且含卡片快照）')
  } catch (e) {
    message.error(String(e))
  }
}
async function askCleanup() {
  if (cleanupBusy.value) return
  cleanupBusy.value = true
  try {
    const pv = await invoke('classify_cleanup_preview', { keepRolledBack: 5 })
    if (!pv?.candidates?.length) {
      message.info(`没有可清理的已回滚旧备份（保留最近 ${pv?.keep_rolled_back ?? 5} 个；仅清理已回滚且位于 classify/ 备份根下的目录）`)
      return
    }
    const lines = pv.candidates.slice(0, 8).map(c => `• ${c.run_id}（${c.created_at || '时间未知'}，${fmtBytes(c.size_bytes)}）`).join('\n')
    const more = pv.candidates.length > 8 ? `\n… 另有 ${pv.candidates.length - 8} 个` : ''
    askConfirm({
      title: `清理已回滚旧备份（保留最近 ${pv.keep_rolled_back} 个）`,
      message: `将永久删除以下 ${pv.candidates.length} 个已回滚备份目录，释放约 ${fmtBytes(pv.reclaimable_bytes)}：\n${lines}${more}\n\n清理后这些历史将无法再回滚；仅在 ${pv.classify_root} 下且已标记「已回滚」的目录会被清理。`,
      confirmText: `删除并释放 ${fmtBytes(pv.reclaimable_bytes)}`,
      danger: true,
      kind: 'cleanup',
      keep: pv.keep_rolled_back || 5,
    })
  } catch (e) {
    message.error(String(e))
  } finally {
    cleanupBusy.value = false
  }
}
async function doCleanup(keep) {
  cleanupBusy.value = true
  try {
    const res = await invoke('classify_cleanup_run', { keepRolledBack: keep })
    if (res.errors?.length) message.warning(`已删除 ${res.removed_dirs} 个备份目录，释放 ${fmtBytes(res.freed_bytes)}；${res.errors.length} 个失败：${res.errors[0]}`)
    else message.success(`已删除 ${res.removed_dirs} 个已回滚旧备份，释放 ${fmtBytes(res.freed_bytes)}`)
    await loadHistory()
  } catch (e) {
    message.error(String(e))
  } finally {
    cleanupBusy.value = false
  }
}
async function openRunDir(path) {
  try {
    await invoke('open_backup_dir', { path })
  } catch (e) {
    message.error(String(e))
  }
}
const sourceSummary = run => {
  const arr = run.source_decks || []
  if (arr.length <= 2) return arr.join('、')
  return `${arr[0]} 等 ${arr.length} 个牌组`
}

function onKeydown(e) {
  if (e.key !== 'Escape') return
  if (confirmState.value) closeConfirm(false)
  else if (ruleEditor.value) ruleEditor.value = null
}

onMounted(async () => {
  window.addEventListener('keydown', onKeydown)
  unlisteners.push(await listen('classify-progress', e => { progress.value = e.payload }))
  await init()
})
onUnmounted(() => {
  window.removeEventListener('keydown', onKeydown)
  for (const u of unlisteners) { try { u() } catch (_) {} }
})
</script>

<template>
  <div class="classify-page">
    <!-- 流程控制台 -->
    <section class="hero glass">
      <div class="hero-glow"></div>
      <div class="hero-head">
        <div>
          <div class="eyebrow"><span class="eyebrow-dot"></span>批量重分类工作台</div>
          <h1>分类调整</h1>
          <p class="hero-sub">选好规则方案，一键扫描全部牌组；确认后自动备份、分批迁移并校验，随时可按快照回滚。</p>
        </div>
        <div class="hero-tools">
          <span class="hero-badge" :class="heroState.tone"><i></i>{{ heroState.label }}</span>
          <button class="btn small ghost" :disabled="loading || isBusy" @click="init">
            <svg class="ic" viewBox="0 0 16 16" aria-hidden="true"><path d="M13.2 6.4A5.6 5.6 0 1 0 13.5 9" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/><path d="M13.3 2.8v3.7H9.6" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>
            刷新
          </button>
        </div>
      </div>

      <div class="hero-main">
        <div class="hero-controls">
          <div class="ctrl-row">
            <label class="mini-field">
              <span>当前方案</span>
              <select class="select scheme-select" :value="currentId" :disabled="isBusy" @change="onSchemeChange($event.target.value)">
                <option v-if="!currentId" value="">（新方案 · 未保存）</option>
                <option v-for="r in ruleSets" :key="r.id" :value="r.id">{{ schemeLabel(r) }}</option>
              </select>
            </label>
            <span v-if="dirty" class="tag warn">未保存修改</span>
            <button v-if="dirty" class="btn small primary" :disabled="!ruleSet" @click="saveRuleSet">保存方案</button>
          </div>

          <div class="scope-row">
            <span class="row-label">扫描范围</span>
            <div class="segmented" role="tablist" aria-label="扫描范围">
              <button class="seg-btn" :class="{ on: scopeMode === 'all' }" :disabled="isBusy" @click="setScopeMode('all')">全部牌组</button>
              <button class="seg-btn" :class="{ on: scopeMode === 'custom' }" :disabled="isBusy" @click="setScopeMode('custom')">自选范围</button>
            </div>
            <span class="scope-desc">{{ scopeSummary }}</span>
          </div>

          <div class="scope-row">
            <span class="row-label">历史笔记</span>
            <label class="chk-inline" :title="reclassifyHistory ? '忽略规则台账重评（保护牌组与手动锁定仍跳过）' : '同版本且牌组未变的未锁定台账默认跳过；规则版本变化自动重评'">
              <input type="checkbox" :checked="reclassifyHistory" :disabled="isBusy || ledgerBusy" @change="onReclassifyHistoryChange($event.target.checked)" />
              重新分类历史笔记（忽略规则台账）
            </label>
            <span class="scope-desc">{{ reclassifyHistory ? '忽略规则台账；仍跳过保护牌组与手动锁定' : `同版本规则台账默认跳过（版本更新自动重评）· 台账 ${fmt(ledgerStats?.total || 0)} 条（手动/外部锁定 ${fmt((ledgerStats?.manual_confirmed ?? ledgerStats?.baseline ?? 0) + (ledgerStats?.manual_external || 0))}）` }}</span>
          </div>

          <div class="steps">
            <div class="step" :class="{ on: !preview && !previewing, done: !!preview || previewing }">
              <span class="step-no">1</span><span>扫描全部</span>
            </div>
            <i class="step-line" :class="{ done: !!preview || previewing }"></i>
            <div class="step" :class="{ on: !!preview && !executing, done: executing || !!lastRecord }">
              <span class="step-no">2</span><span>确认范围</span>
            </div>
            <i class="step-line" :class="{ done: executing || !!lastRecord }"></i>
            <div class="step" :class="{ on: executing, done: !!lastRecord }">
              <span class="step-no">3</span><span>执行并校验</span>
            </div>
          </div>
        </div>

        <div class="hero-cta">
          <div class="cta-status">
            <div class="cta-label">{{ heroState.label }}</div>
            <div class="cta-hint">{{ heroState.hint }}</div>
          </div>
          <div class="cta-buttons">
            <button class="btn cta-primary" :class="{ loading: primaryIcon === 'spinner' }" :disabled="primaryDisabled" :title="primaryDisabled ? heroState.hint : ''" @click="primaryAction">
              <svg v-if="primaryIcon === 'scan'" class="ic" viewBox="0 0 16 16" aria-hidden="true"><circle cx="6.8" cy="6.8" r="4.3" fill="none" stroke="currentColor" stroke-width="1.5"/><path d="M10.2 10.2 14 14" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>
              <svg v-else-if="primaryIcon === 'play'" class="ic" viewBox="0 0 16 16" aria-hidden="true"><path d="M4.2 2.8v10.4L13 8 4.2 2.8Z" fill="currentColor"/></svg>
              <span v-else class="spinner"></span>
              <span>{{ primaryLabel }}</span>
            </button>
            <button v-if="preview && !previewStale && !isBusy && canExecute" class="btn cta-secondary" @click="scrollToPreview">查看扫描结果</button>
            <button v-else-if="preview && !previewStale && !isBusy && !canExecute" class="btn cta-secondary" @click="runPreview">重新扫描</button>
          </div>
          <div class="cta-foot">只读扫描不修改笔记 · 执行前自动整库备份 · 失败或异常可回滚</div>
        </div>
      </div>
    </section>

    <div v-if="isLegacyExample" class="note warn"><span>⚠</span><span><b>当前为「旧版示例（历史高风险，不推荐执行）」：</b>使用旧匹配口径，历史样本误迁风险高；仅用于兼容演示。建议切换到内置「精准归类 v3.1（精度优先校准）」，如仍要执行会额外二次确认。</span></div>

    <div v-if="err" class="note danger"><span>✕</span><span>{{ err }}</span></div>

    <!-- 执行/回滚进度 -->
    <section v-if="busyKind" class="panel glass progress-panel">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico pulse"></span>
          <h3>{{ busyKind === 'rollback' ? '回滚进度' : '执行进度' }}</h3>
        </div>
        <span class="progress-msg">{{ progress?.message || '处理中…' }}</span>
        <div class="right">
          <button class="btn small danger" @click="cancelExecute()">取消</button>
        </div>
      </div>
      <div class="phase-steps">
        <div v-for="(p, i) in phaseList" :key="p" class="phase" :class="{ done: i < phaseIndex, on: i === phaseIndex }">
          <span class="phase-no">{{ i < phaseIndex ? '✓' : i + 1 }}</span><span>{{ p }}</span>
        </div>
      </div>
      <div class="pbar big"><i :style="{ width: progressPct + '%' }"></i></div>
      <div class="progress-meta">
        <span>已完成 {{ fmt(progress?.done) }} / {{ fmt(progress?.total) }}</span>
        <span>未完成/失败 {{ fmt(progress?.failed) }}</span>
        <b>{{ progressPct }}%</b>
      </div>
    </section>

    <!-- 扫描中骨架屏 -->
    <section v-if="previewing" class="panel glass scan-skeleton">
      <div class="sk-head"><span class="spinner dark"></span><div><b>正在只读扫描{{ scopeMode === 'all' ? '全部牌组' : '所选牌组' }}…</b><div class="muted small">会复制集合快照读取，不会修改任何笔记或卡片</div></div></div>
      <div class="sk-grid"><i></i><i></i><i></i><i></i></div>
      <div class="sk-line"></div>
      <div class="sk-line short"></div>
    </section>

    <!-- 扫描结果 -->
    <section v-if="preview && !previewing" ref="previewRef" class="panel glass result-panel">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico ok">✓</span>
          <div>
            <h3>扫描结果</h3>
            <div class="muted small">{{ preview.rule_set_name }} · {{ preview.created_at }} · Job {{ preview.job_id }}</div>
          </div>
        </div>
        <div class="right">
          <span v-if="previewStale" class="tag warn">已过期，需重新扫描</span>
          <button class="btn small" @click="exportPlanCsv">导出计划 CSV</button>
        </div>
      </div>

      <div v-if="previewStale" class="note warn stale-note"><span>⚠</span><span>规则、扫描范围或保护前缀已变更，当前结果仅作参考；请点击上方「{{ primaryLabel }}」后再执行。</span></div>
      <div v-if="deckRenames.length" class="note info"><span>ⓘ</span><span><b>已自动适配改名牌组：</b><template v-for="(rn, i) in deckRenames" :key="rn.from + '->' + rn.to"><template v-if="i">；</template>「{{ rn.from }}」→「{{ rn.to }}」（{{ rn.target_decks.length }} 个目标牌组<template v-if="rn.prefixes.length">、{{ rn.prefixes.length }} 个前缀</template>）</template>。本次扫描已按新名称生效，无需先改规则。<button class="link-btn" @click="writeBackDeckRenames">写回规则方案并重新扫描</button></span></div>
      <div v-if="missingTargets.length" class="note danger"><span>✕</span><span><b>缺失目标牌组：</b>{{ missingTargets.join('、') }}（涉及 {{ fmt(unmatchedMissingCount) }} 条笔记，未纳入迁移）。请先在 Anki 创建这些牌组，或修正规则后重新扫描；本模块不会自动新建牌组。已勾选的其他目标笔记不受影响，仍可执行。</span></div>

      <div class="kpi-grid">
        <div class="kpi">
          <div class="kpi-lb">扫描笔记</div>
          <div class="kpi-no">{{ fmt(preview.scanned_notes) }}</div>
          <div class="kpi-sub">保护跳过 {{ fmt(preview.protected_notes) }} · 手动锁定 {{ fmt(preview.manual_locked_notes) }} · 外部移动 {{ fmt(preview.external_moved_notes) }} · 规则台账跳过 {{ fmt(preview.ledger_skipped_notes) }} · 版本更新重评 {{ fmt(preview.ledger_stale_rechecked_notes || 0) }}</div>
        </div>
        <div class="kpi move">
          <div class="kpi-lb">拟迁移 / 已勾选批准</div>
          <div class="kpi-no">{{ fmt(approvedNoteCount) }}<span class="kpi-of"> / {{ fmt(preview.to_move_notes) }}</span></div>
          <div class="kpi-sub">自动池 {{ fmt(preview.auto_pool_notes) }}（默认勾选）· 复核池 {{ fmt(preview.review_pool_notes) }}（默认不勾选，护栏降级 {{ fmt(preview.auto_demoted_notes || 0) }}）· 批准 {{ fmt(approvedCards) }} 张卡</div>
        </div>
        <div class="kpi">
          <div class="kpi-lb">原位保留</div>
          <div class="kpi-no">{{ fmt(preview.kept_notes) }}</div>
          <div class="kpi-sub">规则明确保留 {{ fmt(preview.kept_by_rule_notes) }} · 同牌组 {{ fmt(preview.kept_same_deck_notes) }} · 子树不降级 {{ fmt(preview.kept_subtree_notes) }} · 未命中 {{ fmt(preview.unmatched_notes) }}</div>
        </div>
        <div class="kpi" :class="{ warnk: preview.cross_deck_notes || preview.invalid_target_notes || preview.unknown_did_notes }">
          <div class="kpi-lb">异常 / 复核口径</div>
          <div class="kpi-no">{{ fmt(preview.invalid_target_notes + preview.cross_deck_notes) }}</div>
          <div class="kpi-sub">缺失目标 {{ fmt(preview.invalid_target_notes) }} · 跨牌组多卡 {{ fmt(preview.cross_deck_notes) }}（不进自动迁移）· 无卡孤立 {{ fmt(preview.orphan_notes) }} · 未知 did 笔记 {{ fmt(preview.unknown_did_notes) }} / 卡片 {{ fmt(preview.unknown_did_cards) }}</div>
        </div>
      </div>

      <div v-for="(w, i) in extraWarnings" :key="i" class="note warn"><span>⚠</span><span>{{ w }}</span></div>

      <div v-if="preview.by_target.length || preview.by_rule.length" class="dist-grid">
        <div class="dist-card">
          <div class="sub-hd">目标牌组分布 <span class="muted small">按卡片数占比</span></div>
          <div v-if="preview.by_target.length" class="dist-list">
            <div v-for="t in preview.by_target" :key="t.target_deck" class="dist-row">
              <div class="dist-top">
                <span class="dist-name" :title="t.target_deck">{{ t.target_deck }}</span>
                <span class="dist-num">{{ fmt(t.notes) }} 笔记 · {{ fmt(t.cards) }} 卡片</span>
              </div>
              <div class="dist-bar"><i :style="{ width: pct(t.cards, preview.to_move_cards) + '%' }"></i></div>
              <button class="link-btn" @click="openDetailForTarget(t.target_deck)">看明细 →</button>
            </div>
          </div>
          <div v-else class="empty-state small">没有需要迁移的笔记</div>
        </div>
        <div class="dist-card">
          <div class="sub-hd">规则命中</div>
          <div v-if="preview.by_rule.length" class="rule-hit-list">
            <div v-for="r in preview.by_rule" :key="r.rule_id" class="rule-hit">
              <div class="rule-hit-name">{{ r.rule_name }}</div>
              <span class="tag" :class="r.target_deck === '__keep__' ? '' : 'blue'">{{ shortTarget(r.target_deck) }}</span>
              <b class="rule-hit-num">{{ fmt(r.notes) }}</b>
            </div>
          </div>
          <div v-else class="empty-state small">暂无规则命中记录</div>
        </div>
      </div>

      <!-- 确认范围：逐条勾选 / 改目标 / 保留原位 -->
      <div id="classify-detail-anchor" class="detail-block">
        <div class="detail-head">
          <button class="disclosure" :aria-expanded="showDetail" @click="showDetail = !showDetail">
            <span class="chev" :class="{ open: showDetail }">›</span>
            确认迁移范围 <span class="count-pill">{{ fmt(selectedNids.size) }} / {{ fmt(allRows.length) }} 已勾选</span>
          </button>
          <span class="muted small">默认勾选自动池（{{ fmt(preview.auto_pool_notes) }} 条），复核池 {{ fmt(preview.review_pool_notes) }} 条默认不勾选；可逐条勾选、排除、改目标，执行时只迁移已勾选的批准子集</span>
        </div>
        <div v-if="showDetail" class="detail-body">
          <div class="select-bar">
            <span class="tag blue">已勾选 {{ fmt(selectedNids.size) }} 条</span>
            <span class="tag" :class="approvedNoteCount ? 'green' : ''">批准迁移 {{ fmt(approvedNoteCount) }} 条 / {{ fmt(approvedCards) }} 卡</span>
            <span v-if="approvedKeepCount" class="tag">改为保留原位 {{ fmt(approvedKeepCount) }} 条</span>
            <span v-if="approvedReviewCount" class="tag warn">含复核池 {{ fmt(approvedReviewCount) }} 条</span>
            <span class="muted small">自动 {{ fmt(approvedAutoCount) }} · 复核 {{ fmt(approvedReviewCount) }} · 目标 {{ approvedByTarget.length }} 个</span>
            <span v-if="allRowsLoading" class="muted small">正在加载确认清单…</span>
          </div>
          <div class="select-actions">
            <button class="btn small" @click="selectCurrentFilter">勾选当前筛选结果</button>
            <button class="btn small" @click="clearCurrentFilter">取消当前筛选结果</button>
            <button class="btn small" @click="selectPage">全选本页</button>
            <button class="btn small" @click="selectAutoPool">重置为自动池</button>
            <button class="btn small" @click="clearSelection">清空选择</button>
            <button class="btn small" :disabled="!selectedNids.size" @click="exportPlanCsv">导出批准子集 CSV</button>
          </div>
          <div class="row-filter">
            <select class="select" v-model="rowFilter.target_deck" @change="loadRows(1)">
              <option value="">全部目标牌组</option>
              <option v-for="t in preview.by_target" :key="t.target_deck" :value="t.target_deck">{{ t.target_deck }}</option>
            </select>
            <select class="select" v-model="rowFilter.rule_id" @change="loadRows(1)">
              <option value="">全部规则</option>
              <option v-for="r in preview.by_rule" :key="r.rule_id" :value="r.rule_id">{{ r.rule_name }} ({{ r.notes }})</option>
            </select>
            <select class="select pool-select" v-model="rowFilter.pool" @change="loadRows(1)">
              <option value="">全部池</option>
              <option value="auto">自动池 auto</option>
              <option value="review">复核池 review</option>
            </select>
            <input class="input" v-model="rowFilter.keyword" placeholder="搜索题干 / 答案 / 分类 / 标签 / 来源 / 理由" @keyup.enter="loadRows(1)" />
            <button class="btn small" @click="loadRows(1)">筛选</button>
            <button class="btn small" @click="resetRowFilter">重置</button>
          </div>
          <div class="table-wrap">
            <table class="table detail-table rich-detail-table">
              <thead><tr>
                <th style="width:30px"><span class="chk-ico">✓</span></th>
                <th style="width:190px">当前牌组 → 目标（可改）</th>
                <th style="width:150px">规则 / 分池</th>
                <th style="width:150px">分类 · 标签 · 来源</th>
                <th>题干 / 答案摘要 / 命中理由与次候选</th>
                <th style="width:42px">卡</th>
                <th style="width:108px">操作</th>
              </tr></thead>
              <tbody>
                <tr v-for="row in rowPage.rows" :key="row.nid" :class="{ picked: rowCheckState(row) }">
                  <td><input type="checkbox" :checked="rowCheckState(row)" :title="row.pool === 'review' ? '复核池：默认不勾选，勾选后需人工确认' : '自动池：默认已勾选'" @change="toggleRow(row.nid)" /></td>
                  <td class="wrap-cell">
                    <div class="muted small" :title="row.current_deck">{{ row.current_deck }}</div>
                    <div class="muted small">nid {{ row.nid }}</div>
                    <select class="select target-select" :value="rowTargetValue(row)" @change="setRowTarget(row, $event.target.value)">
                      <option value="__keep__">保留原位（不迁移）</option>
                      <option v-for="d in deckList" :key="'opt-' + row.nid + '-' + d.full" :value="d.full">{{ d.full }}</option>
                    </select>
                    <div v-if="rowTargetValue(row) !== row.target_deck" class="tag warn" style="margin-top:3px">已改目标（{{ shortTarget(row.target_deck) }} → {{ shortTarget(rowTargetValue(row)) }}）</div>
                  </td>
                  <td class="wrap-cell">
                    <b>{{ row.rule_name }}</b>
                    <div class="muted small" title="启发式置信参考分（非统计概率），与最终分池一致">置信参考 {{ row.score }}</div>
                    <div>
                      <span class="tag" :class="row.pool === 'review' ? 'warn' : 'blue'">{{ row.pool === 'review' ? '复核池 review' : '自动池 auto' }}</span>
                      <span v-if="row.demoted" class="tag warn" style="margin-left:4px" title="原本配置为 auto，因弱内容条件或同优先级目标冲突被引擎安全护栏降级为默认不勾选">护栏降级</span>
                    </div>
                  </td>
                  <td class="wrap-cell">
                    <div>{{ row.category || '—' }}</div>
                    <div class="muted small">{{ row.tags || '无标签' }}</div>
                    <div class="muted small" :title="row.source_text">{{ row.source_text || row.book || '—' }}</div>
                    <div v-if="row.chapter" class="muted small">{{ row.chapter }}</div>
                  </td>
                  <td class="wrap-cell rich-cell">
                    <div class="stem-txt" :title="row.question">{{ row.stem || row.question }}</div>
                    <div v-if="row.answer_preview" class="muted small" :title="row.answer_preview">答案摘要：{{ row.answer_preview }}</div>
                    <div class="reason-txt" :title="row.reason">理由：{{ row.reason || '—' }}</div>
                    <div v-if="row.other_rules?.length" class="muted small">次候选：{{ row.other_rules.map(o => `${o.rule_name}(${o.score})`).join(' · ') }}</div>
                  </td>
                  <td>{{ row.cards }}</td>
                  <td><button class="btn small" title="复制该规则为保留原位草稿并置于原规则之前，供审阅后保存" @click="keepRuleForRow(row)">以后此类保留原位</button></td>
                </tr>
                <tr v-if="!rowPage.rows.length"><td colspan="7" class="empty">{{ rowLoading ? '加载中…' : '没有匹配的明细' }}</td></tr>
              </tbody>
            </table>
          </div>
          <div class="pager">
            <button class="btn small" :disabled="rowPage.page <= 1 || rowLoading" @click="loadRows(rowPage.page - 1)">上一页</button>
            <span class="muted small">{{ rowPage.page }} / {{ rowTotalPages }}</span>
            <button class="btn small" :disabled="rowPage.page >= rowTotalPages || rowLoading" @click="loadRows(rowPage.page + 1)">下一页</button>
            <span class="muted small">每页 50 条 · 共 {{ fmt(rowPage.total) }} 条</span>
          </div>
          <div v-if="approvedReviewRows.length" class="note warn" style="margin-top:8px"><span>⚠</span><span>已勾选中有 {{ fmt(approvedReviewRows.length) }} 条来自复核池（review），默认不勾选，需人工逐条确认后才会执行。</span></div>
        </div>
      </div>

      <!-- 跨牌组多卡复核 -->
      <div v-if="preview.cross_deck_review?.length" class="detail-block cross-deck-block">
        <div class="detail-head">
          <b class="cross-title">跨牌组多卡复核 <span class="count-pill warn-pill">{{ fmt(preview.cross_deck_review.length) }} 条</span></b>
          <span class="muted small">同一笔记的多张卡片分布在超过 1 个牌组（可能含保护牌组）：默认不进入自动迁移，不勾选、不执行，请人工逐卡确认后再处理</span>
        </div>
        <div class="table-wrap" style="margin-top:8px">
          <table class="table detail-table">
            <thead><tr><th style="width:100px">nid</th><th>卡片分布</th><th style="width:200px">建议目标</th><th>原因</th></tr></thead>
            <tbody>
              <tr v-for="c in preview.cross_deck_review" :key="c.nid">
                <td>{{ c.nid }}</td>
                <td class="wrap-cell"><div v-for="card in c.cards" :key="card.cid" class="small">卡 {{ card.cid }} → {{ card.deck || '未知牌组' }} <span v-if="card.protected" class="tag warn">保护</span><span v-else-if="!card.in_scope" class="tag">范围外</span></div></td>
                <td class="wrap-cell">{{ shortTarget(c.target_deck) }}</td>
                <td class="wrap-cell">{{ c.reason }}</td>
              </tr>
            </tbody>
          </table>
        </div>
      </div>
    </section>

    <!-- 自选范围 -->
    <section v-if="scopeMode === 'custom'" class="panel glass scope-panel">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico">▦</span>
          <div><h3>扫描范围与保护</h3><div class="muted small">已选 {{ selectedCount }} 个源牌组 · 最多可勾选任意子集</div></div>
        </div>
        <div class="right">
          <label class="chk-inline"><input type="checkbox" v-model="includeChildren" :disabled="isBusy" /> 包含子牌组</label>
          <button class="btn small" :disabled="isBusy" @click="loadDecks">同步牌组</button>
        </div>
      </div>
      <div class="scope-grid">
        <div class="deck-pick">
          <div class="pick-bar">
            <input class="input" v-model="deckQuery" placeholder="筛选牌组（完整路径关键词）" />
            <button class="btn small" @click="selectAllFiltered">全选匹配</button>
            <button class="btn small" @click="clearDecks">清空</button>
          </div>
          <div class="deck-list">
            <div v-for="d in filteredDecks" :key="d.full" class="deck-row" :class="{ on: selectedDecks.has(d.full) }" @click="toggleDeck(d.full)" :title="d.full">
              <input type="checkbox" :checked="selectedDecks.has(d.full)" @click.stop="toggleDeck(d.full)" />
              <span class="deck-nm" :style="{ paddingLeft: (d.depth * 14) + 'px' }">{{ d.name }}</span>
              <span class="deck-path">{{ d.full !== d.name ? d.full : '' }}</span>
              <span class="deck-cnt">{{ fmt(d.total) }}</span>
            </div>
            <div v-if="!filteredDecks.length" class="empty">没有匹配的牌组</div>
          </div>
          <div class="picked-chips" v-if="selectedCount">
            <span v-for="s in [...selectedDecks]" :key="s" class="chip" @click="toggleDeck(s)">{{ s }} ✕</span>
          </div>
          <div v-else class="note warn" style="margin-top:8px"><span>ℹ</span><span>尚未选择源牌组，请在上方勾选；或切换回「全部牌组」。</span></div>
        </div>
        <div class="protect-box">
          <div class="field"><span>保护牌组前缀（每行一个，这些牌组内的笔记不迁移）</span>
            <textarea class="textarea" rows="5" :value="protectedPrefixes.join('\n')" @input="onProtectedInput" placeholder="例如：&#10;管个人::一人公司"></textarea>
          </div>
          <div class="mini-picker">
            <select class="select" @change="addProtectedPrefix($event.target.value); $event.target.value = ''">
              <option value="">从牌组树选择添加保护前缀…</option>
              <option v-for="d in deckList" :key="'pick-c-' + d.full" :value="d.full">{{ d.full }}（{{ fmt(d.total) }} 卡）</option>
            </select>
          </div>
          <div class="coverage-line"><span class="tag blue">覆盖预览</span><span>{{ protectedCoverageText }}</span></div>
          <div v-if="protectedCoverage.length" class="picked-chips">
            <span v-for="c in protectedCoverage" :key="'cov-' + c.prefix" class="chip" :class="{ miss: !c.exists }" @click="removeProtectedPrefix(c.prefix)">{{ c.prefix }} · {{ c.exists ? `${c.decks} 牌组 / ${fmt(c.cards)} 卡` : '不存在' }} ✕</span>
          </div>
          <div v-if="protectedMissing.length" class="note warn"><span>⚠</span><span>以下前缀在当前牌组树中不存在：{{ protectedMissing.map(x => x.prefix).join('、') }}（不会覆盖任何牌组，可能是拼写错误或历史前缀）</span></div>
          <div class="note tip" style="margin-top:8px"><span>ℹ</span><span>保护规则优先于所有匹配规则；保护某前缀后，该牌组及其子牌组中的笔记都不会被迁移。</span></div>
        </div>
      </div>
    </section>

    <!-- 全部牌组模式的保护设置摘要 -->
    <section v-else class="glass compact-card">
      <div class="compact-row">
        <div class="compact-left">
          <span class="mini-shield">盾</span>
          <div>
            <b>保护牌组前缀</b>
            <span class="muted small">{{ protectedPrefixes.length ? protectedPrefixes.join('、') : '未设置（全部牌组中的笔记都参与规则匹配）' }}</span>
          </div>
        </div>
        <button class="btn small ghost" @click="showProtected = !showProtected">{{ showProtected ? '收起' : '编辑保护设置' }}</button>
      </div>
      <div v-if="showProtected" class="protect-edit">
        <label class="field"><span>每行一个保护前缀；这些牌组及其子牌组内的笔记不迁移</span>
          <textarea class="textarea" rows="4" :value="protectedPrefixes.join('\n')" @input="onProtectedInput" placeholder="例如：&#10;管个人::一人公司"></textarea>
        </label>
        <div class="mini-picker">
          <select class="select" @change="addProtectedPrefix($event.target.value); $event.target.value = ''">
            <option value="">从牌组树选择添加保护前缀…</option>
            <option v-for="d in deckList" :key="'pick-a-' + d.full" :value="d.full">{{ d.full }}（{{ fmt(d.total) }} 卡）</option>
          </select>
        </div>
        <div class="coverage-line"><span class="tag blue">覆盖预览</span><span>{{ protectedCoverageText }}</span></div>
        <div v-if="protectedCoverage.length" class="picked-chips">
          <span v-for="c in protectedCoverage" :key="'cova-' + c.prefix" class="chip" :class="{ miss: !c.exists }" @click="removeProtectedPrefix(c.prefix)">{{ c.prefix }} · {{ c.exists ? `${c.decks} 牌组 / ${fmt(c.cards)} 卡` : '不存在' }} ✕</span>
        </div>
        <div v-if="protectedMissing.length" class="note warn"><span>⚠</span><span>以下前缀在当前牌组树中不存在：{{ protectedMissing.map(x => x.prefix).join('、') }}（不会覆盖任何牌组）</span></div>
        <div class="note info" style="margin-top:8px"><span>ℹ</span><span>保护规则优先于所有匹配规则；修改后扫描结果会标记为已过期，需要重新扫描。</span></div>
      </div>
    </section>

    <!-- 分类台账 v2 -->
    <section class="glass compact-card ledger-card">
      <div class="compact-row">
        <div class="compact-left">
          <span class="mini-shield ledger">账</span>
          <div>
            <b>分类台账</b>
            <span class="muted small">{{ ledgerSummary }}{{ ledgerStats?.updated_at ? ` · 最近更新 ${ledgerStats.updated_at}` : '' }}</span>
          </div>
        </div>
        <div class="ledger-actions">
          <button class="btn small ghost" :disabled="isBusy || ledgerBusy" @click="snapshotBaseline">{{ ledgerBusy ? '处理中…' : '将当前位置全部锁定为人工确认（覆盖旧台账）' }}</button>
          <button class="btn small ghost" :disabled="isBusy || ledgerBusy" title="比对实时牌组与台账记录，把台账记录之后被手动/外部移动的笔记自动标为外部移动保护并锁定" @click="lockExternal">仅锁定当前手动移动笔记</button>
          <button class="btn small ghost" :disabled="ledgerBusy" @click="exportLockedCsv">导出锁定清单</button>
          <button class="btn small ghost" @click="toggleLedgerDetail">{{ showLedgerDetail ? '收起台账' : '查看台账 / 解锁' }}</button>
          <button class="btn small ghost" :disabled="isBusy || ledgerBusy || !ledgerStats?.total" @click="clearLedger">清空台账</button>
          <button class="btn small ghost" @click="showLedger = !showLedger">{{ showLedger ? '收起' : '说明' }}</button>
        </div>
      </div>
      <div v-if="showLedger" class="protect-edit">
        <div class="note info" style="margin-top:0"><span>ℹ</span><span>「规则台账命中默认跳过」依据分类台账 v2：执行成功且校验通过后，本轮迁移的笔记（规则迁移）与规则明确保留的笔记（规则保留）自动入账；「将当前位置全部锁定为人工确认」会把当前全部有卡笔记写成手动确认并锁定（覆盖旧台账，用于冻结存量错迁）；「仅锁定当前手动移动笔记」只锁定检测到被外部移动的记录；「导出锁定清单」输出当前锁定笔记清单 CSV。台账里锁定（手动确认/外部移动保护）的笔记无论是否开启「重新分类历史笔记」都跳过；未锁定规则台账在开启「重新分类历史笔记」或规则方案版本（规则包内容哈希）变化时自动重评，避免改规则后被旧台账永久挡住；规则隐式保留（已在目标或目标子树）与跨牌组复核笔记不写入 rule_kept，只有显式 __keep__ 规则写 rule_kept。回滚某次运行会恢复该轮写入前的台账行。</span></div>
      </div>
      <div v-if="showLedgerDetail" class="ledger-detail">
        <div class="row-filter" style="margin-top:10px">
          <select class="select" v-model="ledgerFilter.kind" @change="loadLedgerList(1)">
            <option value="">全部类型</option>
            <option value="manual_confirmed">手动确认</option>
            <option value="manual_external">外部移动保护</option>
            <option value="rule_moved">规则迁移</option>
            <option value="rule_kept">规则保留</option>
          </select>
          <label class="chk-inline"><input type="checkbox" v-model="ledgerFilter.locked_only" @change="loadLedgerList(1)" /> 仅锁定</label>
          <input class="input" v-model="ledgerFilter.keyword" placeholder="搜索 nid / 牌组 / 规则 ID" @keyup.enter="loadLedgerList(1)" />
          <button class="btn small" @click="loadLedgerList(1)">查询</button>
          <button class="btn small danger-soft" :disabled="ledgerBusy || !ledgerStats?.total" @click="unlockAllLedger">全部解锁</button>
          <span class="muted small">共 {{ fmt(ledgerDetail.total) }} 条</span>
        </div>
        <div class="table-wrap">
          <table class="table detail-table">
            <thead><tr><th style="width:100px">nid</th><th style="width:220px">牌组</th><th style="width:110px">类型</th><th style="width:72px">锁定</th><th style="width:150px">规则 / 方案版本</th><th style="width:130px">运行</th><th style="width:140px">更新时间</th><th style="width:76px">操作</th></tr></thead>
            <tbody>
              <tr v-for="l in ledgerDetail.rows" :key="l.nid">
                <td>{{ l.nid }}</td>
                <td class="wrap-cell" :title="l.deck">{{ l.deck }}</td>
                <td><span class="tag" :class="l.kind === 'manual_confirmed' || l.kind === 'manual_external' ? 'blue' : (l.kind === 'rule_moved' ? 'green' : '')">{{ ledgerKindLabel(l.kind) }}</span></td>
                <td><span class="tag" :class="l.locked ? 'warn' : ''">{{ l.locked ? '🔒 锁定' : '未锁' }}</span></td>
                <td class="wrap-cell">{{ l.rule_id || '—' }}<div class="muted small">{{ l.rule_set_version || '' }}</div></td>
                <td class="wrap-cell">{{ l.run_id || '—' }}</td>
                <td>{{ l.updated_at }}</td>
                <td><button class="btn small danger-soft" :disabled="ledgerBusy || !l.locked" @click="unlockOne(l)">解锁</button></td>
              </tr>
              <tr v-if="!ledgerDetail.rows.length"><td colspan="8" class="empty">{{ ledgerDetailLoading ? '加载中…' : '没有匹配的台账记录' }}</td></tr>
            </tbody>
          </table>
        </div>
        <div class="pager">
          <button class="btn small" :disabled="ledgerDetail.page <= 1 || ledgerDetailLoading" @click="loadLedgerList(ledgerDetail.page - 1)">上一页</button>
          <span class="muted small">{{ ledgerDetail.page }} / {{ ledgerTotalPages }}</span>
          <button class="btn small" :disabled="ledgerDetail.page >= ledgerTotalPages || ledgerDetailLoading" @click="loadLedgerList(ledgerDetail.page + 1)">下一页</button>
          <span class="muted small">解锁后该笔记下次扫描会重新参与规则匹配</span>
        </div>
      </div>
    </section>

    <!-- 规则方案（折叠） -->
    <section class="panel glass rules-panel">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico">≡</span>
          <div>
            <h3>规则方案</h3>
            <div class="muted small">{{ ruleSet?.name || '未选择方案' }} · {{ (ruleSet?.rules || []).length }} 条规则（{{ activeRuleCount }} 条启用）· 保护前缀 {{ protectedPrefixes.length }} 个</div>
          </div>
        </div>
        <div class="right">
          <button class="btn small" @click="showRules = !showRules">{{ showRules ? '收起编辑' : '展开编辑' }}</button>
        </div>
      </div>

      <template v-if="showRules && ruleSet">
        <div class="scheme-grid">
          <label class="field">
            <span>方案名称</span>
            <input class="input" v-model="ruleSet.name" @input="markDirty" placeholder="例如：一人公司 v6" />
          </label>
          <label class="field">
            <span>方案说明</span>
            <input class="input" v-model="ruleSet.description" @input="markDirty" placeholder="适用范围、规则优先级说明" />
          </label>
        </div>
        <div class="rules-toolbar">
          <button class="btn small" @click="newRuleSet">新建</button>
          <button class="btn small" @click="duplicateRuleSet">复制</button>
          <button class="btn small" @click="importRuleSet">导入</button>
          <button class="btn small" :disabled="!ruleSet" @click="exportRuleSet">导出</button>
          <button class="btn small danger-soft" :disabled="!ruleSet" @click="deleteRuleSet">删除</button>
          <button class="btn small" :disabled="isBusy" title="把内置「精准归类 v3」重置为 v3.1 精度优先校准版（18 条规则，8 条 auto 迁移），不删自建方案" @click="restoreBuiltinV3">恢复内置 v3.1 精度优先版（不删自建方案）</button>
          <button class="btn small" :class="{ primary: showTester }" @click="openTester">{{ showTester ? '收起规则试炼台' : '打开规则试炼台' }}</button>
          <span class="muted small">按顺序匹配，首条命中生效；未命中默认原位保留；不把笔记上提到目标子树的上级牌组；不会自动新建牌组</span>
        </div>
        <div v-if="isLegacyExample" class="note warn"><span>⚠</span><span><b>旧版示例（历史高风险，不推荐执行）：</b>旧口径规则包仅作兼容演示；执行时需额外二次确认。建议点击「恢复内置 v3.1 精度优先版」或切换到 v3 方案。</span></div>
        <div class="rules-wrap">
          <table class="table rules-table">
            <thead>
              <tr>
                <th style="width:44px">启用</th>
                <th style="width:58px">顺序</th>
                <th style="width:120px">唯一 ID</th>
                <th style="width:160px">规则名称</th>
                <th>匹配条件</th>
                <th style="width:170px">目标牌组</th>
                <th style="width:150px">分池 / 预计量 / 重叠</th>
                <th style="width:116px">操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(r, i) in ruleSet.rules" :key="r.id || i" :class="{ off: !r.enabled }">
                <td><input type="checkbox" :checked="r.enabled" @change="toggleRule(i)" /></td>
                <td><div class="ord"><button class="btn small" :disabled="i === 0" @click="moveRule(i, -1)">↑</button><button class="btn small" :disabled="i === ruleSet.rules.length - 1" @click="moveRule(i, 1)">↓</button></div><div class="muted small">#{{ i + 1 }}</div></td>
                <td><code class="cond">{{ r.id || '—' }}</code></td>
                <td><b>{{ r.name || '(未命名)' }}</b><div v-if="r.meta?.axis" class="muted small">轴：{{ r.meta.axis }}</div><div v-if="r.note" class="muted small">{{ r.note }}</div></td>
                <td><code class="cond">{{ summarizeRule(r) }}</code></td>
                <td><span class="tag" :class="r.target_deck === '__keep__' ? '' : 'blue'">{{ shortTarget(r.target_deck) }}</span></td>
                <td>
                  <span class="tag" :class="!r.enabled ? '' : (r.meta?.pool === 'review' ? 'warn' : 'blue')">{{ !r.enabled ? '已停用（不参与扫描）' : (r.meta?.pool === 'review' ? 'review 启用·默认不勾选' : 'auto 自动池') }}</span>
                  <template v-if="ruleStatFor(r.id)">
                    <div class="muted small" style="margin-top:3px">预计拟迁 {{ fmt(ruleStatFor(r.id).notes) }} 条 · 匹配 {{ fmt(ruleStatFor(r.id).matched_notes) }} 条</div>
                    <div v-if="ruleOverlap(r.id) > 0" class="tag warn" style="margin-top:3px" :title="`该规则匹配 ${fmt(ruleStatFor(r.id).matched_notes)} 条，但首条命中胜出 ${fmt(ruleStatFor(r.id).notes)} 条，有 ${fmt(ruleOverlap(r.id))} 条被更靠前规则先命中（重叠提醒）`">重叠 +{{ fmt(ruleOverlap(r.id)) }} 被前序规则优先命中</div>
                  </template>
                  <div v-else class="muted small" style="margin-top:3px">预计量：扫描后显示</div>
                </td>
                <td>
                  <button class="btn small" @click="openRuleEditor(r, i)">编辑</button>
                  <button class="btn small danger-soft" @click="deleteRule(i)">删除</button>
                </td>
              </tr>
              <tr v-if="!ruleSet.rules.length">
                <td colspan="8" class="empty">还没有规则，点击「＋ 添加规则」开始配置。</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="rules-foot">
          <button class="btn small primary" @click="openRuleEditor()">＋ 添加规则</button>
          <span class="muted small">规则按从上到下顺序匹配；「保留原位」规则会立即终止后续匹配；正则使用 Rust regex（不支持环视/反向引用）</span>
        </div>

        <!-- 规则试炼台 -->
        <div v-if="showTester" class="tester-box">
          <div class="form-section-title">规则试炼台（即时测试器） <span>与生产同一套解析/匹配/决策；使用当前编辑中的方案（含未保存修改），不会修改任何笔记</span></div>
          <div class="tester-grid">
            <label class="field span2"><span>题干 / 问题文本（可粘贴完整字段文本，支持含选项与元信息）</span>
              <textarea class="textarea" rows="3" v-model="tester.question" placeholder="例如：Guide 知识库切片与 AI 对话消息为什么要物理分开？"></textarea>
            </label>
            <label class="field"><span>答案（可含「答案：」前缀）</span>
              <textarea class="textarea" rows="2" v-model="tester.answer" placeholder="可选"></textarea>
            </label>
            <label class="field"><span>分类字段（优先于正文里的「分类：」）</span>
              <input class="input" v-model="tester.category" placeholder="例如：RAG / 智能体" />
            </label>
            <label class="field"><span>标签（空格或逗号分隔）</span>
              <input class="input" v-model="tester.tags" placeholder="例如：AI::RAG 复习" />
            </label>
            <label class="field"><span>当前牌组完整路径</span>
              <input class="input" v-model="tester.deck" list="classify-deck-options" placeholder="例如：未分类" />
            </label>
            <label class="field"><span>笔记类型</span>
              <input class="input" v-model="tester.note_type" placeholder="例如：问答题 / Anki 问答" />
            </label>
            <label class="field"><span>选项（可选，多行或 A/B/C/D）</span>
              <input class="input" v-model="tester.options" placeholder="例如：A. xxx B. xxx" />
            </label>
          </div>
          <datalist id="classify-deck-options"><option v-for="d in deckList" :key="'dl-' + d.full" :value="d.full">{{ d.full }}</option></datalist>
          <div class="rules-foot">
            <button class="btn small primary" :disabled="testerBusy" @click="runRuleTest(true)">{{ testerBusy ? '测试中…' : '测试这条笔记' }}</button>
            <span class="muted small">输出：命中哪条规则 / 未命中原因 / 每条启用规则的命中或排除理由与排除词命中片段</span>
          </div>
          <div v-if="testerRes" class="tester-result">
            <div class="note" :class="String(testerRes.decision || '').startsWith('invalid') ? 'danger' : (testerRes.winner_rule_id ? (String(testerRes.decision || '').startsWith('keep') ? 'info' : 'ok') : 'warn')">
              <span>{{ testerRes.winner_rule_id ? '✓' : 'ℹ' }}</span>
              <span>
                <b>结论：{{ testerDecisionLabel(testerRes.decision) }}</b>
                <template v-if="testerRes.winner_rule_id"> · 命中规则 <code class="mono">{{ testerRes.winner_rule_id }}</code>（{{ testerRes.traces?.find(t => t.matched)?.rule_name || '' }}）</template>
                <template v-else> · 没有任何启用规则命中</template>
              </span>
            </div>
            <div v-for="w in (testerRes.warnings || [])" :key="w" class="note warn"><span>⚠</span><span>{{ w }}</span></div>
            <div class="table-wrap">
              <table class="table detail-table">
                <thead><tr><th style="width:130px">规则</th><th style="width:82px">分池</th><th style="width:78px">匹配</th><th style="width:78px">排除</th><th>原因 / 排除命中位置</th></tr></thead>
                <tbody>
                  <tr v-for="tr in testerRes.traces || []" :key="tr.rule_id">
                    <td><code class="mono">{{ tr.rule_id }}</code><div class="muted small">{{ tr.rule_name }}</div></td>
                    <td><span class="tag" :class="tr.pool === 'review' ? 'warn' : 'blue'">{{ tr.pool }}</span></td>
                    <td><span class="tag" :class="tr.matched ? 'green' : ''">{{ tr.matched ? '命中' : '未命中' }}</span></td>
                    <td><span class="tag" :class="tr.excluded ? 'red' : ''">{{ tr.excluded ? '被排除' : '—' }}</span></td>
                    <td class="wrap-cell">{{ tr.reason || '—' }}<div v-if="tr.exclude_hit" class="muted small">排除命中片段：<code class="mono">{{ tr.exclude_hit }}</code></div></td>
                  </tr>
                  <tr v-if="!(testerRes.traces || []).length"><td colspan="5" class="empty">没有启用规则可追踪</td></tr>
                </tbody>
              </table>
            </div>
          </div>

          <div class="tester-batch">
            <div class="form-section-title">批量正例 / 反例跑分 <span>每行一条：题干|答案|分类|标签|当前牌组|笔记类型|选项（缺少的列可留空；支持 Tab 分隔；# 开头为注释）</span></div>
            <textarea class="textarea mono" rows="4" v-model="tester.batchText" placeholder="例如：&#10;RAG 切片为什么要物理分开||RAG||AI::RAG|未分类&#10;点击事件如何上报埋点|答|埋点||未分类"></textarea>
            <div class="rules-foot">
              <button class="btn small" :disabled="testerBusy" @click="runRuleTest(false)">{{ testerBusy ? '跑分中…' : '批量跑分' }}</button>
              <span class="muted small">逐条显示胜出规则与决策，用于快速验证正例命中、反例不误伤</span>
            </div>
            <div v-if="testerBatchRes" class="tester-result">
              <div class="note info"><span>Σ</span><span>共 {{ fmt(testerBatchRes.total) }} 条 · 命中规则 {{ fmt(testerBatchRes.matched) }} 条 · 迁移 {{ fmt(testerBatchRes.move) }} 条 · 原位保留 {{ fmt(testerBatchRes.keep) }} 条 · 缺失目标 {{ fmt(testerBatchRes.invalid || 0) }} 条 · 未命中 {{ fmt(testerBatchRes.miss) }} 条</span></div>
              <div v-for="e in testerBatchRes.parseErrors || []" :key="e" class="note warn"><span>⚠</span><span>解析提示：{{ e }}</span></div>
              <div v-for="w in testerBatchRes.warnings || []" :key="w" class="note warn"><span>⚠</span><span>{{ w }}</span></div>
              <div class="table-wrap">
                <table class="table detail-table">
                  <thead><tr><th style="width:32px">#</th><th style="width:260px">输入题干</th><th style="width:130px">胜出规则</th><th style="width:160px">决策</th><th>说明 / 排除命中</th></tr></thead>
                  <tbody>
                    <tr v-for="(r, i) in testerBatchRes.results" :key="i">
                      <td>{{ i + 1 }}</td>
                      <td class="wrap-cell" :title="r.input?.question">{{ r.input?.question }}</td>
                      <td><code class="mono">{{ r.winner_rule_id || '—' }}</code></td>
                      <td><span class="tag" :class="testerDecisionTone(r.decision)">{{ testerDecisionLabel(r.decision) }}</span></td>
                      <td class="wrap-cell">
                        <template v-if="r.winner_rule_id">命中：{{ r.traces?.find(t => t.matched)?.rule_name || '' }}（{{ r.traces?.find(t => t.matched)?.reason || '' }}）</template>
                        <template v-else>未命中任何启用规则 → 原位保留<div v-for="tr in (r.traces || []).filter(t => t.excluded)" :key="tr.rule_id" class="muted small">被 {{ tr.rule_id }} 排除：{{ tr.exclude_hit || tr.reason }}</div></template>
                      </td>
                    </tr>
                  </tbody>
                </table>
              </div>
            </div>
          </div>
        </div>
      </template>
    </section>

    <!-- 最近一次结果 -->
    <section v-if="lastRecord" class="panel glass result-card">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico" :class="lastRecord.status === 'success' ? 'ok' : 'warn'">●</span>
          <div><h3>最近一次运行结果</h3><div class="muted small">{{ lastRecord.run_id }}</div></div>
        </div>
        <span class="tag" :class="statusMeta(lastRecord.status).cls">{{ statusMeta(lastRecord.status).label }}</span>
        <div class="right">
          <button class="btn small" :disabled="lastRecord.rolled_back || lastRecord.snapshot_available === false" @click="verifyRun(lastRecord.run_id)">重新校验</button>
          <button class="btn small danger-soft" :disabled="lastRecord.rolled_back || lastRecord.done_cards === 0 || lastRecord.snapshot_available === false" @click="askRollback(lastRecord)">回滚</button>
          <button class="btn small" @click="openRunDir(lastRecord.resolved_backup_dir || lastRecord.backup_dir)">打开备份目录</button>
        </div>
      </div>
      <div class="result-grid">
        <div><span class="muted">方案</span><b>{{ lastRecord.rule_set_name }}</b></div>
        <div><span class="muted">成功 / 未完成</span><b>{{ fmt(lastRecord.done_cards) }} / {{ fmt(lastRecord.failed_cards) }}</b></div>
        <div><span class="muted">自动校验</span><b :class="lastRecord.verified ? 'ok-txt' : 'bad-txt'">{{ lastRecord.verified ? '通过' : '未通过/未完成' }}</b></div>
        <div><span class="muted">执行后同步</span><b>{{ lastRecord.sync_after ? (lastRecord.sync_ok ? '成功' : '失败/未执行') : '未启用' }}</b></div>
        <div><span class="muted">回滚状态</span><b>{{ lastRecord.rolled_back ? `已回滚 ${lastRecord.rolled_back_at || ''}` : '未回滚' }}</b></div>
        <div><span class="muted">备份</span><b class="ellipsis" :title="lastRecord.resolved_backup_dir || lastRecord.backup_dir">{{ lastRecord.resolved_backup_dir || lastRecord.backup_dir }}</b></div>
        <div><span class="muted">快照健康</span><b :class="lastRecord.snapshot_available ? 'ok-txt' : 'bad-txt'">{{ lastRecord.snapshot_available ? `可用 · ${fmt(lastRecord.snapshot_cards || 0)} 卡` : '快照缺失，不可回滚' }}</b></div>
        <div><span class="muted">批准范围</span><b>{{ lastRecord.approved_notes != null ? `${fmt(lastRecord.approved_notes)} 条 / ${fmt(lastRecord.approved_cards || lastRecord.planned_cards)} 卡` : `全量 ${fmt(lastRecord.planned_notes)} 条` }}</b></div>
      </div>
      <div v-if="lastRecord.verify_summary" class="note" :class="lastRecord.verified ? 'ok' : 'danger'" style="margin-top:10px"><span>{{ lastRecord.verified ? '✓' : '✕' }}</span><span>{{ lastRecord.verify_summary }}</span></div>
      <div v-if="lastRecord.error" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ lastRecord.error }}</span></div>
      <div v-if="lastRecord.sync_error" class="note warn" style="margin-top:8px"><span>⚠</span><span>同步失败：{{ lastRecord.sync_error }}</span></div>
    </section>

    <!-- 运行历史（快照健康 / 重关联 / 清理） -->
    <section class="panel glass history-panel">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico">↺</span>
          <div><h3>运行历史</h3><div class="muted small">每次执行保留整库备份（SQLite Backup API 一致性快照）、snapshot.jsonl、plan.csv、review.csv、verify.json、result.json；缺失快照的历史会标灰并禁用校验/回滚</div></div>
        </div>
        <div class="right">
          <button class="btn small" :disabled="cleanupBusy" title="仅清理已回滚、位于 classify/ 备份根下且超出保留数量（最近 5 个）的旧备份目录" @click="askCleanup">{{ cleanupBusy ? '检查中…' : '清理已回滚旧备份' }}</button>
          <button class="btn small" @click="loadHistory">刷新</button>
        </div>
      </div>
      <div v-if="verifyResult" class="note" :class="verifyResult.ok ? 'ok' : 'danger'" style="margin-bottom:8px">
        <span>{{ verifyResult.ok ? '✓' : '✕' }}</span><span>{{ verifyResult.summary }}</span>
      </div>
      <div v-if="lastRollback" class="rollback-result">
        <div class="note" :class="lastRollback.failed_cards || lastRollback.error ? 'danger' : 'ok'">
          <span>{{ lastRollback.failed_cards || lastRollback.error ? '⚠' : '✓' }}</span>
          <span><b>回滚结果（{{ lastRollback.run_id }} · {{ lastRollback.at }}）：</b>{{ lastRollback.summary }}<template v-if="lastRollback.skipped_manual_cards || lastRollback.skipped_missing_cards"> · 跳过 {{ fmt((lastRollback.skipped_manual_cards || 0) + (lastRollback.skipped_missing_cards || 0)) }} 张（手动/外部移动 {{ fmt(lastRollback.skipped_manual_cards || 0) }} · 已不存在 {{ fmt(lastRollback.skipped_missing_cards || 0) }}）</template><template v-if="lastRollback.restored_ledger_rows"> · 恢复台账行 {{ fmt(lastRollback.restored_ledger_rows) }}</template></span>
        </div>
        <div v-if="lastRollback.skipped_items?.length" class="table-wrap">
          <table class="table detail-table">
            <thead><tr><th style="width:90px">卡片 cid</th><th style="width:100px">笔记 nid</th><th style="width:60px">原因</th><th>期望牌组</th><th>当前牌组</th></tr></thead>
            <tbody>
              <tr v-for="it in lastRollback.skipped_items" :key="it.cid">
                <td>{{ it.cid }}</td><td>{{ it.nid }}</td>
                <td><span class="tag warn">{{ it.reason === 'manual_moved' || it.reason === 'moved' ? '手动移动' : it.reason }}</span></td>
                <td class="wrap-cell">{{ it.expected_deck || '—' }}</td><td class="wrap-cell">{{ it.current_deck || '—' }}</td>
              </tr>
            </tbody>
          </table>
          <div v-if="(lastRollback.skipped_manual_cards + lastRollback.skipped_missing_cards) > lastRollback.skipped_items.length" class="muted small" style="padding:6px 8px">仅展示前 {{ lastRollback.skipped_items.length }} 条跳过记录（完整清单写入该次目录的 rollback_result.json）</div>
        </div>
      </div>
      <div v-if="historyList.length" class="table-wrap">
        <table class="table history-table">
          <thead><tr><th style="width:145px">时间</th><th>方案 / 范围</th><th style="width:135px">迁移（批准）</th><th style="width:150px">快照健康</th><th style="width:78px">状态</th><th style="width:66px">校验</th><th style="width:70px">回滚</th><th style="width:250px">操作</th></tr></thead>
          <tbody>
            <tr v-for="h in visibleHistory" :key="h.run_id">
              <td><div>{{ h.created_at }}</div><div class="muted small">{{ h.run_id }}</div></td>
              <td><b>{{ h.rule_set_name }}</b><div class="muted small">{{ sourceSummary(h) }}{{ h.include_children ? '（含子牌组）' : '（仅直属）' }}</div></td>
              <td>{{ fmt(h.done_cards) }} / {{ fmt(h.planned_cards) }} 卡<div class="muted small">{{ fmt(h.planned_notes) }} 条笔记<template v-if="h.approved_notes != null">（批准 {{ fmt(h.approved_notes) }} 条 / {{ fmt(h.approved_cards || h.planned_cards) }} 卡）</template></div></td>
              <td>
                <span v-if="h.snapshot_available" class="tag green" :title="h.resolved_backup_dir || h.backup_dir">快照可用 · {{ fmt(h.snapshot_cards || 0) }} 卡</span>
                <span v-else class="tag badge-missing" title="未找到非空 snapshot.jsonl；可点「重关联」选择仍保留的备份目录">快照缺失，不可回滚</span>
                <div class="muted small ellipsis" :title="h.resolved_backup_dir || h.backup_dir">{{ h.resolved_backup_dir || h.backup_dir }}</div>
              </td>
              <td><span class="tag" :class="statusMeta(h.status).cls">{{ statusMeta(h.status).label }}</span></td>
              <td><span class="tag" :class="h.verified === true ? 'green' : h.verified === false ? 'red' : ''">{{ h.verified === true ? '通过' : h.verified === false ? '未通过' : '—' }}</span></td>
              <td><span class="tag" :class="h.rolled_back ? 'warn' : ''">{{ h.rolled_back ? '已回滚' : '—' }}</span></td>
              <td>
                <button class="btn small" :disabled="h.rolled_back || !h.snapshot_available" :title="!h.snapshot_available ? '快照缺失，不可校验' : (h.rolled_back ? '已回滚，不能再按迁移目标校验' : '')" @click="verifyRun(h.run_id)">校验</button>
                <button class="btn small danger-soft" :disabled="h.rolled_back || h.done_cards === 0 || !h.snapshot_available" :title="!h.snapshot_available ? '快照缺失，不可回滚' : (h.rolled_back ? '已回滚' : '')" @click="askRollback(h)">回滚</button>
                <button class="btn small" :title="'打开备份目录：' + (h.resolved_backup_dir || h.backup_dir)" @click="openRunDir(h.resolved_backup_dir || h.backup_dir)">目录</button>
                <button class="btn small" :title="'选择仍保留的备份目录（含 snapshot.jsonl）重新关联本次运行'" @click="relinkRun(h)">重关联</button>
              </td>
            </tr>
          </tbody>
        </table>
        <div v-if="historyList.length > 5" class="history-foot">
          <button class="link-btn" @click="historyExpanded = !historyExpanded">{{ historyExpanded ? '收起历史' : `展开全部 ${historyList.length} 条历史` }}</button>
        </div>
      </div>
      <div v-else class="empty-state"><b>还没有运行记录</b><span>完成一次「扫描全部 → 勾选确认 → 执行已勾选」后，这里会保留备份与校验结果，可一键回滚。</span></div>
    </section>

    <!-- 吸底执行栏 -->
    <div v-if="preview && !isBusy" class="glass exec-dock">
      <div class="dock-info">
        <span class="dock-dot" :class="{ warn: previewStale || missingTargets.length || approvedMissingTargets.length }"></span>
        <div>
          <b v-if="!previewStale">已勾选批准 {{ fmt(approvedNoteCount) }} 条 / {{ fmt(approvedCards) }} 张卡片<template v-if="approvedKeepCount">（另 {{ fmt(approvedKeepCount) }} 条改为保留原位）</template></b>
          <b v-else>规则或范围已变更</b>
          <span class="muted small">{{ previewStale ? '请重新扫描后再执行' : (approvedMissingTargets.length ? '已勾选的笔记包含缺失目标，暂不能执行' : (!approvedNoteCount ? '请在「确认迁移范围」中勾选要迁移的笔记' : (missingTargets.length ? `另有 ${fmt(unmatchedMissingCount)} 条笔记因目标牌组缺失未纳入迁移；本次只执行已勾选批准子集（${fmt(approvedNoteCount)} 条），执行前自动快照 + 整库备份并校验` : `拟迁共 ${fmt(preview.to_move_notes)} 条，只执行已勾选批准子集；执行前 SQLite Backup API 快照 + 整库备份，按目标每批 ≤200 卡迁移并自动校验`))) }}</span>
        </div>
      </div>
      <label class="chk-inline"><input type="checkbox" v-model="syncAfter" /> 成功后同步当前服务</label>
      <button class="btn" :disabled="!canPreview" @click="runPreview">重新扫描</button>
      <button class="btn primary" :disabled="!canExecute" :title="!canExecute ? heroState.hint : ''" @click="askExecute">执行已勾选（{{ fmt(approvedNoteCount) }}）</button>
    </div>

    <!-- 确认弹层 -->
    <div v-if="confirmState" class="mask" @click.self="closeConfirm(false)">
      <div class="glass modal confirm-modal" role="dialog" aria-modal="true">
        <div class="modal-hd">
          <div>
            <h3>{{ confirmState.title }}</h3>
            <div v-if="confirmState.kind === 'execute' && preview" class="muted small">请确认迁移范围与备份说明</div>
          </div>
          <button class="x" @click="closeConfirm(false)">✕</button>
        </div>
        <div class="modal-body">
          <div v-if="confirmState.kind === 'execute' && preview" class="confirm-summary">
            <div><span>批准迁移（已勾选）</span><b>{{ fmt(approvedNoteCount) }} 条笔记</b></div>
            <div><span>批准卡片</span><b>{{ fmt(approvedCards) }} 张</b></div>
            <div><span>目标牌组</span><b>{{ approvedByTarget.length }} 个</b></div>
            <div><span>未勾选不执行</span><b>{{ fmt(Math.max(0, preview.to_move_notes - approvedNoteCount)) }} 条</b></div>
            <div v-if="approvedKeepCount"><span>勾选但改为保留原位</span><b>{{ fmt(approvedKeepCount) }} 条</b></div>
            <div v-if="approvedReviewCount"><span>其中复核池（已手动勾选）</span><b>{{ fmt(approvedReviewCount) }} 条</b></div>
            <div><span>扫描范围</span><b>{{ scopeSummary }}</b></div>
          </div>
          <div class="confirm-msg" style="white-space:pre-line">{{ confirmState.message }}</div>
        </div>
        <div v-if="confirmState.kind === 'execute'" class="modal-opt">
          <label class="chk-inline"><input type="checkbox" v-model="syncAfter" /> 成功后同步当前服务（AnkiWeb / 自建同步）</label>
        </div>
        <div class="modal-ft">
          <button class="btn" @click="closeConfirm(false)">取消</button>
          <button class="btn" :class="confirmState.danger ? 'danger' : 'primary'" @click="onConfirmClick">{{ confirmState.confirmText || '确认' }}</button>
        </div>
      </div>
    </div>

    <!-- 规则编辑弹层 -->
    <div v-if="ruleEditor" class="mask" @click.self="ruleEditor = null">
      <div class="glass modal rule-modal" role="dialog" aria-modal="true">
        <div class="modal-hd">
          <div>
            <h3>{{ ruleEditor.index >= 0 ? '编辑规则' : '添加规则' }}</h3>
            <div class="muted small">同一规则内的多个条件为「且」关系；规则按顺序首条命中生效</div>
          </div>
          <button class="x" @click="ruleEditor = null">✕</button>
        </div>
        <div class="modal-body">
          <div class="form-section">
            <div class="form-section-title">基本信息</div>
            <div class="form-grid">
              <label class="field"><span>规则名称</span>
                <input class="input" v-model="ruleEditor.data.name" placeholder="例如：AI 视频 / 短剧 / 漫剧" />
              </label>
              <label class="field"><span>目标牌组（必须是已存在的牌组）</span>
                <select class="select" v-model="ruleEditor.data.target_deck">
                  <option value="__keep__">保留原位（终止后续规则）</option>
                  <option v-for="d in deckList" :key="d.full" :value="d.full">{{ d.full }}</option>
                </select>
              </label>
            </div>
          </div>

          <div class="form-section">
            <div class="form-section-title">匹配条件（schema v2 生产口径） <span>至少填写一项正向条件；排除条件不计为条件；不可仅用笔记类型作为正向条件</span></div>
            <div class="form-grid">
              <label class="field"><span>题干主干正则（去题型前缀/选项区/尾部元信息后的主干）</span>
                <input class="input mono" v-model="ruleEditor.data.match.stem_regex" placeholder="例如 (AI视频|视频生成|分镜|剪映)" />
              </label>
              <label class="field"><span>题干主干关键词任一（空格/逗号分隔，OR）</span>
                <input class="input mono" v-model="ruleEditor.stemTermsText" placeholder="例如 切片 向量库 召回" />
              </label>
              <label class="field"><span>语境词组全含（空格/逗号分隔，AND）</span>
                <input class="input mono" v-model="ruleEditor.stemContextText" placeholder="例如 知识库 切片" />
              </label>
              <label class="field"><span>分类正则（匹配「分类：xxx」的 clean_category）</span>
                <input class="input mono" v-model="ruleEditor.data.match.category_regex" placeholder="例如 ^(写作|公文|文案|小说)" />
              </label>
              <label class="field"><span>题干 + 分类正则（兼容旧口径）</span>
                <input class="input mono" v-model="ruleEditor.data.match.question_regex" placeholder="可选" />
              </label>
              <label class="field"><span>全文正则（题干主干 + 分类 + 答案）</span>
                <input class="input mono" v-model="ruleEditor.data.match.text_regex" placeholder="可选；会匹配到答案里的举例，谨慎使用" />
              </label>
              <label class="field"><span>当前所在牌组正则</span>
                <input class="input mono" v-model="ruleEditor.data.match.deck_regex" placeholder="可选；匹配当前牌组完整路径" />
              </label>
              <label class="field"><span>笔记类型正则（不能单独作为正向条件）</span>
                <input class="input mono" v-model="ruleEditor.data.match.note_type_regex" placeholder="可选；如 问答|MarginNote" />
              </label>
              <label class="field"><span>标签任一（逗号/空格分隔）</span>
                <input class="input mono" v-model="ruleEditor.tagsAnyText" placeholder="例如 管个人::一人公司, AI" />
              </label>
              <label class="field"><span>标签全部（逗号/空格分隔）</span>
                <input class="input mono" v-model="ruleEditor.tagsAllText" placeholder="需同时具备全部标签" />
              </label>
              <label class="field"><span>来源牌组前缀（每行一个，仅匹配来自这些来源前缀的笔记）</span>
                <textarea class="textarea mono" rows="2" v-model="ruleEditor.sourceDeckPrefixesText" placeholder="可选；例如 未分类&#10;待整理"></textarea>
              </label>
              <label class="field"><span>规则排除牌组前缀（每行一个，命中来源前缀则跳过本规则）</span>
                <textarea class="textarea mono" rows="2" v-model="ruleEditor.excludeDeckPrefixesText" placeholder="可选"></textarea>
              </label>
            </div>
          </div>

          <div class="form-section">
            <div class="form-section-title">排除条件 <span>任一排除条件命中则跳过本规则；排除条件不能替代正向匹配</span></div>
            <div class="form-grid">
              <label class="field"><span>排除正则</span>
                <input class="input mono" v-model="ruleEditor.data.match.exclude_regex" placeholder="可选" />
              </label>
              <label class="field"><span>排除正则作用域</span>
                <select class="select" v-model="ruleEditor.data.match.exclude_regex_scope">
                  <option value="full">全文（题干主干 + 分类 + 答案）</option>
                  <option value="stem">仅题干主干</option>
                  <option value="category">仅分类</option>
                  <option value="answer">仅答案</option>
                  <option value="options">仅选项</option>
                </select>
              </label>
              <label class="field"><span>排除题干主干正则</span>
                <input class="input mono" v-model="ruleEditor.data.match.exclude_stem_regex" placeholder="可选" />
              </label>
              <label class="field"><span>排除分类正则</span>
                <input class="input mono" v-model="ruleEditor.data.match.exclude_category_regex" placeholder="可选" />
              </label>
              <label class="field"><span>排除题干主干词（任一，空格/逗号分隔）</span>
                <input class="input mono" v-model="ruleEditor.excludeStemTermsText" placeholder="可选" />
              </label>
            </div>
          </div>

          <div class="form-section">
            <div class="form-section-title">分池与备注</div>
            <div class="form-grid">
              <label class="field"><span>规则池（是否参与扫描由左侧「启用」开关决定；pool 只决定命中后是否默认勾选）</span>
                <select class="select" v-model="ruleEditor.data.meta.pool">
                  <option value="auto">auto 自动池（参与扫描且默认勾选；仅牌组匹配或同优先级目标冲突会被护栏降级）</option>
                  <option value="review">review 复核池（启用时参与扫描，但默认不勾选，待人工确认）</option>
                </select>
              </label>
              <label class="field"><span>优先级轴（可选，如 来源轴 / 主题轴 / 保留轴）</span>
                <input class="input" v-model="ruleEditor.data.meta.axis" placeholder="例如 来源轴" />
              </label>
              <label class="field"><span>理由 / 校准说明（可选）</span>
                <input class="input" v-model="ruleEditor.data.meta.rationale" placeholder="为什么这样分层、命中什么主干信号" />
              </label>
              <label class="field"><span>规则备注（可选）</span>
                <input class="input" v-model="ruleEditor.data.note" placeholder="规则用途或优先级说明" />
              </label>
            </div>
          </div>

          <div class="note tip"><span>ℹ</span><span>分类前缀来自笔记正文里的「分类：…」或字段名为「分类」的字段（schema v2 使用去尾部元信息后的 clean_category）；同一规则内多个条件为「且」关系，需要「或」请写进同一个正则的 <code class="mono">(a|b)</code> 或使用关键词任一；正则使用 Rust regex：<code class="mono">\A</code> 锚定题干行开头、<code class="mono">(?i:…)</code> 局部忽略大小写，不支持环视/反向引用。保存后建议先用「规则试炼台」验证正例/反例。</span></div>
          <div v-if="ruleEditor.err" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ ruleEditor.err }}</span></div>
        </div>
        <div class="modal-ft">
          <button class="btn" @click="ruleEditor = null">取消</button>
          <button class="btn primary" @click="saveRuleEditor">保存规则</button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.classify-page{max-width:1380px;display:flex;flex-direction:column;gap:14px;padding-bottom:26px;position:relative}
.classify-page .muted{color:var(--text-3)}
.classify-page .small{font-size:calc(11px * var(--fs-scale, 1))}
.classify-page .ic{width:15px;height:15px;flex:none}
.classify-page .btn{display:inline-flex;align-items:center;justify-content:center;gap:5px;transition:background .16s var(--spring),box-shadow .16s var(--spring),transform .14s var(--spring),border-color .16s}
.classify-page .btn.ghost{background:rgba(255,255,255,.5)}
.classify-page .btn.danger-soft{color:#c0271e;border-color:rgba(255,69,58,.28);background:rgba(255,69,58,.06)}
.classify-page .btn.danger-soft:hover{background:rgba(255,69,58,.13)}
.classify-page .btn.primary{background:linear-gradient(135deg,#0a84ff,#0071e3);border-color:transparent}
.classify-page .btn.primary:hover{background:linear-gradient(135deg,#0078f0,#0066cc)}

/* Hero */
.hero{position:relative;overflow:hidden;padding:20px 22px 18px;border-radius:20px;background:
  radial-gradient(600px 220px at 100% 0%,rgba(10,132,255,.12),transparent 65%),
  radial-gradient(520px 220px at 0% 100%,rgba(48,209,88,.08),transparent 65%),
  rgba(255,255,255,.66)}
.hero-glow{position:absolute;width:280px;height:280px;right:-80px;top:-140px;border-radius:50%;background:radial-gradient(circle,rgba(10,132,255,.18),transparent 70%);pointer-events:none}
.hero-head{display:flex;align-items:flex-start;gap:16px;position:relative;z-index:1}
.eyebrow{display:inline-flex;align-items:center;gap:6px;font-size:calc(10.5px * var(--fs-scale, 1));font-weight:650;letter-spacing:.08em;color:#0a84ff;text-transform:uppercase;margin-bottom:4px}
.eyebrow-dot{width:6px;height:6px;border-radius:50%;background:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.15)}
.hero h1{font-size:calc(24px * var(--fs-scale, 1));font-weight:700;letter-spacing:-.6px;line-height:1.25}
.hero-sub{margin-top:5px;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2);line-height:1.6;max-width:680px}
.hero-tools{margin-left:auto;display:flex;align-items:center;gap:8px;flex-wrap:wrap;justify-content:flex-end}
.hero-badge{display:inline-flex;align-items:center;gap:5px;padding:4px 10px;border-radius:999px;font-size:calc(11px * var(--fs-scale, 1));font-weight:600;background:rgba(0,0,0,.04);color:var(--text-2);white-space:nowrap}
.hero-badge i{width:6px;height:6px;border-radius:50%;background:currentColor;opacity:.85}
.hero-badge.success{background:rgba(48,209,88,.13);color:#1c8a3e}
.hero-badge.info{background:rgba(10,132,255,.11);color:#0057c2}
.hero-badge.warn{background:rgba(255,159,10,.14);color:#a86500}
.hero-badge.danger{background:rgba(255,69,58,.12);color:#c0271e}
.hero-badge.muted{color:var(--text-3)}

.hero-main{display:grid;grid-template-columns:minmax(0,1.1fr) minmax(280px,.9fr);gap:22px;margin-top:16px;align-items:stretch;position:relative;z-index:1}
.hero-controls{display:flex;flex-direction:column;gap:11px;min-width:0}
.ctrl-row{display:flex;align-items:center;gap:8px;flex-wrap:wrap}
.mini-field{display:inline-flex;align-items:center;gap:7px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2)}
.mini-field>span{color:var(--text-3);white-space:nowrap}
.scheme-select{min-width:190px;max-width:300px;height:32px;border-radius:10px;background:rgba(255,255,255,.82);font-weight:600}
.scope-row{display:flex;align-items:center;gap:9px;flex-wrap:wrap}
.row-label{font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);white-space:nowrap}
.segmented{display:inline-flex;padding:2px;border-radius:10px;background:rgba(0,0,0,.055);gap:2px}
.seg-btn{border:0;background:transparent;padding:5px 12px;border-radius:8px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2);cursor:pointer;transition:all .15s var(--spring)}
.seg-btn:hover{color:var(--text)}
.seg-btn.on{background:#fff;color:#0057c2;font-weight:650;box-shadow:0 1px 4px rgba(0,30,80,.12)}
.seg-btn:disabled{opacity:.5;cursor:not-allowed}
.scope-desc{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);font-variant-numeric:tabular-nums}
.steps{display:flex;align-items:center;gap:8px;margin-top:2px}
.step{display:inline-flex;align-items:center;gap:6px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);white-space:nowrap;transition:color .2s}
.step-no{width:20px;height:20px;border-radius:50%;display:inline-flex;align-items:center;justify-content:center;font-size:calc(10.5px * var(--fs-scale, 1));font-weight:700;background:rgba(0,0,0,.06);color:var(--text-3);transition:all .2s var(--spring)}
.step.on{color:#0057c2;font-weight:650}
.step.on .step-no{background:#0a84ff;color:#fff;box-shadow:0 0 0 3px rgba(10,132,255,.14)}
.step.done{color:#1c8a3e}
.step.done .step-no{background:rgba(48,209,88,.16);color:#1c8a3e}
.step-line{flex:1;height:1px;background:rgba(0,0,0,.10);min-width:10px;transition:background .25s}
.step-line.done{background:rgba(48,209,88,.45)}

.hero-cta{display:flex;flex-direction:column;justify-content:center;gap:8px;padding:12px 14px;border-radius:14px;background:rgba(255,255,255,.52);border:1px solid rgba(255,255,255,.75);min-width:0}
.cta-status{min-width:0}
.cta-label{font-size:calc(12.5px * var(--fs-scale, 1));font-weight:650;color:var(--text)}
.cta-hint{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-top:2px;line-height:1.5;word-break:break-word}
.cta-buttons{display:flex;gap:8px;align-items:center;flex-wrap:wrap}
.cta-primary{height:40px;padding:0 19px;border-radius:12px;font-size:calc(13px * var(--fs-scale, 1));font-weight:650;background:linear-gradient(135deg,#0a84ff,#0071e3);border-color:transparent;color:#fff;box-shadow:0 10px 22px -10px rgba(10,132,255,.75);flex:1;min-width:150px}
.cta-primary:hover{background:linear-gradient(135deg,#0078f0,#0066cc);transform:translateY(-1px);box-shadow:0 12px 24px -10px rgba(10,132,255,.8)}
.cta-primary:active{transform:translateY(0)}
.cta-primary:disabled{opacity:.55;transform:none;box-shadow:none}
.cta-primary .ic{width:17px;height:17px}
.cta-primary.loading{cursor:wait}
.cta-secondary{height:40px;padding:0 14px;border-radius:12px;background:rgba(255,255,255,.8)}
.cta-foot{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);line-height:1.45}
.spinner{width:14px;height:14px;border-radius:50%;border:2px solid rgba(255,255,255,.4);border-top-color:#fff;animation:spin .8s linear infinite;flex:none}
.spinner.dark{border-color:rgba(10,132,255,.2);border-top-color:#0a84ff}

/* Panels */
.panel{padding:16px 18px}
.panel-head{display:flex;align-items:center;gap:10px;margin-bottom:12px}
.panel-title{display:flex;align-items:center;gap:9px;min-width:0}
.panel-title h3{font-size:calc(13.5px * var(--fs-scale, 1));font-weight:650;line-height:1.3}
.panel-title .muted{line-height:1.4}
.panel-ico{width:26px;height:26px;border-radius:9px;display:inline-flex;align-items:center;justify-content:center;font-size:calc(12px * var(--fs-scale, 1));font-weight:700;background:rgba(10,132,255,.10);color:#0a84ff;flex:none}
.panel-ico.ok{background:rgba(48,209,88,.14);color:#1c8a3e}
.panel-ico.warn{background:rgba(255,159,10,.14);color:#a86500}
.panel-ico.pulse{background:rgba(10,132,255,.12);color:#0a84ff;animation:pulse 1.5s ease-in-out infinite}
.panel-head>.right{margin-left:auto;display:flex;align-items:center;gap:7px;flex-wrap:wrap;justify-content:flex-end}

/* KPI */
.kpi-grid{display:grid;grid-template-columns:repeat(4,1fr);gap:10px;margin-bottom:12px}
.kpi{padding:13px 14px;border-radius:14px;background:rgba(255,255,255,.55);border:1px solid rgba(0,0,0,.045);min-width:0;transition:transform .16s var(--spring),box-shadow .16s var(--spring)}
.kpi:hover{transform:translateY(-1px);box-shadow:0 8px 20px -14px rgba(0,40,90,.3)}
.kpi-lb{font-size:calc(10.5px * var(--fs-scale, 1));letter-spacing:.04em;color:var(--text-3);font-weight:600}
.kpi-no{font-size:calc(27px * var(--fs-scale, 1));font-weight:700;letter-spacing:-.8px;line-height:1.25;margin-top:2px;font-variant-numeric:tabular-nums;color:var(--text)}
.kpi-sub{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);margin-top:3px;line-height:1.45}
.kpi.move{background:linear-gradient(145deg,rgba(10,132,255,.10),rgba(90,200,250,.06));border-color:rgba(10,132,255,.16)}
.kpi.move .kpi-no{color:#0a84ff}
.kpi.move .kpi-lb{color:#0057c2}

/* distribution */
.dist-grid{display:grid;grid-template-columns:minmax(0,1.15fr) minmax(0,.85fr);gap:12px;margin:12px 0}
.dist-card{border:1px solid var(--border);border-radius:13px;padding:12px 13px;background:rgba(255,255,255,.42);min-width:0}
.sub-hd{font-size:calc(12px * var(--fs-scale, 1));font-weight:650;margin-bottom:9px;display:flex;align-items:baseline;gap:8px}
.dist-list{display:flex;flex-direction:column;gap:10px;max-height:260px;overflow:auto;padding-right:2px}
.dist-row{display:grid;grid-template-columns:minmax(0,1fr) auto;gap:6px 10px;align-items:center}
.dist-top{display:flex;align-items:center;gap:8px;min-width:0}
.dist-name{font-size:calc(12px * var(--fs-scale, 1));font-weight:600;white-space:nowrap;overflow:hidden;text-overflow:ellipsis;min-width:0}
.dist-num{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);font-variant-numeric:tabular-nums;white-space:nowrap}
.dist-bar{grid-column:1 / -1;height:6px;border-radius:99px;background:rgba(0,0,0,.055);overflow:hidden}
.dist-bar i{display:block;height:100%;border-radius:99px;background:linear-gradient(90deg,#0a84ff,#5ac8fa);transition:width .5s var(--spring)}
.dist-row .link-btn{grid-column:2;grid-row:1;font-size:calc(10.5px * var(--fs-scale, 1))}
.rule-hit-list{display:flex;flex-direction:column;gap:6px;max-height:260px;overflow:auto}
.rule-hit{display:flex;align-items:center;gap:7px;padding:6px 8px;border-radius:9px;background:rgba(255,255,255,.55);min-width:0}
.rule-hit-name{flex:1;min-width:0;font-size:calc(11.5px * var(--fs-scale, 1));white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.rule-hit-num{font-size:calc(12px * var(--fs-scale, 1));font-variant-numeric:tabular-nums;white-space:nowrap}
.link-btn{border:0;background:transparent;padding:0;color:#0a84ff;font-size:calc(11px * var(--fs-scale, 1));cursor:pointer;font-weight:600}
.link-btn:hover{text-decoration:underline}

/* detail */
.detail-block{border-top:1px solid var(--border);margin-top:10px;padding-top:10px}
.detail-head{display:flex;align-items:center;gap:10px;flex-wrap:wrap;justify-content:space-between}
.disclosure{border:0;background:transparent;display:inline-flex;align-items:center;gap:5px;font-size:calc(12px * var(--fs-scale, 1));font-weight:650;color:var(--text);cursor:pointer;padding:2px 0}
.chev{display:inline-block;font-size:calc(16px * var(--fs-scale, 1));line-height:1;color:var(--text-3);transition:transform .18s var(--spring)}
.chev.open{transform:rotate(90deg)}
.count-pill{font-size:calc(10.5px * var(--fs-scale, 1));font-weight:600;color:#0057c2;background:rgba(10,132,255,.10);border-radius:99px;padding:1px 7px}
.detail-body{margin-top:10px}
.row-filter{display:flex;gap:8px;align-items:center;margin-bottom:8px;flex-wrap:wrap}
.row-filter .select{max-width:250px}
.row-filter .input{flex:1;min-width:170px}
.table-wrap{overflow-x:auto;border:1px solid var(--border);border-radius:11px;background:rgba(255,255,255,.35)}
.detail-table th,.history-table th{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);font-weight:600;padding:8px 10px;background:rgba(255,255,255,.4);white-space:nowrap}
.detail-table td,.history-table td{max-width:280px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;padding:8px 10px}
.detail-table tbody tr:hover,.history-table tbody tr:hover{background:rgba(10,132,255,.035)}
.pager{display:flex;align-items:center;gap:8px;margin-top:9px;flex-wrap:wrap}

/* protected compact */
.compact-card{padding:11px 16px}
.compact-row{display:flex;align-items:center;gap:10px;justify-content:space-between}
.compact-left{display:flex;align-items:center;gap:9px;min-width:0}
.compact-left>div{display:flex;align-items:center;gap:8px;min-width:0;flex-wrap:wrap}
.compact-left .muted{overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:min(720px,70vw)}
.mini-shield{width:24px;height:24px;border-radius:8px;display:inline-flex;align-items:center;justify-content:center;background:rgba(48,209,88,.12);color:#1c8a3e;font-size:calc(10px * var(--fs-scale, 1));font-weight:700;flex:none}
.protect-edit{margin-top:10px;padding-top:10px;border-top:1px solid var(--border)}
.mini-shield.ledger{background:rgba(10,132,255,.12);color:#0057c2}
.ledger-actions{display:flex;align-items:center;gap:6px;flex-wrap:wrap;justify-content:flex-end}
.protect-box{border:1px solid var(--border);border-radius:11px;padding:12px;background:rgba(255,255,255,.4)}
.field{display:flex;flex-direction:column;gap:4px;min-width:0}
.field>span{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.textarea{width:100%;border-radius:9px;border:1px solid rgba(0,0,0,.10);background:rgba(255,255,255,.78);padding:8px 10px;font-size:calc(12px * var(--fs-scale, 1));outline:none;resize:vertical;font-family:inherit;color:var(--text)}
.textarea:focus{border-color:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.14)}

/* custom scope */
.scope-panel .scope-grid{display:grid;grid-template-columns:minmax(0,1.15fr) minmax(0,.85fr);gap:14px}
.pick-bar{display:flex;gap:8px;align-items:center;margin-bottom:8px}
.pick-bar .input{flex:1}
.deck-list{border:1px solid var(--border);border-radius:11px;max-height:300px;overflow:auto;background:rgba(255,255,255,.55)}
.deck-row{display:flex;align-items:center;gap:8px;padding:5px 9px;font-size:calc(12px * var(--fs-scale, 1));cursor:pointer;border-bottom:1px solid rgba(0,0,0,.035)}
.deck-row:last-child{border-bottom:0}
.deck-row:hover{background:rgba(10,132,255,.06)}
.deck-row.on{background:rgba(10,132,255,.11);color:#0057c2;font-weight:600}
.deck-nm{white-space:nowrap}
.deck-path{flex:1;min-width:0;font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.deck-cnt{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);font-variant-numeric:tabular-nums}
.picked-chips{display:flex;flex-wrap:wrap;gap:6px;margin-top:8px}
.chip{font-size:calc(11px * var(--fs-scale, 1));background:rgba(10,132,255,.11);color:#0057c2;border-radius:20px;padding:3px 9px;cursor:pointer;transition:background .15s}
.chip:hover{background:rgba(255,69,58,.14);color:#c0271f}

/* rules */
.scheme-grid{display:grid;grid-template-columns:1fr 1fr;gap:10px 12px;margin-bottom:10px}
.rules-toolbar{display:flex;align-items:center;gap:7px;flex-wrap:wrap;margin-bottom:9px}
.rules-toolbar .muted{margin-left:2px}
.rules-wrap{border:1px solid var(--border);border-radius:12px;overflow:auto;background:rgba(255,255,255,.35)}
.rules-table td{padding:8px 10px;vertical-align:middle}
.rules-table th{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);font-weight:600;padding:8px 10px;background:rgba(255,255,255,.4);white-space:nowrap}
.rules-table tr.off{opacity:.48}
.cond{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-2);white-space:normal;word-break:break-all;font-family:ui-monospace,Menlo,monospace;line-height:1.5}
.ord{display:flex;gap:3px}
.ord .btn.small{padding:0 6px}
.rules-foot{display:flex;align-items:center;gap:10px;padding:10px 2px 0;flex-wrap:wrap}
.empty{padding:18px 10px;text-align:center;color:var(--text-3);font-size:calc(12px * var(--fs-scale, 1))}
.empty-state{display:flex;flex-direction:column;align-items:center;justify-content:center;gap:4px;padding:22px 12px;color:var(--text-3);font-size:calc(11.5px * var(--fs-scale, 1));text-align:center}
.empty-state b{color:var(--text-2);font-size:calc(12.5px * var(--fs-scale, 1))}
.empty-state.small{padding:14px 8px;font-size:calc(11px * var(--fs-scale, 1))}

/* progress */
.progress-panel{border-color:rgba(10,132,255,.22);background:linear-gradient(135deg,rgba(255,255,255,.72),rgba(235,245,255,.62))}
.progress-msg{font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2);min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.phase-steps{display:flex;align-items:center;gap:8px;margin-bottom:10px;flex-wrap:wrap}
.phase{display:inline-flex;align-items:center;gap:6px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);padding:4px 9px;border-radius:99px;background:rgba(255,255,255,.5)}
.phase-no{width:17px;height:17px;border-radius:50%;display:inline-flex;align-items:center;justify-content:center;font-size:calc(10px * var(--fs-scale, 1));font-weight:700;background:rgba(0,0,0,.06)}
.phase.on{color:#0057c2;font-weight:650;background:rgba(10,132,255,.10)}
.phase.on .phase-no{background:#0a84ff;color:#fff}
.phase.done{color:#1c8a3e}
.phase.done .phase-no{background:rgba(48,209,88,.18);color:#1c8a3e}
.pbar.big{height:9px;margin:4px 0}
.progress-meta{display:flex;justify-content:space-between;gap:10px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3);margin-top:7px}
.progress-meta b{color:#0057c2}

/* skeleton */
.scan-skeleton{padding:18px}
.sk-head{display:flex;align-items:center;gap:10px;margin-bottom:14px}
.sk-head b{font-size:calc(12.5px * var(--fs-scale, 1));display:block}
.sk-grid{display:grid;grid-template-columns:repeat(4,1fr);gap:10px;margin-bottom:12px}
.sk-grid i,.sk-line{display:block;border-radius:12px;background:linear-gradient(90deg,rgba(0,0,0,.045) 25%,rgba(0,0,0,.075) 37%,rgba(0,0,0,.045) 63%);background-size:400% 100%;animation:shimmer 1.4s ease infinite}
.sk-grid i{height:86px}
.sk-line{height:13px;width:100%;border-radius:7px;margin-bottom:8px}
.sk-line.short{width:62%}

/* result card */
.result-card .result-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:9px 16px;font-size:calc(12px * var(--fs-scale, 1))}
.result-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.result-grid b{font-weight:600;word-break:break-all}
.ellipsis{white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%}
.ok-txt{color:#1c8a3e}.bad-txt{color:#c0271f}
.note.ok{background:rgba(48,209,88,.10);border-color:rgba(48,209,88,.28);color:#1c8a3e}
.note.tip,.note.info{background:rgba(10,132,255,.07);color:#0b4f9e}
.note{margin-top:6px}
.result-panel .note{margin-bottom:8px}
.stale-note{margin-top:0}

/* history */
.history-foot{display:flex;justify-content:center;padding:9px;border-top:1px solid var(--border);background:rgba(255,255,255,.25)}

/* dock */
.exec-dock{position:sticky;bottom:8px;z-index:10;display:flex;align-items:center;gap:10px;padding:11px 15px;border-radius:15px;box-shadow:0 12px 34px -14px rgba(0,30,80,.45);background:rgba(255,255,255,.80);backdrop-filter:blur(26px) saturate(180%);flex-wrap:wrap}
.dock-info{flex:1;display:flex;align-items:center;gap:8px;min-width:220px}
.dock-info>div{display:flex;flex-direction:column;gap:1px;min-width:0}
.dock-info b{font-size:calc(12px * var(--fs-scale, 1))}
.dock-info .muted{overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.dock-dot{width:8px;height:8px;border-radius:50%;background:#30d158;flex:none;box-shadow:0 0 0 3px rgba(48,209,88,.15)}
.dock-dot.warn{background:#ff9f0a;box-shadow:0 0 0 3px rgba(255,159,10,.16)}
.chk-inline{display:inline-flex;align-items:center;gap:6px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2);white-space:nowrap}
.exec-dock .btn.primary{height:34px;padding:0 17px;border-radius:10px;font-weight:650}

/* modal */
.mask{position:fixed;inset:0;background:rgba(15,23,42,.36);backdrop-filter:blur(5px);z-index:100;display:flex;align-items:center;justify-content:center;padding:24px}
.modal{width:min(560px,92vw);max-height:88vh;display:flex;flex-direction:column;padding:0;overflow:hidden;border-radius:18px;background:rgba(255,255,255,.88)}
.modal.rule-modal{width:min(820px,94vw)}
.modal-hd{display:flex;align-items:flex-start;gap:10px;padding:17px 20px 12px;border-bottom:1px solid var(--border)}
.modal-hd h3{font-size:calc(15px * var(--fs-scale, 1));font-weight:650;line-height:1.35}
.modal-hd .x{margin-left:auto;border:none;background:transparent;font-size:calc(15px * var(--fs-scale, 1));color:var(--text-3);cursor:pointer;padding:2px 4px;border-radius:6px}
.modal-hd .x:hover{background:rgba(0,0,0,.06);color:var(--text)}
.modal-body{padding:14px 20px;overflow-y:auto;font-size:calc(12.5px * var(--fs-scale, 1));line-height:1.7;color:var(--text-2);display:flex;flex-direction:column;gap:10px}
.modal-opt{padding:0 20px 12px;font-size:calc(12px * var(--fs-scale, 1))}
.modal-ft{display:flex;justify-content:flex-end;gap:8px;padding:12px 20px 16px;border-top:1px solid var(--border);background:rgba(255,255,255,.45)}
.modal-ft .btn{height:32px;padding:0 15px;border-radius:9px}
.confirm-summary{display:grid;grid-template-columns:repeat(2,minmax(0,1fr));gap:8px;padding:11px;border-radius:12px;background:rgba(10,132,255,.06);border:1px solid rgba(10,132,255,.12)}
.confirm-summary>div{display:flex;flex-direction:column;gap:1px;min-width:0}
.confirm-summary span{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3)}
.confirm-summary b{font-size:calc(12px * var(--fs-scale, 1));color:var(--text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.confirm-msg{padding:2px 1px;color:var(--text-2)}
.form-section{padding:11px 12px;border:1px solid var(--border);border-radius:12px;background:rgba(255,255,255,.42)}
.form-section-title{font-size:calc(12px * var(--fs-scale, 1));font-weight:650;color:var(--text);margin-bottom:9px;display:flex;align-items:baseline;gap:8px}
.form-section-title span{font-weight:400;font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3)}
.form-grid{display:grid;grid-template-columns:1fr 1fr;gap:9px 12px}
.mono{font-family:ui-monospace,Menlo,monospace;font-size:calc(11.5px * var(--fs-scale, 1))}

/* 阶段3：确认式选择 / 试炼台 / 台账v2 / 回滚健康 */
.kpi-of{font-size:calc(15px * var(--fs-scale, 1));font-weight:600;color:var(--text-3);letter-spacing:0}
.kpi.warnk{background:linear-gradient(145deg,rgba(255,159,10,.10),rgba(255,214,102,.05));border-color:rgba(255,159,10,.22)}
.kpi.warnk .kpi-no{color:#a86500}
.tag.green{background:rgba(48,209,88,.14);color:#1c8a3e}
.tag.red{background:rgba(255,69,58,.12);color:#c0271e}
.badge-missing{background:#ececf0;color:#8e8e93;border:1px dashed #c7c7cc}
.select-bar{display:flex;align-items:center;gap:7px;flex-wrap:wrap;margin-bottom:7px}
.select-actions{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-bottom:8px}
.pool-select{max-width:130px!important}
.chk-ico{display:inline-flex;width:16px;height:16px;border-radius:5px;background:rgba(10,132,255,.12);color:#0057c2;align-items:center;justify-content:center;font-size:10px;font-weight:700}
.rich-detail-table td{white-space:normal;max-width:none;overflow:visible;vertical-align:top}
.rich-detail-table td.wrap-cell{white-space:normal;word-break:break-word}
.rich-detail-table tr.picked{background:rgba(10,132,255,.055)}
.rich-detail-table tr.picked:hover{background:rgba(10,132,255,.085)}
.target-select{width:100%;max-width:none;margin-top:3px;height:27px;padding:2px 6px;font-size:calc(11px * var(--fs-scale, 1))}
.rich-cell .stem-txt{font-weight:600;color:var(--text);line-height:1.5;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical;overflow:hidden}
.rich-cell .reason-txt{color:#0b4f9e;margin-top:2px;line-height:1.45;word-break:break-word}
.rich-cell .muted{line-height:1.45;word-break:break-word}
.cross-deck-block{border-top:1px dashed rgba(255,159,10,.4);margin-top:12px;padding-top:10px}
.cross-title{font-size:calc(12.5px * var(--fs-scale, 1));color:#7a4a00}
.warn-pill{background:rgba(255,159,10,.16);color:#a86500}
.ledger-detail{border-top:1px solid var(--border);margin-top:10px;padding-top:2px}
.coverage-line{display:flex;align-items:center;gap:7px;flex-wrap:wrap;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-2);margin-top:8px}
.mini-picker{margin-top:8px}
.mini-picker .select{width:100%;max-width:none;height:31px}
.chip.miss{background:rgba(255,159,10,.16);color:#a86500}
.tester-box{margin-top:12px;padding:12px 13px;border:1px solid rgba(10,132,255,.2);border-radius:13px;background:rgba(10,132,255,.035)}
.tester-grid{display:grid;grid-template-columns:1fr 1fr;gap:9px 12px}
.tester-grid .span2{grid-column:1 / -1}
.tester-result{margin-top:8px}
.tester-batch{margin-top:11px;padding-top:10px;border-top:1px dashed var(--border)}
.rollback-result{margin-bottom:10px}
.history-table td{white-space:normal;vertical-align:top}
.history-table td .ellipsis{max-width:160px}
.history-table .btn.small{margin:0 3px 3px 0}
@media (max-width:900px){.tester-grid{grid-template-columns:1fr}}
@keyframes spin{to{transform:rotate(360deg)}}
@keyframes shimmer{0%{background-position:100% 0}100%{background-position:0 0}}
@keyframes pulse{0%,100%{opacity:1}50%{opacity:.55}}

@media (max-width:1180px){
  .hero-main{grid-template-columns:1fr;gap:14px}
  .hero-cta{flex-direction:row;align-items:center;flex-wrap:wrap;gap:10px}
  .cta-buttons{flex:1;min-width:230px}
  .cta-primary{flex:0 1 auto}
  .cta-foot{width:100%}
  .scope-panel .scope-grid,.dist-grid{grid-template-columns:1fr}
  .kpi-grid{grid-template-columns:repeat(2,1fr)}
  .result-card .result-grid{grid-template-columns:repeat(2,minmax(0,1fr))}
}
@media (max-width:760px){
  .hero{padding:16px}
  .hero-head{flex-direction:column}
  .hero-tools{margin-left:0;justify-content:flex-start}
  .cta-buttons{flex-direction:column;align-items:stretch}
  .cta-primary,.cta-secondary{width:100%}
  .kpi-grid,.sk-grid{grid-template-columns:1fr 1fr}
  .scheme-grid,.form-grid{grid-template-columns:1fr}
  .exec-dock{align-items:stretch}
  .exec-dock .btn{flex:1}
  .result-card .result-grid{grid-template-columns:1fr}
  .steps{flex-wrap:wrap}
  .step-line{display:none}
}
@media (prefers-reduced-motion:reduce){
  .classify-page *,.classify-page *::before,.classify-page *::after{animation-duration:.001ms !important;transition-duration:.001ms !important}
}
</style>
