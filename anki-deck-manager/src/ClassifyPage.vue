<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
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

const fmt = n => Number(n || 0).toLocaleString('en-US')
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

const previewKey = computed(() => {
  if (!ruleSet.value) return ''
  return JSON.stringify({
    decks: [...selectedDecks.value].sort(),
    include_children: includeChildren.value,
    rule_set: ruleSet.value,
  })
})
const previewStale = computed(() => !!preview.value && previewKey.value !== previewKeyAt.value)
const canPreview = computed(() => !!ruleSet.value && selectedDecks.value.size > 0 && !previewing.value && !executing.value && !rollingBack.value)
const canExecute = computed(() => !!preview.value && !previewStale.value && !previewing.value && preview.value.to_move_notes > 0
  && (!preview.value.missing_targets || preview.value.missing_targets.length === 0) && !executing.value && !rollingBack.value)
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
}
async function loadHistory() {
  historyList.value = await invoke('classify_history')
}
async function init() {
  loading.value = true
  err.value = ''
  try {
    await Promise.all([loadDecks(), loadRuleSets(), loadHistory()])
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

// ---------------- 预览 ----------------
async function runPreview() {
  if (!ruleSet.value || selectedDecks.value.size === 0) {
    message.warning('请先选择源牌组')
    return
  }
  if (dirty.value && currentId.value) {
    // 未保存的改动仍按当前编辑内容预览，仅提醒
  }
  previewing.value = true
  err.value = ''
  verifyResult.value = null
  lastRecord.value = null
  try {
    const res = await invoke('classify_preview', {
      req: {
        decks: [...selectedDecks.value],
        include_children: includeChildren.value,
        rule_set: ruleSet.value,
      },
    })
    preview.value = res
    previewKeyAt.value = previewKey.value
    rowFilter.value = { target_deck: '', rule_id: '', keyword: '' }
    await loadRows(1)
    message.success(`预览完成：扫描 ${fmt(res.scanned_notes)} 条笔记，拟迁移 ${fmt(res.to_move_notes)} 条`)
  } catch (e) {
    err.value = String(e)
    message.error(String(e))
  } finally {
    previewing.value = false
  }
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
async function exportPlanCsv() {
  if (!preview.value?.job_id) return
  try {
    const path = await invoke('classify_export_plan', { jobId: preview.value.job_id })
    message.success(`计划已导出：${path}`)
  } catch (e) {
    message.error(String(e))
  }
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
  })
}
async function onConfirmClick() {
  if (!confirmState.value) return
  if (confirmState.value.kind === 'rollback') {
    const target = confirmState.value.rollbackTarget
    closeConfirm(true)
    await doRollback(target)
    return
  }
  closeConfirm(true)
  await doExecute()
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
    await Promise.all([loadHistory(), loadDecks()])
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
    await loadHistory()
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

onMounted(async () => {
  unlisteners.push(await listen('classify-progress', e => { progress.value = e.payload }))
  await init()
})
onUnmounted(() => {
  for (const u of unlisteners) { try { u() } catch (_) {} }
})
</script>

<template>
  <div class="classify-page">
    <div class="page-hd">
      <div>
        <h1>分类调整</h1>
        <div class="desc">按规则方案批量重分类笔记：只读预览 · 自动备份与卡片快照 · 分批迁移 · 校验 · 一键回滚</div>
      </div>
      <div class="right">
        <button class="btn" :disabled="loading" @click="init">刷新</button>
      </div>
    </div>

    <div v-if="err" class="note danger" style="margin-bottom:12px"><span>✕</span><span>{{ err }}</span></div>

    <!-- 1. 规则方案 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>规则方案</h3>
        <span class="desc">按顺序匹配，首条命中生效；未命中默认原位保留；不会自动新建牌组</span>
        <div class="right">
          <span v-if="dirty" class="tag warn">未保存</span>
          <button class="btn small" @click="newRuleSet">新建</button>
          <button class="btn small" @click="duplicateRuleSet">复制</button>
          <button class="btn small" @click="importRuleSet">导入</button>
          <button class="btn small" :disabled="!ruleSet" @click="exportRuleSet">导出</button>
          <button class="btn small danger" :disabled="!ruleSet" @click="deleteRuleSet">删除</button>
          <button class="btn small primary" :disabled="!ruleSet || !dirty" @click="saveRuleSet">保存方案</button>
        </div>
      </div>

      <div v-if="ruleSet" class="scheme-grid">
        <label class="field">
          <span>当前方案</span>
          <select class="select" :value="currentId" @change="onSchemeChange($event.target.value)">
            <option v-if="!currentId" value="">（新方案 · 未保存）</option>
            <option v-for="r in ruleSets" :key="r.id" :value="r.id">{{ r.name }}</option>
          </select>
        </label>
        <label class="field">
          <span>方案名称</span>
          <input class="input" v-model="ruleSet.name" @input="markDirty" placeholder="例如：一人公司 v6" />
        </label>
        <label class="field span-2">
          <span>方案说明</span>
          <input class="input" v-model="ruleSet.description" @input="markDirty" placeholder="适用范围、规则优先级说明" />
        </label>
      </div>

      <div v-if="ruleSet" class="rules-wrap">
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
                <button class="btn small danger" @click="deleteRule(i)">删除</button>
              </td>
            </tr>
            <tr v-if="!ruleSet.rules.length">
              <td colspan="6" class="empty">还没有规则，点击「添加规则」开始配置。</td>
            </tr>
          </tbody>
        </table>
        <div class="rules-foot">
          <button class="btn small primary" @click="openRuleEditor()">＋ 添加规则</button>
          <span class="muted small">规则按从上到下顺序匹配；「保留原位」规则会立即终止后续匹配；正则使用 Rust regex（不支持环视/反向引用）</span>
        </div>
      </div>
    </div>

    <!-- 2. 扫描范围 -->
    <div class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>扫描范围</h3>
        <span class="desc">已选 {{ selectedCount }} 个源牌组；执行前可先在 Anki 中建好目标牌组再点刷新</span>
        <div class="right">
          <label class="chk-inline"><input type="checkbox" v-model="includeChildren" /> 包含子牌组</label>
          <button class="btn small" @click="loadDecks">同步牌组</button>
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
        </div>
        <div class="protect-box">
          <div class="field"><span>保护牌组前缀（每行一个，这些牌组内的笔记不迁移）</span>
            <textarea class="textarea" rows="5" :value="(ruleSet?.defaults?.protected_deck_prefixes || []).join('\n')" @input="onProtectedInput" placeholder="例如：&#10;管个人::一人公司"></textarea>
          </div>
          <div class="note tip" style="margin-top:8px"><span>ℹ</span><span>保护规则优先于所有匹配规则；例如保护「管个人::一人公司」后，该牌组及其子牌组中的笔记都不会被迁移。</span></div>
          <div class="scope-facts">
            <div><b>多卡笔记</b>：整条笔记的全部卡片一起迁移</div>
            <div><b>目标牌组</b>：只能选择当前已存在的牌组（缺失会在预览中报警）</div>
            <div><b>未命中</b>：默认原位保留；孤立无卡笔记跳过</div>
          </div>
        </div>
      </div>
      <div class="preview-bar">
        <button class="btn primary" :disabled="!canPreview" @click="runPreview">{{ previewing ? '扫描预览中…' : '扫描预览（只读）' }}</button>
        <span v-if="dirty && currentId" class="muted small">当前方案有未保存修改：预览/执行会使用当前编辑内容，建议先点「保存方案」</span>
        <span v-if="previewStale" class="tag warn">范围或规则已变更，请重新预览</span>
      </div>
    </div>

    <!-- 3. 预览结果 -->
    <template v-if="preview">
      <div class="glass card" style="margin-bottom:12px">
        <div class="card-head">
          <h3>预览结果</h3>
          <span class="desc">{{ preview.rule_set_name }} · {{ preview.created_at }} · Job {{ preview.job_id }}</span>
          <div class="right">
            <button class="btn small" @click="exportPlanCsv">导出计划 CSV</button>
          </div>
        </div>
        <div class="stats kpi-row">
          <div class="glass stat"><div class="lb">扫描笔记</div><div class="no">{{ fmt(preview.scanned_notes) }}</div><div class="sub">{{ fmt(preview.scanned_cards) }} 张卡片</div></div>
          <div class="glass stat new"><div class="lb">拟迁移</div><div class="no">{{ fmt(preview.to_move_notes) }}</div><div class="sub">{{ fmt(preview.to_move_cards) }} 张卡片 · {{ preview.by_target.length }} 个目标牌组</div></div>
          <div class="glass stat"><div class="lb">原位保留</div><div class="no">{{ fmt(preview.kept_notes) }}</div><div class="sub">规则保留 {{ fmt(preview.kept_by_rule_notes) }} · 同牌组 {{ fmt(preview.kept_same_deck_notes) }}</div></div>
          <div class="glass stat"><div class="lb">未命中 / 异常</div><div class="no">{{ fmt(preview.unmatched_notes + preview.invalid_target_notes) }}</div><div class="sub">未命中 {{ fmt(preview.unmatched_notes) }} · 缺失目标 {{ fmt(preview.invalid_target_notes) }} · 保护 {{ fmt(preview.protected_notes) }}</div></div>
        </div>

        <div v-for="(w, i) in preview.warnings" :key="i" class="note" :class="preview.missing_targets?.length && i === 0 ? 'danger' : 'warn'" style="margin-bottom:8px"><span>⚠</span><span>{{ w }}</span></div>

        <div class="preview-cols">
          <div>
            <div class="sub-hd">目标牌组分布</div>
            <table class="table">
              <thead><tr><th>目标牌组</th><th style="width:90px">笔记</th><th style="width:90px">卡片</th><th style="width:80px"></th></tr></thead>
              <tbody>
                <tr v-for="t in preview.by_target" :key="t.target_deck">
                  <td>{{ t.target_deck }}</td>
                  <td>{{ fmt(t.notes) }}</td>
                  <td>{{ fmt(t.cards) }}</td>
                  <td><button class="btn small" @click="rowFilter.target_deck = t.target_deck; loadRows(1)">看明细</button></td>
                </tr>
                <tr v-if="!preview.by_target.length"><td colspan="4" class="empty">没有需要迁移的笔记</td></tr>
              </tbody>
            </table>
          </div>
          <div>
            <div class="sub-hd">规则命中</div>
            <table class="table">
              <thead><tr><th>规则</th><th>目标</th><th style="width:80px">命中</th></tr></thead>
              <tbody>
                <tr v-for="r in preview.by_rule" :key="r.rule_id">
                  <td>{{ r.rule_name }}</td>
                  <td><span class="tag">{{ shortTarget(r.target_deck) }}</span></td>
                  <td>{{ fmt(r.notes) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>

        <!-- 明细 -->
        <div class="sub-hd" style="margin-top:14px">迁移明细 <span class="muted small">共 {{ fmt(rowPage.total) }} 条</span></div>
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

      <!-- 吸底执行栏 -->
      <div class="glass exec-bar">
        <div class="exec-info">
          <b>拟迁移 {{ fmt(preview.to_move_notes) }} 条笔记 / {{ fmt(preview.to_move_cards) }} 张卡片</b>
          <span class="muted small">执行前自动整库备份 + 卡片快照；按目标牌组每批 ≤200 卡迁移；执行后自动校验</span>
        </div>
        <label class="chk-inline"><input type="checkbox" v-model="syncAfter" /> 成功后同步当前服务</label>
        <button class="btn" @click="runPreview" :disabled="previewing">重新预览</button>
        <button class="btn primary" :disabled="!canExecute" @click="askExecute">执行分类调整</button>
      </div>
    </template>

    <!-- 执行/回滚进度 -->
    <div v-if="busyKind" class="glass card progress-card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>{{ busyKind === 'rollback' ? '回滚进度' : '执行进度' }}</h3>
        <span class="desc">{{ progress?.message || '处理中…' }}</span>
        <div class="right">
          <button class="btn small danger" @click="cancelExecute()">取消</button>
        </div>
      </div>
      <div class="pbar"><i :style="{ width: progressPct + '%' }"></i></div>
      <div class="progress-meta">
        <span>已完成 {{ fmt(progress?.done) }} / {{ fmt(progress?.total) }}</span>
        <span>未完成/失败 {{ fmt(progress?.failed) }}</span>
        <span>{{ progressPct }}%</span>
      </div>
    </div>

    <!-- 最近一次结果 -->
    <div v-if="lastRecord" class="glass card" style="margin-bottom:12px">
      <div class="card-head">
        <h3>最近一次运行结果</h3>
        <span class="tag" :class="statusMeta(lastRecord.status).cls">{{ statusMeta(lastRecord.status).label }}</span>
        <div class="right">
          <button class="btn small" :disabled="lastRecord.rolled_back" @click="verifyRun(lastRecord.run_id)">重新校验</button>
          <button class="btn small" :disabled="lastRecord.rolled_back || lastRecord.done_cards === 0" @click="askRollback(lastRecord)">回滚</button>
          <button class="btn small" @click="openRunDir(lastRecord.backup_dir)">打开备份目录</button>
        </div>
      </div>
      <div class="result-grid">
        <div><span class="muted">运行 ID</span><b>{{ lastRecord.run_id }}</b></div>
        <div><span class="muted">方案</span><b>{{ lastRecord.rule_set_name }}</b></div>
        <div><span class="muted">成功 / 未完成</span><b>{{ fmt(lastRecord.done_cards) }} / {{ fmt(lastRecord.failed_cards) }}</b></div>
        <div><span class="muted">自动校验</span><b :class="lastRecord.verified ? 'ok-txt' : 'bad-txt'">{{ lastRecord.verified ? '通过' : '未通过/未完成' }}</b></div>
        <div><span class="muted">执行后同步</span><b>{{ lastRecord.sync_after ? (lastRecord.sync_ok ? '成功' : '失败/未执行') : '未启用' }}</b></div>
        <div><span class="muted">回滚状态</span><b>{{ lastRecord.rolled_back ? `已回滚 ${lastRecord.rolled_back_at || ''}` : '未回滚' }}</b></div>
      </div>
      <div v-if="lastRecord.verify_summary" class="note" :class="lastRecord.verified ? 'ok' : 'danger'" style="margin-top:10px"><span>{{ lastRecord.verified ? '✓' : '✕' }}</span><span>{{ lastRecord.verify_summary }}</span></div>
      <div v-if="lastRecord.error" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ lastRecord.error }}</span></div>
      <div v-if="lastRecord.sync_error" class="note warn" style="margin-top:8px"><span>⚠</span><span>同步失败：{{ lastRecord.sync_error }}</span></div>
      <div class="muted small" style="margin-top:8px">备份与快照：{{ lastRecord.backup_dir }}</div>
    </div>

    <!-- 4. 运行历史 -->
    <div class="glass card" style="margin-bottom:20px">
      <div class="card-head">
        <h3>运行历史</h3>
        <span class="desc">每次执行保留整库备份、snapshot.jsonl、plan.csv、review.csv、verify.json、result.json</span>
        <div class="right"><button class="btn small" @click="loadHistory">刷新</button></div>
      </div>
      <div v-if="verifyResult" class="note" :class="verifyResult.ok ? 'ok' : 'danger'" style="margin-bottom:8px">
        <span>{{ verifyResult.ok ? '✓' : '✕' }}</span><span>{{ verifyResult.summary }}</span>
      </div>
      <div class="table-wrap">
        <table class="table history-table">
          <thead><tr><th style="width:145px">时间</th><th>方案 / 范围</th><th style="width:120px">迁移</th><th style="width:80px">状态</th><th style="width:72px">校验</th><th style="width:72px">回滚</th><th style="width:170px">操作</th></tr></thead>
          <tbody>
            <tr v-for="h in historyList" :key="h.run_id">
              <td><div>{{ h.created_at }}</div><div class="muted small">{{ h.run_id }}</div></td>
              <td><b>{{ h.rule_set_name }}</b><div class="muted small">{{ sourceSummary(h) }}{{ h.include_children ? '（含子牌组）' : '（仅直属）' }}</div></td>
              <td>{{ fmt(h.done_cards) }} / {{ fmt(h.planned_cards) }} 卡<div class="muted small">{{ fmt(h.planned_notes) }} 条笔记</div></td>
              <td><span class="tag" :class="statusMeta(h.status).cls">{{ statusMeta(h.status).label }}</span></td>
              <td><span class="tag" :class="h.verified === true ? 'green' : h.verified === false ? 'red' : ''">{{ h.verified === true ? '通过' : h.verified === false ? '未通过' : '—' }}</span></td>
              <td><span class="tag" :class="h.rolled_back ? 'warn' : ''">{{ h.rolled_back ? '已回滚' : '—' }}</span></td>
              <td>
                <button class="btn small" :disabled="h.rolled_back" :title="h.rolled_back ? '已回滚，不能再按迁移目标校验' : ''" @click="verifyRun(h.run_id)">校验</button>
                <button class="btn small danger" :disabled="h.rolled_back || h.done_cards === 0" @click="askRollback(h)">回滚</button>
                <button class="btn small" @click="openRunDir(h.backup_dir)">目录</button>
              </td>
            </tr>
            <tr v-if="!historyList.length"><td colspan="7" class="empty">还没有运行记录</td></tr>
          </tbody>
        </table>
      </div>
    </div>

    <!-- 确认弹层 -->
    <div v-if="confirmState" class="mask" @click.self="closeConfirm(false)">
      <div class="glass modal">
        <div class="modal-hd">
          <h3>{{ confirmState.title }}</h3>
          <button class="x" @click="closeConfirm(false)">✕</button>
        </div>
        <div class="modal-body" style="white-space:pre-line">{{ confirmState.message }}</div>
        <div v-if="confirmState.kind !== 'rollback'" class="modal-opt">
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
      <div class="glass modal rule-modal">
        <div class="modal-hd">
          <h3>{{ ruleEditor.index >= 0 ? '编辑规则' : '添加规则' }}</h3>
          <button class="x" @click="ruleEditor = null">✕</button>
        </div>
        <div class="modal-body">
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
            <label class="field"><span>分类前缀正则（正文里的「分类：xxx」）</span>
              <input class="input mono" v-model="ruleEditor.data.match.category_regex" placeholder="例如 ^(写作|公文|文案|小说)" />
            </label>
            <label class="field"><span>题干 + 分类正则（主匹配）</span>
              <input class="input mono" v-model="ruleEditor.data.match.question_regex" placeholder="例如 (AI视频|视频生成|分镜|剪映)" />
            </label>
            <label class="field"><span>全文正则（题干 + 分类 + 正文）</span>
              <input class="input mono" v-model="ruleEditor.data.match.text_regex" placeholder="可选；会匹配到答案里的举例，谨慎使用" />
            </label>
            <label class="field"><span>排除正则（命中则跳过本规则）</span>
              <input class="input mono" v-model="ruleEditor.data.match.exclude_regex" placeholder="可选" />
            </label>
            <label class="field"><span>当前所在牌组正则</span>
              <input class="input mono" v-model="ruleEditor.data.match.deck_regex" placeholder="可选；匹配当前牌组完整路径" />
            </label>
            <label class="field"><span>笔记类型正则</span>
              <input class="input mono" v-model="ruleEditor.data.match.note_type_regex" placeholder="可选；如 问答|MarginNote" />
            </label>
            <label class="field"><span>标签任一（逗号/空格分隔）</span>
              <input class="input mono" v-model="ruleEditor.tagsAnyText" placeholder="例如 管个人::一人公司, AI" />
            </label>
            <label class="field"><span>标签全部（逗号/空格分隔）</span>
              <input class="input mono" v-model="ruleEditor.tagsAllText" placeholder="需同时具备全部标签" />
            </label>
            <label class="field span-2"><span>备注</span>
              <input class="input" v-model="ruleEditor.data.note" placeholder="规则用途或优先级说明" />
            </label>
          </div>
          <div class="note tip" style="margin-top:10px"><span>ℹ</span><span>同一规则内所有已填条件为「且」关系；多个规则按列表顺序首条命中生效。分类前缀来自笔记正文里的「分类：…」；正则不支持环视/反向引用。</span></div>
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
.classify-page{max-width:1360px}
.note.ok{color:#1c8a3e}
.muted{color:var(--text-3)}
.small{font-size:11px}
.scheme-grid{display:grid;grid-template-columns:1fr 1fr;gap:10px 12px;margin-bottom:12px}
.field{display:flex;flex-direction:column;gap:4px;min-width:0}
.field>span{font-size:11px;color:var(--text-3)}
.field.span-2{grid-column:span 2}
.textarea{width:100%;border-radius:9px;border:1px solid rgba(0,0,0,.10);background:rgba(255,255,255,.78);padding:8px 10px;font-size:12px;outline:none;resize:vertical;font-family:inherit;color:var(--text)}
.textarea:focus{border-color:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.14)}
.rules-wrap{border:1px solid var(--border);border-radius:12px;overflow:hidden;background:rgba(255,255,255,.35)}
.rules-table td{padding:8px 10px;vertical-align:middle}
.rules-table tr.off{opacity:.48}
.cond{font-size:11px;color:var(--text-2);white-space:normal;word-break:break-all;font-family:ui-monospace,Menlo,monospace;line-height:1.5}
.ord{display:flex;gap:3px}
.ord .btn.small{padding:0 6px}
.rules-foot{display:flex;align-items:center;gap:12px;padding:10px 12px;border-top:1px solid var(--border);flex-wrap:wrap}
.empty{padding:18px 10px;text-align:center;color:var(--text-3);font-size:12px}
.scope-grid{display:grid;grid-template-columns:minmax(0,1.15fr) minmax(0,.85fr);gap:14px}
.pick-bar{display:flex;gap:8px;align-items:center;margin-bottom:8px}
.pick-bar .input{flex:1}
.deck-list{border:1px solid var(--border);border-radius:10px;max-height:300px;overflow:auto;background:rgba(255,255,255,.55)}
.deck-row{display:flex;align-items:center;gap:8px;padding:5px 10px;font-size:12px;cursor:pointer;border-bottom:1px solid rgba(0,0,0,.035)}
.deck-row:hover{background:rgba(10,132,255,.06)}
.deck-row.on{background:rgba(10,132,255,.11);color:#0057c2;font-weight:600}
.deck-nm{white-space:nowrap}
.deck-path{flex:1;min-width:0;font-size:10.5px;color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.deck-cnt{font-size:10.5px;color:var(--text-3);font-variant-numeric:tabular-nums}
.picked-chips{display:flex;flex-wrap:wrap;gap:6px;margin-top:8px}
.chip{font-size:11px;background:rgba(10,132,255,.11);color:#0057c2;border-radius:20px;padding:3px 9px;cursor:pointer}
.chip:hover{background:rgba(255,69,58,.14);color:#c0271f}
.protect-box{border:1px solid var(--border);border-radius:10px;padding:12px;background:rgba(255,255,255,.4)}
.scope-facts{margin-top:10px;font-size:11.5px;line-height:1.9;color:var(--text-2)}
.scope-facts b{color:var(--text)}
.preview-bar{display:flex;align-items:center;gap:12px;margin-top:12px;flex-wrap:wrap}
.kpi-row{grid-template-columns:repeat(4,1fr);margin-bottom:10px}
.preview-cols{display:grid;grid-template-columns:1fr 1fr;gap:14px}
.sub-hd{font-size:12px;font-weight:650;margin-bottom:6px}
.row-filter{display:flex;gap:8px;align-items:center;margin-bottom:8px;flex-wrap:wrap}
.row-filter .select{max-width:280px}
.row-filter .input{flex:1;min-width:180px}
.table-wrap{overflow-x:auto}
.detail-table td,.history-table td{max-width:280px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;padding:8px 10px}
.pager{display:flex;align-items:center;gap:10px;margin-top:10px}
.exec-bar{position:sticky;bottom:8px;z-index:5;display:flex;align-items:center;gap:14px;padding:12px 16px;margin-bottom:12px;box-shadow:0 10px 30px -12px rgba(0,30,80,.35);flex-wrap:wrap}
.exec-info{flex:1;min-width:240px;display:flex;flex-direction:column;gap:2px}
.chk-inline{display:inline-flex;align-items:center;gap:6px;font-size:12px;color:var(--text-2);white-space:nowrap}
.progress-card .pbar{margin:6px 0}
.progress-meta{display:flex;justify-content:space-between;font-size:11.5px;color:var(--text-3);margin-top:6px}
.result-grid{display:grid;grid-template-columns:repeat(3,1fr);gap:8px 16px;font-size:12px}
.result-grid>div{display:flex;flex-direction:column;gap:2px;min-width:0}
.result-grid b{font-weight:600;word-break:break-all}
.ok-txt{color:#1c8a3e}.bad-txt{color:#c0271f}
.note.ok{background:rgba(48,209,88,.10);border-color:rgba(48,209,88,.28);color:#1c8a3e}
.mask{position:fixed;inset:0;background:rgba(15,23,42,.38);backdrop-filter:blur(4px);z-index:100;display:flex;align-items:center;justify-content:center;padding:24px}
.modal{width:min(560px,92vw);max-height:88vh;overflow:auto;padding:18px 20px}
.modal.rule-modal{width:min(760px,94vw)}
.modal-hd{display:flex;align-items:center;margin-bottom:12px}
.modal-hd h3{font-size:15px;font-weight:650}
.modal-hd .x{margin-left:auto;border:none;background:transparent;font-size:15px;color:var(--text-3);cursor:pointer}
.modal-body{font-size:12.5px;line-height:1.7;color:var(--text-2)}
.modal-opt{margin-top:12px;font-size:12px}
.modal-ft{display:flex;justify-content:flex-end;gap:8px;margin-top:16px}
.form-grid{display:grid;grid-template-columns:1fr 1fr;gap:10px 12px}
.mono{font-family:ui-monospace,Menlo,monospace;font-size:11.5px}
@media (max-width:1100px){
  .scope-grid,.preview-cols{grid-template-columns:1fr}
  .kpi-row{grid-template-columns:repeat(2,1fr)}
  .result-grid{grid-template-columns:repeat(2,1fr)}
}
</style>
