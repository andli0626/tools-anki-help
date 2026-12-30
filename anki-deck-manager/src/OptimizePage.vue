<script setup>
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { message } from './ui'

const emit = defineEmits(['changed'])
// embedded=true：作为「设置 → 体检压缩」分区内嵌渲染，隐藏大标题，仅保留说明行与右侧操作区
const props = defineProps({ embedded: { type: Boolean, default: false } })

const loading = ref(false)
const err = ref('')
const report = ref(null)
const anki = ref({ running: false, pids: [], canClose: false })
const backupRoot = ref('')
const busy = ref('')

// 一键压缩参数
const purgeEnabled = ref(true)
const purgeDays = ref(365)
const mergeModels = ref(false)
const compressNotes = ref(true)
const compressMedia = ref(true)
const showAdvanced = ref(false)
const mediaQuality = ref(78)
const mediaMaxEdge = ref(1600)
const backupMedia = ref(true)
// 1.4.0 极致瘦身
const extractInlineMedia = ref(true)
const cleanupEmpty = ref(true)
const cleanupStudied = ref(false)
const cleanupMalformed = ref(true)
const cleanupDup = ref(true)
const cleanupOrphan = ref(true)
const cleanupUnused = ref(true)
const cleanupPermanent = ref(false)
const cleanupPngWebp = ref(false)

// 进度
const progress = ref(null)
const stageCursor = ref(0)
const cancelling = ref(false)
const compressPreview = ref(null)
const previewOpen = ref(false)
const previewError = ref('')
const previewLoading = ref(false)
const lastEstimate = ref(0)
let optUnlisten = []
let reportSeq = 0
let previewSeq = 0
let unmounted = false
let ankiTimer = null
let statusInflight = false
const deckNameCollator = new Intl.Collator('zh-CN')

// 确认弹层
const confirmState = ref(null)
let confirmResolve = null

// 预览 / 结果
const stylePreview = ref(null)
const mediaPreview = ref(null)
const result = ref(null)

// 牌组占用
const deckSortMode = ref('size')
const decksOpen = ref(false)
const deckModalQuery = ref('')
const deckIncludeChildren = ref(true)
const deckModalSort = ref({ key: 'total', dir: 'desc' })
const deckUsageList = computed(() => report.value?.deckUsage || [])
const topDecksView = computed(() => {
  const list = [...deckUsageList.value]
  if (deckSortMode.value === 'size') {
    list.sort((a, b) => (b.treeTotalBytes || 0) - (a.treeTotalBytes || 0) || (b.totalCards || 0) - (a.totalCards || 0))
  } else {
    list.sort((a, b) => (b.totalCards || 0) - (a.totalCards || 0) || (b.treeTotalBytes || 0) - (a.treeTotalBytes || 0))
  }
  return list.slice(0, 10)
})
const deckRowsView = computed(() => {
  const inc = deckIncludeChildren.value
  const q = deckModalQuery.value.trim().toLowerCase()
  const key = deckModalSort.value.key
  const dir = deckModalSort.value.dir === 'asc' ? 1 : -1
  const metric = d => {
    if (key === 'cards') return inc ? d.totalCards : d.cards
    if (key === 'db') return inc ? d.treeDbBytes : d.dbBytes
    if (key === 'media') return inc ? d.treeMediaBytes : d.mediaBytes
    if (key === 'total') return inc ? d.treeTotalBytes : d.totalBytes
    return 0
  }
  const rows = deckUsageList.value.filter(d => !q || String(d.name).toLowerCase().includes(q))
  rows.sort((a, b) => {
    let cmp = 0
    if (key === 'name') cmp = deckNameCollator.compare(String(a.name), String(b.name))
    else cmp = (metric(a) || 0) - (metric(b) || 0)
    if (cmp === 0) cmp = deckNameCollator.compare(String(a.name), String(b.name))
    return cmp * dir
  })
  return rows
})
function toggleDeckSort(key) {
  if (deckModalSort.value.key === key) {
    deckModalSort.value = { key, dir: deckModalSort.value.dir === 'desc' ? 'asc' : 'desc' }
  } else {
    deckModalSort.value = { key, dir: key === 'name' ? 'asc' : 'desc' }
  }
}
function deckDisplayName(d) {
  if (!deckIncludeChildren.value) return d.name
  const parts = String(d.name || '').split('::')
  return parts[parts.length - 1] || d.name
}
function deckTip(d) {
  return `含子牌组：主库估算 ${fmtBytes(d.treeDbBytes)} · 附件估算 ${fmtBytes(d.treeMediaBytes)} · ${fmt(d.totalCards)} 张卡片\n直属：主库估算 ${fmtBytes(d.dbBytes)} · 附件估算 ${fmtBytes(d.mediaBytes)} · ${fmt(d.cards)} 张卡片`
}

const LIMIT = 314572800

const fmt = n => Number(n || 0).toLocaleString('en-US')
const fmtBytes = n => {
  const v = Number(n || 0)
  if (v >= 1024 * 1024 * 1024) return (v / 1024 / 1024 / 1024).toFixed(2) + ' GB'
  if (v >= 1024 * 1024) return (v / 1024 / 1024).toFixed(1) + ' MB'
  if (v >= 1024) return (v / 1024).toFixed(1) + ' KB'
  return v + ' B'
}
const fmtDate = ms => ms ? new Date(ms).toLocaleDateString('zh-CN') : '—'
const fmtDateTime = ms => ms ? new Date(ms).toLocaleString('zh-CN', { hour12: false }) : '—'

const pctTone = computed(() => {
  const p = report.value?.percent ?? 0
  if (p > 100) return 'red'
  if (p > 85) return 'warn'
  return 'green'
})
const anyBusy = computed(() => !!busy.value)
const canWrite = computed(() => !(anki.value.running && !anki.value.canClose))

const presets = [
  { key: 'conservative', name: '保守', desc: '画质优先，适合截图与图鉴', param: '质量 82 · 1920 px' },
  { key: 'balanced', name: '均衡', desc: '体积与清晰度平衡', param: '质量 78 · 1600 px', badge: '推荐' },
  { key: 'aggressive', name: '激进', desc: '极致压缩，质量 70 · 最长边 1280 px，PNG 转 WebP', param: '质量 70 · 1280px + WebP' },
]

const mediaMaxEdgeOptions = [
  { v: 0, label: '不缩放' },
  { v: 1280, label: '1280 px' },
  { v: 1600, label: '1600 px' },
  { v: 1920, label: '1920 px' },
  { v: 2560, label: '2560 px' },
]
const edgeLabel = computed(() => Number(mediaMaxEdge.value) ? `最长边 ${mediaMaxEdge.value} px` : '不缩放')
const mediaSettingsSummary = computed(() => {
  return `质量 ${mediaQuality.value} · ${edgeLabel.value} · ${backupMedia.value ? '备份原图' : '不备份原图'}${cleanupPngWebp.value ? ' · PNG 转 WebP' : ''}`
})
const presetName = computed(() => {
  const q = Number(mediaQuality.value), e = Number(mediaMaxEdge.value), p = cleanupPngWebp.value
  if (q === 82 && e === 1920 && !p) return 'conservative'
  if (q === 78 && e === 1600 && !p) return 'balanced'
  if (q === 70 && e === 1280 && p) return 'aggressive'
  return 'custom'
})
const presetLabel = computed(() => {
  const map = { conservative: '保守', balanced: '均衡', aggressive: '激进', custom: '自定义' }
  return map[presetName.value] || '自定义'
})
function applyPreset(p) {
  if (p === 'conservative') { mediaQuality.value = 82; mediaMaxEdge.value = 1920; cleanupPngWebp.value = false }
  else if (p === 'balanced') { mediaQuality.value = 78; mediaMaxEdge.value = 1600; cleanupPngWebp.value = false }
  else if (p === 'aggressive') { mediaQuality.value = 70; mediaMaxEdge.value = 1280; cleanupPngWebp.value = true }
}
function resetDefaults() {
  purgeEnabled.value = true
  purgeDays.value = 365
  mergeModels.value = false
  compressNotes.value = true
  compressMedia.value = true
  backupMedia.value = true
  extractInlineMedia.value = true
  cleanupEmpty.value = true
  cleanupStudied.value = false
  cleanupMalformed.value = true
  cleanupDup.value = true
  cleanupOrphan.value = true
  cleanupUnused.value = true
  cleanupPermanent.value = false
  cleanupPngWebp.value = false
  mediaQuality.value = 78
  mediaMaxEdge.value = 1600
  showAdvanced.value = false
}

const activeShrinkCount = computed(() => {
  let n = 0
  if (cleanupEmpty.value) n++
  if (cleanupMalformed.value) n++
  if (cleanupDup.value) n++
  if (cleanupOrphan.value) n++
  if (cleanupUnused.value) n++
  if (compressMedia.value) n++
  if (extractInlineMedia.value) n++
  return n
})
const hiddenDangerSummary = computed(() => {
  const items = []
  if (cleanupEmpty.value && cleanupStudied.value) items.push('空笔记清理包含「已复习笔记」，对应复习历史会一并删除')
  if (cleanupUnused.value && cleanupPermanent.value) items.push('未引用附件将「彻底删除、不进备份」，无法恢复')
  if (compressMedia.value && !backupMedia.value) items.push('压缩图片已关闭「备份原图」，直接替换不可回滚')
  return items
})

const stages = [
  { key: 'db', label: '整理备份' },
  { key: 'cleanup', label: '清理外置' },
  { key: 'content', label: '压缩笔记' },
  { key: 'media', label: '附件瘦身' },
]
const activeStage = computed(() => stageCursor.value)
const phaseLabel = p => ({ db: '数据库', cleanup: '清理与内联外置', content: '笔记内容', media: '附件图片' }[p] || p || '')
const overallPct = computed(() => {
  const p = progress.value
  if (!p) return 0
  let part = 0.35
  if (p.phase === 'media') part = p.total ? Math.min(1, Number(p.done || 0) / Number(p.total)) : 0
  else if (Number(p.done) >= 1) part = 1
  else if (Number(p.done) > 0) part = Math.min(1, Number(p.done) / Number(p.total || 1))
  return Math.min(100, Math.round(((stageCursor.value + part) / stages.length) * 100))
})

const primaryLabel = computed(() => {
  if (busy.value === 'compress') return '压缩中…'
  const prefix = mergeModels.value ? '开始深度压缩' : '开始一键瘦身'
  return lastEstimate.value > 0 ? `${prefix} · 约可回收 ${fmtBytes(lastEstimate.value)}` : prefix
})

// 预估汇总
const previewMainShrink = computed(() => {
  const p = compressPreview.value
  if (!p) return 0
  return Number(p.inlineMedia?.dbShrinkEstimate || 0) + Number(p.content?.saved || 0)
})
const previewMediaSaved = computed(() => {
  const p = compressPreview.value
  if (!p) return 0
  return Number(p.media?.estimatedSavedBytes || 0)
    + Number(p.cleanup?.unusedMedia?.bytes || 0)
    + Number(p.cleanup?.dupMediaAfterDedupe?.bytes || 0)
})
const previewTotal = computed(() => {
  const p = compressPreview.value
  if (!p) return 0
  return previewMainShrink.value + previewMediaSaved.value + Number(p.cleanup?.pngToWebpEstimate?.estimatedSavedBytes || 0)
})

function confirm(title, content, danger = false, extra = {}) {
  return new Promise(resolve => {
    confirmResolve = resolve
    confirmState.value = {
      title,
      content,
      danger,
      positiveText: extra.positiveText || (danger ? '确认执行' : '继续'),
      ...extra,
    }
  })
}
function settleConfirm(ok) {
  const r = confirmResolve
  confirmResolve = null
  confirmState.value = null
  if (r) r(ok)
}
function closePreview() {
  previewSeq++
  previewOpen.value = false
  previewLoading.value = false
}
function onMaskClose() {
  if (confirmState.value) settleConfirm(false)
  else if (previewOpen.value) closePreview()
  else if (decksOpen.value) decksOpen.value = false
}
function onGlobalKey(e) {
  if (e.key === 'Escape') {
    if (confirmState.value) settleConfirm(false)
    else if (previewOpen.value) closePreview()
    else if (decksOpen.value) decksOpen.value = false
  }
}

async function refreshAnkiStatus() {
  if (statusInflight || unmounted) return
  statusInflight = true
  try {
    const s = await invoke('optimize_anki_status')
    if (unmounted || !s) return
    const cur = anki.value
    if (cur.running !== s.running || cur.canClose !== s.canClose || JSON.stringify(cur.pids || []) !== JSON.stringify(s.pids || [])) {
      anki.value = s
    }
  } catch (_) {} finally {
    statusInflight = false
  }
}
function onVisibilityChange() {
  if (!document.hidden) void refreshAnkiStatus()
}

async function loadReport(force = false) {
  const seq = ++reportSeq
  loading.value = true
  if (!report.value) err.value = ''
  void refreshAnkiStatus()
  try {
    const r = await invoke('optimize_report', { force: force === true })
    if (seq !== reportSeq || unmounted) return
    report.value = r
    err.value = ''
  } catch (e) {
    if (seq !== reportSeq || unmounted) return
    err.value = String(e)
  } finally {
    if (seq === reportSeq && !unmounted) loading.value = false
  }
}

async function openCollection() {
  try { await invoke('open_collection_dir') } catch (e) { message.error(String(e)) }
}

async function copyPath(text) {
  if (!text) return
  try {
    await navigator.clipboard.writeText(text)
    message.success('已复制路径')
  } catch (_) {
    message.warning('复制失败，请手动选择路径')
  }
}

function sideEffects(r) {
  if (r && r.reopened) message.info('已重新打开 Anki')
}

// —— 一键压缩 / 深度压缩 ——
async function previewCompress() {
  const seq = ++previewSeq
  busy.value = 'cp-preview'
  previewLoading.value = true
  previewError.value = ''
  compressPreview.value = null
  previewOpen.value = true
  try {
    const r = await invoke('optimize_preview_compress', {
      quality: Number(mediaQuality.value),
      maxEdge: Number(mediaMaxEdge.value),
    })
    if (seq !== previewSeq || unmounted) return
    compressPreview.value = r
    lastEstimate.value = previewTotal.value
  } catch (e) {
    if (seq !== previewSeq || unmounted) return
    previewError.value = String(e)
  } finally {
    if (seq === previewSeq && !unmounted) {
      previewLoading.value = false
      busy.value = ''
    }
  }
}

function startFromPreview() {
  if (anyBusy.value || !compressPreview.value) return
  closePreview()
  doCompress()
}

async function cancelCompress() {
  if (busy.value !== 'compress' || cancelling.value) return
  cancelling.value = true
  try { await invoke('optimize_cancel') } catch (_) {}
  message.info('正在取消：附件压缩在当前文件完成后停止；数据库清理与内联外置未提交时会回滚，已完成的步骤保留')
}

async function doCompress() {
  if (!report.value) return
  if (anki.value.running && !anki.value.canClose) {
    message.warning('请先完全退出 Anki 再执行压缩')
    return
  }
  const merge = mergeModels.value
  const notesOn = compressNotes.value
  const mediaOn = compressMedia.value
  const inlineOn = extractInlineMedia.value
  const quality = Math.max(60, Math.min(92, Math.round(Number(mediaQuality.value) || 82)))
  const maxEdge = Math.max(0, Math.round(Number(mediaMaxEdge.value) || 0))
  const backupOrig = backupMedia.value
  const purge = purgeEnabled.value && Number(purgeDays.value) > 0 ? Math.floor(Number(purgeDays.value)) : 0
  const cEmpty = cleanupEmpty.value
  const cStudied = cEmpty && cleanupStudied.value
  const cMalformed = cleanupMalformed.value
  const cDup = cleanupDup.value
  const cOrphan = cleanupOrphan.value
  const cUnused = cleanupUnused.value
  const cPermanent = cUnused && cleanupPermanent.value
  const cPng = cleanupPngWebp.value
  const dbCleanupOn = cEmpty || cMalformed || cDup || cOrphan

  const steps = ['折叠 WAL 并备份整库', purge ? `删除 ${purge} 天前的复习记录` : '保留全部复习记录']
  if (merge) steps.push('合并同结构重复笔记类型')
  if (dbCleanupOn) {
    const items = []
    if (cEmpty) items.push(cStudied ? '空笔记（含已复习）' : '空笔记（跳过已复习）')
    if (cMalformed) items.push('异常笔记')
    if (cDup) items.push('重复笔记')
    if (cOrphan) items.push('孤立对象')
    steps.push(`清理数据库：${items.join(' / ')}`)
  }
  if (inlineOn) steps.push('内联图片/音频转为 collection.media 附件')
  if (notesOn) steps.push('压缩笔记内容（删注释/折叠空白，不改渲染）')
  steps.push('VACUUM 并恢复 WAL')
  if (mediaOn) {
    steps.push(`压缩附件图片（质量 ${quality}${maxEdge ? '，最长边 ' + maxEdge + ' px' : '，不缩放'}${backupOrig ? '，备份原图' : '，不备份原图'}）`)
  }
  if (cUnused) steps.push(cPermanent ? '去重并彻底删除未引用附件' : '去重并移走未引用附件到备份目录')
  if (cPng) steps.push(`PNG 转 WebP${mediaOn ? `（质量 ${quality}）` : ''}`)
  steps.push('抬升 scm，下次同步走全量上传')

  const title = merge ? '深度压缩' : '一键压缩'
  const warns = []
  if (mediaOn && !backupOrig) warns.push('已关闭「备份原图」：附件图片会被直接替换且无法通过备份恢复，请确认已自行备份 collection.media。')
  if (cPermanent) warns.push('已勾选「彻底删除未引用附件（不进备份）」：被删附件无法从备份恢复。')
  if (cEmpty && cStudied) warns.push('空笔记清理包含「有复习记录的空笔记」，其复习历史会一并删除。')
  if (cDup) warns.push('重复笔记保留复习次数最多且 id 最小的一条，合并标签后删除其余笔记及其卡片/复习记录。')
  const summary = notesOn
    ? '笔记仅删除注释 / 折叠多余空白，不改渲染效果。清理与内联外置在数据库事务中执行，取消或失败会回滚；附件逐个处理，可能持续几分钟到十几分钟。'
    : '不修改笔记内容。清理与内联外置在数据库事务中执行，取消或失败会回滚；附件逐个处理，可能持续几分钟到十几分钟。'
  const ok = await confirm(title, summary, cPermanent, {
    steps,
    warns,
    ankiLine: anki.value.running ? 'Anki 正在运行，将先自动退出它，完成后重新打开。' : '',
    backup: backupRoot.value || 'AnkiHub 备份目录',
    positiveText: cPermanent ? '确认彻底删除并开始' : '确认开始',
  })
  if (!ok) return
  busy.value = 'compress'
  cancelling.value = false
  stageCursor.value = 0
  progress.value = { phase: 'db', done: 0, total: 1, savedBytes: 0, current: '' }
  try {
    const r = await invoke('optimize_compress', {
      purgeDays: purge || null,
      mergeModels: merge,
      compressNotes: notesOn,
      compressMedia: mediaOn,
      mediaQuality: quality,
      mediaMaxEdge: maxEdge,
      backupMedia: backupOrig,
      extractInlineMedia: inlineOn,
      cleanupEmptyNotes: cEmpty,
      cleanupIncludeStudied: cStudied,
      cleanupOrphan: cOrphan,
      cleanupDuplicateNotes: cDup,
      cleanupMalformedNotes: cMalformed,
      cleanupUnusedMedia: cUnused,
      cleanupDeletePermanent: cPermanent,
      cleanupPngToWebp: cPng,
    })
    const lines = []
    if (r.purged) lines.push({ k: '删除旧复习记录', v: `${fmt(r.purged)} 条` })
    if (r.mergeGroups) lines.push({ k: '合并笔记类型', v: `${r.mergeGroups} 组 · 改写 ${fmt(r.mergedNotes)} 条笔记 · 删除 ${r.removedTypes} 个类型` })
    const c = r.cleanup || {}
    const im = r.inlineMedia || {}
    const m = r.media || {}
    let canceled = !!m.canceled || !!im.canceled || !!c.mediaCanceled || !!r.ankiReopened
    const cards = []
    if (c.dbCleaned) {
      const totalCleaned = Number(c.emptyNotes || 0) + Number(c.malformedNotes || 0) + Number(c.duplicateNotes || 0) + Number(c.orphanNotes || 0)
      cards.push({
        title: '数据库清理', tone: 'blue', value: `清理 ${fmt(totalCleaned)} 条`,
        sub: `空 ${fmt(c.emptyNotes)} · 异常 ${fmt(c.malformedNotes)} · 重复 ${fmt(c.duplicateNotes)} · 孤立 ${fmt(c.orphanNotes)}`,
      })
      lines.push({
        k: '清理明细',
        v: `空笔记 ${fmt(c.emptyNotes)}${c.emptySkippedStudied ? `（跳过已复习 ${fmt(c.emptySkippedStudied)}）` : ''} · 异常 ${fmt(c.malformedNotes)} · 重复 ${fmt(c.duplicateNotes)} · 孤立笔记 ${fmt(c.orphanNotes)} / 卡片 ${fmt(c.orphanCards)} / 复习记录 ${fmt(c.orphanRevlog)}`,
      })
    }
    if (inlineOn && (im.items || im.canceled)) {
      cards.push({
        title: '内联转附件', tone: 'green', value: `外置 ${fmt(im.items)} 处`,
        sub: `改写 ${fmt(im.notesChanged)} 条笔记 · 主库减 ${fmtBytes(im.dbShrinkBytes)}${im.newFiles ? ` · 新建附件 ${fmt(im.newFiles)} 个` : ''}${im.skipped ? ` · 跳过 ${fmt(im.skipped)}` : ''}`,
      })
      lines.push({
        k: '内联转附件',
        v: `${fmt(im.items)} 处 · 新建附件 ${fmt(im.newFiles)} 个（${fmtBytes(im.newMediaBytes)}）· 主库减 ${fmtBytes(im.dbShrinkBytes)}${im.canceled ? ' · 已取消' : ''}`,
      })
    }
    if (notesOn) {
      cards.push({ title: '笔记内容', tone: 'blue', value: `省 ${fmtBytes(r.notesSaved)}`, sub: `${fmt(r.notesChanged)} 条已压缩` })
      lines.push({ k: '笔记内容', v: `${fmt(r.notesChanged)} 条压缩 · ${fmtBytes(r.notesRawBefore)} → ${fmtBytes(r.notesRawAfter)}` })
    }
    if (mediaOn) {
      cards.push({ title: '附件图片', tone: 'green', value: `省 ${fmtBytes(m.saved)}`, sub: `${fmt(m.replaced)} / ${fmt(m.total)} 个已压缩` })
      if (m.skipped) lines.push({ k: '未替换附件', v: `${fmt(m.skipped)} 个（收益不足 5% 或不支持/动图）` })
      if (m.failed) lines.push({ k: '失败附件', v: `${fmt(m.failed)} 个（保持原文件不动）` })
      for (const e of m.byExt || []) {
        if (!e.replaced) continue
        lines.push({ k: `　${e.ext}`, v: `${fmt(e.replaced)} 个 · ${fmtBytes(e.bytesBefore)} → ${fmtBytes(e.bytesAfter)}` })
      }
      if (m.canceled) lines.push({ k: '附件图片进度', v: `已处理 ${fmt(m.processed)} / ${fmt(m.total)} 个后取消` })
      if (m.backupDir) lines.push({ k: '原图备份', v: m.backupDir })
    }
    if (c.mediaDedupeFiles) lines.push({ k: '重复附件引用', v: `合并 ${fmt(c.mediaDedupeFiles)} 个 · 涉及 ${fmt(c.mediaDedupeNotes)} 条笔记` })
    if (c.mediaRemovedFiles) {
      cards.push({
        title: c.mediaPermanentDeleted ? '彻底删除未引用附件' : '移走未引用附件', tone: c.mediaPermanentDeleted ? 'red' : 'blue',
        value: `${fmt(c.mediaRemovedFiles)} 个`, sub: fmtBytes(c.mediaRemovedBytes),
      })
      lines.push({
        k: c.mediaPermanentDeleted ? '彻底删除未引用附件' : '移走未引用附件',
        v: `${fmt(c.mediaRemovedFiles)} 个 · ${fmtBytes(c.mediaRemovedBytes)}${c.mediaPermanentDeleted ? '（不进备份）' : '（可回滚）'}`,
      })
    }
    if (c.mediaBackupDir && c.mediaRemovedFiles) lines.push({ k: '移除附件备份', v: c.mediaBackupDir })
    if (cPng && c.pngWebpConverted) {
      cards.push({ title: 'PNG 转 WebP', tone: 'green', value: `省 ${fmtBytes(c.pngWebpBytesSaved)}`, sub: `${fmt(c.pngWebpConverted)} 个已转换` })
      lines.push({ k: 'PNG 转 WebP', v: `${fmt(c.pngWebpConverted)} 个 · 改写 ${fmt(c.pngWebpNotesUpdated)} 条笔记` })
    }
    if (c.mediaCanceled) lines.push({ k: '附件清理', v: '已取消（已处理的保留）' })
    if (r.ankiReopened) lines.push({ k: 'Anki', v: '检测到 Anki 被重新打开，已提前停止（剩余项请关闭 Anki 后重试）' })
    if (r.reopened) lines.push({ k: 'Anki', v: '已重新打开' })
    result.value = {
      title: r.ankiReopened ? `${title}已提前停止（部分完成）` : canceled ? `${title}已取消（部分完成）` : `${title}完成`,
      tone: canceled ? 'warn' : 'green',
      freed: r.freed, before: r.before, after: r.after,
      cards,
      lines,
      backup: r.backup,
      next: canceled ? null : 'sync',
    }
    if (r.ankiReopened) message.warning('检测到 Anki 被重新打开，已提前停止，已完成的部分保留')
    else if (canceled) message.warning('部分附件处理已取消，已处理的部分保留')
    else message.success(`压缩完成，释放 ${fmtBytes(r.freed)}`)
    sideEffects(r)
    compressPreview.value = null
    lastEstimate.value = 0
    void loadReport(true)
    emit('changed')
  } catch (e) {
    message.error(String(e))
    result.value = { title: `${title}失败`, tone: 'red', lines: [{ k: '错误', v: String(e) }] }
  } finally {
    busy.value = ''
    progress.value = null
    cancelling.value = false
  }
}

// —— 只折叠 WAL ——
async function doFold() {
  if (anki.value.running && !anki.value.canClose) {
    message.warning('请先完全退出 Anki 再执行')
    return
  }
  const ankiLine = anki.value.running ? 'Anki 正在运行，将先自动退出它，完成后重新打开。' : ''
  const ok = await confirm('只折叠 WAL', `${ankiLine}执行 wal_checkpoint(TRUNCATE) 并清空 -wal/-shm，不改任何笔记或卡片，适合同步前快速瘦身。`)
  if (!ok) return
  busy.value = 'fold'
  try {
    const r = await invoke('optimize_fold_wal')
    const lines = [
      { k: 'WAL', v: `${fmtBytes(r.walBefore)} → ${fmtBytes(r.walAfter)}` },
      { k: '主库大小', v: fmtBytes(r.dbBytes) },
    ]
    if (r.removed.length) lines.push({ k: '清理文件', v: r.removed.join(' / ') })
    if (r.reopened) lines.push({ k: 'Anki', v: '已重新打开' })
    result.value = { title: 'WAL 已折叠', tone: 'green', lines, next: null }
    message.success('WAL 已折叠')
    sideEffects(r)
    void loadReport(true)
    emit('changed')
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

// —— 样式去重 ——
async function previewStyles() {
  busy.value = 'styles'
  result.value = null
  mediaPreview.value = null
  try {
    stylePreview.value = await invoke('optimize_preview_styles')
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

async function runStyleMerge() {
  const p = stylePreview.value
  if (!p) return
  if (anki.value.running && !anki.value.canClose) {
    message.warning('请先完全退出 Anki 再执行')
    return
  }
  const ankiLine = anki.value.running ? 'Anki 正在运行，将先自动退出它，完成后重新打开。' : ''
  const ok = await confirm(
    '执行样式去重合并',
    `${ankiLine}将把 ${p.before} 个笔记类型合并为 ${p.after} 个（${p.groups} 组 / 涉及 ${p.types} 个类型）。\n` +
      '同字段 + 同 CSS，仅缩放百分比不同，视觉无损；只改类型归属，不动笔记内容；执行前自动备份。'
  )
  if (!ok) return
  busy.value = 'style-run'
  try {
    const r = await invoke('optimize_dedupe_styles')
    stylePreview.value = null
    const lines = [
      { k: '笔记类型', v: r.groups ? `${r.beforeTypes} → ${r.afterTypes}` : `没有可合并的类型（当前 ${r.beforeTypes} 个）` },
    ]
    if (r.groups) {
      lines.push({ k: '改写笔记', v: fmt(r.mergedNotes) + ' 条' })
      lines.push({ k: '删除重复类型', v: fmt(r.removedTypes) + ' 个' })
      lines.push({ k: '体积', v: `${fmtBytes(r.before)} → ${fmtBytes(r.after)}（释放 ${fmtBytes(r.freed)}）` })
    }
    if (r.reopened) lines.push({ k: 'Anki', v: '已重新打开' })
    result.value = { title: '样式去重完成', tone: 'green', lines, backup: r.backup, next: r.groups ? 'sync' : null }
    message.success(r.groups ? `已合并 ${r.groups} 组类型` : '没有可合并的样式')
    sideEffects(r)
    void loadReport(true)
    emit('changed')
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

// —— 附件体检 / 去重 ——
async function previewMedia() {
  busy.value = 'media'
  result.value = null
  stylePreview.value = null
  try {
    mediaPreview.value = await invoke('optimize_preview_media')
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

async function exportMediaCsv() {
  busy.value = 'csv'
  try {
    const path = await invoke('optimize_export_media_csv')
    message.success('明细已导出：' + path)
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

async function runMediaDedupe() {
  const m = mediaPreview.value
  if (!m || !m.dupGroupCount) return
  if (anki.value.running && !anki.value.canClose) {
    message.warning('请先完全退出 Anki 再执行')
    return
  }
  const ankiLine = anki.value.running ? 'Anki 正在运行，将先自动退出它，完成后重新打开。' : ''
  const ok = await confirm(
    '合并重复附件引用',
    `${ankiLine}将把 ${m.dupFiles} 个精确重复文件的引用改指向同一份（可回收约 ${fmtBytes(m.dupBytes)}），不删除任何文件。\n` +
      '去重只改引用、不改文件内容；执行前自动备份。'
  )
  if (!ok) return
  busy.value = 'media-run'
  try {
    const r = await invoke('optimize_dedupe_media')
    mediaPreview.value = null
    const lines = [
      { k: '合并引用文件', v: fmt(r.files) + ' 个' },
      { k: '涉及笔记', v: fmt(r.notes) + ' 条' },
      { k: '可回收', v: fmtBytes(r.dupBytes) },
    ]
    if (r.reopened) lines.push({ k: 'Anki', v: '已重新打开' })
    result.value = { title: '附件去重完成', tone: 'green', lines, backup: r.backup, next: 'media' }
    message.success(`已合并 ${fmt(r.files)} 个重复附件引用`)
    sideEffects(r)
    void loadReport(true)
    emit('changed')
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

onMounted(async () => {
  window.addEventListener('keydown', onGlobalKey)
  document.addEventListener('visibilitychange', onVisibilityChange)
  ankiTimer = window.setInterval(() => { if (!document.hidden) void refreshAnkiStatus() }, 6000)
  try { backupRoot.value = await invoke('backup_root_path') } catch (_) {}
  try {
    optUnlisten.push(
      await listen('optimize-progress', e => {
        const p = e.payload || null
        progress.value = p
        if (p) {
          if (p.phase === 'cleanup') stageCursor.value = Math.max(stageCursor.value, 1)
          else if (p.phase === 'content') stageCursor.value = Math.max(stageCursor.value, 2)
          else if (p.phase === 'media') stageCursor.value = 3
        }
      })
    )
  } catch (_) {}
  await loadReport()
})

onUnmounted(() => {
  unmounted = true
  reportSeq++
  previewSeq++
  if (ankiTimer) { clearInterval(ankiTimer); ankiTimer = null }
  window.removeEventListener('keydown', onGlobalKey)
  document.removeEventListener('visibilitychange', onVisibilityChange)
  optUnlisten.forEach(f => { try { f() } catch (_) {} })
  optUnlisten = []
})
</script>

<template>
<div class="opt-page">
  <div class="page-hd opt-page-hd">
    <div>
      <h1 v-if="!props.embedded">体检压缩</h1>
      <div class="desc">只读体检不碰当前库 · 写操作自动退出 Anki 并备份 · 主库同步上限 300 MiB</div>
    </div>
    <div class="right opt-hd-right">
      <span class="opt-anki-pill" :class="anki.running ? 'warn' : 'green'" title="每 6 秒自动检测 Anki 运行状态；窗口切回前台立即刷新">
        <i></i>{{ anki.running ? (anki.canClose ? 'Anki 运行中 · 自动退出/重开' : 'Anki 运行中 · 需手动退出') : 'Anki 未运行 · 可直接写库' }}
      </span>
      <button class="btn opt-btn-soft" :disabled="anyBusy" @click="openCollection">打开集合目录</button>
      <button class="btn opt-btn-soft" :disabled="loading || anyBusy" :title="report ? '强制重新扫描（跳过 30 秒报告缓存）' : '扫描集合体检报告'" @click="loadReport(true)">{{ loading ? '体检中…' : '重新体检' }}</button>
    </div>
  </div>

  <div v-if="err && !report" class="glass card opt-error-card">
    <div class="note danger"><span>!</span><span>体检失败：{{ err }}</span></div>
    <button class="btn small" @click="loadReport(true)">重试</button>
  </div>
  <div v-else-if="loading && !report" class="opt-skeleton">
    <div class="opt-layout">
      <div class="glass card opt-skel-panel"></div>
      <div class="glass card opt-skel-panel"></div>
    </div>
  </div>

  <template v-else-if="report">
    <div class="opt-layout">
      <div class="opt-left">
        <!-- 紧凑主库健康度卡 -->
        <div class="glass card opt-panel opt-hero-v3">
          <div class="opt-hero-top">
            <div class="opt-hero-label"><span class="opt-hero-dot" :class="pctTone"></span>主库健康度</div>
            <span class="opt-chip">AnkiWeb 上限 300 MiB</span>
          </div>
          <div class="opt-hero-main">
            <strong :class="pctTone">{{ fmtBytes(report.dbBytes) }}</strong>
            <span class="opt-hero-pct" :class="pctTone">{{ report.percent }}%</span>
            <span class="opt-hero-state">
              <template v-if="Number(report.percent) > 100">超出 {{ fmtBytes(Number(report.dbBytes || 0) - LIMIT) }}</template>
              <template v-else>剩余 {{ fmtBytes(Math.max(0, LIMIT - Number(report.dbBytes || 0))) }}</template>
            </span>
          </div>
          <div class="opt-meter-head"><span>0</span><span>85% 提醒</span><span>300 MiB</span></div>
          <div class="opt-meter" :class="pctTone">
            <div class="opt-meter-fill" :style="{ width: Math.min(100, Number(report.percent || 0)) + '%' }"></div>
            <i class="opt-meter-mark" style="left: 85%"></i>
          </div>
          <div class="opt-cap-grid">
            <div><span>未合并 WAL</span><b>{{ fmtBytes(report.walBytes) }}</b></div>
            <div><span>附件 · {{ fmt(report.mediaFiles) }} 个</span><b>{{ fmtBytes(report.mediaBytes) }}</b></div>
            <div><span>目录合计</span><b>{{ fmtBytes(report.totalBytes) }}</b></div>
            <div><span>备份 · {{ report.backupCount }} 份</span><b>{{ fmtBytes(report.backupBytes) }}</b></div>
          </div>
          <div class="opt-hero-foot" :class="pctTone">
            <template v-if="Number(report.percent) > 100">超出上限会导致同步失败，建议先执行一键瘦身。</template>
            <template v-else-if="Number(report.percent) > 85">主库已接近上限，建议压缩后再同步。</template>
            <template v-else>主库处于安全区间；WAL 在 Anki 关闭或折叠后并入主库。</template>
          </div>
        </div>

        <!-- 体检报告：纯数据指标，不再重复容量 -->
        <div class="glass card opt-panel">
          <div class="card-head">
            <h3>体检报告</h3>
            <span class="desc">只读快照 · {{ fmtDateTime(report.generatedAt) }}</span>
            <div class="right"><span class="tag" :class="pctTone">上限占用 {{ report.percent }}%</span></div>
          </div>
          <div class="opt-stat-grid">
            <div class="opt-stat-tile">
              <span class="lb">笔记</span><b>{{ fmt(report.notes) }}</b>
              <small :class="{ warn: report.orphanNotes }">孤立 {{ fmt(report.orphanNotes) }}</small>
            </div>
            <div class="opt-stat-tile">
              <span class="lb">卡片</span><b>{{ fmt(report.cards) }}</b>
              <small :class="{ warn: report.orphanCards }">孤立 {{ fmt(report.orphanCards) }}</small>
            </div>
            <div class="opt-stat-tile">
              <span class="lb">复习记录</span><b>{{ fmt(report.revlog) }}</b>
              <small>自 {{ report.revFirst ? fmtDate(report.revFirst) : '—' }}</small>
            </div>
            <div class="opt-stat-tile">
              <span class="lb">牌组 / 类型</span><b>{{ fmt(report.decks) }} / {{ fmt(report.notetypes) }}</b>
              <small>usn {{ report.usn }} · schema v{{ report.schemaVersion }}</small>
            </div>
            <div class="opt-stat-tile">
              <span class="lb">正文存储</span><b>{{ fmtBytes(report.textRawBytes) }}</b>
              <small>纯文本 {{ (report.textPlainChars / 10000).toFixed(1) }} 万字</small>
            </div>
            <div class="opt-stat-tile">
              <span class="lb">可回收碎片</span><b>{{ fmtBytes(report.freeBytes) }}</b>
              <small>索引 {{ fmtBytes(report.mediaDbBytes) }}</small>
            </div>
          </div>
          <div class="opt-meta-line">上次同步：{{ report.lastSync ? fmtDateTime(report.lastSync) : '从未同步' }}</div>
          <div class="opt-path-copy" :title="'集合：' + report.collectionPath + '\n附件：' + report.mediaDir">
            <span class="opt-path-text">{{ report.collectionPath }}</span>
            <button type="button" class="opt-mini-btn opt-copy-btn" @click="copyPath(report.collectionPath)">复制路径</button>
          </div>
        </div>

        <!-- 分布 -->
        <div class="glass card opt-panel">
          <div class="card-head"><h3>分布</h3><span class="desc">牌组 Top 10 · 表 Top 6 · 附件类型 Top 5</span></div>
          <div class="opt-pair opt-dist">
            <div>
              <div class="opt-deck-head">
                <h4>牌组占用</h4>
                <div class="opt-deck-seg" role="group" aria-label="牌组排序">
                  <button type="button" :class="{ on: deckSortMode === 'size' }" @click="deckSortMode = 'size'">按占用</button>
                  <button type="button" :class="{ on: deckSortMode === 'card' }" @click="deckSortMode = 'card'">按卡片</button>
                </div>
              </div>
              <div v-if="!topDecksView.length" class="muted opt-small-tip">—</div>
              <div v-for="d in topDecksView" :key="d.name" class="opt-pair-row opt-deck-row" :title="deckTip(d)">
                <span class="opt-ellipsis">{{ d.name }}</span>
                <span class="opt-deck-metric">{{ fmtBytes(d.treeTotalBytes) }}<small> · {{ fmt(d.totalCards) }}</small></span>
              </div>
              <button v-if="deckUsageList.length" type="button" class="opt-deck-more" @click="decksOpen = true">查看全部 {{ deckUsageList.length }} 个牌组 →</button>
            </div>
            <div>
              <h4>表占用</h4>
              <div v-if="!report.tables.length" class="muted opt-small-tip">—</div>
              <div v-for="t in report.tables" :key="t.name" class="opt-pair-row"><span>{{ t.name }}</span><span>{{ fmtBytes(t.bytes) }}</span></div>
            </div>
            <div>
              <h4>附件类型</h4>
              <div v-if="!report.mediaExt.length" class="muted opt-small-tip">—</div>
              <div v-for="e in report.mediaExt" :key="e.ext" class="opt-pair-row"><span>{{ e.ext }}</span><span>{{ fmt(e.count) }} 个 · {{ fmtBytes(e.bytes) }}</span></div>
            </div>
          </div>
        </div>

        <!-- 笔记类型重复检查：紧凑横条 -->
        <div class="glass card opt-panel opt-nt-card">
          <div class="opt-nt-row">
            <div class="opt-nt-left">
              <b>笔记类型重复检查</b>
              <span v-if="!report.hasNotetypeTables" class="opt-nt-text">旧版结构（无 notetypes 表），不支持合并</span>
              <span v-else-if="report.dupTypes" class="opt-nt-text warn" :title="(report.dupExamples || []).map(ex => ex.names.join('、') + ' ← 字段 ' + ex.fields.join(' / ')).join('\n')">
                {{ report.dupGroups }} 组 / {{ report.dupTypes }} 个重复类型<span v-if="report.dupExamples && report.dupExamples.length" class="opt-nt-ex"> · 例：{{ report.dupExamples[0].names.join('、') }}</span>
              </span>
              <span v-else class="opt-nt-text ok">未发现同结构重复类型</span>
            </div>
            <span class="tag" :class="!report.hasNotetypeTables ? 'outline' : (report.dupTypes ? 'warn' : 'green')">
              {{ !report.hasNotetypeTables ? '不支持' : (report.dupTypes ? '可深度压缩合并' : '正常') }}
            </span>
          </div>
        </div>
      </div>

      <div class="opt-side">
        <div class="glass card opt-workbench">
          <div class="opt-wb-head">
            <div>
              <div class="opt-wb-title-row">
                <h3>{{ mergeModels ? '深度压缩' : '一键极致瘦身' }}</h3>
                <span class="opt-chip blue">{{ presetLabel }}</span>
              </div>
              <p>清理 → 外置 → 压缩 → VACUUM，一次完成</p>
            </div>
            <button type="button" class="opt-text-btn" :disabled="anyBusy" @click="resetDefaults">恢复推荐</button>
          </div>

          <div class="opt-presets">
            <button
              v-for="p in presets" :key="p.key" type="button"
              class="opt-preset-card" :class="{ on: presetName === p.key }"
              :disabled="anyBusy" :aria-pressed="presetName === p.key" :title="p.desc"
              @click="applyPreset(p.key)"
            >
              <span class="opt-preset-top">
                <span class="opt-preset-name">{{ p.name }}</span>
                <span v-if="p.badge" class="opt-chip blue">{{ p.badge }}</span>
                <span v-if="presetName === p.key" class="opt-preset-check">✓</span>
              </span>
              <span class="opt-preset-param">{{ p.param }}</span>
            </button>
          </div>

          <div class="opt-block">
            <div class="opt-block-title">基础优化</div>
            <div class="opt-row opt-row-line" title="清理指定天数前的复习记录，卡片保留">
              <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="purgeEnabled" :disabled="anyBusy" @click="purgeEnabled = !purgeEnabled">
                <span class="opt-switch" :class="{ on: purgeEnabled }"><i></i></span>
                <span class="opt-line-label">删除旧复习记录</span>
              </button>
              <label class="opt-days">
                <input class="input" type="number" min="1" max="3650" v-model.number="purgeDays" :disabled="!purgeEnabled || anyBusy" />
                <span>天前</span>
              </label>
            </div>
            <div class="opt-grid-2">
              <div class="opt-row opt-row-line" title="深度压缩：仅当字段 / 模板 / CSS 完全相同时合并为一个类型">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="mergeModels" :disabled="anyBusy || !report.hasNotetypeTables" @click="mergeModels = !mergeModels">
                  <span class="opt-switch" :class="{ on: mergeModels }"><i></i></span>
                  <span class="opt-line-label">合并重复类型</span>
                </button>
              </div>
              <div class="opt-row opt-row-line" title="删注释、折叠多余空白，不改变笔记渲染效果">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="compressNotes" :disabled="anyBusy" @click="compressNotes = !compressNotes">
                  <span class="opt-switch" :class="{ on: compressNotes }"><i></i></span>
                  <span class="opt-line-label">压缩笔记正文</span>
                </button>
              </div>
            </div>
          </div>

          <div class="opt-block">
            <div class="opt-block-title">
              <span class="opt-title-flex">瘦身与清理 <span class="opt-block-hint">{{ activeShrinkCount }} 项开启</span></span>
              <button type="button" class="opt-text-btn" :aria-expanded="showAdvanced" @click="showAdvanced = !showAdvanced">
                {{ showAdvanced ? '收起高级' : '高级选项' }}<i class="opt-chev" :class="{ open: showAdvanced }">⌄</i>
              </button>
            </div>
            <div class="opt-row opt-row-highlight opt-row-line" :class="{ on: extractInlineMedia }" title="主库只存文件名，外置附件不计入 300 MiB 同步上限">
              <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="extractInlineMedia" :disabled="anyBusy" @click="extractInlineMedia = !extractInlineMedia">
                <span class="opt-switch" :class="{ on: extractInlineMedia }"><i></i></span>
                <span class="opt-line-label">内联图片 / 音频转外置</span>
                <span class="opt-chip blue">不占上限</span>
              </button>
            </div>

            <div class="opt-grid-2 opt-clean-grid">
              <div class="opt-row opt-row-line" title="清理空白正文 / 空标签正文（默认跳过有复习记录的空笔记）">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupEmpty" :disabled="anyBusy" @click="cleanupEmpty = !cleanupEmpty">
                  <span class="opt-switch" :class="{ on: cleanupEmpty }"><i></i></span>
                  <span class="opt-line-label">清理空笔记</span>
                </button>
              </div>
              <div class="opt-row opt-row-line" title="类型不存在 / 字段数不符的异常笔记">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupMalformed" :disabled="anyBusy" @click="cleanupMalformed = !cleanupMalformed">
                  <span class="opt-switch" :class="{ on: cleanupMalformed }"><i></i></span>
                  <span class="opt-line-label">清理异常笔记</span>
                </button>
              </div>
              <div class="opt-row opt-row-line" title="保留复习最多且 id 最小者，合并标签后删除其余">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupDup" :disabled="anyBusy" @click="cleanupDup = !cleanupDup">
                  <span class="opt-switch" :class="{ on: cleanupDup }"><i></i></span>
                  <span class="opt-line-label">合并重复笔记</span>
                </button>
              </div>
              <div class="opt-row opt-row-line" title="无主卡片 / 无卡片笔记 / 孤立复习记录">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupOrphan" :disabled="anyBusy" @click="cleanupOrphan = !cleanupOrphan">
                  <span class="opt-switch" :class="{ on: cleanupOrphan }"><i></i></span>
                  <span class="opt-line-label">清理孤立对象</span>
                </button>
              </div>
              <div class="opt-row opt-row-line" title="默认移到备份目录可回滚；彻底删除请在高级选项中开启">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupUnused" :disabled="anyBusy" @click="cleanupUnused = !cleanupUnused">
                  <span class="opt-switch" :class="{ on: cleanupUnused }"><i></i></span>
                  <span class="opt-line-label">移走未引用附件</span>
                </button>
              </div>
              <div class="opt-row opt-row-line" title="jpg / png / webp 重编码，收益 ≥ 5% 才替换">
                <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="compressMedia" :disabled="anyBusy" @click="compressMedia = !compressMedia">
                  <span class="opt-switch" :class="{ on: compressMedia }"><i></i></span>
                  <span class="opt-line-label">压缩图片附件</span>
                </button>
              </div>
            </div>
            <div class="opt-inline-param">
              <span class="opt-inline-summary" :title="mediaSettingsSummary">{{ compressMedia ? mediaSettingsSummary : ('附件图片不压缩' + (cleanupPngWebp ? ' · PNG 转 WebP' : '')) }}</span>
              <button type="button" class="opt-text-btn" @click="showAdvanced = !showAdvanced">{{ showAdvanced ? '收起' : '调整' }}</button>
            </div>

            <div v-if="showAdvanced" class="opt-adv-panel">
              <div class="opt-grid-2">
                <div class="opt-row opt-row-line" :class="{ 'opt-row-dim': !cleanupEmpty }" title="默认跳过有复习记录的空笔记；开启会连同复习历史一起删除">
                  <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupStudied" :disabled="anyBusy || !cleanupEmpty" @click="cleanupStudied = !cleanupStudied">
                    <span class="opt-switch danger" :class="{ on: cleanupStudied }"><i></i></span>
                    <span class="opt-line-label">含已复习空笔记</span>
                  </button>
                </div>
                <div class="opt-row opt-row-line" :class="{ 'opt-row-dim': !cleanupUnused }" title="不进入备份目录，被删附件无法恢复">
                  <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupPermanent" :disabled="anyBusy || !cleanupUnused" @click="cleanupPermanent = !cleanupPermanent">
                    <span class="opt-switch danger" :class="{ on: cleanupPermanent }"><i></i></span>
                    <span class="opt-line-label">彻底删除附件</span>
                  </button>
                </div>
                <div class="opt-row opt-row-line" title="≥ 64 KiB、省 ≥ 30% 才替换，改写引用且旧图入备份">
                  <button type="button" class="opt-row-main opt-line-main" role="switch" :aria-checked="cleanupPngWebp" :disabled="anyBusy" @click="cleanupPngWebp = !cleanupPngWebp">
                    <span class="opt-switch" :class="{ on: cleanupPngWebp }"><i></i></span>
                    <span class="opt-line-label">PNG 转 WebP</span>
                  </button>
                </div>
              </div>
              <div class="opt-adv-media" :class="{ 'opt-param-off': !compressMedia }">
                <div class="opt-setting-row">
                  <span class="opt-setting-lb">图片质量</span>
                  <input class="opt-range" type="range" min="60" max="92" step="1" v-model.number="mediaQuality" :disabled="anyBusy || !compressMedia" />
                  <span class="opt-setting-val">{{ mediaQuality }}</span>
                </div>
                <div class="opt-setting-row opt-setting-edge">
                  <span class="opt-setting-lb">最长边</span>
                  <div class="seg opt-seg">
                    <button v-for="o in mediaMaxEdgeOptions" :key="o.v" type="button" :class="{ on: Number(mediaMaxEdge) === o.v }" :disabled="anyBusy || !compressMedia" @click="mediaMaxEdge = o.v">{{ o.label }}</button>
                  </div>
                </div>
              </div>
              <div class="opt-setting-row opt-setting-last">
                <span class="opt-setting-lb">原图备份</span>
                <button type="button" class="opt-row-main opt-inline-switch" role="switch" :aria-checked="backupMedia" :disabled="anyBusy" @click="backupMedia = !backupMedia">
                  <span class="opt-switch small" :class="{ on: backupMedia }"><i></i></span>
                  <span>{{ backupMedia ? '压缩前备份原图' : '不备份原图（不可恢复）' }}</span>
                </button>
              </div>
              <div v-if="!compressMedia" class="opt-small-tip muted opt-adv-note">已关闭「压缩图片附件」，上方质量与尺寸参数暂不参与本次压缩（PNG 转 WebP 仍会沿用质量值）。</div>
            </div>

            <!-- 危险项警示始终常驻，不随高级面板折叠隐藏 -->
            <div v-if="hiddenDangerSummary.length" class="opt-warn-inline" role="alert">
              ⚠ {{ hiddenDangerSummary.join('；') }}
            </div>
          </div>

          <!-- 进度 -->
          <div v-if="busy === 'compress'" class="opt-progress-box">
            <div class="opt-steps">
              <div v-for="(s, i) in stages" :key="s.key" class="opt-step" :class="{ active: i === activeStage, done: i < activeStage }">
                <span class="opt-step-dot"><span v-if="i < activeStage">✓</span><span v-else>{{ i + 1 }}</span></span>
                <span class="opt-step-label">{{ s.label }}</span>
              </div>
            </div>
            <div class="opt-progress-top">
              <b>{{ phaseLabel(progress?.phase) || '准备中' }}</b>
              <span>
                {{ progress?.phase === 'media' ? `${fmt(progress?.done || 0)} / ${fmt(progress?.total || 0)}` : '处理中…' }}
                <template v-if="Number(progress?.savedBytes) > 0"> · 已省 {{ fmtBytes(progress.savedBytes) }}</template>
              </span>
            </div>
            <div class="opt-bar" role="progressbar" :aria-valuenow="overallPct" aria-valuemin="0" aria-valuemax="100"><i :style="{ width: overallPct + '%' }"></i></div>
            <div class="opt-progress-foot">
              <span class="opt-progress-cur" :title="progress?.current">{{ progress?.current || '正在准备…' }}</span>
              <button type="button" class="opt-cancel-btn" :disabled="cancelling" @click="cancelCompress">{{ cancelling ? '取消中…' : '取消' }}</button>
            </div>
          </div>

          <!-- 操作栏（不再吸底遮挡设置行） -->
          <div class="opt-actionbar">
            <div class="opt-action-main">
              <button type="button" class="btn primary opt-main-btn" :disabled="anyBusy || (mergeModels && !report.hasNotetypeTables)" @click="doCompress">
                <span class="opt-spark">✦</span>{{ primaryLabel }}
              </button>
              <button type="button" class="btn opt-sub-btn" :disabled="anyBusy" @click="previewCompress">{{ busy === 'cp-preview' ? '预估中…' : '预估可省空间' }}</button>
            </div>
            <div class="opt-backup-line" :title="'备份至 ' + (backupRoot || 'AnkiHub 备份目录')">备份至 {{ backupRoot || 'AnkiHub 备份目录' }}</div>
          </div>
        </div>
      </div>
    </div>

    <!-- 更多工具 -->
    <div class="opt-more">
      <div class="opt-more-head">
        <h3>更多工具</h3>
        <span>单点优化 · 可先预览，再执行</span>
      </div>
      <div class="opt-more-grid">
        <div class="glass card opt-tool">
          <div class="opt-tool-top">
            <div class="opt-tool-icon blue">W</div>
            <div class="opt-tool-title">只折叠 WAL <span class="tag blue">快速</span></div>
          </div>
          <p>wal_checkpoint(TRUNCATE) 并清空 -wal/-shm，不改任何数据，适合同步前快速瘦身。</p>
          <button type="button" class="btn small opt-tool-btn" :disabled="anyBusy" @click="doFold">{{ busy === 'fold' ? '折叠中…' : '立即折叠' }}</button>
        </div>
        <div class="glass card opt-tool">
          <div class="opt-tool-top">
            <div class="opt-tool-icon violet">S</div>
            <div class="opt-tool-title">样式去重合并 <span class="tag green">视觉无损</span></div>
          </div>
          <p>同字段 + 同 CSS、仅模板缩放百分比不同的类型合并成一个。当前 {{ fmt(report.notetypes) }} 个类型。</p>
          <button type="button" class="btn small opt-tool-btn" :disabled="anyBusy || !report.hasNotetypeTables" @click="previewStyles">{{ busy === 'styles' ? '预览中…' : '预览样式去重' }}</button>
        </div>
        <div class="glass card opt-tool">
          <div class="opt-tool-top">
            <div class="opt-tool-icon green">M</div>
            <div class="opt-tool-title">附件体检 / 无损去重 <span class="tag green">不删文件</span></div>
          </div>
          <p>统计未引用、精确重复与引用缺失；去重只改引用，文件留给 Anki「检查媒体」处理。当前 {{ fmt(report.mediaFiles) }} 个附件。</p>
          <button type="button" class="btn small opt-tool-btn" :disabled="anyBusy" @click="previewMedia">{{ busy === 'media' ? '体检中…' : '体检附件' }}</button>
        </div>
      </div>
    </div>

    <!-- 样式去重预览 -->
    <div v-if="stylePreview" class="glass card opt-preview-v2 opt-preview-blue">
      <div class="opt-preview-head">
        <div>
          <h3>样式去重预览</h3>
          <p>同字段 + 同 CSS 的笔记类型合并，不改变笔记内容</p>
        </div>
        <span class="opt-chip blue">{{ stylePreview.before }} → {{ stylePreview.after }} 个类型</span>
      </div>
      <template v-if="stylePreview.groups">
        <div class="opt-preview-kv">
          <div><span>合并组</span><b>{{ stylePreview.groups }} 组 · 涉及 {{ stylePreview.types }} 个类型</b></div>
        </div>
        <div class="opt-list">
          <div v-for="(it, i) in stylePreview.items.slice(0, 5)" :key="i" class="opt-list-item">
            {{ it.samples.join('、') }}<span v-if="1 + it.rest.length > it.samples.length"> 等</span>
            <br>→「{{ it.name }}」· {{ fmt(it.notes) }} 条笔记 · 缩放 {{ it.zooms.slice(0, 6).join('/') || '-' }}
          </div>
          <div v-if="stylePreview.items.length > 5" class="opt-small-tip muted">…其余 {{ stylePreview.items.length - 5 }} 组略</div>
        </div>
        <div class="note warn" style="margin-top:10px"><span>⚠</span><span>合并只改类型归属，不动笔记内容；个别牌组字号会有几个百分点的差异。</span></div>
        <div class="opt-op-actions" style="margin-top:10px">
          <button type="button" class="btn primary small" :disabled="anyBusy" @click="runStyleMerge">{{ busy === 'style-run' ? '合并中…' : '执行样式去重' }}</button>
          <button type="button" class="btn small" :disabled="anyBusy" @click="stylePreview = null">取消</button>
        </div>
      </template>
      <template v-else>
        <div class="note info"><span>✓</span><span>没有可合并的样式（当前 {{ stylePreview.before }} 个类型）。</span></div>
        <div class="opt-op-actions" style="margin-top:10px"><button type="button" class="btn small" @click="stylePreview = null">关闭</button></div>
      </template>
    </div>

    <!-- 附件体检预览 -->
    <div v-if="mediaPreview" class="glass card opt-preview-v2 opt-preview-green">
      <div class="opt-preview-head">
        <div>
          <h3>附件体检</h3>
          <p>未引用 / 精确重复 / 引用缺失概览</p>
        </div>
        <span class="opt-chip" :class="mediaPreview.dupFiles ? 'warn' : 'green'">{{ mediaPreview.dupFiles ? '可去重' : '无重复' }}</span>
      </div>
      <div class="opt-preview-grid">
        <div class="opt-pinfo"><span>媒体文件</span><b>{{ fmt(mediaPreview.fileCount) }} 个</b><small>{{ fmtBytes(mediaPreview.totalBytes) }}</small></div>
        <div class="opt-pinfo"><span>未引用</span><b>{{ fmt(mediaPreview.unusedCount) }} 个</b><small>{{ fmtBytes(mediaPreview.unusedBytes) }}</small></div>
        <div class="opt-pinfo"><span>精确重复</span><b>{{ fmt(mediaPreview.dupFiles) }} 个可省</b><small>{{ fmtBytes(mediaPreview.dupBytes) }}</small></div>
        <div class="opt-pinfo"><span>引用缺失</span><b>{{ fmt(mediaPreview.missingCount) }} 个</b><small>需 Anki 检查媒体</small></div>
      </div>
      <div v-if="mediaPreview.dupExamples.length" class="opt-list">
        <div v-for="(g, i) in mediaPreview.dupExamples" :key="i" class="opt-list-item">
          {{ g.names.length }} 份同内容各 {{ fmtBytes(g.size) }}：{{ g.names.slice(0, 3).join('、') }}{{ g.names.length > 3 ? ' …' : '' }}
        </div>
      </div>
      <div v-if="mediaPreview.unusedSample.length" class="muted opt-path-line">未引用示例：{{ mediaPreview.unusedSample.slice(0, 5).join('、') }}</div>
      <div v-if="mediaPreview.missingSample.length" class="muted opt-path-line">缺失示例：{{ mediaPreview.missingSample.slice(0, 5).join('、') }}</div>
      <div class="note warn" style="margin-top:10px"><span>⚠</span><span>去重只改引用，不删文件；删文件交给 Anki 的「工具 → 检查媒体」。</span></div>
      <div class="opt-op-actions" style="margin-top:10px;flex-wrap:wrap">
        <button type="button" class="btn small" :disabled="anyBusy" @click="exportMediaCsv">{{ busy === 'csv' ? '导出中…' : '导出 CSV' }}</button>
        <button type="button" class="btn primary small" :disabled="anyBusy || !mediaPreview.dupFiles" @click="runMediaDedupe">{{ busy === 'media-run' ? '合并中…' : '合并重复引用' }}</button>
        <button type="button" class="btn small" :disabled="anyBusy" @click="mediaPreview = null">关闭</button>
      </div>
    </div>

    <!-- 操作结果 -->
    <div v-if="result" class="glass card opt-result-v2" :class="'tone-' + result.tone">
      <div class="opt-result-hero">
        <div class="opt-result-icon" :class="result.tone">{{ result.tone === 'red' ? '!' : result.tone === 'warn' ? '!' : '✓' }}</div>
        <div class="opt-result-headline">
          <h3>{{ result.title }}</h3>
          <p>{{ result.tone === 'red' ? '请查看错误信息' : result.tone === 'warn' ? '已完成的部分保留，可查看下方明细' : '已完成，备份已保留' }}</p>
        </div>
        <div v-if="result.freed != null" class="opt-result-freed">
          <span>释放</span>
          <b>{{ fmtBytes(result.freed) }}</b>
        </div>
      </div>
      <div v-if="result.freed != null" class="opt-result-compare">
        <div class="opt-compare-labels"><span>压缩前 {{ fmtBytes(result.before) }}</span><span>压缩后 {{ fmtBytes(result.after) }}</span></div>
        <div class="opt-compare-bar"><i :style="{ width: result.before ? Math.max(4, Math.min(100, (Number(result.after) / Number(result.before)) * 100)) + '%' : '100%' }"></i></div>
      </div>
      <div v-if="result.cards && result.cards.length" class="opt-result-cards">
        <div v-for="c in result.cards" :key="c.title" class="opt-rcard" :class="'tone-' + (c.tone || 'blue')">
          <div class="opt-rcard-title">{{ c.title }}</div>
          <div class="opt-rcard-val">{{ c.value }}</div>
          <div class="opt-rcard-sub">{{ c.sub }}</div>
        </div>
      </div>
      <div v-if="result.lines && result.lines.length" class="kv opt-result-lines">
        <div v-for="(l, i) in result.lines" :key="i" class="kv-row"><span class="k">{{ l.k }}</span><span class="v" style="word-break:break-all">{{ l.v }}</span></div>
      </div>
      <div v-if="result.backup" class="opt-result-backup">
        <span class="opt-result-backup-path">{{ result.backup }}</span>
        <button type="button" class="opt-mini-btn" @click="copyPath(result.backup)">复制路径</button>
      </div>
      <div v-if="result.next === 'sync' || result.next === 'media'" class="opt-next">
        <b>下一步</b>
        <ol>
          <li>打开 Anki →「工具 → 检查数据库」</li>
          <li>「工具 → 检查媒体」{{ result.next === 'media' ? '→ 删除未使用文件' : '确认无缺失 / 未使用' }}</li>
          <li>点击同步{{ result.next === 'sync' ? '（已抬 scm，会全量上传）' : '（媒体删除随之上传）' }}</li>
        </ol>
      </div>
      <div class="opt-result-tip">出问题可把备份目录里的 collection.anki2 复制回集合目录覆盖，再打开 Anki。</div>
    </div>
  </template>

  <!-- 预估弹层 -->
  <Teleport to="body">
    <div v-if="previewOpen || confirmState || decksOpen" class="opt-modal-mask" @click.self="onMaskClose">
      <div v-if="previewOpen" class="opt-modal opt-modal-lg" role="dialog" aria-modal="true" aria-labelledby="opt-preview-title">
        <div class="opt-modal-head">
          <div>
            <h3 id="opt-preview-title">瘦身预估</h3>
            <p>只读快照估算，不修改任何数据</p>
          </div>
          <button type="button" class="opt-modal-close" aria-label="关闭" @click="closePreview()">×</button>
        </div>
        <div class="opt-modal-body">
          <div v-if="previewLoading || busy === 'cp-preview'" class="opt-preview-loading">
            <span class="opt-spinner"></span>
            <div><b>正在并行扫描与抽样估算…</b><p>大库首次约需数秒；相同参数且集合未变时秒开，可随时关闭窗口</p></div>
          </div>
          <div v-else-if="previewError" class="note danger"><span>!</span><span>预估失败：{{ previewError }}</span></div>
          <template v-else-if="compressPreview">
            <div class="opt-preview-total">
              <div class="opt-preview-total-main">
                <span>预计可回收合计</span>
                <b>{{ fmtBytes(previewTotal) }}</b>
              </div>
              <div class="opt-preview-minis">
                <div><span>主库可减</span><b>{{ fmtBytes(previewMainShrink) }}</b></div>
                <div><span>附件可省</span><b>{{ fmtBytes(previewMediaSaved) }}</b></div>
                <div><span>清理可回收</span><b>{{ fmtBytes(compressPreview.cleanup?.estimatedReclaimBytes || 0) }}</b></div>
              </div>
            </div>

            <div class="opt-preview-section">
              <div class="opt-preview-sec-head"><h4>内联附件外置</h4><span>{{ fmt(compressPreview.inlineMedia?.items) }} 处 / {{ fmt(compressPreview.inlineMedia?.notes) }} 条笔记</span></div>
              <div class="opt-preview-rows">
                <div><span>主库预计缩减</span><b>约 {{ fmtBytes(compressPreview.inlineMedia?.dbShrinkEstimate) }}</b></div>
                <div><span>新建附件</span><b>{{ fmt(compressPreview.inlineMedia?.newFiles) }} 个 / {{ fmtBytes(compressPreview.inlineMedia?.newMediaBytes) }}</b></div>
                <div v-if="Number(compressPreview.inlineMedia?.cssInlineCount) > 0"><span>CSS 内联资源</span><b>{{ fmt(compressPreview.inlineMedia.cssInlineCount) }} 处（仅提示，不自动改写）</b></div>
              </div>
            </div>

            <div class="opt-preview-section">
              <div class="opt-preview-sec-head"><h4>清理可回收</h4><span>约 {{ fmtBytes(compressPreview.cleanup?.estimatedReclaimBytes) }}</span></div>
              <div class="opt-preview-rows">
                <div><span>空笔记 / 异常 / 重复</span><b>{{ fmt(compressPreview.cleanup?.emptyNotes?.count) }} / {{ fmt(compressPreview.cleanup?.malformedNotes?.count) }} / {{ fmt(compressPreview.cleanup?.duplicateNotes?.notes) }}（{{ fmt(compressPreview.cleanup?.duplicateNotes?.groups) }} 组）</b></div>
                <div v-if="Number(compressPreview.cleanup?.emptyNotes?.skippedStudied) > 0"><span>含复习空笔记</span><b>{{ fmt(compressPreview.cleanup.emptyNotes.skippedStudied) }} 条默认跳过</b></div>
                <div><span>孤立对象</span><b>笔记 {{ fmt(compressPreview.cleanup?.orphan?.notes) }} / 卡片 {{ fmt(compressPreview.cleanup?.orphan?.cards) }} / 复习 {{ fmt(compressPreview.cleanup?.orphan?.revlog) }}</b></div>
                <div><span>未引用附件</span><b>{{ fmt(compressPreview.cleanup?.unusedMedia?.count) }} 个 / {{ fmtBytes(compressPreview.cleanup?.unusedMedia?.bytes) }}</b></div>
                <div><span>重复引用可再省</span><b>{{ fmtBytes(compressPreview.cleanup?.dupMediaAfterDedupe?.bytes) }}</b></div>
                <div v-if="compressPreview.cleanup?.pngToWebpEstimate"><span>PNG 转 WebP</span><b>{{ fmt(compressPreview.cleanup.pngToWebpEstimate.candidates) }} 个候选 · 约省 {{ fmtBytes(compressPreview.cleanup.pngToWebpEstimate.estimatedSavedBytes) }}</b></div>
              </div>
            </div>

            <div class="opt-preview-section">
              <div class="opt-preview-sec-head"><h4>附件图片与笔记内容</h4><span>抽样重编码估算</span></div>
              <div class="opt-preview-rows">
                <div><span>笔记内容</span><b>{{ fmt(compressPreview.content?.changedNotes) }} / {{ fmt(compressPreview.content?.totalNotes) }} 条可压缩 · 约省 {{ fmtBytes(compressPreview.content?.saved) }}</b></div>
                <div><span>附件图片候选</span><b>{{ fmt(compressPreview.media?.candidates) }} 个 / {{ fmtBytes(compressPreview.media?.candidateBytes) }}</b></div>
                <div><span>预计可省</span><b>约 {{ fmtBytes(compressPreview.media?.estimatedSavedBytes) }}（{{ fmt(compressPreview.media?.estimatedReplaced) }} 个可替换）</b></div>
                <div><span>抽样估算</span><b>{{ fmt(compressPreview.media?.sampled) }} 个样本 · 平均省 {{ (Number(compressPreview.media?.sampleRatio || 0) * 100).toFixed(1) }}%</b></div>
                <div v-if="Number(mediaMaxEdge) > 0"><span>超过最长边</span><b>{{ fmt(compressPreview.media?.overMaxEdge) }} 个会被缩放</b></div>
              </div>
              <div v-if="compressPreview.media?.byExt && compressPreview.media.byExt.length" class="opt-ext-tags">
                <span v-for="e in compressPreview.media.byExt" :key="e.ext" class="opt-chip">{{ e.ext }} {{ fmt(e.count) }} 个 / {{ fmtBytes(e.bytes) }}</span>
              </div>
            </div>
            <div class="opt-small-tip muted">预估仅供参考：实际只替换严格更短且收益 ≥ 5% 的文件；动图与 APNG 会被跳过；清理与内联外置需在设置中勾选后才会执行。</div>
          </template>
        </div>
        <div class="opt-modal-foot">
          <button type="button" class="btn" @click="closePreview()">关闭</button>
          <button type="button" class="btn primary" :disabled="anyBusy || !compressPreview" @click="startFromPreview">按当前设置开始</button>
        </div>
      </div>

      <div v-if="decksOpen && report" class="opt-modal opt-modal-lg opt-deck-modal" role="dialog" aria-modal="true" aria-labelledby="opt-decks-title">
        <div class="opt-modal-head">
          <div>
            <h3 id="opt-decks-title">牌组占用</h3>
            <p>主库表页 + 引用附件分摊估算 · 共 {{ deckUsageList.length }} 个牌组节点</p>
          </div>
          <button type="button" class="opt-modal-close" aria-label="关闭" @click="decksOpen = false">×</button>
        </div>
        <div class="opt-modal-body opt-deck-modal-body">
          <div class="opt-deck-tools">
            <input v-model.trim="deckModalQuery" class="input opt-deck-search" type="search" placeholder="筛选牌组名称…" />
            <label class="opt-check opt-deck-check"><input v-model="deckIncludeChildren" type="checkbox" /> 含子牌组</label>
            <span class="opt-deck-unattr">未归属 / 公共 {{ fmtBytes(report.deckUnattributedBytes || 0) }}</span>
          </div>
          <div class="opt-deck-table-wrap">
            <table class="opt-deck-table">
              <thead>
                <tr>
                  <th class="sortable" @click="toggleDeckSort('name')">牌组 <i>{{ deckModalSort.key === 'name' ? (deckModalSort.dir === 'asc' ? '↑' : '↓') : '↕' }}</i></th>
                  <th class="num sortable" @click="toggleDeckSort('cards')">卡片 <i>{{ deckModalSort.key === 'cards' ? (deckModalSort.dir === 'desc' ? '↓' : '↑') : '↕' }}</i></th>
                  <th class="num sortable" @click="toggleDeckSort('db')">主库估算 <i>{{ deckModalSort.key === 'db' ? (deckModalSort.dir === 'desc' ? '↓' : '↑') : '↕' }}</i></th>
                  <th class="num sortable" @click="toggleDeckSort('media')">附件估算 <i>{{ deckModalSort.key === 'media' ? (deckModalSort.dir === 'desc' ? '↓' : '↑') : '↕' }}</i></th>
                  <th class="num sortable" @click="toggleDeckSort('total')">合计 <i>{{ deckModalSort.key === 'total' ? (deckModalSort.dir === 'desc' ? '↓' : '↑') : '↕' }}</i></th>
                </tr>
              </thead>
              <tbody>
                <tr v-for="d in deckRowsView" :key="d.name" :title="d.name">
                  <td>
                    <span class="opt-deck-indent" :style="{ paddingLeft: (deckIncludeChildren ? d.depth * 14 : 0) + 'px' }">{{ deckDisplayName(d) }}</span>
                  </td>
                  <td class="num">{{ fmt(deckIncludeChildren ? d.totalCards : d.cards) }}</td>
                  <td class="num">{{ fmtBytes(deckIncludeChildren ? d.treeDbBytes : d.dbBytes) }}</td>
                  <td class="num">{{ fmtBytes(deckIncludeChildren ? d.treeMediaBytes : d.mediaBytes) }}</td>
                  <td class="num opt-deck-total">{{ fmtBytes(deckIncludeChildren ? d.treeTotalBytes : d.totalBytes) }}</td>
                </tr>
              </tbody>
            </table>
            <div v-if="!deckRowsView.length" class="muted opt-small-tip opt-deck-empty">没有匹配的牌组</div>
          </div>
          <div class="opt-small-tip muted opt-deck-note">
            估算口径：主库按 notes / cards / revlog 表页与笔记权重分摊，附件按引用笔记与卡片分布均摊，同一笔记或附件不重复计入；模板 / CSS、共享索引、孤立对象与未引用附件计入「未归属 / 公共」，因此各牌组之和可能小于磁盘总量。开启「含子牌组」时父牌组包含子牌组，父子同时列出不能直接相加。
          </div>
        </div>
        <div class="opt-modal-foot">
          <button type="button" class="btn" @click="decksOpen = false">关闭</button>
        </div>
      </div>

      <div v-if="confirmState" class="opt-modal opt-modal-md" role="dialog" aria-modal="true" aria-labelledby="opt-confirm-title">
        <div class="opt-modal-head">
          <div>
            <h3 id="opt-confirm-title">{{ confirmState.title }}</h3>
            <p v-if="confirmState.ankiLine">{{ confirmState.ankiLine }}</p>
          </div>
          <button type="button" class="opt-modal-close" aria-label="关闭" @click="settleConfirm(false)">×</button>
        </div>
        <div class="opt-modal-body">
          <p v-if="confirmState.content" class="opt-confirm-text">{{ confirmState.content }}</p>
          <ol v-if="confirmState.steps && confirmState.steps.length" class="opt-confirm-steps">
            <li v-for="(s, i) in confirmState.steps" :key="i"><span class="opt-step-no">{{ i + 1 }}</span><span>{{ s }}</span></li>
          </ol>
          <div v-if="confirmState.warns && confirmState.warns.length" class="opt-confirm-warns">
            <div class="opt-confirm-warns-title">需要注意</div>
            <p v-for="(w, i) in confirmState.warns" :key="i">⚠ {{ w }}</p>
          </div>
          <div v-if="confirmState.backup" class="opt-confirm-meta"><span>备份目录</span><b>{{ confirmState.backup }}</b></div>
        </div>
        <div class="opt-modal-foot">
          <button type="button" class="btn" @click="settleConfirm(false)">取消</button>
          <button type="button" class="btn" :class="confirmState.danger ? 'opt-btn-danger' : 'primary'" @click="settleConfirm(true)">{{ confirmState.positiveText }}</button>
        </div>
      </div>
    </div>
  </Teleport>
</div>
</template>