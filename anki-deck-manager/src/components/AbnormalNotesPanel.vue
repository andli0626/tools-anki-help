<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { message, dialog } from '../ui'

const props = defineProps({
  decks: { type: Array, default: () => [] },
})
const emit = defineEmits(['changed'])

const KIND_LABEL = { missing: '引用缺失', corrupt: '图片损坏', bad_src: '非法引用' }
const FIX_LABEL = {
  rename_ref_webp: '改指向已存在文件',
  fix_case: '大小写纠正',
  restore_backup: '备份回填',
  restore_source: '媒体源回填',
  strip_bad_img: '清除坏标签',
  unfixable: '不可修复',
}
const FIX_ORDER = ['rename_ref_webp', 'restore_backup', 'restore_source', 'fix_case', 'strip_bad_img', 'unfixable']

const scopeMode = ref('all')
const loading = ref(false)
const err = ref('')
const report = ref(null)
const selected = ref(new Set())
const filter = ref('all')
const deckFilter = ref('')
const busy = ref('')
const progress = ref(null)
const lastFix = ref(null)
const lastDelete = ref(null)
let unlisten = null

const fmt = n => Number(n || 0).toLocaleString('zh-CN')

const items = computed(() => report.value?.items || [])
const visibleItems = computed(() => {
  return items.value.filter(it => {
    if (filter.value === 'fixable' && !it.fixable) return false
    if (filter.value === 'unfixable' && it.fixable) return false
    if (deckFilter.value && !(it.deckNames || []).includes(deckFilter.value)) return false
    return true
  })
})
const selectedIds = computed(() => [...selected.value])
const selectedFixableIds = computed(() => items.value.filter(it => it.fixable && selected.value.has(it.noteId)).map(it => it.noteId))
const loadedFixableIds = computed(() => items.value.filter(it => it.fixable).map(it => it.noteId))
// 明细被截断（>500 条）时，默认全选可修复项后点击修复应作用于「全部可修复笔记」而非只修前 500 条
const allFixableChosen = computed(() => loadedFixableIds.value.length > 0 && selectedFixableIds.value.length === loadedFixableIds.value.length)
const useFixAll = computed(() => allFixableChosen.value && (report.value?.fixableNotes || 0) > items.value.length)
const fixTargetCount = computed(() => useFixAll.value ? (report.value?.fixableNotes || 0) : selectedFixableIds.value.length)
const scopeDecksArg = computed(() => scopeMode.value === 'selected' ? [...props.decks] : null)
const selectedCards = computed(() => visibleItems.value ? items.value.filter(it => selected.value.has(it.noteId)).reduce((a, it) => a + (it.cards || 0), 0) : 0)
const pct = computed(() => {
  if (!progress.value?.total) return 0
  return Math.min(100, Math.round((progress.value.done / progress.value.total) * 100))
})
const fixPlan = computed(() => {
  const plan = { notes: 0, files: new Set(), refs: 0, strips: 0 }
  for (const it of items.value) {
    if (!it.fixable || !selected.value.has(it.noteId)) continue
    plan.notes += 1
    for (const is of it.issues) {
      if (!is.fixable) continue
      if (is.fixKind === 'restore_backup' || is.fixKind === 'restore_source') plan.files.add(is.name)
      else if (is.fixKind === 'strip_bad_img') plan.strips += 1
      else plan.refs += 1
    }
  }
  return { ...plan, files: plan.files.size }
})
const fixTags = computed(() => {
  const m = report.value?.byFix || {}
  const keys = Object.keys(m).sort((a, b) => {
    const ia = FIX_ORDER.indexOf(a), ib = FIX_ORDER.indexOf(b)
    return (ia < 0 ? 99 : ia) - (ib < 0 ? 99 : ib)
  })
  return keys.map(k => ({ key: k, label: FIX_LABEL[k] || k, n: m[k] }))
})

function confirmDialog(title, content, danger = false) {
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

function toggle(id) {
  const s = new Set(selected.value)
  if (s.has(id)) s.delete(id)
  else s.add(id)
  selected.value = s
}
function selectVisible(mode) {
  const s = new Set(selected.value)
  if (mode === 'none') {
    selected.value = new Set()
    return
  }
  if (mode === 'invert') {
    for (const it of visibleItems.value) {
      if (s.has(it.noteId)) s.delete(it.noteId)
      else s.add(it.noteId)
    }
    selected.value = s
    return
  }
  for (const it of visibleItems.value) {
    if (mode === 'all') s.add(it.noteId)
    else if (mode === 'fixable' && it.fixable) s.add(it.noteId)
    else if (mode === 'unfixable' && !it.fixable) s.add(it.noteId)
  }
  selected.value = s
}

async function runScan() {
  if (loading.value || busy.value) return
  if (scopeMode.value === 'selected' && !props.decks.length) {
    message.warning('上方还没有勾选牌组，请先勾选或切换到「全部牌组」')
    return
  }
  loading.value = true
  err.value = ''
  lastFix.value = null
  lastDelete.value = null
  try {
    const decks = scopeMode.value === 'selected' ? [...props.decks] : null
    const rep = await invoke('abnormal_notes_scan', { decks })
    report.value = rep
    filter.value = 'all'
    deckFilter.value = ''
    // 默认全选可修复项，方便一键修复
    selected.value = new Set((rep.items || []).filter(it => it.fixable).map(it => it.noteId))
    if (!rep.notesWithIssue) message.success('未发现图片显示异常的笔记')
  } catch (e) {
    err.value = String(e)
    message.error(String(e))
  } finally {
    loading.value = false
  }
}

async function doFix() {
  const ids = selectedFixableIds.value
  const fixAll = useFixAll.value
  if (!fixAll && !ids.length) return message.warning('没有勾选可修复的异常笔记')
  const p = fixPlan.value
  const bf = report.value?.byFix || {}
  const content = fixAll
    ? `将修复全部可修复笔记 ${fmt(report.value?.fixableNotes || 0)} 条：改指向已存在文件 ${fmt(bf.rename_ref_webp || 0)} 处、媒体源回填 ${fmt(bf.restore_source || 0)} 处、备份回填 ${fmt(bf.restore_backup || 0)} 处、大小写纠正 ${fmt(bf.fix_case || 0)} 处、清除坏标签 ${fmt(bf.strip_bad_img || 0)} 处。\n执行前会自动整库备份 collection.anki2；只改写相关引用与回填文件，不改动其它内容。需要 Anki 正在运行（AnkiConnect）。`
    : `将修复 ${fmt(p.notes)} 条可修复笔记：回填/恢复文件 ${fmt(p.files)} 个、改写图片引用 ${fmt(p.refs)} 处、清除坏标签 ${fmt(p.strips)} 处。\n执行前会自动整库备份 collection.anki2；只改写相关引用与回填文件，不改动其它内容。需要 Anki 正在运行（AnkiConnect）。`
  const ok = await confirmDialog('一键修复可修复项', content, false)
  if (!ok) return
  busy.value = 'fix'
  progress.value = { phase: 'fix', done: 0, total: fixAll ? (report.value?.fixableNotes || 0) : ids.length, failed: 0 }
  try {
    const res = fixAll
      ? await invoke('abnormal_notes_fix', { noteIds: [], allFixable: true, decks: scopeDecksArg.value })
      : await invoke('abnormal_notes_fix', { noteIds: ids })
    lastFix.value = res
    message.success(`已修复 ${fmt(res.notesFixed)} 条笔记（回填文件 ${fmt(res.filesRestored)} 个、改写引用 ${fmt(res.refsFixed)} 处）`)
    emit('changed')
    busy.value = ''
    await runScan()
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
    progress.value = null
  }
}

async function doDelete() {
  const ids = selectedIds.value
  if (!ids.length) return message.warning('没有勾选要删除的异常笔记')
  const unfix = items.value.filter(it => selected.value.has(it.noteId) && !it.fixable).length
  const ok = await confirmDialog(
    '不可撤销：删除异常笔记',
    `将删除 ${fmt(ids.length)} 条笔记（其中不可修复 ${fmt(unfix)} 条），连带其 ${fmt(selectedCards.value)} 张卡片与复习历史。\n删除不可撤销：执行前会自动整库备份 collection.anki2，并在备份目录保存待删笔记的字段快照 abnormal_deleted_notes.json。`,
    true
  )
  if (!ok) return
  busy.value = 'delete'
  progress.value = { phase: 'delete', done: 0, total: ids.length, failed: 0 }
  try {
    const res = await invoke('abnormal_notes_delete', { noteIds: ids })
    lastDelete.value = res
    message.success(`已删除 ${fmt(res.deleted)} 条异常笔记`)
    emit('changed')
    busy.value = ''
    await runScan()
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
    progress.value = null
  }
}

async function doDeleteAll() {
  if (busy.value) return
  const total = report.value?.notesWithIssue || 0
  if (!total) return message.warning('没有异常笔记')
  const ok = await confirmDialog(
    '不可撤销：删除全部异常笔记',
    `将删除当前范围内全部 ${fmt(total)} 条图片异常笔记（可修复 ${fmt(report.value.fixableNotes)} 条、不可修复 ${fmt(report.value.unfixableNotes)} 条），连带其 ${fmt(report.value.cardsWithIssue)} 张卡片与复习历史。\n建议先执行「一键修复」再删除剩余的不可修复笔记。\n删除不可撤销：执行前会自动整库备份 collection.anki2，并在备份目录保存待删笔记的字段快照 abnormal_deleted_notes.json。`,
    true
  )
  if (!ok) return
  busy.value = 'delete'
  progress.value = { phase: 'delete', done: 0, total, failed: 0 }
  try {
    const res = await invoke('abnormal_notes_delete', { noteIds: [], allAbnormal: true, decks: scopeDecksArg.value })
    lastDelete.value = res
    message.success(`已删除 ${fmt(res.deleted)} 条异常笔记`)
    emit('changed')
    busy.value = ''
    await runScan()
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
    progress.value = null
  }
}

onMounted(async () => {
  try {
    unlisten = await listen('abnormal-progress', e => { progress.value = e.payload || null })
  } catch (_) {}
})
onUnmounted(() => { if (unlisten) { try { unlisten() } catch (_) {} } })
</script>

<template>
  <div class="glass card abn-card">
    <div class="card-head">
      <h3>异常笔记扫描与清理</h3>
      <span class="desc">扫描图片显示异常的笔记：引用缺失 / 图片损坏 / 非法引用；能修的先一键修复，修不了的再一键删除</span>
      <div class="right">
        <span v-if="report" class="tag outline">扫描于 {{ report.scannedAt }}</span>
      </div>
    </div>

    <div class="abn-toolbar">
      <div class="seg">
        <button :class="{ on: scopeMode === 'all' }" :disabled="loading || !!busy" @click="scopeMode = 'all'">全部牌组</button>
        <button :class="{ on: scopeMode === 'selected' }" :disabled="loading || !!busy || !decks.length" @click="scopeMode = 'selected'">仅上方勾选（{{ decks.length }} 个）</button>
      </div>
      <button class="btn primary" :disabled="loading || !!busy" @click="runScan">{{ loading ? '扫描中…' : (report ? '重新扫描' : '一键扫描异常笔记') }}</button>
      <span v-if="loading" class="abn-hint">正在只读快照中检查全部笔记与附件，请稍候…</span>
      <span v-else-if="report" class="abn-hint">已扫描 {{ fmt(report.scannedNotes) }} 条笔记 / {{ fmt(report.scannedCards) }} 张卡片 · 附件 {{ fmt(report.mediaFiles) }} 个 · 耗时 {{ report.elapsedMs }} ms</span>
    </div>

    <div v-if="err" class="note danger" style="margin-bottom:10px"><span>!</span><span>{{ err }}</span></div>

    <div v-if="progress && busy" class="progress abn-progress">
      <div class="top">
        <span>{{ progress.phase === 'fix' ? '正在修复' : '正在删除' }}：{{ fmt(progress.done) }} / {{ fmt(progress.total) }}</span>
        <span v-if="progress.failed">失败 {{ fmt(progress.failed) }}</span>
      </div>
      <div class="pbar"><i :style="{ width: pct + '%' }"></i></div>
    </div>

    <template v-if="report">
      <div v-if="!report.notesWithIssue" class="note info"><span>✓</span><span>未发现图片显示异常的笔记。</span></div>
      <template v-else>
        <div class="abn-summary">
          <div class="abn-tile">
            <span>异常笔记</span>
            <b>{{ fmt(report.notesWithIssue) }}</b>
            <em>涉及 {{ fmt(report.cardsWithIssue) }} 张卡片</em>
          </div>
          <div class="abn-tile ok">
            <span>可修复</span>
            <b>{{ fmt(report.fixableNotes) }}</b>
            <em>改引用 / 回填原图</em>
          </div>
          <div class="abn-tile bad">
            <span>不可修复</span>
            <b>{{ fmt(report.unfixableNotes) }}</b>
            <em>无可用源文件，可删除</em>
          </div>
          <div class="abn-tile">
            <span>扩展名不符</span>
            <b>{{ fmt(report.formatMismatchFiles) }}</b>
            <em>仍是有效图片，浏览器可显示</em>
          </div>
        </div>

        <div class="abn-tags">
          <span v-for="t in fixTags" :key="t.key" class="tag" :class="t.key === 'unfixable' ? 'red' : 'green'">{{ t.label }} {{ fmt(t.n) }}</span>
          <span class="tag outline">异常明细共 {{ fmt(report.itemTotal) }} 条<template v-if="report.truncated">（仅展示前 {{ fmt(report.items.length) }} 条）</template></span>
        </div>

        <div v-if="report.deckSummary?.length" class="abn-decks">
          <div class="abn-subhead">按牌组分布 <span class="desc">点击行可筛选下方明细</span>
            <button v-if="deckFilter" class="btn mini" @click="deckFilter = ''">清除牌组筛选</button>
          </div>
          <div class="abn-deck-scroll">
            <table class="table abn-table">
              <thead><tr><th>牌组</th><th class="num">异常笔记</th><th class="num">涉及卡片</th><th class="num">可修复</th><th class="num">不可修复</th></tr></thead>
              <tbody>
                <tr v-for="d in report.deckSummary" :key="d.deck" :class="{ 'abn-row-on': deckFilter === d.deck }" @click="deckFilter = deckFilter === d.deck ? '' : d.deck">
                  <td class="name abn-deck-name">{{ d.deck }}</td>
                  <td class="num">{{ fmt(d.notes) }}</td>
                  <td class="num">{{ fmt(d.cards) }}</td>
                  <td class="num">{{ fmt(d.fixable) }}</td>
                  <td class="num">{{ fmt(d.unfixable) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>

        <div class="abn-listbar">
          <div class="seg">
            <button :class="{ on: filter === 'all' }" @click="filter = 'all'">全部 <b>{{ fmt(report.itemTotal) }}</b></button>
            <button :class="{ on: filter === 'fixable' }" @click="filter = 'fixable'">可修复 <b>{{ fmt(report.fixableNotes) }}</b></button>
            <button :class="{ on: filter === 'unfixable' }" @click="filter = 'unfixable'">不可修复 <b>{{ fmt(report.unfixableNotes) }}</b></button>
          </div>
          <div class="abn-selectbtns">
            <button class="btn mini" :disabled="!!busy" @click="selectVisible('all')">全选可见</button>
            <button class="btn mini" :disabled="!!busy" @click="selectVisible('invert')">反选可见</button>
            <button class="btn mini" :disabled="!!busy" @click="selectVisible('fixable')">仅选可修复</button>
            <button class="btn mini" :disabled="!!busy" @click="selectVisible('unfixable')">仅选不可修复</button>
            <button class="btn mini" :disabled="!!busy" @click="selectVisible('none')">全不选</button>
            <span class="tag outline">已勾选 {{ fmt(selectedIds.length) }} 条</span>
          </div>
        </div>

        <div class="abn-items-scroll">
          <table class="table abn-table">
            <thead><tr><th style="width:34px"></th><th>牌组</th><th>笔记类型</th><th>问题（文件 · 修复方式）</th><th>内容预览</th></tr></thead>
            <tbody>
              <tr v-if="!visibleItems.length"><td colspan="5" class="abn-empty">当前筛选下没有异常笔记</td></tr>
              <tr v-for="it in visibleItems" :key="it.noteId" :class="{ 'abn-row-on': selected.has(it.noteId) }">
                <td style="width:34px"><span class="chk" :class="{ on: selected.has(it.noteId) }" @click="toggle(it.noteId)"></span></td>
                <td class="abn-deck-name" :title="(it.deckNames || []).join('\n')">{{ (it.deckNames || [])[0] || '-' }}<span v-if="(it.deckNames || []).length > 1" class="abn-more"> +{{ it.deckNames.length - 1 }}</span></td>
                <td>{{ it.noteType || '-' }}</td>
                <td class="abn-issues">
                  <div v-for="(is, idx) in it.issues" :key="idx" class="abn-issue">
                    <span class="tag" :class="is.fixable ? 'green' : 'red'">{{ is.fixable ? (FIX_LABEL[is.fixKind] || '可修复') : '不可修复' }}</span>
                    <span class="tag outline">{{ KIND_LABEL[is.kind] || is.kind }}</span>
                    <code class="abn-fname" :title="is.name">{{ is.name || '（空）' }}</code>
                    <span class="abn-detail">{{ is.detail }}</span>
                  </div>
                </td>
                <td class="abn-preview" :title="it.preview">{{ it.preview }}</td>
              </tr>
            </tbody>
          </table>
        </div>

        <div class="abn-actions">
          <button class="btn primary" :disabled="!!busy || !fixTargetCount" @click="doFix">
            {{ busy === 'fix' ? '修复中…' : (useFixAll ? `一键修复全部可修复项（${fmt(fixTargetCount)}）` : `一键修复选中可修复项（${fmt(fixTargetCount)}）`) }}
          </button>
          <button class="btn danger" :disabled="!!busy || !selectedIds.length" @click="doDelete">
            {{ busy === 'delete' ? '删除中…' : `一键删除选中异常笔记（${fmt(selectedIds.length)}）` }}
          </button>
          <button class="btn danger" :disabled="!!busy || !report.notesWithIssue" @click="doDeleteAll">
            {{ busy === 'delete' ? '删除中…' : `一键删除全部异常笔记（${fmt(report.notesWithIssue)}）` }}
          </button>
          <span class="abn-hint">修复：改指向已存在文件 / 回填原图 / 清除坏标签，执行前自动整库备份；删除：连带卡片与复习历史，不可撤销，先整库备份并保存笔记字段快照</span>
        </div>

        <div v-if="lastFix" class="note info abn-result">
          <span>✓</span>
          <span>修复完成：已修复 {{ fmt(lastFix.notesFixed) }} 条（共用恢复 {{ fmt(lastFix.alreadyOk) }} 条）· 失败 {{ fmt(lastFix.failed) }} 条 · 回填文件 {{ fmt(lastFix.filesRestored) }} 个 · 改写引用 {{ fmt(lastFix.refsFixed) }} 处 · 备份 {{ lastFix.backup }}
            <template v-if="lastFix.failedExamples?.length"><br><b>失败示例：</b>{{ lastFix.failedExamples.join('；') }}</template>
          </span>
        </div>
        <div v-if="lastDelete" class="note warn abn-result">
          <span>✓</span>
          <span>删除完成：已删除 {{ fmt(lastDelete.deleted) }} 条 · 失败 {{ fmt(lastDelete.failed) }} 条 · 备份 {{ lastDelete.backup }}
            <template v-if="lastDelete.failedExamples?.length"><br><b>失败示例：</b>{{ lastDelete.failedExamples.join('；') }}</template>
          </span>
        </div>
      </template>
    </template>
  </div>
</template>