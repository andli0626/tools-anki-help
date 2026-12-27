<script setup>
import { ref, computed, onMounted, onUnmounted, nextTick } from 'vue'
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
const rowFilter = ref({ target_deck: '', rule_id: '', keyword: '' })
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
  if (!st || !st.total) return '台账为空（可点「记录当前分类为手动基线」，或执行一次迁移后自动记录）'
  return `台账 ${fmt(st.total)} 条 · 手动基线 ${fmt(st.baseline)} · 规则迁移 ${fmt(st.rule_moved)} · 规则保留 ${fmt(st.rule_kept)}`
})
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
  && (!preview.value.missing_targets || preview.value.missing_targets.length === 0))

const missingTargets = computed(() => preview.value?.missing_targets || [])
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
  if (preview.value && missingTargets.value.length) return { label: '存在缺失目标', tone: 'danger', hint: `请先创建目标牌组：${missingTargets.value.join('、')}` }
  if (preview.value && preview.value.to_move_notes === 0) return { label: '无需迁移', tone: 'muted', hint: '扫描完成，当前范围内没有需要迁移的笔记' }
  if (preview.value) return { label: '扫描完成', tone: 'success', hint: `拟迁移 ${fmt(preview.value.to_move_notes)} 条笔记 / ${fmt(preview.value.to_move_cards)} 张卡片，可一键执行` }
  if (!ruleSet.value || effectiveDecks.value.length === 0) return { label: '等待配置', tone: 'muted', hint: '请先选择规则方案与扫描范围' }
  return { label: '准备就绪', tone: 'muted', hint: scopeMode.value === 'all' ? '点击「一键扫描全部」只读预览，确认后再执行' : '点击扫描按钮只读预览所选范围' }
})

const primaryLabel = computed(() => {
  if (loading.value) return '正在加载…'
  if (previewing.value) return scopeMode.value === 'all' ? '正在扫描全部牌组…' : '正在扫描…'
  if (executing.value) return '正在执行…'
  if (rollingBack.value) return '正在回滚…'
  if (preview.value && previewStale.value) return scopeMode.value === 'all' ? '重新扫描全部' : '重新扫描'
  if (preview.value && canExecute.value) return '一键执行'
  if (preview.value && !canExecute.value) return '一键执行'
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
  if (!target) target = list.find(r => r.id === 'builtin-v2')
  if (!target) target = list.find(r => r.name.includes('示例')) || list[0]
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
    schema_version: 1,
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
  if (m.deck_regex) parts.push(`牌组 /${m.deck_regex}/`)
  if (m.category_regex) parts.push(`分类 /${m.category_regex}/`)
  if (m.question_regex) parts.push(`题干 /${m.question_regex}/`)
  if (m.text_regex) parts.push(`正文 /${m.text_regex}/`)
  if (m.note_type_regex) parts.push(`类型 /${m.note_type_regex}/`)
  if (m.tags_any?.length) parts.push(`标签任一：${m.tags_any.join('、')}`)
  if (m.tags_all?.length) parts.push(`标签全部：${m.tags_all.join('、')}`)
  if (m.exclude_regex) parts.push(`排除 /${m.exclude_regex}/`)
  return parts.length ? parts.join(' 且 ') : '未设置条件'
}
function openRuleEditor(rule = null, index = -1) {
  const base = rule
    ? JSON.parse(JSON.stringify(rule))
    : {
        id: `local-${Date.now()}-${Math.floor(Math.random() * 1000)}`,
        name: '',
        enabled: true,
        target_deck: '__keep__',
        match: {
          deck_regex: '', category_regex: '', question_regex: '', text_regex: '',
          exclude_regex: '', note_type_regex: '', tags_any: [], tags_all: [],
        },
        note: '',
      }
  ruleEditor.value = {
    index,
    data: base,
    tagsAnyText: (base.match?.tags_any || []).join(', '),
    tagsAllText: (base.match?.tags_all || []).join(', '),
    err: '',
  }
}
function splitTags(s) {
  return String(s || '').split(/[\s,，、]+/).map(x => x.trim()).filter(Boolean)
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
  for (const k of ['deck_regex', 'category_regex', 'question_regex', 'text_regex', 'exclude_regex', 'note_type_regex']) {
    r.match[k] = String(r.match[k] || '').trim()
  }
  const hasCond = ['deck_regex', 'category_regex', 'question_regex', 'text_regex', 'note_type_regex']
    .some(k => r.match[k]) || r.match.tags_any.length || r.match.tags_all.length
  if (!hasCond) { ed.err = '至少填写一个匹配条件（排除正则不算条件）'; return }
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
function onProtectedInput(e) {
  const raw = e.target.value
  ruleSet.value.defaults = ruleSet.value.defaults || { protected_deck_prefixes: [], keep_unmatched: true }
  ruleSet.value.defaults.protected_deck_prefixes = raw.split(/[\n,，]+/).map(s => s.trim()).filter(Boolean)
  markDirty()
}

// ---------------- 历史笔记 / 分类台账 ----------------
async function onReclassifyHistoryChange(checked) {
  reclassifyHistory.value = !!checked
  try {
    const saved = await invoke('classify_config_set', { config: { reclassify_history: reclassifyHistory.value } })
    reclassifyHistory.value = !!saved?.reclassify_history
    message.info(reclassifyHistory.value
      ? '已开启：重新分类历史笔记（忽略分类台账，范围内全部笔记重新参与匹配）'
      : '已关闭：已明确分类的笔记将按分类台账默认跳过')
  } catch (e) {
    message.error(String(e))
  }
}
async function snapshotBaseline() {
  const ok = await askConfirm({
    title: '记录当前分类为手动基线',
    message: '将读取当前 Anki 集合（临时快照，不改任何笔记），把所有有卡笔记此刻所在的牌组写入分类台账（覆盖旧台账）。\n\n之后扫描时，这些笔记只要牌组未变就会默认跳过；需要重新评估时可开启「重新分类历史笔记」。',
    confirmText: '记录基线',
    danger: false,
  })
  if (!ok) return
  ledgerBusy.value = true
  try {
    const st = await invoke('classify_ledger_snapshot_baseline')
    ledgerStats.value = st
    message.success(`已记录 ${fmt(st.total)} 条笔记为手动基线`)
  } catch (e) {
    message.error(String(e))
  } finally {
    ledgerBusy.value = false
  }
}
async function clearLedger() {
  const ok = await askConfirm({
    title: '清空分类台账',
    message: '清空后不会修改任何笔记；只是让所有笔记在下次扫描时重新参与规则匹配。',
    confirmText: '清空台账',
    danger: true,
  })
  if (!ok) return
  ledgerBusy.value = true
  try {
    await invoke('classify_ledger_clear')
    await loadLedgerStats()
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
    rowFilter.value = { target_deck: '', rule_id: '', keyword: '' }
    await loadRows(1)
    message.success(`扫描完成：扫描 ${fmt(res.scanned_notes)} 条笔记${res.ledger_skipped_notes ? `（台账跳过 ${fmt(res.ledger_skipped_notes)} 条）` : ''}，拟迁移 ${fmt(res.to_move_notes)} 条`)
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
  rowFilter.value = { target_deck: '', rule_id: '', keyword: '' }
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
  try {
    const path = await invoke('classify_export_plan', { jobId: preview.value.job_id })
    message.success(`计划已导出：${path}`)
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
function askExecute() {
  if (!canExecute.value) return
  askConfirm({
    title: '执行分类调整',
    message: `将把 ${fmt(preview.value.to_move_notes)} 条笔记（${fmt(preview.value.to_move_cards)} 张卡片）迁移到 ${preview.value.by_target.length} 个既有目标牌组。\n\n执行前会自动整库备份并保存卡片级快照；不动笔记正文/调度字段，不删除或改名牌组。执行后自动校验，支持按快照一键回滚。`,
    confirmText: '备份并执行',
    danger: false,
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
  closeConfirm(true)
  if (kind === 'execute') await doExecute()
}
async function doExecute() {
  if (!preview.value?.job_id) return
  executing.value = true
  busyKind.value = 'execute'
  progress.value = { phase: 'preflight', done: 0, total: preview.value.to_move_cards, failed: 0, message: '准备执行…' }
  verifyResult.value = null
  try {
    const rec = await invoke('classify_execute', {
      req: { job_id: preview.value.job_id, sync_after: syncAfter.value },
    })
    lastRecord.value = rec
    if (rec.status === 'success') message.success(`执行完成：${fmt(rec.done_cards)} 张卡片已迁移`)
    else if (rec.status === 'cancelled') message.warning('执行已取消，已完成部分可在运行历史中回滚')
    else message.error(rec.error || '执行未完全成功，请在运行历史中查看并处理')
    preview.value = null
    previewKeyAt.value = ''
    rowPage.value = { total: 0, page: 1, page_size: 50, rows: [] }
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
  askConfirm({
    title: '回滚分类调整',
    message: `将按快照把本次运行涉及的 ${fmt(run.planned_cards || run.done_cards)} 张卡片移回原牌组（已完成 ${fmt(run.done_cards)} 张）。\n\n回滚只改卡片牌组映射，不改笔记正文与调度字段；可在此之前先点「校验」。`,
    confirmText: '回滚到原牌组',
    danger: true,
    kind: 'rollback',
    rollbackTarget: run,
  })
}
async function doRollback(run) {
  rollingBack.value = true
  busyKind.value = 'rollback'
  progress.value = { phase: 'rollback', done: 0, total: run.planned_cards || run.done_cards, failed: 0, message: '准备回滚…' }
  try {
    const res = await invoke('classify_rollback', { runId: run.run_id, syncAfter: false })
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
                <option v-for="r in ruleSets" :key="r.id" :value="r.id">{{ r.name }}</option>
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
            <label class="chk-inline" :title="reclassifyHistory ? '忽略分类台账，范围内全部笔记重新参与匹配（较慢）' : '已明确分类且牌组未变的笔记按分类台账默认跳过（更快）'">
              <input type="checkbox" :checked="reclassifyHistory" :disabled="isBusy || ledgerBusy" @change="onReclassifyHistoryChange($event.target.checked)" />
              重新分类历史笔记（忽略台账）
            </label>
            <span class="scope-desc">{{ reclassifyHistory ? '本次范围内全部笔记重新匹配' : `已明确分类默认跳过 · 台账 ${fmt(ledgerStats?.total || 0)} 条` }}</span>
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
      <div v-if="missingTargets.length" class="note danger"><span>✕</span><span><b>缺失目标牌组：</b>{{ missingTargets.join('、') }}。请先在 Anki 创建这些牌组，或修正规则后重新扫描；本模块不会自动新建牌组。</span></div>

      <div class="kpi-grid">
        <div class="kpi">
          <div class="kpi-lb">扫描笔记</div>
          <div class="kpi-no">{{ fmt(preview.scanned_notes) }}</div>
          <div class="kpi-sub">{{ fmt(preview.scanned_cards) }} 张卡片 · 台账跳过 {{ fmt(preview.ledger_skipped_notes) }} 条</div>
        </div>
        <div class="kpi move">
          <div class="kpi-lb">拟迁移</div>
          <div class="kpi-no">{{ fmt(preview.to_move_notes) }}</div>
          <div class="kpi-sub">{{ fmt(preview.to_move_cards) }} 张卡片 · {{ preview.by_target.length }} 个目标牌组</div>
        </div>
        <div class="kpi">
          <div class="kpi-lb">原位保留</div>
          <div class="kpi-no">{{ fmt(preview.kept_notes) }}</div>
          <div class="kpi-sub">规则保留 {{ fmt(preview.kept_by_rule_notes) }} · 同牌组 {{ fmt(preview.kept_same_deck_notes) }} · 子树不降级 {{ fmt(preview.kept_subtree_notes) }} · 台账跳过 {{ fmt(preview.ledger_skipped_notes) }}</div>
        </div>
        <div class="kpi">
          <div class="kpi-lb">未命中 / 异常</div>
          <div class="kpi-no">{{ fmt(preview.unmatched_notes + preview.invalid_target_notes) }}</div>
          <div class="kpi-sub">未命中 {{ fmt(preview.unmatched_notes) }} · 缺失目标 {{ fmt(preview.invalid_target_notes) }} · 保护 {{ fmt(preview.protected_notes) }}</div>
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

      <!-- 迁移明细（折叠） -->
      <div id="classify-detail-anchor" class="detail-block">
        <div class="detail-head">
          <button class="disclosure" :aria-expanded="showDetail" @click="showDetail = !showDetail">
            <span class="chev" :class="{ open: showDetail }">›</span>
            迁移明细 <span class="count-pill">{{ fmt(rowPage.total) }} 条</span>
          </button>
          <span class="muted small">可筛选、分页查看每一条笔记的迁移目标</span>
        </div>
        <div v-if="showDetail" class="detail-body">
          <div class="row-filter">
            <select class="select" v-model="rowFilter.target_deck" @change="loadRows(1)">
              <option value="">全部目标牌组</option>
              <option v-for="t in preview.by_target" :key="t.target_deck" :value="t.target_deck">{{ t.target_deck }}</option>
            </select>
            <select class="select" v-model="rowFilter.rule_id" @change="loadRows(1)">
              <option value="">全部规则</option>
              <option v-for="r in preview.by_rule" :key="r.rule_id" :value="r.rule_id">{{ r.rule_name }} ({{ r.notes }})</option>
            </select>
            <input class="input" v-model="rowFilter.keyword" placeholder="搜索题干 / 分类 / 牌组" @keyup.enter="loadRows(1)" />
            <button class="btn small" @click="loadRows(1)">筛选</button>
            <button class="btn small" @click="resetRowFilter">重置</button>
          </div>
          <div class="table-wrap">
            <table class="table detail-table">
              <thead><tr><th style="width:120px">当前牌组</th><th style="width:140px">目标牌组</th><th style="width:140px">规则</th><th style="width:110px">分类</th><th>题干</th><th style="width:54px">卡数</th></tr></thead>
              <tbody>
                <tr v-for="row in rowPage.rows" :key="row.nid">
                  <td :title="row.current_deck">{{ row.current_deck }}</td>
                  <td :title="row.target_deck">{{ row.target_deck }}</td>
                  <td>{{ row.rule_name }}</td>
                  <td>{{ row.category || '—' }}</td>
                  <td :title="row.answer_preview">{{ row.question }}</td>
                  <td>{{ row.cards }}</td>
                </tr>
                <tr v-if="!rowPage.rows.length"><td colspan="6" class="empty">{{ rowLoading ? '加载中…' : '没有匹配的明细' }}</td></tr>
              </tbody>
            </table>
          </div>
          <div class="pager">
            <button class="btn small" :disabled="rowPage.page <= 1 || rowLoading" @click="loadRows(rowPage.page - 1)">上一页</button>
            <span class="muted small">{{ rowPage.page }} / {{ rowTotalPages }}</span>
            <button class="btn small" :disabled="rowPage.page >= rowTotalPages || rowLoading" @click="loadRows(rowPage.page + 1)">下一页</button>
            <span class="muted small">每页 50 条</span>
          </div>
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
        <div class="note info" style="margin-top:8px"><span>ℹ</span><span>保护规则优先于所有匹配规则；修改后扫描结果会标记为已过期，需要重新扫描。</span></div>
      </div>
    </section>

    <!-- 分类台账 -->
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
          <button class="btn small ghost" :disabled="isBusy || ledgerBusy" @click="snapshotBaseline">{{ ledgerBusy ? '处理中…' : '记录当前分类为手动基线' }}</button>
          <button class="btn small ghost" :disabled="isBusy || ledgerBusy || !ledgerStats?.total" @click="clearLedger">清空台账</button>
          <button class="btn small ghost" @click="showLedger = !showLedger">{{ showLedger ? '收起' : '说明' }}</button>
        </div>
      </div>
      <div v-if="showLedger" class="protect-edit">
        <div class="note info" style="margin-top:0"><span>ℹ</span><span>「已明确分类的笔记默认跳过」依据分类台账：执行成功且校验通过后，本轮迁移的笔记（记为目标牌组）与规则明确保留的笔记（保留规则 / 已在目标牌组 / 位于目标子树不降级）自动入账；也可以点「记录当前分类为手动基线」把当前全部笔记所在牌组入账。台账里记录且牌组未变的笔记，扫描时直接跳过不解析不匹配；牌组被外部改动或删除的笔记会自动重新参与匹配。需要重新评估历史笔记时，勾选上方「重新分类历史笔记（忽略台账）」。回滚某次运行会自动清掉该次写入的台账记录（手动基线不受影响）。</span></div>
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
          <span class="muted small">按顺序匹配，首条命中生效；未命中默认原位保留；不把笔记上提到目标子树的上级牌组；不会自动新建牌组</span>
        </div>
        <div class="rules-wrap">
          <table class="table rules-table">
            <thead>
              <tr>
                <th style="width:46px">启用</th>
                <th style="width:64px">顺序</th>
                <th style="width:170px">规则名称</th>
                <th>匹配条件</th>
                <th style="width:220px">目标牌组</th>
                <th style="width:128px">操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="(r, i) in ruleSet.rules" :key="r.id || i" :class="{ off: !r.enabled }">
                <td><input type="checkbox" :checked="r.enabled" @change="toggleRule(i)" /></td>
                <td><div class="ord"><button class="btn small" :disabled="i === 0" @click="moveRule(i, -1)">↑</button><button class="btn small" :disabled="i === ruleSet.rules.length - 1" @click="moveRule(i, 1)">↓</button></div></td>
                <td><b>{{ r.name || '(未命名)' }}</b><div v-if="r.note" class="muted small">{{ r.note }}</div></td>
                <td><code class="cond">{{ summarizeRule(r) }}</code></td>
                <td><span class="tag" :class="r.target_deck === '__keep__' ? '' : 'blue'">{{ shortTarget(r.target_deck) }}</span></td>
                <td>
                  <button class="btn small" @click="openRuleEditor(r, i)">编辑</button>
                  <button class="btn small danger-soft" @click="deleteRule(i)">删除</button>
                </td>
              </tr>
              <tr v-if="!ruleSet.rules.length">
                <td colspan="6" class="empty">还没有规则，点击「＋ 添加规则」开始配置。</td>
              </tr>
            </tbody>
          </table>
        </div>
        <div class="rules-foot">
          <button class="btn small primary" @click="openRuleEditor()">＋ 添加规则</button>
          <span class="muted small">规则按从上到下顺序匹配；「保留原位」规则会立即终止后续匹配；正则使用 Rust regex（不支持环视/反向引用）</span>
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
          <button class="btn small" :disabled="lastRecord.rolled_back" @click="verifyRun(lastRecord.run_id)">重新校验</button>
          <button class="btn small danger-soft" :disabled="lastRecord.rolled_back || lastRecord.done_cards === 0" @click="askRollback(lastRecord)">回滚</button>
          <button class="btn small" @click="openRunDir(lastRecord.backup_dir)">打开备份目录</button>
        </div>
      </div>
      <div class="result-grid">
        <div><span class="muted">方案</span><b>{{ lastRecord.rule_set_name }}</b></div>
        <div><span class="muted">成功 / 未完成</span><b>{{ fmt(lastRecord.done_cards) }} / {{ fmt(lastRecord.failed_cards) }}</b></div>
        <div><span class="muted">自动校验</span><b :class="lastRecord.verified ? 'ok-txt' : 'bad-txt'">{{ lastRecord.verified ? '通过' : '未通过/未完成' }}</b></div>
        <div><span class="muted">执行后同步</span><b>{{ lastRecord.sync_after ? (lastRecord.sync_ok ? '成功' : '失败/未执行') : '未启用' }}</b></div>
        <div><span class="muted">回滚状态</span><b>{{ lastRecord.rolled_back ? `已回滚 ${lastRecord.rolled_back_at || ''}` : '未回滚' }}</b></div>
        <div><span class="muted">备份</span><b class="ellipsis" :title="lastRecord.backup_dir">{{ lastRecord.backup_dir }}</b></div>
      </div>
      <div v-if="lastRecord.verify_summary" class="note" :class="lastRecord.verified ? 'ok' : 'danger'" style="margin-top:10px"><span>{{ lastRecord.verified ? '✓' : '✕' }}</span><span>{{ lastRecord.verify_summary }}</span></div>
      <div v-if="lastRecord.error" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ lastRecord.error }}</span></div>
      <div v-if="lastRecord.sync_error" class="note warn" style="margin-top:8px"><span>⚠</span><span>同步失败：{{ lastRecord.sync_error }}</span></div>
    </section>

    <!-- 运行历史 -->
    <section class="panel glass history-panel">
      <div class="panel-head">
        <div class="panel-title">
          <span class="panel-ico">↺</span>
          <div><h3>运行历史</h3><div class="muted small">每次执行保留整库备份、snapshot.jsonl、plan.csv、review.csv、verify.json、result.json</div></div>
        </div>
        <div class="right"><button class="btn small" @click="loadHistory">刷新</button></div>
      </div>
      <div v-if="verifyResult" class="note" :class="verifyResult.ok ? 'ok' : 'danger'" style="margin-bottom:8px">
        <span>{{ verifyResult.ok ? '✓' : '✕' }}</span><span>{{ verifyResult.summary }}</span>
      </div>
      <div v-if="historyList.length" class="table-wrap">
        <table class="table history-table">
          <thead><tr><th style="width:145px">时间</th><th>方案 / 范围</th><th style="width:120px">迁移</th><th style="width:80px">状态</th><th style="width:72px">校验</th><th style="width:72px">回滚</th><th style="width:170px">操作</th></tr></thead>
          <tbody>
            <tr v-for="h in visibleHistory" :key="h.run_id">
              <td><div>{{ h.created_at }}</div><div class="muted small">{{ h.run_id }}</div></td>
              <td><b>{{ h.rule_set_name }}</b><div class="muted small">{{ sourceSummary(h) }}{{ h.include_children ? '（含子牌组）' : '（仅直属）' }}</div></td>
              <td>{{ fmt(h.done_cards) }} / {{ fmt(h.planned_cards) }} 卡<div class="muted small">{{ fmt(h.planned_notes) }} 条笔记</div></td>
              <td><span class="tag" :class="statusMeta(h.status).cls">{{ statusMeta(h.status).label }}</span></td>
              <td><span class="tag" :class="h.verified === true ? 'green' : h.verified === false ? 'red' : ''">{{ h.verified === true ? '通过' : h.verified === false ? '未通过' : '—' }}</span></td>
              <td><span class="tag" :class="h.rolled_back ? 'warn' : ''">{{ h.rolled_back ? '已回滚' : '—' }}</span></td>
              <td>
                <button class="btn small" :disabled="h.rolled_back" :title="h.rolled_back ? '已回滚，不能再按迁移目标校验' : ''" @click="verifyRun(h.run_id)">校验</button>
                <button class="btn small danger-soft" :disabled="h.rolled_back || h.done_cards === 0" @click="askRollback(h)">回滚</button>
                <button class="btn small" @click="openRunDir(h.backup_dir)">目录</button>
              </td>
            </tr>
          </tbody>
        </table>
        <div v-if="historyList.length > 5" class="history-foot">
          <button class="link-btn" @click="historyExpanded = !historyExpanded">{{ historyExpanded ? '收起历史' : `展开全部 ${historyList.length} 条历史` }}</button>
        </div>
      </div>
      <div v-else class="empty-state"><b>还没有运行记录</b><span>完成一次「一键扫描全部 → 一键执行」后，这里会保留备份与校验结果，可一键回滚。</span></div>
    </section>

    <!-- 吸底执行栏 -->
    <div v-if="preview && !isBusy" class="glass exec-dock">
      <div class="dock-info">
        <span class="dock-dot" :class="{ warn: previewStale || missingTargets.length }"></span>
        <div>
          <b v-if="!previewStale">拟迁移 {{ fmt(preview.to_move_notes) }} 条笔记 / {{ fmt(preview.to_move_cards) }} 张卡片</b>
          <b v-else>规则或范围已变更</b>
          <span class="muted small">{{ previewStale ? '请重新扫描后再执行' : (missingTargets.length ? '存在缺失目标，暂不能执行' : '执行前自动整库备份 + 卡片快照；按目标牌组每批 ≤200 卡迁移；执行后自动校验') }}</span>
        </div>
      </div>
      <label class="chk-inline"><input type="checkbox" v-model="syncAfter" /> 成功后同步当前服务</label>
      <button class="btn" :disabled="!canPreview" @click="runPreview">重新扫描</button>
      <button class="btn primary" :disabled="!canExecute" :title="!canExecute ? heroState.hint : ''" @click="askExecute">一键执行</button>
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
            <div><span>拟迁移</span><b>{{ fmt(preview.to_move_notes) }} 条笔记</b></div>
            <div><span>卡片</span><b>{{ fmt(preview.to_move_cards) }} 张</b></div>
            <div><span>目标牌组</span><b>{{ preview.by_target.length }} 个</b></div>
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
            <div class="form-section-title">匹配条件 <span>至少填写一项；排除正则不计为条件</span></div>
            <div class="form-grid">
              <label class="field"><span>分类前缀正则（正文里的「分类：xxx」）</span>
                <input class="input mono" v-model="ruleEditor.data.match.category_regex" placeholder="例如 ^(写作|公文|文案|小说)" />
              </label>
              <label class="field"><span>题干 + 分类正则（主匹配）</span>
                <input class="input mono" v-model="ruleEditor.data.match.question_regex" placeholder="例如 (AI视频|视频生成|分镜|剪映)" />
              </label>
              <label class="field"><span>全文正则（题干 + 分类 + 正文）</span>
                <input class="input mono" v-model="ruleEditor.data.match.text_regex" placeholder="可选；会匹配到答案里的举例，谨慎使用" />
              </label>
              <label class="field"><span>当前所在牌组正则</span>
                <input class="input mono" v-model="ruleEditor.data.match.deck_regex" placeholder="可选；匹配当前牌组完整路径" />
              </label>
              <label class="field"><span>笔记类型正则</span>
                <input class="input mono" v-model="ruleEditor.data.match.note_type_regex" placeholder="可选；如 问答|MarginNote" />
              </label>
              <label class="field"><span>排除正则（命中则跳过本规则）</span>
                <input class="input mono" v-model="ruleEditor.data.match.exclude_regex" placeholder="可选" />
              </label>
              <label class="field"><span>标签任一（逗号/空格分隔）</span>
                <input class="input mono" v-model="ruleEditor.tagsAnyText" placeholder="例如 管个人::一人公司, AI" />
              </label>
              <label class="field"><span>标签全部（逗号/空格分隔）</span>
                <input class="input mono" v-model="ruleEditor.tagsAllText" placeholder="需同时具备全部标签" />
              </label>
            </div>
          </div>

          <div class="form-section">
            <div class="form-section-title">备注</div>
            <label class="field"><span>规则用途或优先级说明（可选）</span>
              <input class="input" v-model="ruleEditor.data.note" placeholder="规则用途或优先级说明" />
            </label>
          </div>

          <div class="note tip"><span>ℹ</span><span>分类前缀来自笔记正文里的「分类：…」（或字段名为「分类」的字段）；同一规则内多个条件为「且」关系，需要「或」请写进同一个正则的 <code class="mono">(a|b)</code>；正则使用 Rust regex：<code class="mono">\A</code> 锚定题干行开头、<code class="mono">(?i:…)</code> 局部忽略大小写，不支持环视/反向引用。</span></div>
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
