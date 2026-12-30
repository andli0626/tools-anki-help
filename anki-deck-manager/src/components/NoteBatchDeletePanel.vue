<script setup>
import { ref, computed, watch, onMounted, onUnmounted } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { message } from '../ui'

const props = defineProps({
  decks: { type: Array, default: () => [] },
})
const emit = defineEmits(['changed'])

const STATE_OPTIONS = [
  { key: 'new', label: '新卡' },
  { key: 'learning', label: '学习中' },
  { key: 'review', label: '复习中' },
  { key: 'suspended', label: '已暂停' },
  { key: 'buried', label: '已埋藏' },
]
const STATE_LABEL = Object.fromEntries(STATE_OPTIONS.map(s => [s.key, s.label]))
const YEAR_PRESETS = [
  { key: '1', label: '1 年以上' },
  { key: '2', label: '2 年以上' },
  { key: '3', label: '3 年以上' },
]

// —— 状态 ——
const options = ref({ noteTypes: [], totalNotes: 0, oldestCreated: null, newestCreated: null })
const loadingOptions = ref(false)
const scopeMode = ref('all')
const timeBasis = ref('created')
const timePreset = ref('none') // none | 1 | 2 | 3 | custom
const beforeDate = ref('')
const afterDate = ref('')
const keywordsInput = ref('')
const keywordMode = ref('any')
const keywordScope = ref('all')
const keywordRegex = ref(false)
const caseSensitive = ref(false)
const stripHtml = ref(true)
const selectedTypes = ref([])
const tagsAnyInput = ref('')
const tagsExcludeInput = ref('')
const stateFilter = ref([])
const reviewFilter = ref('any')
const minLapses = ref('')
const excluded = ref(new Set())

const preview = ref(null)
const previewStale = ref(false)
const err = ref('')
const busy = ref('') // '' | 'preview' | 'delete'
const progress = ref(null)
const lastDelete = ref(null)
const confirmVisible = ref(false)
const confirmChecked = ref(false)
const openSections = ref({ time: true, keyword: false, more: false })
let unlisten = null

const fmt = n => Number(n || 0).toLocaleString('zh-CN')
const pad2 = n => String(n).padStart(2, '0')
function fmtDate(ms) {
  if (!ms) return '-'
  const d = new Date(Number(ms))
  if (isNaN(d.getTime())) return '-'
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())}`
}
function fmtDateTime(ms) {
  if (!ms) return '-'
  const d = new Date(Number(ms))
  if (isNaN(d.getTime())) return '-'
  return `${d.getFullYear()}-${pad2(d.getMonth() + 1)}-${pad2(d.getDate())} ${pad2(d.getHours())}:${pad2(d.getMinutes())}`
}
function fmtDateSec(sec) {
  if (!sec) return '-'
  return fmtDateTime(Number(sec) * 1000)
}
function yearsAgoDate(n) {
  const d = new Date()
  const target = new Date(d.getFullYear() - n, d.getMonth(), d.getDate())
  return `${target.getFullYear()}-${pad2(target.getMonth() + 1)}-${pad2(target.getDate())}`
}
function parseTerms(s) {
  return String(s || '').split(/[\s,，;；]+/).map(x => x.trim()).filter(Boolean)
}

// 时间快捷：1/2/3 年前（用本地自然日计算，不依赖手工推算）
const effectiveBefore = computed(() => {
  if (timePreset.value === 'none') return ''
  if (timePreset.value === 'custom') return beforeDate.value
  const n = Number(timePreset.value)
  return n > 0 ? yearsAgoDate(n) : ''
})
const effectiveAfter = computed(() => timePreset.value === 'custom' ? afterDate.value : '')
const cutoffHint = computed(() => {
  if (timePreset.value === 'none' || timePreset.value === 'custom') return ''
  const basis = timeBasis.value === 'modified' ? '最后修改时间' : '创建时间'
  return `「${timePreset.value} 年以上」= ${basis}早于 ${effectiveBefore.value}（本地时间 00:00 前，不含当日）`
})

const optionsTypes = computed(() => options.value?.noteTypes || [])

function buildFilter() {
  return {
    decks: scopeMode.value === 'selected' ? [...props.decks] : null,
    timeBasis: timeBasis.value,
    beforeDate: effectiveBefore.value || null,
    afterDate: effectiveAfter.value || null,
    keywords: parseTerms(keywordsInput.value),
    keywordMode: keywordMode.value,
    keywordScope: keywordScope.value,
    keywordRegex: keywordRegex.value,
    caseSensitive: caseSensitive.value,
    stripHtml: stripHtml.value,
    noteTypes: [...selectedTypes.value],
    tagsAny: parseTerms(tagsAnyInput.value),
    tagsExclude: parseTerms(tagsExcludeInput.value),
    cardStates: [...stateFilter.value],
    reviewFilter: reviewFilter.value,
    minLapses: (() => {
      const n = Number(minLapses.value)
      return Number.isFinite(n) && n > 0 ? Math.floor(n) : null
    })(),
    excludeNoteIds: [...excluded.value],
  }
}
function hasAnyCondition() {
  const f = buildFilter()
  return !!(
    (f.decks && f.decks.length) || f.beforeDate || f.afterDate ||
    f.keywords.length || f.noteTypes.length || f.tagsAny.length || f.tagsExclude.length ||
    f.cardStates.length || f.reviewFilter !== 'any' || (f.minLapses && f.minLapses > 0)
  )
}

const filterKey = computed(() => JSON.stringify(buildFilter()) + '|' + props.decks.join('|'))

const pct = computed(() => {
  if (!progress.value?.total) return 0
  return Math.min(100, Math.round((progress.value.done / progress.value.total) * 100))
})
const canDelete = computed(() =>
  !!preview.value && preview.value.matchedNotes > 0 && !previewStale.value && !busy.value && !loadingOptions.value
)
const excludeDirty = computed(() => {
  const rep = preview.value
  if (!rep) return false
  return (rep.excludedNotes || 0) > 0 && excluded.value.size !== (rep.excludedNotes || 0)
})
const items = computed(() => preview.value?.items || [])
const summary = computed(() => preview.value?.stateSummary || {})
const checkedCount = computed(() => preview.value?.matchedNotes || 0)

function toggleSection(k) {
  openSections.value = { ...openSections.value, [k]: !openSections.value[k] }
}
function toggleType(name) {
  const s = new Set(selectedTypes.value)
  if (s.has(name)) s.delete(name)
  else s.add(name)
  selectedTypes.value = [...s]
}
function toggleState(key) {
  const s = new Set(stateFilter.value)
  if (s.has(key)) s.delete(key)
  else s.add(key)
  stateFilter.value = [...s]
}
function toggleExclude(id) {
  const s = new Set(excluded.value)
  if (s.has(id)) s.delete(id)
  else s.add(id)
  excluded.value = s
  previewStale.value = true
}
function clearExcluded() {
  if (!excluded.value.size) return
  excluded.value = new Set()
  previewStale.value = true
}

function resetConditions() {
  scopeMode.value = 'all'
  timeBasis.value = 'created'
  timePreset.value = 'none'
  beforeDate.value = ''
  afterDate.value = ''
  keywordsInput.value = ''
  keywordMode.value = 'any'
  keywordScope.value = 'all'
  keywordRegex.value = false
  caseSensitive.value = false
  stripHtml.value = true
  selectedTypes.value = []
  tagsAnyInput.value = ''
  tagsExcludeInput.value = ''
  stateFilter.value = []
  reviewFilter.value = 'any'
  minLapses.value = ''
  excluded.value = new Set()
  previewStale.value = !!preview.value
  preview.value = null
  lastDelete.value = null
  err.value = ''
}

function applyPreset(kind) {
  if (kind === '1y' || kind === '2y' || kind === '3y') {
    timeBasis.value = 'created'
    timePreset.value = kind[0]
    afterDate.value = ''
    reviewFilter.value = 'any'
  } else if (kind === '1y-never') {
    timeBasis.value = 'created'
    timePreset.value = '1'
    afterDate.value = ''
    reviewFilter.value = 'never'
  }
  openSections.value = { ...openSections.value, time: true }
}

// 分布项点击自动填入条件
function applyYear(y) {
  const n = parseInt(y, 10)
  if (!Number.isFinite(n)) return
  timePreset.value = 'custom'
  afterDate.value = `${y}-01-01`
  beforeDate.value = `${n + 1}-01-01`
  openSections.value = { ...openSections.value, time: true }
}
function onClickNotetype(t) {
  toggleType(t.key)
  openSections.value = { ...openSections.value, more: true }
}

async function loadOptions() {
  loadingOptions.value = true
  try {
    options.value = await invoke('note_batch_options')
  } catch (e) {
    err.value = String(e)
  } finally {
    loadingOptions.value = false
  }
}

async function runPreview(keepResult = false) {
  if (busy.value) return
  if (scopeMode.value === 'selected' && !props.decks.length) {
    message.warning('上方还没有勾选牌组，请先勾选或切换到「全部牌组」')
    return
  }
  if (!hasAnyCondition()) {
    message.warning('请至少设置一个筛选条件（时间 / 关键词 / 笔记类型 / 标签 / 卡片状态 / 复习情况 / 牌组范围）')
    return
  }
  const filter = buildFilter()
  if (filter.afterDate && filter.beforeDate && filter.afterDate >= filter.beforeDate) {
    message.warning('日期范围无效：起始日期必须早于截止日期')
    return
  }
  busy.value = 'preview'
  err.value = ''
  if (!keepResult) lastDelete.value = null
  try {
    const rep = await invoke('note_batch_preview', { filter })
    preview.value = rep
    previewStale.value = false
    // 清理已不在匹配范围内的排除项（历史条件下残留的排除 ID 不再有意义时可保留，由用户清空）
  } catch (e) {
    err.value = String(e)
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

function openConfirm() {
  if (!canDelete.value) return
  confirmChecked.value = false
  confirmVisible.value = true
}
function closeConfirm() {
  if (busy.value === 'delete') return
  confirmVisible.value = false
}
async function doDelete() {
  if (!canDelete.value || !confirmChecked.value || busy.value) return
  const filter = buildFilter()
  const rep = preview.value
  confirmVisible.value = false
  busy.value = 'delete'
  err.value = ''
  lastDelete.value = null
  progress.value = { phase: 'delete', done: 0, total: rep?.matchedNotes || 0, failed: 0 }
  try {
    const res = await invoke('note_batch_delete', { filter })
    lastDelete.value = res
    if (res.failed > 0) {
      message.warning(`已删除 ${fmt(res.deleted)} 条，失败 ${fmt(res.failed)} 条`)
    } else {
      message.success(`已删除 ${fmt(res.deleted)} 条笔记（连带 ${fmt(res.cards)} 张卡片）`)
    }
    emit('changed')
    loadOptions()
    busy.value = ''
    await runPreview(true)
  } catch (e) {
    err.value = String(e)
    message.error(String(e))
  } finally {
    busy.value = ''
    progress.value = null
  }
}

// 条件变化 → 预览过期提示
watch(filterKey, () => {
  if (preview.value) previewStale.value = true
})

onMounted(async () => {
  await loadOptions()
  try {
    unlisten = await listen('note-batch-progress', e => {
      progress.value = e.payload || null
    })
  } catch (_) {}
})
onUnmounted(() => {
  if (unlisten) { try { unlisten() } catch (_) {} }
})
</script>

<template>
  <div class="glass card nbd-card">
    <div class="card-head">
      <h3>按条件批量删除笔记</h3>
      <span class="desc">按时间 / 关键词 / 笔记类型 / 标签 / 卡片状态 / 牌组范围筛选笔记：先只读预览核对，再勾选确认删除</span>
      <div class="right">
        <span v-if="options.totalNotes" class="tag outline">全库 {{ fmt(options.totalNotes) }} 条笔记 · 最早 {{ fmtDate(options.oldestCreated) }}</span>
        <button class="btn mini" :disabled="loadingOptions || busy === 'delete'" @click="loadOptions">刷新选项</button>
      </div>
    </div>

    <!-- 快捷预设 -->
    <div class="nbd-toolbar">
      <span class="nbd-label">快捷筛选</span>
      <button v-for="p in YEAR_PRESETS" :key="p.key" class="btn chip" :class="{ on: timePreset === p.key && timeBasis === 'created' && reviewFilter === 'any' }" :disabled="busy === 'delete'" @click="applyPreset(p.key + 'y')">
        {{ p.label }}（创建）
      </button>
      <button class="btn chip" :class="{ on: timePreset === '1' && reviewFilter === 'never' }" :disabled="busy === 'delete'" @click="applyPreset('1y-never')">1 年以上 · 从未学习</button>
      <button class="btn mini" :disabled="busy === 'delete'" @click="resetConditions">重置条件</button>
      <span class="nbd-hint">预设会修改时间/复习条件，不会自动扫描；设置后在下方点「只读预览」</span>
    </div>

    <!-- 1. 范围与时间 -->
    <div class="nbd-sec">
      <div class="nbd-sec-head" @click="toggleSection('time')">
        <span class="nbd-caret" :class="{ open: openSections.time }">▸</span>
        <b>① 范围与时间</b>
        <span class="nbd-hint">时间默认按笔记创建时间（Anki notes.id）<template v-if="scopeMode === 'selected'">；范围=上方勾选的 {{ props.decks.length }} 个牌组（含子树）</template></span>
      </div>
      <div v-show="openSections.time" class="nbd-sec-body">
        <div class="nbd-row">
          <span class="nbd-label">牌组范围</span>
          <div class="seg">
            <button :class="{ on: scopeMode === 'all' }" :disabled="busy === 'delete'" @click="scopeMode = 'all'">全部牌组</button>
            <button :class="{ on: scopeMode === 'selected' }" :disabled="busy === 'delete' || !props.decks.length" @click="scopeMode = 'selected'">仅上方勾选（{{ props.decks.length }} 个）</button>
          </div>
          <span v-if="scopeMode === 'selected' && !props.decks.length" class="nbd-warn">上方尚未勾选牌组</span>
        </div>
        <div class="nbd-row">
          <span class="nbd-label">时间依据</span>
          <div class="seg">
            <button :class="{ on: timeBasis === 'created' }" :disabled="busy === 'delete'" @click="timeBasis = 'created'">创建时间</button>
            <button :class="{ on: timeBasis === 'modified' }" :disabled="busy === 'delete'" @click="timeBasis = 'modified'">最后修改时间</button>
          </div>
          <span class="nbd-label" style="margin-left:8px">时间条件</span>
          <div class="seg">
            <button :class="{ on: timePreset === 'none' }" :disabled="busy === 'delete'" @click="timePreset = 'none'">不限</button>
            <button v-for="p in YEAR_PRESETS" :key="p.key" :class="{ on: timePreset === p.key }" :disabled="busy === 'delete'" @click="timePreset = p.key">{{ p.label }}</button>
            <button :class="{ on: timePreset === 'custom' }" :disabled="busy === 'delete'" @click="timePreset = 'custom'">自定义</button>
          </div>
        </div>
        <div v-if="timePreset === 'custom'" class="nbd-row">
          <span class="nbd-label">自定义日期</span>
          <span class="nbd-field"><label>不早于</label><input type="date" class="nbd-date" :value="afterDate" :disabled="busy === 'delete'" @input="e => afterDate = e.target.value"></span>
          <span class="nbd-field"><label>早于</label><input type="date" class="nbd-date" :value="beforeDate" :disabled="busy === 'delete'" @input="e => beforeDate = e.target.value"></span>
          <span class="nbd-hint">本地自然日；「不早于」含当日，「早于」不含当日</span>
        </div>
        <div v-if="cutoffHint" class="nbd-hint nbd-cutline">{{ cutoffHint }}</div>
      </div>
    </div>

    <!-- 2. 关键词 -->
    <div class="nbd-sec">
      <div class="nbd-sec-head" @click="toggleSection('keyword')">
        <span class="nbd-caret" :class="{ open: openSections.keyword }">▸</span>
        <b>② 关键词</b>
        <span class="nbd-hint">多个关键词用空格 / 换行 / 中文逗号分隔{{ keywordsInput.trim() ? ` · 已填 ${parseTerms(keywordsInput).length} 个` : '' }}</span>
      </div>
      <div v-show="openSections.keyword" class="nbd-sec-body">
        <div class="nbd-row nbd-row-top">
          <span class="nbd-label">关键词</span>
          <textarea class="nbd-textarea" rows="2" :disabled="busy === 'delete'" v-model="keywordsInput" placeholder="例如：vue ref&#10;每行或空格分隔多个关键词"></textarea>
        </div>
        <div class="nbd-row">
          <span class="nbd-label">逻辑</span>
          <div class="seg">
            <button :class="{ on: keywordMode === 'any' }" :disabled="busy === 'delete'" @click="keywordMode = 'any'">包含任一</button>
            <button :class="{ on: keywordMode === 'all' }" :disabled="busy === 'delete'" @click="keywordMode = 'all'">包含全部</button>
            <button :class="{ on: keywordMode === 'exclude' }" :disabled="busy === 'delete'" @click="keywordMode = 'exclude'">不包含</button>
          </div>
          <span class="nbd-label" style="margin-left:8px">匹配范围</span>
          <div class="seg">
            <button :class="{ on: keywordScope === 'all' }" :disabled="busy === 'delete'" @click="keywordScope = 'all'">全部字段</button>
            <button :class="{ on: keywordScope === 'front' }" :disabled="busy === 'delete'" @click="keywordScope = 'front'">正面</button>
            <button :class="{ on: keywordScope === 'back' }" :disabled="busy === 'delete'" @click="keywordScope = 'back'">背面</button>
            <button :class="{ on: keywordScope === 'tags' }" :disabled="busy === 'delete'" @click="keywordScope = 'tags'">标签</button>
          </div>
        </div>
        <div class="nbd-row">
          <span class="nbd-label">匹配选项</span>
          <label class="nbd-check" @click.prevent="keywordRegex = !keywordRegex"><span class="chk" :class="{ on: keywordRegex }"></span>正则表达式</label>
          <label class="nbd-check" @click.prevent="caseSensitive = !caseSensitive"><span class="chk" :class="{ on: caseSensitive }"></span>区分大小写</label>
          <label class="nbd-check" :style="{ opacity: keywordScope === 'tags' ? .45 : 1 }" @click.prevent="keywordScope !== 'tags' && (stripHtml = !stripHtml)"><span class="chk" :class="{ on: stripHtml }"></span>先去除 HTML 标签再匹配</label>
          <span class="nbd-hint">默认不区分大小写并剥离 HTML 标签与实体；正则模式请填写合法正则（RE2 语法）</span>
        </div>
      </div>
    </div>

    <!-- 3. 更多条件 -->
    <div class="nbd-sec">
      <div class="nbd-sec-head" @click="toggleSection('more')">
        <span class="nbd-caret" :class="{ open: openSections.more }">▸</span>
        <b>③ 笔记类型 / 标签 / 卡片状态 / 复习情况</b>
        <span class="nbd-hint">已选类型 {{ selectedTypes.length }} 个{{ stateFilter.length ? ` · 状态 ${stateFilter.length} 项` : '' }}{{ reviewFilter !== 'any' ? ' · 已设复习情况' : '' }}</span>
      </div>
      <div v-show="openSections.more" class="nbd-sec-body">
        <div class="nbd-row nbd-row-top">
          <span class="nbd-label">笔记类型</span>
          <div class="nbd-chips nbd-types">
            <span v-for="t in optionsTypes" :key="t.name" class="nbd-chip" :class="{ on: selectedTypes.includes(t.name) }" @click="busy === 'delete' || toggleType(t.name)">
              {{ t.name }} <b>{{ fmt(t.notes) }}</b>
            </span>
            <span v-if="!optionsTypes.length" class="nbd-hint">暂无笔记类型数据</span>
          </div>
        </div>
        <div class="nbd-row">
          <span class="nbd-label">标签</span>
          <span class="nbd-field"><label>包含任一标签</label><input class="nbd-inp" :disabled="busy === 'delete'" v-model="tagsAnyInput" placeholder="如：vue 前端"></span>
          <span class="nbd-field"><label>排除标签</label><input class="nbd-inp" :disabled="busy === 'delete'" v-model="tagsExcludeInput" placeholder="如：已归档 已删除"></span>
          <span class="nbd-hint">空格 / 逗号分隔；大小写不敏感；命中任意一个包含标签即匹配，命中任一排除标签即不匹配</span>
        </div>
        <div class="nbd-row">
          <span class="nbd-label">卡片状态</span>
          <div class="nbd-chips">
            <span v-for="s in STATE_OPTIONS" :key="s.key" class="nbd-chip" :class="{ on: stateFilter.includes(s.key) }" @click="busy === 'delete' || toggleState(s.key)">{{ s.label }}</span>
          </div>
          <span class="nbd-hint">多选「任一卡片满足任一状态」即命中；状态：{{ STATE_OPTIONS.map(s => `${s.label}=${s.key}`).join(' / ') }}</span>
        </div>
        <div class="nbd-row">
          <span class="nbd-label">复习情况</span>
          <div class="seg">
            <button :class="{ on: reviewFilter === 'any' }" :disabled="busy === 'delete'" @click="reviewFilter = 'any'">不限</button>
            <button :class="{ on: reviewFilter === 'never' }" :disabled="busy === 'delete'" @click="reviewFilter = 'never'">从未学习</button>
            <button :class="{ on: reviewFilter === 'reviewed' }" :disabled="busy === 'delete'" @click="reviewFilter = 'reviewed'">有复习记录</button>
          </div>
          <span class="nbd-label" style="margin-left:8px">累计遗忘次数 ≥</span>
          <input type="number" min="0" step="1" class="nbd-num" :disabled="busy === 'delete'" v-model="minLapses" placeholder="不限">
          <span class="nbd-hint">从未学习 = 该笔记所有卡片都是新卡（type=0 且 reps=0）；有复习记录 = 任一卡片 reps&gt;0；遗忘次数按笔记所有卡片 lapses 之和计</span>
        </div>
      </div>
    </div>

    <div class="nbd-toolbar">
      <button class="btn primary" :disabled="!!busy || loadingOptions" @click="runPreview()">
        {{ busy === 'preview' ? '正在只读预览…' : (preview ? '重新只读预览' : '只读预览（不修改数据）') }}
      </button>
      <button class="btn danger" :disabled="!canDelete" @click="openConfirm">
        {{ busy === 'delete' ? '删除中…' : (preview ? `删除匹配笔记（${fmt(checkedCount)}）` : '删除匹配笔记') }}
      </button>
      <button v-if="excluded.size" class="btn mini danger-soft" :disabled="busy === 'delete'" @click="clearExcluded">清空排除（{{ excluded.size }}）</button>
      <span v-if="previewStale && preview" class="nbd-warn">条件或排除项已变化，请重新预览后再删除</span>
      <span v-else class="nbd-hint">预览仅读取只读快照；删除会重新按条件匹配，并在执行前自动整库备份</span>
    </div>

    <div v-if="err" class="note danger" style="margin-bottom:10px"><span>!</span><span>{{ err }}</span></div>

    <div v-if="progress && busy === 'delete'" class="progress nbd-progress">
      <div class="top">
        <span>正在删除笔记：{{ fmt(progress.done) }} / {{ fmt(progress.total) }}</span>
        <span v-if="progress.failed">失败 {{ fmt(progress.failed) }}</span>
      </div>
      <div class="pbar"><i :style="{ width: pct + '%' }"></i></div>
    </div>

    <div v-if="lastDelete" class="note info nbd-result">
      <span>✓</span>
      <span>
        删除完成：请求 {{ fmt(lastDelete.requested) }} 条 · 已删除 {{ fmt(lastDelete.deleted) }} 条 · 失败 {{ fmt(lastDelete.failed) }} 条 · 连带卡片 {{ fmt(lastDelete.cards) }} 张
        <br>条件：{{ lastDelete.conditionSummary }}
        <br>整库备份：{{ lastDelete.backup }}<template v-if="lastDelete.snapshotFile"> · 待删笔记明文快照：{{ lastDelete.snapshotFile }}</template>
        <template v-if="lastDelete.failedExamples?.length"><br><b>失败示例：</b>{{ lastDelete.failedExamples.join('；') }}</template>
      </span>
    </div>

    <template v-if="preview">
      <div v-if="!preview.matchedNotes" class="note info"><span>✓</span><span>当前条件下没有匹配的笔记（共匹配 {{ fmt(preview.totalBeforeExclude || 0) }} 条，已被排除 {{ fmt(preview.excludedNotes || 0) }} 条）。</span></div>
      <template v-else>
        <div class="nbd-summary">
          <div class="nbd-tile bad">
            <span>匹配笔记</span>
            <b>{{ fmt(preview.matchedNotes) }}</b>
            <em>排除前 {{ fmt(preview.totalBeforeExclude) }} 条 · 已排除 {{ fmt(preview.excludedNotes || 0) }} 条</em>
          </div>
          <div class="nbd-tile">
            <span>连带卡片</span>
            <b>{{ fmt(preview.matchedCards) }}</b>
            <em>删除整条笔记会连带其全部卡片（含范围外牌组）</em>
          </div>
          <div class="nbd-tile">
            <span>其中已复习卡片</span>
            <b>{{ fmt(summary.reviewedCards) }}</b>
            <em>有复习记录 {{ fmt(summary.reviewedNotes) }} 条笔记 · 累计遗忘 {{ fmt(summary.lapsesTotal) }} 次</em>
          </div>
          <div class="nbd-tile">
            <span>时间范围</span>
            <b class="nbd-sm">{{ fmtDate(preview.oldestCreated) }}</b>
            <em>最早创建 · 最新创建 {{ fmtDate(preview.newestCreated) }}</em>
          </div>
        </div>

        <div class="nbd-tags">
          <span class="tag blue">新卡 {{ fmt(summary.newCards) }}</span>
          <span class="tag blue">学习中 {{ fmt(summary.learningCards) }}</span>
          <span class="tag green">复习中 {{ fmt(summary.reviewCards) }}</span>
          <span class="tag warn">已暂停 {{ fmt(summary.suspendedCards) }}</span>
          <span class="tag outline">已埋藏 {{ fmt(summary.buriedCards) }}</span>
          <span class="tag outline">从未学习笔记 {{ fmt(summary.neverReviewedNotes) }}</span>
          <span class="tag outline">有复习记录笔记 {{ fmt(summary.reviewedNotes) }}</span>
          <span class="tag outline">耗时 {{ preview.elapsedMs }} ms</span>
        </div>

        <div class="nbd-dists">
          <div class="nbd-dist">
            <div class="nbd-subhead">按牌组分布 <span class="desc">最多 {{ preview.byDeck.length }} 项</span></div>
            <div class="nbd-scroll nbd-scroll-sm">
              <table class="table nbd-table">
                <thead><tr><th>牌组</th><th class="num">笔记</th><th class="num">卡片</th></tr></thead>
                <tbody>
                  <tr v-if="!preview.byDeck.length"><td colspan="3" class="nbd-empty">无</td></tr>
                  <tr v-for="d in preview.byDeck.slice(0, 120)" :key="d.key">
                    <td class="nbd-ell" :title="d.key">{{ d.key }}</td>
                    <td class="num">{{ fmt(d.notes) }}</td>
                    <td class="num">{{ fmt(d.cards) }}</td>
                  </tr>
                </tbody>
              </table>
            </div>
          </div>
          <div class="nbd-dist">
            <div class="nbd-subhead">按笔记类型分布 <span class="desc">点击行可选中 / 取消该类型</span></div>
            <div class="nbd-scroll nbd-scroll-sm">
              <table class="table nbd-table">
                <thead><tr><th>笔记类型</th><th class="num">笔记</th><th class="num">卡片</th></tr></thead>
                <tbody>
                  <tr v-if="!preview.byNotetype.length"><td colspan="3" class="nbd-empty">无</td></tr>
                  <tr v-for="t in preview.byNotetype" :key="t.key" :class="{ 'nbd-row-on': selectedTypes.includes(t.key) }" @click="onClickNotetype(t)">
                    <td class="nbd-ell" :title="t.key">{{ t.key }}</td>
                    <td class="num">{{ fmt(t.notes) }}</td>
                    <td class="num">{{ fmt(t.cards) }}</td>
                  </tr>
                </tbody>
              </table>
            </div>
          </div>
          <div class="nbd-dist">
            <div class="nbd-subhead">按创建年份分布 <span class="desc">点击行填入该年区间</span></div>
            <div class="nbd-scroll nbd-scroll-sm">
              <table class="table nbd-table">
                <thead><tr><th>创建年份</th><th class="num">笔记</th><th class="num">卡片</th></tr></thead>
                <tbody>
                  <tr v-if="!preview.byYear.length"><td colspan="3" class="nbd-empty">无</td></tr>
                  <tr v-for="y in preview.byYear" :key="y.key" @click="applyYear(y.key)">
                    <td class="nbd-ell">{{ y.key }}</td>
                    <td class="num">{{ fmt(y.notes) }}</td>
                    <td class="num">{{ fmt(y.cards) }}</td>
                  </tr>
                </tbody>
              </table>
            </div>
          </div>
        </div>

        <div class="nbd-listbar">
          <b>匹配明细（{{ fmt(preview.items.length) }} 条{{ preview.truncated ? ` / 共 ${fmt(preview.matchedNotes)} 条，仅展示创建时间最早的 ${preview.items.length} 条` : '' }}）</b>
          <span class="nbd-hint">勾选「排除」= 本次不删除该笔记；勾选后请点「重新只读预览」生效（条件已变更时删除按钮会锁定）</span>
        </div>
        <div class="nbd-items-scroll">
          <table class="table nbd-table">
            <thead><tr><th style="width:44px">排除</th><th>牌组</th><th>笔记类型</th><th>创建时间</th><th>最后修改</th><th class="num">卡片</th><th class="num">复习</th><th class="num">遗忘</th><th>状态</th><th>内容预览（正 / 背）</th></tr></thead>
            <tbody>
              <tr v-if="!items.length"><td colspan="10" class="nbd-empty">无</td></tr>
              <tr v-for="it in items" :key="it.noteId" :class="{ 'nbd-row-on': excluded.has(it.noteId) }">
                <td style="width:44px"><span class="chk" :class="{ on: excluded.has(it.noteId) }" :title="excluded.has(it.noteId) ? '已排除（不删）' : '勾选即排除该条'" @click="busy !== 'delete' && toggleExclude(it.noteId)"></span></td>
                <td class="nbd-ell nbd-deck" :title="(it.deckNames || []).join('\n')">{{ (it.deckNames || [])[0] || '-' }}<span v-if="(it.deckNames || []).length > 1" class="nbd-more"> +{{ it.deckNames.length - 1 }}</span></td>
                <td>{{ it.noteType || '-' }}</td>
                <td class="nbd-nowrap">{{ fmtDate(it.createdAt) }}</td>
                <td class="nbd-nowrap">{{ fmtDateSec(it.modifiedAt) }}</td>
                <td class="num">{{ fmt(it.cardCount) }}</td>
                <td class="num">{{ fmt(it.repsSum) }}</td>
                <td class="num">{{ fmt(it.lapsesSum) }}</td>
                <td>
                  <span v-for="s in it.cardStates" :key="s" class="tag" :class="s === 'suspended' ? 'warn' : (s === 'buried' ? 'outline' : (s === 'review' ? 'green' : 'blue'))" style="margin-right:3px">{{ STATE_LABEL[s] || s }}</span>
                </td>
                <td class="nbd-preview" :title="`${it.front}\n${it.back}`">
                  <div class="nbd-front">{{ it.front || '（空）' }}</div>
                  <div class="nbd-back">{{ it.back }}</div>
                  <div v-if="it.tags?.length" class="nbd-rowtags">{{ it.tags.slice(0, 4).join(' ') }}{{ it.tags.length > 4 ? ' …' : '' }}</div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
      </template>
    </template>

    <!-- 二次确认弹窗 -->
    <div v-if="confirmVisible" class="nbd-mask" @click.self="closeConfirm">
      <div class="nbd-modal">
        <div class="nbd-modal-hd">
          <b>不可撤销：删除匹配笔记</b>
          <button class="btn mini" :disabled="busy === 'delete'" @click="closeConfirm">×</button>
        </div>
        <div class="nbd-modal-bd">
          <div class="nbd-modal-stat">
            将删除 <b class="nbd-danger">{{ fmt(preview?.matchedNotes) }}</b> 条笔记，连带 <b>{{ fmt(preview?.matchedCards) }}</b> 张卡片（其中已复习卡片 <b>{{ fmt(summary.reviewedCards) }}</b> 张）
            <template v-if="preview?.excludedNotes">；已排除 {{ fmt(preview.excludedNotes) }} 条不删</template>
          </div>
          <div class="nbd-modal-note">
            · 删除会连同卡片、复习历史与 revlog 一并移除，<b>不可撤销</b>；<br>
            · 执行前会自动整库备份到备份目录，并保存待删笔记明文快照 <code>note_batch_deleted_notes.json</code>；<br>
            · 后端会在最新快照上按同一条件重新匹配后删除。
          </div>
          <div class="nbd-confirm-check" @click="confirmChecked = !confirmChecked">
            <span class="chk" :class="{ on: confirmChecked }"></span>
            <span>我已知悉：删除不可撤销，将连带卡片与复习历史一并移除</span>
          </div>
        </div>
        <div class="nbd-modal-ft">
          <button class="btn" :disabled="busy === 'delete'" @click="closeConfirm">取消</button>
          <button class="btn danger" :disabled="!confirmChecked || busy === 'delete'" @click="doDelete">
            {{ busy === 'delete' ? '删除中…' : `确认删除（${fmt(preview?.matchedNotes)}）` }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>
