<script setup>
// 微调弹窗（v2：全局 + 单题型独立配置 + 真实笔记手机前后对比）
//  - 单一 activeKind（'all' 或 6 类题型 id）同时驱动左侧参数作用域与右侧预览题型；
//  - 全局参数用完整表单 form 编辑；单题型用稀疏草稿 kindDrafts[k]（只存与当前全局不同的值）；
//  - 「未保存改动」= 当前全局/各题型草稿 vs 已保存值 → 管保存按钮 / 底栏状态 / 徽标；
//  - 「对比基准」= 右侧「微调前」跟谁比（库内当前 CSS / 默认参数 / 已保存参数）。
import { ref, reactive, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import StylePreviewFrame from './StylePreviewFrame.vue'
import { STYLE_SAMPLES, STYLE_SAMPLE_MAP, stripStyles, sampleQuestionBody } from '../styleSamples'

const props = defineProps({
  asset: { type: Object, required: true },
  view: { type: Object, required: true },
})
const emit = defineEmits(['close', 'saved', 'reset', 'compat-changed'])

const FALLBACK_KINDS = [
  { id: 'qa', label: '问答题', matchHint: '识别卡片内 type-qa 徽标' },
  { id: 'mcq', label: '单选题', matchHint: '识别 type-mcq 徽标或 .mcq-opt 选项块' },
  { id: 'judge', label: '判断题', matchHint: '识别卡片内 type-judge 徽标' },
  { id: 'cloze', label: '填空题', matchHint: '识别 type-cloze 徽标或 Anki .cloze 挖空' },
  { id: 'code', label: '代码题', matchHint: '识别卡片内 type-code 徽标' },
  { id: 'rich', label: '综合排版', matchHint: '识别卡片内 type-rich 徽标' },
]

const schema = computed(() => props.view?.schema || null)
const kindMetas = computed(() => (Array.isArray(schema.value?.kinds) && schema.value.kinds.length ? schema.value.kinds : FALLBACK_KINDS))
const kindLabelMap = computed(() => Object.fromEntries(kindMetas.value.map(k => [k.id, k.label])))
const LEGACY_TO_GAP = {
  paragraphGapPx: 'paragraph',
  listItemGapPx: 'listItem',
  choiceGapPx: 'choice',
  sectionGapPx: 'section',
}
const NAV_LABEL = {
  textSpacing: '间距',
  fontSize: '字号',
  fontFamily: '字体',
  lineHeight: '行距',
  spacing: '页边距',
  card: '外观',
  switches: '开关',
  deleteButton: '删除按钮',
}
const SHORT_LABEL = { fontQuestion: '题干字体', fontBody: '正文字体', fontCode: '代码字体' }

const savedParams = computed(() => props.view?.params || {})
const savedKindParams = computed(() => props.view?.kindParams || {})
const savedKeyCount = computed(() => Object.keys(savedParams.value || {}).length)

// 所有 schema 项（含隐藏项，保证 form 字段齐全）
const allItems = computed(() => (schema.value?.groups || []).flatMap(g => g.items || []))
const itemMap = computed(() => Object.fromEntries(allItems.value.map(i => [i.key, i])))
const legacyItems = computed(() => (schema.value?.groups || []).find(g => g.id === 'legacySpacing')?.items || [])
const legacySaved = computed(() => legacyItems.value.some(it => savedParams.value?.[it.key] != null))
const legacyConverted = ref(false)
const legacySummary = computed(() => legacyItems.value
  .filter(it => savedParams.value?.[it.key] != null)
  .map(it => `${it.label.replace(/（旧）$/, '')} ${savedParams.value[it.key]}px`)
  .join('、'))

// ---------------- 作用域：全局 vs 单题型 ----------------
const activeKind = ref('all') // 'all' | qa | mcq | judge | cloze | code | rich
const isSingleKind = computed(() => activeKind.value !== 'all')
const curKindMeta = computed(() => kindMetas.value.find(k => k.id === activeKind.value) || null)

const groups = computed(() => (schema.value?.groups || []).filter(g => {
  if (g.id === 'deleteButton' && isSingleKind.value) return false
  if (g.id === 'legacySpacing') return !isSingleKind.value && legacySaved.value && !legacyConverted.value
  return true
}))
const navGroups = computed(() => groups.value.filter(g => g.id !== 'legacySpacing'))

const form = reactive({})
const kindDrafts = reactive({})
const copyFrom = ref('all')

function baseValue(it) {
  if (it.control === 'range') return it.default != null ? it.default : (it.base ?? it.min)
  return it.default
}
function formFromSparse(sparse) {
  const f = {}
  for (const it of allItems.value) {
    if (isGap(it)) {
      const b = gapBase(it)
      f[it.beforeKey] = b
      f[it.afterKey] = b
    } else {
      f[it.key] = baseValue(it)
    }
  }
  for (const [k, v] of Object.entries(sparse || {})) {
    if (k in f && v != null) f[k] = v
  }
  return f
}
function sparseOf(f) {
  const out = {}
  for (const it of allItems.value) {
    if (it.control === 'color' && !it.default) continue
    if (isGap(it)) {
      const b = gapBase(it)
      if (f[it.beforeKey] != null && f[it.beforeKey] !== b) out[it.beforeKey] = f[it.beforeKey]
      if (f[it.afterKey] != null && f[it.afterKey] !== b) out[it.afterKey] = f[it.afterKey]
      continue
    }
    const v = f[it.key]
    if (v == null) continue
    if (it.default == null) {
      if (v !== baseValue(it)) out[it.key] = v
    } else if (!sameVal(v, it.default)) {
      out[it.key] = v
    }
  }
  return out
}
function cleanKindMap(src) {
  const out = {}
  for (const k of Object.keys(kindLabelMap.value)) {
    const raw = src?.[k]
    if (!raw || typeof raw !== 'object') continue
    const sub = {}
    for (const [key, val] of Object.entries(raw)) {
      if (key === 'showDeleteButton' || key.startsWith('deleteButton')) continue
      if (!(key in form) || val == null) continue
      if (sameVal(val, form[key])) continue
      sub[key] = val
    }
    if (Object.keys(sub).length) out[k] = sub
  }
  return out
}
function cleanSavedKindMap() {
  const out = {}
  for (const [k, raw] of Object.entries(savedKindParams.value || {})) {
    if (raw && typeof raw === 'object' && Object.keys(raw).length) {
      const sub = {}
      for (const [key, val] of Object.entries(raw)) {
        if (key === 'showDeleteButton' || key.startsWith('deleteButton')) continue
        sub[key] = val
      }
      if (Object.keys(sub).length) out[k] = sub
    }
  }
  return out
}

// 单题型的当前有效完整表单（全局 + 该题型独立覆盖）
function scopeFullForm(kind) {
  if (kind === 'all') return form
  return { ...form, ...(cleanKindDrafts.value[kind] || {}) }
}
function savedScopeFullForm(kind) {
  if (kind === 'all') return savedForm.value
  return { ...savedForm.value, ...(savedKindParams.value?.[kind] || {}) }
}

function getKey(key) {
  if (activeKind.value === 'all') return form[key]
  const d = cleanKindDrafts.value[activeKind.value] || {}
  return key in d ? d[key] : form[key]
}
function setKey(key, value) {
  if (activeKind.value === 'all') {
    form[key] = value
    return
  }
  const k = activeKind.value
  const next = { ...(kindDrafts[k] || {}) }
  if (value == null || sameVal(value, form[key])) delete next[key]
  else next[key] = value
  kindDrafts[k] = next
}

const sparseForm = computed(() => sparseOf(form))
const cleanKindDrafts = computed(() => cleanKindMap(kindDrafts))
const kindDraftCount = k => Object.keys(cleanKindDrafts.value[k] || {}).length
const totalKindDraftCount = computed(() => Object.values(cleanKindDrafts.value).reduce((s, m) => s + Object.keys(m).length, 0))
const savedKindTotalCount = computed(() => Object.values(savedKindParams.value || {}).reduce((s, m) => s + Object.keys(m || {}).length, 0))

function canonDeep(val) {
  if (val == null || typeof val !== 'object') return JSON.stringify(val)
  if (Array.isArray(val)) return `[${val.map(canonDeep).join(',')}]`
  return `{${Object.keys(val).sort().map(k => `${JSON.stringify(k)}:${canonDeep(val[k])}`).join(',')}}`
}
const dirty = computed(() => {
  const gDiff = canonDeep(sparseForm.value) !== canonDeep(savedParams.value || {})
  const kDiff = canonDeep(cleanKindDrafts.value) !== canonDeep(cleanSavedKindMap())
  return gDiff || kDiff || legacyConverted.value
})
const savedForm = computed(() => formFromSparse(savedParams.value))
const defaultForm = computed(() => formFromSparse({}))
const savedItemCount = computed(() => diffBetween(savedForm.value, defaultForm.value).length)

// ---------------- 数值与差异工具 ----------------
const splitMode = ref(false)
const fmtH = v => (v == null ? '—' : (Math.round(Number(v) * 100) / 100).toString())
const isGap = it => it.control === 'gap'
const gapBase = it => Number(it.base ?? 0)
function sameVal(a, b) {
  if (a == null || b == null) return a === b
  if (typeof a === 'number' || typeof b === 'number') return Math.abs(Number(a) - Number(b)) < 1e-6
  return a === b
}
function optionLabel(it, v) {
  const o = (it.options || []).find(x => x.value === v)
  return o ? o.label : String(v)
}
function fmtVal(it, v) {
  if (!it) return String(v)
  if (it.control === 'select') return optionLabel(it, v)
  if (it.control === 'bool') return v ? '开启' : '关闭'
  if (it.control === 'range') return `${fmtH(v)}${it.unit || ''}`
  return String(v)
}
function diffBetween(curF, refF) {
  const out = []
  for (const it of allItems.value) {
    if (isGap(it)) {
      const bb = refF[it.beforeKey]
      const aa = refF[it.afterKey]
      const fb = curF[it.beforeKey]
      const fa = curF[it.afterKey]
      if (sameVal(bb, fb) && sameVal(aa, fa)) continue
      const unit = it.unit || ''
      let text
      if (sameVal(fb, fa)) {
        const from = sameVal(bb, aa) ? `${fmtH(bb)}${unit}` : `${fmtH(bb)} / ${fmtH(aa)}${unit}`
        text = `${from} → ${fmtH(fb)}${unit}`
      } else {
        const parts = []
        if (!sameVal(bb, fb)) parts.push(`段前 ${fmtH(bb)} → ${fmtH(fb)}${unit}`)
        if (!sameVal(aa, fa)) parts.push(`段后 ${fmtH(aa)} → ${fmtH(fa)}${unit}`)
        text = parts.join(' · ')
      }
      out.push({ id: it.key, label: it.label, text, base: { [it.beforeKey]: bb, [it.afterKey]: aa } })
      continue
    }
    const a = refF[it.key]
    const b = curF[it.key]
    if (!sameVal(a, b)) {
      out.push({ id: it.key, label: it.label, text: `${fmtVal(it, a)} → ${fmtVal(it, b)}`, base: { [it.key]: a } })
    }
  }
  return out
}

// 未保存改动（相对已保存）：全局改动数 + 各题型独立草稿相对已保存的差异数
const globalUnsavedList = computed(() => diffBetween(form, savedForm.value))
function kindUnsavedCount(k) {
  const cur = cleanKindDrafts.value[k] || {}
  const sv = savedKindParams.value?.[k] || {}
  const keys = new Set([...Object.keys(cur), ...Object.keys(sv)])
  let n = 0
  for (const key of keys) if (!sameVal(cur[key], sv[key])) n++
  return n
}
const totalUnsavedCount = computed(() =>
  globalUnsavedList.value.length + kindMetas.value.reduce((s, k) => s + kindUnsavedCount(k.id), 0) + (legacyConverted.value ? 1 : 0)
)

// 参数行「相对基准」的差异（用于行高亮）
const baseMode = ref('current') // current（库内当前 CSS，仅真实模式） | default | saved
const scopeRefForm = computed(() => {
  if (!isSingleKind.value) {
    return baseMode.value === 'default' ? defaultForm.value : savedForm.value
  }
  if (baseMode.value === 'default') return defaultForm.value
  return savedScopeFullForm(activeKind.value)
})
const scopeCurForm = computed(() => (isSingleKind.value ? scopeFullForm(activeKind.value) : form))
const baseDiff = computed(() => {
  const list = diffBetween(scopeCurForm.value, scopeRefForm.value)
  if (!isSingleKind.value && legacyConverted.value) {
    list.push({ id: '__legacy', label: '旧版单向间距', text: '已转为「文字上下间距」（保存后生效）', base: null })
  }
  return list
})
const baseSet = computed(() => new Set(baseDiff.value.map(d => d.id)))

function isChanged(it) {
  if (isSingleKind.value) return isOverride(it)
  return baseSet.value.has(it.key)
}
function isOverride(it) {
  if (!isSingleKind.value) return false
  const d = cleanKindDrafts.value[activeKind.value] || {}
  if (isGap(it)) return it.beforeKey in d || it.afterKey in d
  return it.key in d
}
// 分组徽标按「本作用域内未保存的参数项」计算
function groupUnsavedCount(g) {
  if (!isSingleKind.value) {
    const refF = { ...form }
    for (const it of (g.items || [])) {
      if (isGap(it)) { refF[it.beforeKey] = savedForm.value[it.beforeKey]; refF[it.afterKey] = savedForm.value[it.afterKey] }
      else refF[it.key] = savedForm.value[it.key]
    }
    return diffBetween(scopeFormForGroup(g), refF).filter(d => (g.items || []).some(it => it.key === d.id)).length
  }
  const k = activeKind.value
  const curDraft = cleanKindDrafts.value[k] || {}
  const svDraft = savedKindParams.value?.[k] || {}
  let n = 0
  for (const it of (g.items || [])) {
    if (isGap(it)) {
      const keys = [it.beforeKey, it.afterKey]
      const keysUnion = new Set(keys.flatMap(key => {
        const inCur = key in curDraft
        const inSv = key in svDraft
        if (!inCur && !inSv) return []
        return sameVal(curDraft[key], svDraft[key]) ? [] : [key]
      }))
      if (keysUnion.size) n++
    } else {
      const inCur = it.key in curDraft
      const inSv = it.key in svDraft
      if ((inCur || inSv) && !sameVal(curDraft[it.key], svDraft[it.key])) n++
    }
  }
  return n
}
function scopeFormForGroup(g) {
  const f = {}
  for (const it of (g.items || [])) {
    if (isGap(it)) { f[it.beforeKey] = getKey(it.beforeKey); f[it.afterKey] = getKey(it.afterKey) }
    else f[it.key] = getKey(it.key)
  }
  return f
}
function globalValText(it) {
  if (isGap(it)) {
    const b = form[it.beforeKey]
    const a = form[it.afterKey]
    return b === a ? `${fmtH(b)}${it.unit || ''}` : `${fmtH(b)} / ${fmtH(a)}${it.unit || ''}`
  }
  return fmtVal(it, form[it.key])
}
function oldText(it) {
  if (isSingleKind.value) return isOverride(it) ? `全局 ${globalValText(it)}` : ''
  if (!baseSet.value.has(it.key)) return ''
  const bf = scopeRefForm.value
  if (isGap(it)) {
    const b = bf[it.beforeKey]
    const a = bf[it.afterKey]
    return b === a ? `原 ${fmtH(b)}${it.unit || ''}` : `原 ${fmtH(b)} / ${fmtH(a)}${it.unit || ''}`
  }
  return `原 ${fmtVal(it, bf[it.key])}`
}

// ---------------- 分组折叠 / 导航 / 定位闪烁 ----------------
const openGroups = reactive({})
const activeGroup = ref('textSpacing')
const leftEl = ref(null)
const groupEls = {}
function setGroupEl(id, el) {
  if (el) groupEls[id] = el
  else delete groupEls[id]
}
function toggleGroup(id) {
  openGroups[id] = !openGroups[id]
  if (openGroups[id]) activeGroup.value = id
}
function goGroup(g) {
  openGroups[g.id] = true
  activeGroup.value = g.id
  nextTick(() => {
    const el = groupEls[g.id]
    const box = leftEl.value
    if (!el || !box) return
    const boxTop = box.getBoundingClientRect().top
    const elTop = el.getBoundingClientRect().top
    box.scrollTo({ top: box.scrollTop + (elTop - boxTop) - 8, behavior: 'smooth' })
  })
}
function onLeftScroll() {
  const box = leftEl.value
  if (!box) return
  const boxTop = box.getBoundingClientRect().top
  let cur = activeGroup.value
  for (const g of navGroups.value) {
    if (!openGroups[g.id]) continue
    const el = groupEls[g.id]
    if (!el) continue
    if (el.getBoundingClientRect().top - boxTop <= 72) cur = g.id
  }
  if (cur !== activeGroup.value) activeGroup.value = cur
}

const rowEls = {}
const flashKey = ref('')
let flashTimer = null
function setRowEl(key, el) {
  if (el) rowEls[key] = el
  else delete rowEls[key]
}
function locateItem(id) {
  const g = groups.value.find(x => (x.items || []).some(it => it.key === id))
  if (!g) return
  openGroups[g.id] = true
  activeGroup.value = g.id
  nextTick(() => {
    const el = rowEls[id]
    const box = leftEl.value
    if (el && box) {
      const boxTop = box.getBoundingClientRect().top
      const elTop = el.getBoundingClientRect().top
      box.scrollTo({ top: box.scrollTop + (elTop - boxTop) - 76, behavior: 'smooth' })
    }
    flashKey.value = id
    clearTimeout(flashTimer)
    flashTimer = setTimeout(() => { flashKey.value = '' }, 1600)
  })
}

// ---------------- 提示气泡（ⓘ） ----------------
const tip = reactive({ show: false, text: '', left: 0, top: 0, above: false })
function showTip(e, text) {
  if (!text) return
  const el = e.currentTarget || e.target
  if (!el || !el.getBoundingClientRect) return
  const r = el.getBoundingClientRect()
  const left = Math.min(window.innerWidth - 170, Math.max(170, r.left + r.width / 2))
  const above = r.bottom + 110 > window.innerHeight
  tip.text = text
  tip.left = left
  tip.top = above ? r.top - 8 : r.bottom + 8
  tip.above = above
  tip.show = true
}
function hideTip() { tip.show = false }

// ---------------- 预设 / 重置 / 还原 / 复制 ----------------
const curPresets = computed(() => {
  if (!isSingleKind.value) return schema.value?.presets || []
  return schema.value?.kindPresets?.[activeKind.value] || []
})
function presetActive(p) {
  const vals = p.values || {}
  const keys = Object.keys(vals)
  if (!keys.length) return false
  return keys.every(k => (k in form) && sameVal(getKey(k), vals[k]))
}
function shortVal(s) { return String(s).replace(/（[^）]*）/g, '').trim() || String(s) }
function presetItems(p) {
  return Object.entries(p.values || {}).map(([k, v]) => {
    const it = itemMap.value[k]
    return { key: k, label: it?.label || k, value: it ? fmtVal(it, v) : String(v) }
  })
}
function presetSummary(p) {
  if (p.description) return p.description
  const arr = presetItems(p)
  const head = arr.slice(0, 2).map(x => `${SHORT_LABEL[x.key] || x.label} ${shortVal(x.value)}`).join(' · ')
  return arr.length > 2 ? `${head} 等 ${arr.length} 项` : head
}
function presetTitle(p) {
  const scopeTxt = isSingleKind.value ? `「${curKindMeta.value?.label}」独立预设（只作用于本题型）` : '「全部题型」全局预设'
  return `${scopeTxt} · 将调整 ${presetItems(p).length} 项：\n` + presetItems(p).map(x => `${x.label} → ${shortVal(x.value)}`).join('\n')
}
function applyPreset(p) {
  for (const [k, v] of Object.entries(p.values || {})) {
    if (k in form) setKey(k, v)
  }
}
function resetScopeToDefault() {
  if (!isSingleKind.value) {
    assignForm(formFromSparse({}))
  } else {
    // 单题型：把每个参数显式设为默认值（与全局不同的才写覆盖，与全局相同则自然跟随）
    const def = defaultForm.value
    for (const it of allItems.value) {
      if (isGap(it)) { setKey(it.beforeKey, def[it.beforeKey]); setKey(it.afterKey, def[it.afterKey]) }
      else setKey(it.key, def[it.key])
    }
  }
}
function clearKindDraft(k = activeKind.value) {
  kindDrafts[k] = {}
}
function resetItem(it) {
  if (isSingleKind.value) {
    // 单题型：恢复跟随全局（删除该参数的独立覆盖）
    const k = activeKind.value
    const next = { ...(kindDrafts[k] || {}) }
    if (isGap(it)) { delete next[it.beforeKey]; delete next[it.afterKey] }
    else delete next[it.key]
    kindDrafts[k] = next
    return
  }
  if (isGap(it)) {
    const b = gapBase(it)
    form[it.beforeKey] = b
    form[it.afterKey] = b
    return
  }
  form[it.key] = baseValue(it)
}
function restoreItem(d) {
  if (!d || !d.base) return
  for (const [k, v] of Object.entries(d.base)) setKey(k, v)
}
function restoreAll() {
  const refF = scopeRefForm.value
  for (const [k, v] of Object.entries(refF)) setKey(k, v)
}
const globalBaseDiff = computed(() => {
  const list = diffBetween(form, scopeRefForm.value)
  if (legacyConverted.value) list.push({ id: '__legacy', label: '旧版单向间距', text: '已转为「文字上下间距」（保存后生效）', base: null })
  return list
})
function restoreGlobalBase() {
  const refF = scopeRefForm.value
  for (const it of allItems.value) {
    if (it.key === 'showDeleteButton' || (it.key || '').startsWith('deleteButton')) form[it.key] = refF[it.key]
    else if (isGap(it)) { form[it.beforeKey] = refF[it.beforeKey]; form[it.afterKey] = refF[it.afterKey] }
    else form[it.key] = refF[it.key]
  }
  legacyConverted.value = false
}
const overrideChips = computed(() => {
  if (!isSingleKind.value) return []
  const out = []
  for (const it of groups.value.flatMap(g => g.items || [])) {
    if (isGap(it)) {
      const keys = [it.beforeKey, it.afterKey].filter(k => isOverrideKeyPlain({ key: k }))
      if (keys.length) {
        const txt = isGapSymmetric(it)
          ? `${fmtH(getKey(it.afterKey))}${it.unit || ''}`
          : `${fmtH(getKey(it.beforeKey))}/${fmtH(getKey(it.afterKey))}${it.unit || ''}`
        out.push({ it, label: `${it.label}: ${txt}`, keys })
      }
    } else if (isOverrideKeyPlain(it)) {
      out.push({ it, label: `${it.label}: ${fmtVal(it, getKey(it.key))}`, keys: [it.key] })
    }
  }
  return out
})
function isOverrideKeyPlain(it) {
  if (!isSingleKind.value || !it?.key) return false
  const d = cleanKindDrafts.value[activeKind.value] || {}
  return it.key in d
}
function clearOverrideKeys(keys) {
  if (!isSingleKind.value) return
  const k = activeKind.value
  const next = { ...(kindDrafts[k] || {}) }
  for (const key of keys) delete next[key]
  kindDrafts[k] = next
}
function isGapSymmetric(it) { return getKey(it.beforeKey) === getKey(it.afterKey) }
function setGapSymmetric(it, v) {
  const n = v == null || Number.isNaN(Number(v)) ? gapBase(it) : Number(v)
  setKey(it.beforeKey, n)
  setKey(it.afterKey, n)
}
function pct(it, v) {
  const min = it.min ?? 0
  const max = it.max ?? 100
  const n = Number(v)
  if (!Number.isFinite(n) || max === min) return 0
  const p = Math.max(0, Math.min(100, ((n - min) / (max - min)) * 100))
  return Math.round(p * 10) / 10
}
function clampKey(it, key) {
  const v = Number(getKey(key))
  if (!Number.isFinite(v)) { setKey(key, baseValue(it)); return }
  const min = it.min ?? -Infinity
  const max = it.max ?? Infinity
  setKey(key, Math.round(Math.min(max, Math.max(min, v)) * 100) / 100)
}
function clampField(it) { clampKey(it, it.key) }
function applyQuickScale(g, q) {
  const scaleItem = (g.items || []).find(it => it.key === 'contentGapScale')
  if (scaleItem) setKey('contentGapScale', q.value)
}
function isQuickScaleActive(q) {
  const cur = getKey('contentGapScale') != null ? Number(getKey('contentGapScale')) : 1.0
  return Math.abs(cur - Number(q.value)) < 0.001
}
function convertLegacy() {
  const legacy = (schema.value?.groups || []).find(g => g.id === 'legacySpacing')
  if (!legacy) return
  const textGroup = (schema.value?.groups || []).find(g => g.id === 'textSpacing')
  for (const li of legacy.items || []) {
    const v = form[li.key]
    if (v == null || v === baseValue(li)) continue
    const gapKey = LEGACY_TO_GAP[li.key]
    const gap = (textGroup?.items || []).find(x => x.key === gapKey)
    if (!gap) continue
    form[gap.beforeKey] = Number(v)
    form[gap.afterKey] = Number(v)
  }
  legacyConverted.value = true
}
function assignForm(f) {
  for (const it of allItems.value) {
    if (isGap(it)) {
      form[it.beforeKey] = f[it.beforeKey]
      form[it.afterKey] = f[it.afterKey]
    } else {
      form[it.key] = f[it.key]
    }
  }
}
// 复制指定来源（全部题型或某题型）的有效参数到当前单题型（自动剔除删除按钮与旧版间距）
function copyParamsToScope() {
  if (!isSingleKind.value) return
  const target = activeKind.value
  const src = copyFrom.value === 'all' ? form : scopeFullForm(copyFrom.value)
  const next = {}
  for (const it of allItems.value) {
    if (it.key === 'showDeleteButton' || (it.key && it.key.startsWith('deleteButton'))) continue
    if (it.key === 'paragraphGapPx' || it.key === 'listItemGapPx' || it.key === 'choiceGapPx' || it.key === 'sectionGapPx') continue
    if (isGap(it)) {
      if (!sameVal(src[it.beforeKey], form[it.beforeKey])) next[it.beforeKey] = src[it.beforeKey]
      if (!sameVal(src[it.afterKey], form[it.afterKey])) next[it.afterKey] = src[it.afterKey]
    } else if (!sameVal(src[it.key], form[it.key])) {
      next[it.key] = src[it.key]
    }
  }
  kindDrafts[target] = next
}

function selectScope(kindId) {
  activeKind.value = kindId
  if (kindId === 'all') {
    if (dataMode.value !== 'real' && baseMode.value === 'current') baseMode.value = 'default'
  }
  if (kindId !== 'all' && !openGroups[activeGroup.value]) {
    const first = navGroups.value[0]
    if (first) openGroups[first.id] = true
  }
}

// ---------------- 保存 / 清除 ----------------
const pendingClose = ref(false)
const confirmClear = ref(false)
const saving = ref(false)
const err = ref('')
function tryClose() {
  hideTip()
  if (dirty.value) { pendingClose.value = true; return }
  emit('close')
}
async function save() {
  if (saving.value) return
  saving.value = true
  err.value = ''
  try {
    const view = await invoke('style_set_tweak', {
      assetId: props.asset.id,
      params: sparseForm.value,
      kindParams: cleanKindDrafts.value,
    })
    const hasKind = Object.keys(view.kindParams || {}).length > 0
    const customized = Object.keys(view.params || {}).length > 0 || hasKind
    emit('saved', { view, customized })
  } catch (e) {
    err.value = String(e)
  } finally {
    saving.value = false
  }
}
async function resetSaved() {
  if (saving.value) return
  saving.value = true
  err.value = ''
  try {
    const view = await invoke('style_reset_tweak', { assetId: props.asset.id })
    emit('reset', { view })
  } catch (e) {
    err.value = String(e)
  } finally {
    saving.value = false
  }
}
function doResetSaved() {
  confirmClear.value = false
  resetSaved()
}

// ---------------- 历史兼容层开关 ----------------
const compat = ref(null)
const compatBusy = ref(false)
async function loadCompatInfo() {
  try { compat.value = await invoke('style_compat_get') } catch (_) { compat.value = null }
}
async function toggleCompat(ev) {
  const enabled = ev.target.checked
  compatBusy.value = true
  try {
    compat.value = await invoke('style_compat_set', { enabled })
    emit('compat-changed', compat.value)
    await doRender()
    await loadRefCss()
  } catch (e) {
    ev.target.checked = !enabled
    err.value = String(e)
  } finally { compatBusy.value = false }
}

// ---------------- 预览 CSS（基准 / 当前，含单题型层） ----------------
const refRendered = ref(null)
const refErr = ref('')
const rendered = ref(null)
const renderErr = ref('')
const rendering = ref(false)
let refSeq = 0
async function loadRefCss() {
  const seq = ++refSeq
  refErr.value = ''
  if (baseMode.value === 'current') return
  try {
    const params = baseMode.value === 'default' ? {} : { ...savedParams.value }
    const kindParams = baseMode.value === 'default' ? {} : JSON.parse(JSON.stringify(savedKindParams.value || {}))
    const r = await invoke('style_read_css', { assetId: props.asset.id, params, kindParams })
    if (seq === refSeq) refRendered.value = r
  } catch (e) {
    if (seq === refSeq) { refErr.value = String(e); refRendered.value = null }
  }
}
let renderSeq = 0
let renderTimer = null
async function doRender() {
  const seq = ++renderSeq
  rendering.value = true
  renderErr.value = ''
  try {
    const r = await invoke('style_read_css', {
      assetId: props.asset.id,
      params: sparseForm.value,
      kindParams: JSON.parse(JSON.stringify(cleanKindDrafts.value)),
    })
    if (seq === renderSeq) rendered.value = r
  } catch (e) {
    if (seq === renderSeq) { renderErr.value = String(e); rendered.value = null }
  } finally {
    if (seq === renderSeq) rendering.value = false
  }
}
function scheduleRender() {
  clearTimeout(renderTimer)
  renderTimer = setTimeout(doRender, 140)
}
watch(baseMode, loadRefCss)
watch(sparseForm, scheduleRender, { deep: true })
watch(cleanKindDrafts, scheduleRender, { deep: true })

// ---------------- 真实笔记抽样与预览数据源 ----------------
const dataMode = ref('real') // real | mock
const realSamples = ref({}) // { [kind]: sample }
const missingKinds = ref([])
const sampledAt = ref('')
const sampling = ref(false)
const sampleErr = ref('')
const sideMode = ref('answer') // answer（题+答） | question（仅题面）

async function loadRealSamples(reshuffle = false, onlyKind = null) {
  if (sampling.value) return
  sampling.value = true
  sampleErr.value = ''
  try {
    const excludeIds = reshuffle
      ? Object.values(realSamples.value).map(s => s?.cardId).filter(Boolean)
      : []
    const payload = {}
    if (onlyKind) payload.kind = onlyKind
    if (excludeIds.length) payload.excludeIds = excludeIds
    const res = await invoke('style_kind_card_samples', payload)
    if (res?.samples) {
      realSamples.value = reshuffle || onlyKind
        ? { ...realSamples.value, ...res.samples }
        : { ...res.samples }
    }
    missingKinds.value = res?.missingKinds || []
    sampledAt.value = res?.sampledAt || ''
    dataMode.value = 'real'
  } catch (e) {
    sampleErr.value = String(e)
    if (!Object.keys(realSamples.value).length) dataMode.value = 'mock'
  } finally {
    sampling.value = false
  }
}
watch(dataMode, mode => {
  if (mode === 'mock' && baseMode.value === 'current') baseMode.value = 'default'
  else if (mode === 'real' && baseMode.value === 'default' && curRealSample.value) baseMode.value = 'current'
})

const kindOptions = computed(() => [...kindMetas.value.map(k => ({ id: k.id, label: k.label })), { id: 'all', label: '全部题型' }])

const curRealSample = computed(() => (activeKind.value === 'all' ? null : (realSamples.value[activeKind.value] || null)))
const curMockSample = computed(() => STYLE_SAMPLE_MAP[activeKind.value] || STYLE_SAMPLES[0])

function markerRegex(kind) {
  switch (kind) {
    case 'qa': return /type-qa\b/
    case 'mcq': return /type-mcq\b|mcq-opt/
    case 'judge': return /type-judge\b/
    case 'cloze': return /type-cloze\b|cloze-inactive|\bcloze\b/
    case 'code': return /type-code\b/
    case 'rich': return /type-rich\b/
    default: return /a^/
  }
}
const DELETE_BTN_PREVIEW = '<button type="button" class="ah-del-card" onclick="return false;">删除此卡</button>'
const withDeleteBtn = (body) => (form.showDeleteButton ? `${body}\n${DELETE_BTN_PREVIEW}` : body)

// 单题型预览模型：{ body, beforeCss, isReal, note, warn, deviceTitle, highlights }
function previewModelForKind(kind, includeGlobalDelete = false) {
  const meta = kindMetas.value.find(k => k.id === kind) || FALLBACK_KINDS[0]
  const rs = dataMode.value === 'real' ? realSamples.value[kind] : null
  if (rs) {
    const raw = sideMode.value === 'question' ? rs.question : rs.answer
    const clean = stripStyles(raw || rs.answer || '')
    let body = clean
    let warn = ''
    if (!rs.tagged) {
      body = `<div class="type-${kind}">${clean}</div>`
    } else if (!markerRegex(kind).test(clean)) {
      warn = `当前${sideMode.value === 'question' ? '题面' : '答案面'} HTML 未包含题型标记（如 type-${kind}，可能背面模板未包含 {{FrontSide}}）。真实 Anki 中这一面也不会命中本题型独立规则，预览按原样展示。`
    }
    return {
      body: includeGlobalDelete ? withDeleteBtn(body) : body,
      rawBeforeBody: body,
      beforeCss: rs.beforeCss || '',
      isReal: true,
      tagged: rs.tagged,
      note: rs.note || `真实笔记 · 卡片 #${rs.cardId}`,
      deckTitle: String(rs.deckName || '').split('::').pop() || 'Anki',
      notetype: rs.notetype || '',
      warn,
      highlights: meta.matchHint ? [meta.matchHint] : [],
    }
  }
  const ms = STYLE_SAMPLE_MAP[kind] || STYLE_SAMPLES[0]
  const mockBody = sideMode.value === 'question' ? sampleQuestionBody(ms.body) : ms.body
  return {
    body: withDeleteBtn(mockBody),
    rawBeforeBody: mockBody,
    beforeCss: '',
    isReal: false,
    tagged: true,
    note: missingKinds.value.includes(kind) ? '库内暂未抽到该题型真实笔记，本项使用模拟样卡' : '模拟样卡',
    deckTitle: meta.label,
    notetype: '模拟样卡',
    warn: '',
    highlights: ms.highlights || [],
  }
}
const curModel = computed(() => previewModelForKind(activeKind.value === 'all' ? 'qa' : activeKind.value))
const allModels = computed(() => kindMetas.value.map(k => ({ kind: k.id, label: k.label, model: previewModelForKind(k.id, true) })))

const beforeCss = computed(() => {
  if (baseMode.value === 'current') {
    if (dataMode.value === 'real' && activeKind.value !== 'all' && curRealSample.value?.beforeCss) return curRealSample.value.beforeCss
    // 全部题型下按各卡自带 beforeCss 在 allModels 中逐行处理；这里兜底返回默认 CSS
    return refFallbackCss.value || rendered.value?.css || ''
  }
  return refRendered.value?.css || ''
})
const refFallbackCss = ref('')
async function loadFallbackBaseCss() {
  try {
    const r = await invoke('style_read_css', { assetId: props.asset.id, params: {}, kindParams: {} })
    refFallbackCss.value = r.css
  } catch (_) { /* ignore */ }
}
function modelBeforeCss(model) {
  if (baseMode.value === 'current') {
    return (model.isReal && model.beforeCss) ? model.beforeCss : (refFallbackCss.value || rendered.value?.css || '')
  }
  return beforeCss.value
}
const beforeLabel = computed(() => {
  if (baseMode.value === 'default') return '默认参数 · 基础样式'
  if (baseMode.value === 'saved') return savedItemCount.value || savedKindTotalCount.value ? `已保存参数（含题型独立）` : '已保存参数 · 无微调'
  return '库内当前样式 · 替换前'
})
const afterSubLabel = computed(() => {
  if (rendering.value) return '渲染中…'
  if (isSingleKind.value) return kindDraftCount(activeKind.value) ? `本题型独立覆盖 ${kindDraftCount(activeKind.value)} 项` : '跟随全部题型设置'
  return totalKindDraftCount.value ? `全局微调 + ${Object.keys(cleanKindDrafts.value).length} 类题型独立` : '全局微调（未设题型独立）'
})

// 单题型配置总览（底部卡片在全局视图下展示各题型摘要）
const kindSummaryRows = computed(() => kindMetas.value.map(k => {
  const d = cleanKindDrafts.value[k.id] || {}
  const n = Object.keys(d).length
  const sv = savedKindParams.value?.[k.id] || {}
  const sn = Object.keys(sv).length
  return { id: k.id, label: k.label, count: n, savedCount: sn, items: presetItems({ values: d }) }
}))

// ---------------- 尺寸 / 响应式 / 生命周期 ----------------
const stageEl = ref(null)
const stageW = ref(0)
let stageRo = null
const previewWidth = ref(390)
const previewNight = ref(false)
const showChrome = ref(true)
const pairLayout = ref('row') // row（左右并排） | col（上下排列）
const frameScale = computed(() => {
  const colAvail = pairLayout.value === 'col'
    ? (stageW.value > 0 ? stageW.value - 34 : 700)
    : (stageW.value > 0 ? (stageW.value - 14) / 2 - 20 : 340)
  const s = colAvail / previewWidth.value
  return Math.max(0.28, Math.min(1, Math.round(s * 1000) / 1000))
})
const frameHeight = computed(() => (previewWidth.value >= 700 ? 560 : 600))
const allScale = computed(() => {
  const avail = (stageW.value > 0 ? stageW.value - 132 : 560) - 22
  return Math.max(0.3, Math.min(0.52, Math.round((avail / 2 / 390) * 1000) / 1000))
})

const narrow = ref(false)
const pane = ref('params')
function syncNarrow() {
  const xl = document.documentElement?.dataset?.fontScale === 'xl'
  narrow.value = window.innerWidth < 960 || xl
}
let docMo = null
function onEsc(e) {
  if (e.key !== 'Escape') return
  e.preventDefault()
  if (tip.show) { hideTip(); return }
  if (pendingClose.value) { pendingClose.value = false; return }
  if (confirmClear.value) { confirmClear.value = false; return }
  tryClose()
}

assignForm(formFromSparse(savedParams.value))
for (const [k, v] of Object.entries(savedKindParams.value || {})) {
  if (v && typeof v === 'object') kindDrafts[k] = { ...v }
}
for (const g of groups.value) openGroups[g.id] = (g.id === 'textSpacing' || g.id === 'fontSize' || g.id === 'card')

onMounted(async () => {
  window.addEventListener('keydown', onEsc)
  window.addEventListener('resize', syncNarrow)
  syncNarrow()
  if (typeof MutationObserver !== 'undefined' && document.documentElement) {
    docMo = new MutationObserver(syncNarrow)
    docMo.observe(document.documentElement, { attributes: true, attributeFilter: ['data-font-scale'] })
  }
  await loadCompatInfo()
  await Promise.all([loadFallbackBaseCss(), loadRealSamples(false), loadRefCss()])
  if (baseMode.value === 'current') await loadRefCss()
  await doRender()
  await nextTick()
  if (stageEl.value && typeof ResizeObserver !== 'undefined') {
    stageRo = new ResizeObserver(entries => {
      for (const en of entries) {
        const w = en.contentRect.width
        if (w > 40) stageW.value = w
      }
    })
    stageRo.observe(stageEl.value)
  }
})
onUnmounted(() => {
  clearTimeout(renderTimer)
  clearTimeout(flashTimer)
  window.removeEventListener('keydown', onEsc)
  window.removeEventListener('resize', syncNarrow)
  if (docMo) { docMo.disconnect(); docMo = null }
  if (stageRo) { stageRo.disconnect(); stageRo = null }
})
</script>

<template>
  <div class="mask" @click.self="tryClose">
    <div class="tw-modal" role="dialog" aria-modal="true" aria-label="微调样式参数">
      <!-- 头部 -->
      <div class="tw-hd">
        <h3>微调样式参数</h3>
        <span class="tag blue">{{ asset.shortName }}</span>
        <span class="tw-state" :class="{ warn: totalUnsavedCount > 0 }">
          <i class="st-dot" :class="{ warn: totalUnsavedCount > 0 }"></i>
          <template v-if="totalUnsavedCount">未保存改动 {{ totalUnsavedCount }} 项</template>
          <template v-else-if="savedItemCount || savedKindTotalCount">
            已保存 全局 {{ savedItemCount }} 项<template v-if="savedKindTotalCount"> · 题型独立 {{ savedKindTotalCount }} 项</template>
          </template>
          <template v-else>使用基础样式</template>
        </span>
        <span class="sp"></span>
        <div v-if="narrow" class="seg sm pane-seg">
          <button :class="{ on: pane === 'params' }" @click="pane = 'params'">1 调参数</button>
          <button :class="{ on: pane === 'preview' }" @click="pane = 'preview'">2 看效果</button>
        </div>
        <button class="icon-btn x" aria-label="关闭" title="关闭（Esc）" @click="tryClose">✕</button>
      </div>

      <div class="tw-body" :class="{ narrow }">
        <!-- 左：参数 -->
        <div v-show="!narrow || pane === 'params'" class="tw-left">
          <!-- 样式作用范围选择 -->
          <div class="scope-box">
            <div class="scope-hd">
              <span>样式作用范围</span>
              <span
                class="tip-i" tabindex="0" aria-label="作用域说明"
                title="Anki 的 CSS 按笔记类型生效。单题型样式通过卡片里的题型徽标（如 type-mcq）做 CSS 作用域：同一笔记类型里的单选、代码、问答题可以各自用不同样式。"
                @mouseenter="showTip($event, 'Anki 的 CSS 按笔记类型生效。单题型样式通过卡片里的题型徽标（如 type-mcq）做 CSS 作用域：同一笔记类型里的单选、代码、问答题可以各自用不同样式。')"
                @mouseleave="hideTip"
              >i</span>
            </div>
            <button class="scope-all" :class="{ on: activeKind === 'all' }" @click="selectScope('all')">
              <span class="sa-main"><b>全部题型</b><small>所有题型共享的基础微调</small></span>
              <span v-if="Object.keys(sparseForm).length" class="sa-tag">{{ Object.keys(sparseForm).length }} 项</span>
              <span v-else class="sa-follow">基础默认</span>
            </button>
            <div class="scope-grid">
              <button
                v-for="k in kindMetas" :key="k.id" class="scope-k" :class="{ on: activeKind === k.id, custom: kindDraftCount(k.id) > 0 }"
                :title="k.matchHint" @click="selectScope(k.id)"
              >
                <span class="sk-label">{{ k.label }}</span>
                <span v-if="kindDraftCount(k.id)" class="sk-badge ind">独立 {{ kindDraftCount(k.id) }}</span>
                <span v-else class="sk-badge">跟随全局</span>
              </button>
            </div>
          </div>

          <!-- 单题型作用域工具条 -->
          <div v-if="isSingleKind" class="kind-bar">
            <div class="kb-title">
              <b>{{ curKindMeta?.label }}</b>
              <span class="kb-state" :class="{ ind: kindDraftCount(activeKind) }">
                {{ kindDraftCount(activeKind) ? `已独立 ${kindDraftCount(activeKind)} 项` : '跟随全局' }}
              </span>
            </div>
            <div class="kb-hint">{{ curKindMeta?.matchHint }}</div>
            <div class="kb-actions">
              <select class="sel-inline" v-model="copyFrom" title="选择参数复制来源">
                <option value="all">复制自：全部题型</option>
                <option v-for="k in kindMetas.filter(x => x.id !== activeKind)" :key="k.id" :value="k.id">复制自：{{ k.label }}</option>
              </select>
              <button class="mini-btn" title="把来源题型/全局的当前有效参数复制到本题型" @click="copyParamsToScope">复制</button>
              <span class="sp"></span>
              <button v-if="kindDraftCount(activeKind)" class="ghost-btn" title="清除本题型全部独立参数，恢复跟随全部题型" @click="clearKindDraft()">恢复跟随全部题型</button>
            </div>
          </div>

          <div class="tw-nav" role="tablist" aria-label="参数分组">
            <button
              v-for="g in navGroups" :key="g.id" class="nav-pill" :class="{ on: activeGroup === g.id }"
              role="tab" :aria-selected="activeGroup === g.id" @click="goGroup(g)"
            >
              {{ NAV_LABEL[g.id] || g.label }}
              <i v-if="groupUnsavedCount(g)" class="pill-n">{{ groupUnsavedCount(g) }}</i>
            </button>
          </div>

          <div ref="leftEl" class="tw-scroll" @scroll.passive="onLeftScroll">
            <!-- 快速预设（全局 / 题型专属） -->
            <div class="preset-sec">
              <div class="sec-hd">
                {{ isSingleKind ? `${curKindMeta?.label}专属预设` : '全局快速预设' }}
                <span v-if="isSingleKind" class="sec-sub">只写入本题型</span>
              </div>
              <div class="preset-grid">
                <button
                  v-for="p in curPresets" :key="p.id" class="preset-card" :class="{ on: presetActive(p) }"
                  :title="presetTitle(p)" @click="applyPreset(p)"
                >
                  <span class="pc-top">
                    <span v-if="p.swatches?.length" class="swatches" aria-hidden="true">
                      <i v-for="(c, i) in p.swatches" :key="i" :style="{ background: c }"></i>
                    </span>
                    <b>{{ p.label }}</b>
                    <span v-if="presetActive(p)" class="pc-ok">✓</span>
                  </span>
                  <span class="pc-sub">{{ presetSummary(p) }}</span>
                </button>
              </div>
              <div class="preset-foot">
                <span class="muted-12">{{ isSingleKind ? '只改预设涉及的项；与全局相同的项自动跟随全局' : '只改预设涉及的参数，其余保持当前值' }}</span>
                <button
                  class="ghost-btn"
                  :title="isSingleKind ? '把本题型所有参数设为默认（覆盖全局）' : '把左侧全部参数还原为默认值（不影响已保存的微调）'"
                  @click="resetScopeToDefault"
                >↺ {{ isSingleKind ? '本题型设为默认' : '全部还原为默认' }}</button>
              </div>
            </div>

            <div v-if="!schema" class="note warn">
              <span>!</span><span>后端未返回参数 schema（AnkiHub 版本不匹配？），请升级后重试。</span>
            </div>

            <div v-if="isSingleKind" class="kind-tip">
              蓝色标记「独立」的参数只属于{{ curKindMeta?.label }}；未标记的参数跟随「全部题型」。点行尾 ↺ 可恢复跟随全局。
            </div>

            <!-- 分组卡片 -->
            <section v-for="g in groups" :key="g.id" :ref="el => setGroupEl(g.id, el)" class="gcard">
              <button class="gcard-hd" :aria-expanded="!!openGroups[g.id]" @click="toggleGroup(g.id)">
                <span class="gname">{{ g.label }}</span>
                <span v-if="groupUnsavedCount(g)" class="gbadge">未保存 {{ groupUnsavedCount(g) }}</span>
                <span class="gchev" :class="{ open: !!openGroups[g.id] }">›</span>
              </button>

              <div v-show="openGroups[g.id]" class="gcard-bd">
                <div v-if="g.id === 'textSpacing' && !isSingleKind && legacySaved && !legacyConverted" class="legacy-note">
                  <div class="ln-txt"><b>检测到旧版单向间距：</b>{{ legacySummary }}，当前仍按旧规则生效。</div>
                  <button class="mini-btn" @click="convertLegacy">转为上下间距</button>
                </div>

                <div class="rows">
                  <div
                    v-for="it in g.items" :key="it.key" :ref="el => setRowEl(it.key, el)"
                    class="prow"
                    :class="{
                      ch: isChanged(it),
                      ind: isOverride(it),
                      flash: flashKey === it.key,
                      master: g.id === 'textSpacing' && it.key === 'contentGapScale',
                    }"
                  >
                    <div class="prow-top">
                      <span class="plabel" :title="it.label">{{ it.label }}</span>
                      <span
                        v-if="it.hint" class="tip-i" tabindex="0" :aria-label="it.hint"
                        @mouseenter="showTip($event, it.hint)" @mouseleave="hideTip"
                        @focus="showTip($event, it.hint)" @blur="hideTip"
                      >i</span>
                      <span v-if="isOverride(it)" class="ind-chip">独立</span>
                      <span v-if="isChanged(it) && (it.control === 'range' || it.control === 'gap' || isSingleKind)" class="oldval">{{ oldText(it) }}</span>
                      <span class="sp"></span>

                      <!-- 值控件（全部经 getKey/setKey，兼容单题型覆盖） -->
                      <span v-if="it.control === 'range'" class="num-box">
                        <input
                          class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                          :value="getKey(it.key)" @input="setKey(it.key, Number($event.target.value))" @blur="clampField(it)"
                        />
                        <span class="num-unit">{{ it.unit || '' }}</span>
                      </span>
                      <span v-else-if="it.control === 'gap' && !splitMode && isGapSymmetric(it)" class="num-box">
                        <input
                          class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                          :value="getKey(it.afterKey)"
                          @input="setGapSymmetric(it, Number($event.target.value))"
                          @blur="setGapSymmetric(it, Number($event.target.value))"
                        />
                        <span class="num-unit">{{ it.unit || '' }}</span>
                      </span>
                      <label v-else-if="it.control === 'bool'" class="sw">
                        <input type="checkbox" :checked="!!getKey(it.key)" @change="setKey(it.key, $event.target.checked)" />
                        <span class="sw-track"><span class="sw-thumb"></span></span>
                        <span class="sw-txt">{{ getKey(it.key) ? '开启' : '关闭' }}</span>
                      </label>

                      <button
                        class="row-reset" :disabled="!isChanged(it)"
                        :title="isSingleKind ? '恢复跟随全局（删除本题型此项覆盖）' : '恢复默认值'"
                        :aria-label="isSingleKind ? '恢复跟随全局' : '恢复默认值'"
                        @click="resetItem(it)"
                      >↺</button>
                    </div>

                    <!-- 第二行：滑杆 / 下拉 / 颜色 -->
                    <template v-if="it.control === 'range'">
                      <input
                        class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                        :value="getKey(it.key)" :style="{ '--pct': pct(it, getKey(it.key)) + '%' }"
                        @input="setKey(it.key, Number($event.target.value))"
                      />
                    </template>

                    <template v-else-if="it.control === 'gap'">
                      <template v-if="!splitMode">
                        <input
                          v-if="isGapSymmetric(it)" class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                          :value="getKey(it.afterKey)" :style="{ '--pct': pct(it, getKey(it.afterKey)) + '%' }"
                          @input="setGapSymmetric(it, Number($event.target.value))"
                        />
                        <div v-else class="asym-bar">
                          <span>不对称：前 {{ getKey(it.beforeKey) }} / 后 {{ getKey(it.afterKey) }} {{ it.unit || '' }}</span>
                          <span class="sp"></span>
                          <button class="mini-btn" @click="setGapSymmetric(it, getKey(it.afterKey))">设为对称</button>
                        </div>
                      </template>
                      <template v-else>
                        <div class="gap-line">
                          <span class="gap-pre">段前</span>
                          <input
                            class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                            :value="getKey(it.beforeKey)" :style="{ '--pct': pct(it, getKey(it.beforeKey)) + '%' }"
                            @input="setKey(it.beforeKey, Number($event.target.value))"
                          />
                          <span class="num-box sm">
                            <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                              :value="getKey(it.beforeKey)" @input="setKey(it.beforeKey, Number($event.target.value))" @blur="clampKey(it, it.beforeKey)" />
                            <span class="num-unit">{{ it.unit || '' }}</span>
                          </span>
                        </div>
                        <div class="gap-line">
                          <span class="gap-pre">段后</span>
                          <input
                            class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                            :value="getKey(it.afterKey)" :style="{ '--pct': pct(it, getKey(it.afterKey)) + '%' }"
                            @input="setKey(it.afterKey, Number($event.target.value))"
                          />
                          <span class="num-box sm">
                            <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                              :value="getKey(it.afterKey)" @input="setKey(it.afterKey, Number($event.target.value))" @blur="clampKey(it, it.afterKey)" />
                            <span class="num-unit">{{ it.unit || '' }}</span>
                          </span>
                        </div>
                      </template>
                    </template>

                    <template v-else-if="it.control === 'select'">
                      <select class="sel" :value="getKey(it.key)" @change="setKey(it.key, $event.target.value)">
                        <option v-for="o in it.options" :key="o.value" :value="o.value">{{ o.label }}</option>
                      </select>
                    </template>

                    <template v-else-if="it.control === 'color'">
                      <div class="color-row">
                        <input type="color" class="color-input" :value="getKey(it.key)" aria-label="颜色" @input="setKey(it.key, $event.target.value)" />
                        <span class="mono-12">{{ getKey(it.key) }}</span>
                      </div>
                    </template>

                    <!-- 总控面板附带区：快捷档 + 分开调段前/段后 -->
                    <div v-if="g.id === 'textSpacing' && it.key === 'contentGapScale'" class="master-extra">
                      <div v-if="g.quickScale?.length" class="quick-row">
                        <span class="quick-lbl">快捷档</span>
                        <button
                          v-for="q in g.quickScale" :key="q.id" class="qbtn" :class="{ on: isQuickScaleActive(q) }"
                          @click="applyQuickScale(g, q)"
                        >{{ q.label }} <b>{{ q.value }}×</b></button>
                      </div>
                      <div class="master-foot">
                        <span class="muted-12">只缩放文字块上下间距，不影响行距、卡片内边距与字号</span>
                        <label class="sw sm">
                          <input type="checkbox" v-model="splitMode" />
                          <span class="sw-track"><span class="sw-thumb"></span></span>
                          <span class="sw-txt">分开调段前 / 段后</span>
                        </label>
                      </div>
                    </div>
                  </div>
                </div>
              </div>
            </section>

            <details class="tw-about">
              <summary>了解单题型样式如何生效</summary>
              <p>单题型覆盖层通过 CSS <code>body.card:has(.type-xxx)</code> 限定作用范围，同一笔记类型里的不同题型可以拥有各自的强调色、底色、字号、行距、字体与代码配色。若某个卡片模板背面未包含 <code>&#123;&#123;FrontSide&#125;&#125;</code>，背面 HTML 会缺少题型徽标，背面将按「全部题型」样式显示（右侧预览会如实提示）。删除按钮涉及模板 HTML 注入，仅支持「全部题型」配置。</p>
            </details>

            <div v-if="err" class="note danger" style="margin-top:10px"><span>✕</span><span>{{ err }}</span></div>
          </div>
        </div>

        <!-- 右：实时预览 -->
        <div v-show="!narrow || pane === 'preview'" class="tw-right">
          <div class="tb-card">
            <div class="tb-row-top">
              <div class="seg kinds-seg" role="tablist" aria-label="预览题型">
                <button
                  v-for="k in kindOptions" :key="k.id" :class="{ on: activeKind === k.id }"
                  role="tab" :aria-selected="activeKind === k.id" @click="selectScope(k.id)"
                >
                  {{ k.label }}
                  <i v-if="k.id !== 'all' && kindDraftCount(k.id)" class="kt-dot" title="有独立配置"></i>
                </button>
              </div>
            </div>
            <div class="opt-row">
              <div class="opt-grp">
                <span class="opt-lbl">数据</span>
                <div class="seg sm">
                  <button :class="{ on: dataMode === 'real' }" title="从本机 Anki 抽取各题型真实笔记" @click="loadRealSamples(false)">真实笔记</button>
                  <button :class="{ on: dataMode === 'mock' }" @click="dataMode = 'mock'">模拟样卡</button>
                </div>
              </div>
              <div class="opt-grp">
                <span class="opt-lbl">对比前</span>
                <div class="seg sm">
                  <button v-if="dataMode === 'real'" :class="{ on: baseMode === 'current' }" title="该真实卡片当前在 Anki 里使用的样式" @click="baseMode = 'current'">库内当前</button>
                  <button :class="{ on: baseMode === 'default' }" @click="baseMode = 'default'">默认参数</button>
                  <button :class="{ on: baseMode === 'saved' }" title="上次保存的全局微调 + 单题型微调" @click="baseMode = 'saved'">已保存</button>
                </div>
              </div>
              <div class="opt-grp">
                <span class="opt-lbl">牌面</span>
                <div class="seg sm">
                  <button :class="{ on: sideMode === 'answer' }" @click="sideMode = 'answer'">题+答</button>
                  <button :class="{ on: sideMode === 'question' }" @click="sideMode = 'question'">仅题面</button>
                </div>
              </div>
              <span v-if="rendering" class="render-state"><i class="spin"></i>渲染中…</span>
            </div>
            <div class="opt-row">
              <div class="opt-grp">
                <span class="opt-lbl">视口</span>
                <div class="seg sm">
                  <button :class="{ on: previewWidth === 390 }" @click="previewWidth = 390">手机 390</button>
                  <button :class="{ on: previewWidth === 430 }" @click="previewWidth = 430">大屏 430</button>
                  <button :class="{ on: previewWidth === 768 }" @click="previewWidth = 768">桌面 768</button>
                </div>
              </div>
              <div class="opt-grp">
                <span class="opt-lbl">外观</span>
                <div class="seg sm">
                  <button :class="{ on: !previewNight }" @click="previewNight = false">浅色</button>
                  <button :class="{ on: previewNight }" @click="previewNight = true">夜间</button>
                </div>
              </div>
              <label class="chk-inline phone-chk" title="显示手机状态栏与底部 Home 条，模拟 AnkiMobile / AnkiDroid">
                <input type="checkbox" v-model="showChrome" />
                <span>手机外框</span>
              </label>
              <div class="seg sm layout-seg">
                <button :class="{ on: pairLayout === 'row' }" title="左右并排" @click="pairLayout = 'row'">并排</button>
                <button :class="{ on: pairLayout === 'col' }" title="上下排列（大字号更易看清）" @click="pairLayout = 'col'">上下</button>
              </div>
            </div>
            <div v-if="dataMode === 'real' && activeKind !== 'all'" class="sample-bar">
              <div class="sb-meta" :title="curModel.note">
                <span class="sb-badge" :class="{ mock: !curModel.isReal }">{{ curModel.isReal ? '真实' : '模拟' }}</span>
                <span class="sb-text">{{ curModel.note }}<template v-if="curModel.notetype"> · {{ curModel.notetype }}</template></span>
              </div>
              <button class="mini-btn" :disabled="sampling || !curModel.isReal" title="换一张该题型的真实笔记" @click="loadRealSamples(true, activeKind)">
                {{ sampling ? '抽样中…' : '换一张' }}
              </button>
            </div>
            <div v-else-if="dataMode === 'real' && activeKind === 'all'" class="sample-bar">
              <div class="sb-meta">
                <span class="sb-badge" :class="{ mock: !realSamples[activeKind] && !Object.keys(realSamples).length }">{{ Object.keys(realSamples).length ? '真实' : '模拟' }}</span>
                <span class="sb-text">已从本机库抽取 {{ Object.keys(realSamples).length }} / {{ kindMetas.length }} 类题型真实笔记{{ missingKinds.length ? `（未抽到：${missingKinds.map(m => kindLabelMap[m] || m).join('、')}）` : '' }}</span>
              </div>
              <button class="mini-btn" :disabled="sampling" @click="loadRealSamples(true)">{{ sampling ? '抽样中…' : '换一组' }}</button>
            </div>
          </div>

          <div v-if="sampleErr" class="note warn" style="flex:none">
            <span>!</span>
            <span>真实笔记抽样失败（请确认 Anki 已打开且 AnkiConnect 正常）：{{ sampleErr }}</span>
            <button class="mini-btn" style="margin-left:auto" @click="loadRealSamples(false)">重试</button>
          </div>
          <div v-if="renderErr" class="note danger" style="flex:none"><span>✕</span><span>预览渲染失败：{{ renderErr }}</span></div>
          <div v-else-if="refErr" class="note danger" style="flex:none"><span>✕</span><span>基准渲染失败：{{ refErr }}</span></div>
          <div v-if="activeKind !== 'all' && curModel.warn" class="note warn" style="flex:none"><span>!</span><span>{{ curModel.warn }}</span></div>
          <div v-if="activeKind !== 'all' && curModel.isReal && !curModel.tagged" class="note info" style="flex:none"><span>i</span><span>{{ curModel.note }}</span></div>

          <div ref="stageEl" class="stage">
            <!-- 单题型：微调前 / 微调后 -->
            <template v-if="activeKind !== 'all'">
              <div class="pair" :class="{ col: pairLayout === 'col' }">
                <div class="pcol">
                  <div class="phd">
                    <span class="ptag before">微调前</span>
                    <span class="psub">{{ beforeLabel }}</span>
                  </div>
                  <div class="device">
                    <StylePreviewFrame
                      :css="modelBeforeCss(curModel)" :body="curModel.rawBeforeBody || curModel.body"
                      :width="previewWidth" :height="frameHeight" :scale="frameScale"
                      :night="previewNight" :chrome="showChrome && previewWidth <= 480" :device-title="curModel.deckTitle" interactive
                    />
                  </div>
                </div>
                <div class="pcol">
                  <div class="phd">
                    <span class="ptag after">微调后</span>
                    <span class="psub">{{ afterSubLabel }}</span>
                  </div>
                  <div class="device">
                    <StylePreviewFrame
                      :css="rendered?.css || ''" :body="curModel.body"
                      :width="previewWidth" :height="frameHeight" :scale="frameScale"
                      :night="previewNight" :chrome="showChrome && previewWidth <= 480" :device-title="curModel.deckTitle" interactive
                    />
                  </div>
                </div>
              </div>
              <div class="hi-row">
                <span class="hi-lbl">该题型规则：</span>
                <span v-for="h in curModel.highlights" :key="h" class="hi-chip">{{ h }}</span>
              </div>
            </template>

            <!-- 全部题型：6 类题型逐行前/后对比 -->
            <template v-else>
              <div class="all-list">
                <div v-for="row in allModels" :key="row.kind" class="all-row">
                  <div class="all-lbl">
                    <b>{{ row.label }}</b>
                    <span class="kind-st" :class="{ ind: kindDraftCount(row.kind) }">
                      {{ kindDraftCount(row.kind) ? `独立 ${kindDraftCount(row.kind)} 项` : '跟随全局' }}
                    </span>
                    <span class="src-tag" :class="{ real: row.model.isReal }">{{ row.model.isReal ? '真实笔记' : '模拟样卡' }}</span>
                    <button class="ghost-btn all-go" @click="selectScope(row.kind)">单独微调 ›</button>
                  </div>
                  <div class="all-frames">
                    <div class="af">
                      <span class="ptag before sm">微调前</span>
                      <StylePreviewFrame
                        :css="modelBeforeCss(row.model)" :body="row.model.rawBeforeBody || row.model.body"
                        :width="390" :height="520" :scale="allScale" :night="previewNight" :chrome="showChrome" :device-title="row.model.deckTitle"
                      />
                    </div>
                    <div class="af">
                      <span class="ptag after sm">微调后</span>
                      <StylePreviewFrame
                        :css="rendered?.css || ''" :body="row.model.body"
                        :width="390" :height="520" :scale="allScale" :night="previewNight" :chrome="showChrome" :device-title="row.model.deckTitle"
                      />
                    </div>
                  </div>
                </div>
                <div class="hi-row">「全部题型」按手机 390 宽度缩略展示 6 类题型的整体观感；点左侧「单独微调」或右上角题型标签可配置某一类题型的专属样式。若真实卡片背面缺少题型标记，对应行仅展示其真实命中情况。</div>
              </div>
            </template>
          </div>

          <!-- 单题型：本题型参数差异卡 -->
          <div v-if="isSingleKind" class="diffcard">
            <div class="diff-hd">
              <span class="diff-title">{{ curKindMeta?.label }} · 与「{{ baseMode === 'default' ? '默认参数' : '已保存参数' }}」的有效值差异</span>
              <span class="diff-n">{{ baseDiff.length }} 处</span>
              <span class="sp"></span>
              <button v-if="baseDiff.length && (baseMode !== 'current')" class="ghost-btn" @click="restoreAll">全部还原到基准</button>
            </div>
            <ul v-if="baseDiff.length && baseMode !== 'current'" class="diff-list">
              <li v-for="d in baseDiff" :key="d.id" class="diff-row link" @click="locateItem(d.id)">
                <span class="d-label" :title="d.label">{{ d.label }}</span>
                <span class="d-text" :title="d.text">{{ d.text }}</span>
                <button v-if="d.base" class="d-undo" :style="{ opacity: 1 }" title="把这一项设为基准值" @click.stop="restoreItem(d)">还原</button>
              </li>
            </ul>
            <div v-else-if="baseMode === 'current'" class="diff-empty">
              「库内当前」直接读取卡片所在笔记类型现在的 CSS，不支持逐项还原对比。可切换到「默认参数」或「已保存」查看逐项差异。
            </div>
            <div v-else class="diff-empty">当前{{ curKindMeta?.label }}与基准一致 —— 点上方「{{ curKindMeta?.label }}专属预设」，或拖动参数试试</div>

            <div v-if="overrideChips.length" class="override-list">
              <div class="ov-hd">独立覆盖项（{{ kindDraftCount(activeKind) }}）<span class="muted-12">· 其余参数跟随「全部题型」，点击标签可移除该项覆盖</span></div>
              <div class="ov-chips">
                <button
                  v-for="c in overrideChips" :key="c.keys.join(',')" class="ov-chip"
                  title="移除本项独立覆盖，恢复跟随全局"
                  @click="clearOverrideKeys(c.keys)"
                >{{ c.label }} ✕</button>
              </div>
            </div>
            <div class="diff-foot">
              有效 CSS：{{ rendered ? `${rendered.chars.toLocaleString()} 字符 · md5 ${rendered.md5.slice(0, 8)}` : '—' }}<template v-if="rendered?.kindLayers"> · 单题型覆盖层 {{ rendered.kindLayers }} 层</template><template v-if="rendered?.compat"> · 含历史兼容层 v{{ rendered.compatVersion }}</template>
            </div>
          </div>

          <!-- 全部题型：差异 + 各题型独立概览 -->
          <div v-else class="diffcard">
            <div class="diff-hd">
              <span class="diff-title">{{ baseMode === 'current' ? '全局参数相对「已保存参数」的未写入改动' : `全局参数与「${baseMode === 'default' ? '默认参数' : '已保存参数'}」的差异` }}</span>
              <span class="diff-n">{{ globalBaseDiff.length }} 处</span>
              <span class="sp"></span>
              <button v-if="globalBaseDiff.length && baseMode !== 'current'" class="ghost-btn" @click="restoreGlobalBase">全部还原</button>
            </div>
            <ul v-if="globalBaseDiff.length && baseMode !== 'current'" class="diff-list">
              <li v-for="d in globalBaseDiff" :key="d.id" class="diff-row link" @click="locateItem(d.id)">
                <span class="d-label" :title="d.label">{{ d.label }}</span>
                <span class="d-text" :title="d.text">{{ d.text }}</span>
                <button v-if="d.base" class="d-undo" title="还原这一项" @click.stop="restoreItem(d)">还原</button>
              </li>
            </ul>
            <div v-else class="diff-empty">全局参数与所选基准一致 —— 可调整上方全局预设，或切到具体题型配置独立样式</div>

            <div class="ov-hd" style="margin-top:10px">各题型独立样式概览</div>
            <div class="ks-grid">
              <button v-for="row in kindSummaryRows" :key="row.id" class="ks-item" :class="{ has: row.count > 0 }" @click="selectScope(row.id)">
                <span class="ks-t">{{ row.label }}<b v-if="row.count">{{ row.count }} 项</b></span>
                <span class="ks-s">{{ row.count ? row.items.slice(0, 2).map(x => x.label).join('、') + (row.count > 2 ? '…' : '') : '跟随全部题型' }}</span>
              </button>
            </div>

            <div class="diff-foot">
              有效 CSS：{{ rendered ? `${rendered.chars.toLocaleString()} 字符 · md5 ${rendered.md5.slice(0, 8)}` : '—' }}<template v-if="rendered?.overridden"> · 含微调层</template><template v-if="rendered?.kindLayers"> · 单题型覆盖层 {{ rendered.kindLayers }} 层</template><template v-if="rendered?.compat"> · 含历史兼容层 v{{ rendered.compatVersion }}（+{{ rendered.compatChars }} 字符）</template>
            </div>
            <label class="chk-inline compat-row" style="margin-top:6px">
              <input type="checkbox" :checked="compat?.enabled !== false" :disabled="compatBusy" @change="toggleCompat" />
              <span>历史兼容层 v{{ compat?.version || 1 }}（追加在有效样式末尾，修复历史笔记 .b 冲突 / 来源链接 / 内联样式；仅对当前默认资产生效）</span>
            </label>
          </div>
        </div>
      </div>

      <!-- 底栏 -->
      <div class="tw-ft">
        <div class="ft-left">
          <template v-if="!confirmClear">
            <button
              class="ghost-danger" :disabled="saving || (!savedKeyCount && !savedKindTotalCount)"
              :title="(savedKeyCount || savedKindTotalCount) ? '清除已保存的全部微调（含各题型独立样式），回到基础样式' : '当前没有已保存的微调'"
              @click="confirmClear = true"
            >清除已保存的微调</button>
          </template>
          <div v-else class="clear-confirm">
            <span class="clear-confirm-txt">将清除已保存的全局与单题型微调？</span>
            <button class="btn small" @click="confirmClear = false">取消</button>
            <button class="btn small danger" :disabled="saving" @click="doResetSaved">确认清除</button>
          </div>
        </div>

        <div class="ft-state" :class="{ confirm: pendingClose }">
          <template v-if="pendingClose">
            <span class="warn-txt">有 {{ totalUnsavedCount }} 项改动未保存</span>
            <button class="btn small" @click="pendingClose = false">继续编辑</button>
            <button class="btn small primary" @click="emit('close')">放弃并关闭</button>
          </template>
          <template v-else>
            <i class="st-dot" :class="{ warn: dirty }"></i>
            <span class="st-txt" :class="{ warn: dirty }">{{ dirty ? `${totalUnsavedCount} 项未保存` : '与已保存参数一致' }}</span>
            <span v-if="view.updatedAt" class="st-time">· 上次保存 {{ view.updatedAt }}</span>
          </template>
        </div>

        <div v-if="!pendingClose" class="ft-right">
          <button class="btn" @click="tryClose">取消</button>
          <button class="btn primary" :disabled="saving || rendering || !dirty || !!renderErr" @click="save">{{ saving ? '保存中…' : '保存微调' }}</button>
        </div>
      </div>

      <!-- 参数提示气泡 -->
      <div v-if="tip.show" class="tip-pop" :class="{ above: tip.above }" :style="{ left: tip.left + 'px', top: tip.top + 'px' }">{{ tip.text }}</div>
    </div>
  </div>
</template>

<style scoped>
/* ============ 壳 ============ */
.mask{position:fixed;inset:0;background:rgba(15,23,42,.42);backdrop-filter:blur(5px);z-index:100;display:flex;align-items:center;justify-content:center;padding:18px}
.tw-modal{width:min(1280px,97vw);height:min(900px,94vh);display:flex;flex-direction:column;overflow:hidden;border-radius:20px;border:1px solid rgba(255,255,255,.85);background:rgba(255,255,255,.965);box-shadow:var(--shadow-pop);backdrop-filter:blur(30px) saturate(160%);color:var(--text-1)}
.sp{flex:1;min-width:0}
.muted-12{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.45}

/* ============ 头部 ============ */
.tw-hd{flex:none;height:56px;padding:0 14px 0 22px;display:flex;align-items:center;gap:10px;border-bottom:1px solid var(--line-1);background:#fff}
.tw-hd h3{font-size:calc(16px*var(--fs-scale,1));font-weight:650;letter-spacing:-.2px;white-space:nowrap}
.tw-hd .tag{font-size:calc(12px*var(--fs-scale,1))}
.tw-state{display:inline-flex;align-items:center;gap:6px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;min-width:0;overflow:hidden;text-overflow:ellipsis}
.tw-state.warn{color:#a86500;font-weight:600}
.st-dot{display:inline-block;flex:none;width:7px;height:7px;border-radius:50%;background:#30d158}
.st-dot.warn{background:#ff9f0a}
.icon-btn{flex:none;width:32px;height:32px;border:none;border-radius:50%;background:transparent;color:var(--text-3);font-size:calc(14px*var(--fs-scale,1));font-family:inherit;cursor:pointer;display:inline-flex;align-items:center;justify-content:center;transition:background var(--dur-1),color var(--dur-1)}
.icon-btn:hover{background:rgba(0,0,0,.06);color:var(--text-1)}
.icon-btn:focus-visible{outline:2px solid #0a84ff;outline-offset:2px}
.pane-seg{flex:none}

/* ============ 主体 ============ */
.tw-body{flex:1;min-height:0;display:flex;overflow:hidden}
.tw-left{flex:0 0 410px;width:410px;max-width:410px;min-height:0;display:flex;flex-direction:column;background:#fff;border-right:1px solid var(--line-1)}
.tw-right{flex:1;min-width:0;min-height:0;overflow-y:auto;background:#f4f5f7;padding:12px 16px 20px;display:flex;flex-direction:column;gap:10px;scrollbar-width:thin;scrollbar-color:rgba(120,130,145,.35) transparent}
.tw-right::-webkit-scrollbar,.tw-scroll::-webkit-scrollbar,.diff-list::-webkit-scrollbar{width:8px;height:8px}
.tw-right::-webkit-scrollbar-thumb,.tw-scroll::-webkit-scrollbar-thumb,.diff-list::-webkit-scrollbar-thumb{background:rgba(120,130,145,.32);border-radius:999px;border:2px solid transparent;background-clip:content-box}
.tw-body.narrow{flex-direction:column}
.tw-body.narrow .tw-left,.tw-body.narrow .tw-right{flex:1 1 auto;width:100%;max-width:none;min-height:0}
.tw-body.narrow .tw-left{border-right:none}

/* 作用域选择 */
.scope-box{flex:none;padding:10px 14px 9px;border-bottom:1px solid var(--line-1);background:#fbfcfe}
.scope-hd{display:flex;align-items:center;gap:5px;font-size:calc(12px*var(--fs-scale,1));font-weight:650;color:var(--text-2);margin-bottom:7px}
.scope-all{width:100%;display:flex;align-items:center;gap:8px;padding:8px 10px;border-radius:10px;border:1px solid var(--line-1);background:#fff;cursor:pointer;font-family:inherit;text-align:left;transition:border-color var(--dur-1),background var(--dur-1)}
.scope-all.on{border-color:rgba(10,132,255,.5);background:#eef6ff;box-shadow:0 0 0 2px rgba(10,132,255,.09)}
.sa-main{flex:1;min-width:0;display:flex;flex-direction:column;gap:1px}
.sa-main b{font-size:calc(13px*var(--fs-scale,1));color:var(--text-1)}
.sa-main small{font-size:calc(11px*var(--fs-scale,1));color:var(--text-3)}
.sa-tag{flex:none;font-size:calc(11px*var(--fs-scale,1));font-weight:600;color:#0057c2;background:rgba(10,132,255,.11);border-radius:999px;padding:2px 8px}
.sa-follow{flex:none;font-size:calc(11px*var(--fs-scale,1));color:var(--text-3)}
.scope-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:6px;margin-top:7px}
.scope-k{display:flex;flex-direction:column;align-items:flex-start;gap:3px;padding:6px 8px;border-radius:9px;border:1px solid var(--line-1);background:#fff;cursor:pointer;font-family:inherit;text-align:left;transition:border-color var(--dur-1),background var(--dur-1)}
.scope-k:hover{border-color:rgba(10,132,255,.35)}
.scope-k.on{border-color:rgba(10,132,255,.55);background:#eef6ff}
.sk-label{font-size:calc(12.5px*var(--fs-scale,1));font-weight:600;color:var(--text-1)}
.sk-badge{font-size:calc(10.5px*var(--fs-scale,1));color:var(--text-3)}
.sk-badge.ind,.scope-k.custom .sk-badge{color:#0057c2;font-weight:600}

/* 单题型工具条 */
.kind-bar{flex:none;padding:9px 14px 10px;border-bottom:1px solid rgba(10,132,255,.16);background:linear-gradient(180deg,#f3f8ff,#fbfdff)}
.kb-title{display:flex;align-items:center;gap:8px}
.kb-title b{font-size:calc(13.5px*var(--fs-scale,1));color:#0057c2}
.kb-state{font-size:calc(11px*var(--fs-scale,1));color:var(--text-3);background:#fff;border:1px solid var(--line-1);border-radius:999px;padding:1px 8px}
.kb-state.ind{color:#0057c2;border-color:rgba(10,132,255,.35);background:#e8f2ff;font-weight:600}
.kb-hint{font-size:calc(11px*var(--fs-scale,1));color:var(--text-3);margin-top:3px}
.kb-actions{display:flex;align-items:center;gap:6px;margin-top:7px;flex-wrap:wrap}
.sel-inline{height:27px;border:1px solid var(--line-2);border-radius:7px;background:#fff;font-family:inherit;font-size:calc(11.5px*var(--fs-scale,1));color:var(--text-2);padding:0 6px;max-width:152px}

/* 左栏：分组导航 */
.tw-nav{flex:none;display:flex;align-items:center;gap:6px;padding:9px 14px;border-bottom:1px solid var(--line-1);background:#fff;overflow-x:auto;scrollbar-width:none}
.tw-nav::-webkit-scrollbar{display:none}
.nav-pill{flex:none;height:28px;padding:0 11px;border-radius:999px;border:1px solid var(--line-1);background:rgba(120,130,145,.08);color:var(--text-2);font-family:inherit;font-size:calc(12px*var(--fs-scale,1));cursor:pointer;display:inline-flex;align-items:center;gap:5px;white-space:nowrap;transition:background var(--dur-1) var(--spring),border-color var(--dur-1),color var(--dur-1)}
.nav-pill:hover{background:#fff;border-color:var(--line-2)}
.nav-pill.on{background:rgba(10,132,255,.11);border-color:rgba(10,132,255,.4);color:#0057c2;font-weight:600}
.nav-pill:focus-visible{outline:2px solid #0a84ff;outline-offset:2px}
.pill-n{font-style:normal;min-width:18px;height:18px;padding:0 5px;border-radius:999px;background:#0a84ff;color:#fff;font-size:calc(12px*var(--fs-scale,1));line-height:18px;text-align:center;font-weight:600;font-variant-numeric:tabular-nums}

/* 左栏：滚动区 */
.tw-scroll{flex:1;min-height:0;overflow-y:auto;padding:12px 14px 24px;position:relative;scrollbar-width:thin;scrollbar-color:rgba(120,130,145,.35) transparent}
.sec-hd{font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:var(--text-3);letter-spacing:.04em;margin-bottom:8px;display:flex;align-items:center;gap:6px}
.sec-sub{font-size:calc(10.5px*var(--fs-scale,1));font-weight:600;color:#0057c2;background:rgba(10,132,255,.1);padding:1px 7px;border-radius:999px;letter-spacing:0}
.preset-grid{display:grid;grid-template-columns:1fr 1fr;gap:8px}
.preset-card{display:flex;flex-direction:column;gap:4px;align-items:stretch;text-align:left;padding:9px 10px;border-radius:11px;border:1px solid var(--line-1);background:#fff;cursor:pointer;font-family:inherit;min-width:0;transition:border-color var(--dur-1),background var(--dur-1),box-shadow var(--dur-1)}
.preset-card:hover{border-color:rgba(10,132,255,.35);background:#fafcff}
.preset-card.on{border-color:rgba(10,132,255,.55);background:#f2f8ff;box-shadow:0 0 0 2px rgba(10,132,255,.1)}
.preset-card:focus-visible{outline:2px solid #0a84ff;outline-offset:2px}
.pc-top{display:flex;align-items:center;gap:6px}
.pc-top b{font-size:calc(12.5px*var(--fs-scale,1));font-weight:600;color:var(--text-1);min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.pc-ok{margin-left:auto;color:#0a84ff;font-weight:700;font-size:calc(12px*var(--fs-scale,1))}
.swatches{display:inline-flex;flex:none;gap:2px}
.swatches i{display:block;width:11px;height:11px;border-radius:50%;border:1px solid rgba(0,0,0,.12)}
.pc-sub{font-size:calc(11.5px*var(--fs-scale,1));color:var(--text-3);line-height:1.4;overflow:hidden;text-overflow:ellipsis;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical}
.preset-foot{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:8px;flex-wrap:wrap}
.ghost-btn{flex:none;border:none;background:transparent;color:#0a6fd6;font-size:calc(12px*var(--fs-scale,1));font-family:inherit;cursor:pointer;padding:4px 7px;border-radius:7px;white-space:nowrap;transition:background var(--dur-1)}
.ghost-btn:hover{background:rgba(10,132,255,.09)}
.kind-tip{margin-top:10px;padding:8px 10px;border-radius:9px;background:rgba(10,132,255,.06);border:1px dashed rgba(10,132,255,.25);font-size:calc(11.5px*var(--fs-scale,1));color:var(--text-2);line-height:1.55}

.gcard{border:1px solid var(--line-1);border-radius:12px;background:#fff;margin-top:10px;overflow:hidden}
.gcard-hd{width:100%;display:flex;align-items:center;gap:8px;padding:11px 12px;border:none;background:transparent;cursor:pointer;font-family:inherit;text-align:left}
.gcard-hd:hover{background:rgba(0,0,0,.015)}
.gname{font-size:calc(13px*var(--fs-scale,1));font-weight:650;color:var(--text-1)}
.gbadge{font-size:calc(12px*var(--fs-scale,1));font-weight:500;color:#a86500;background:rgba(255,159,10,.16);border-radius:999px;padding:1px 8px;white-space:nowrap}
.gchev{margin-left:auto;color:var(--text-3);font-size:calc(16px*var(--fs-scale,1));line-height:1;transition:transform var(--dur-2) var(--spring);display:inline-block}
.gchev.open{transform:rotate(90deg)}
.gcard-bd{padding:0 10px 10px}
.legacy-note{display:flex;align-items:center;gap:8px;justify-content:space-between;padding:8px 10px;border-radius:9px;background:rgba(255,159,10,.11);color:#8a5208;font-size:calc(12px*var(--fs-scale,1));line-height:1.5;margin-bottom:6px}
.ln-txt{min-width:0;flex:1}
.mini-btn{flex:none;height:26px;padding:0 10px;border-radius:8px;border:1px solid rgba(0,0,0,.12);background:#fff;color:var(--text-2);font-family:inherit;font-size:calc(11.5px*var(--fs-scale,1));cursor:pointer}
.mini-btn:hover:not(:disabled){background:#f7f7f9}
.mini-btn:disabled{opacity:.5;cursor:default}

/* 参数行 */
.rows{display:flex;flex-direction:column;gap:4px;margin-top:2px}
.prow{padding:7px 8px;border-radius:10px;position:relative;transition:background var(--dur-1)}
.prow.ch{background:#f3f8ff;box-shadow:inset 3px 0 0 #0a84ff}
.prow.ind{background:#eef6ff;box-shadow:inset 3px 0 0 #0057c2}
.prow.flash{animation:rowFlash 1.5s var(--spring)}
@keyframes rowFlash{0%{box-shadow:inset 3px 0 0 #0a84ff,0 0 0 0 rgba(10,132,255,.45)}25%{box-shadow:inset 3px 0 0 #0a84ff,0 0 0 5px rgba(10,132,255,.3)}100%{box-shadow:inset 3px 0 0 #0a84ff,0 0 0 0 rgba(10,132,255,0)}}
.prow.master{background:#f5f9ff;border:1px solid rgba(10,132,255,.18);border-radius:11px;padding:10px 11px;margin-bottom:2px}
.prow-top{display:flex;align-items:center;gap:6px;min-height:28px}
.plabel{font-size:calc(13px*var(--fs-scale,1));color:var(--text-2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;min-width:0}
.prow.ch .plabel,.prow.ind .plabel{font-weight:600;color:var(--text-1)}
.ind-chip{flex:none;font-size:calc(10px*var(--fs-scale,1));font-weight:600;color:#0057c2;background:#dcecff;border-radius:4px;padding:0 5px;line-height:16px}
.tip-i{flex:none;width:18px;height:18px;border-radius:50%;border:1px solid var(--line-2);color:var(--text-3);font-size:calc(12px*var(--fs-scale,1));line-height:15px;text-align:center;cursor:help;font-style:normal;user-select:none;font-family:Georgia,serif}
.tip-i:hover,.tip-i:focus-visible{background:#f1f5fb;color:#0057c2;border-color:rgba(10,132,255,.4);outline:none}
.oldval{font-size:calc(11px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:128px}
.num-box{flex:none;display:inline-flex;align-items:center;gap:3px;height:28px;width:82px;padding:0 6px 0 8px;border:1px solid var(--line-2);border-radius:8px;background:#fff;transition:border-color var(--dur-1),box-shadow var(--dur-1)}
.num-box:focus-within{border-color:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.16)}
.num-box.sm{width:68px}
.num{flex:1;min-width:0;width:100%;border:none;outline:none;background:transparent;text-align:right;font-family:inherit;font-size:calc(13px*var(--fs-scale,1));font-weight:600;color:var(--text-1);font-variant-numeric:tabular-nums;padding:0;-moz-appearance:textfield;appearance:textfield}
.num::-webkit-outer-spin-button,.num::-webkit-inner-spin-button{-webkit-appearance:none;margin:0}
.num-unit{flex:none;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3)}
.row-reset{flex:none;width:26px;height:26px;border:none;border-radius:7px;background:transparent;color:var(--text-3);font-size:calc(14px*var(--fs-scale,1));font-family:inherit;cursor:pointer;display:inline-flex;align-items:center;justify-content:center;line-height:1;transition:background var(--dur-1),color var(--dur-1)}
.row-reset:hover{background:rgba(10,132,255,.1);color:#0057c2}
.row-reset:disabled{opacity:0;visibility:hidden;pointer-events:none}

.range{display:block;width:100%;height:20px;margin-top:3px;-webkit-appearance:none;appearance:none;background:transparent;cursor:pointer;outline:none}
.range::-webkit-slider-runnable-track{height:4px;border-radius:999px;background:linear-gradient(to right,#0a84ff 0 var(--pct,0%),rgba(120,130,145,.24) var(--pct,0%) 100%)}
.range::-webkit-slider-thumb{-webkit-appearance:none;width:16px;height:16px;margin-top:-6px;border-radius:50%;background:#fff;border:1.5px solid #0a84ff;box-shadow:0 1px 4px rgba(0,0,0,.18);transition:transform var(--dur-1)}
.range:hover::-webkit-slider-thumb{transform:scale(1.1)}
.range:focus-visible::-webkit-slider-thumb{box-shadow:0 0 0 4px rgba(10,132,255,.22)}
.range::-moz-range-track{height:4px;border-radius:999px;background:rgba(120,130,145,.24)}
.range::-moz-range-progress{height:4px;border-radius:999px;background:#0a84ff}
.range::-moz-range-thumb{width:14px;height:14px;border-radius:50%;background:#fff;border:1.5px solid #0a84ff;box-shadow:0 1px 4px rgba(0,0,0,.18)}

.asym-bar{display:flex;align-items:center;gap:8px;margin-top:4px;padding:5px 8px;border-radius:8px;background:rgba(255,159,10,.12);color:#8a5208;font-size:calc(12px*var(--fs-scale,1));line-height:1.5}
.gap-line{display:flex;align-items:center;gap:6px;margin-top:2px}
.gap-line .range{flex:1;min-width:0;margin-top:0}
.gap-pre{flex:none;width:34px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3)}
.gap-line .num-box{height:26px}

.sel{width:100%;height:30px;margin-top:4px;appearance:none;-webkit-appearance:none;border:1px solid var(--line-2);border-radius:8px;background:#fff url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='6' viewBox='0 0 10 6'%3E%3Cpath d='M1 1l4 4 4-4' fill='none' stroke='%236e6e73' stroke-width='1.5' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E") no-repeat right 10px center;padding:0 28px 0 10px;font-family:inherit;font-size:calc(13px*var(--fs-scale,1));color:var(--text-1);cursor:pointer;outline:none}
.sel:focus{border-color:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.16)}
.color-row{display:flex;align-items:center;gap:8px;margin-top:4px}
.color-input{width:44px;height:28px;padding:2px;border:1px solid var(--line-2);border-radius:8px;background:#fff;cursor:pointer}
.mono-12{font-family:ui-monospace,Menlo,monospace;font-size:calc(12px*var(--fs-scale,1));color:var(--text-2)}

.sw{display:inline-flex;align-items:center;gap:7px;cursor:pointer;font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);position:relative;user-select:none}
.sw input{position:absolute;opacity:0;width:0;height:0}
.sw-track{position:relative;flex:none;width:38px;height:22px;border-radius:999px;background:rgba(120,130,145,.36);transition:background var(--dur-2)}
.sw-thumb{position:absolute;top:2px;left:2px;width:18px;height:18px;border-radius:50%;background:#fff;box-shadow:0 1px 3px rgba(0,0,0,.25);transition:transform var(--dur-2) var(--spring)}
.sw input:checked + .sw-track{background:#0a84ff}
.sw input:checked + .sw-track .sw-thumb{transform:translateX(16px)}
.sw-txt{white-space:nowrap}

.master-extra{display:flex;flex-direction:column;gap:8px;margin-top:8px;padding-top:8px;border-top:1px dashed rgba(10,132,255,.22)}
.quick-row{display:grid;grid-template-columns:auto minmax(0,1fr) minmax(0,1fr);gap:5px 6px;align-items:center}
.quick-lbl{grid-row:span 2;align-self:center;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3)}
.qbtn{height:26px;padding:0 6px;border-radius:8px;border:1px solid var(--line-2);background:#fff;color:var(--text-2);font-family:inherit;font-size:calc(12px*var(--fs-scale,1));cursor:pointer;display:inline-flex;align-items:center;justify-content:center;gap:3px;white-space:nowrap}
.qbtn b{font-weight:600;font-variant-numeric:tabular-nums}
.qbtn.on{border-color:#0a84ff;background:#eaf4ff;color:#0057c2}
.master-foot{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap}

.tw-about{margin-top:12px;border:1px solid var(--line-1);border-radius:10px;background:#fafbfc}
.tw-about summary{cursor:pointer;list-style:none;padding:9px 11px;font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:var(--text-2)}
.tw-about summary::-webkit-details-marker{display:none}
.tw-about summary::before{content:'ⓘ';color:var(--text-3);font-weight:400;margin-right:6px}
.tw-about p{padding:0 11px 10px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.6}
.tw-about code{font-family:ui-monospace,Menlo,monospace;font-size:calc(11.5px*var(--fs-scale,1))}

/* ============ 右栏 ============ */
.tb-card{flex:none;background:#fff;border:1px solid var(--line-1);border-radius:12px;padding:10px 12px;display:flex;flex-direction:column;gap:8px}
.tb-row-top{display:flex;align-items:center}
.kinds-seg{flex-wrap:wrap;align-self:flex-start;max-width:100%}
.seg{background:rgba(120,130,145,.12);border-radius:9px;padding:2px;gap:2px;display:inline-flex}
.seg button{font-family:inherit;font-size:calc(12.5px*var(--fs-scale,1));padding:4px 10px;border-radius:7px;line-height:1.35;display:inline-flex;align-items:center;gap:4px}
.seg button:hover{color:var(--text-1)}
.seg.sm button{padding:3px 9px;font-size:calc(12px*var(--fs-scale,1))}
.kt-dot{display:inline-block;width:6px;height:6px;border-radius:50%;background:#0a84ff}
.opt-row{display:flex;align-items:center;gap:10px 14px;flex-wrap:wrap}
.opt-grp{display:inline-flex;align-items:center;gap:6px}
.opt-lbl{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap}
.phone-chk{font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);display:inline-flex;align-items:center;gap:4px;cursor:pointer;user-select:none}
.layout-seg{margin-left:auto}
.render-state{display:inline-flex;align-items:center;gap:6px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);margin-left:auto}
.spin{width:10px;height:10px;border-radius:50%;border:2px solid rgba(10,132,255,.25);border-top-color:#0a84ff;animation:spin .7s linear infinite}
@keyframes spin{to{transform:rotate(360deg)}}

.sample-bar{display:flex;align-items:center;gap:8px;padding-top:7px;border-top:1px dashed var(--line-1)}
.sb-meta{flex:1;min-width:0;display:flex;align-items:center;gap:6px}
.sb-badge{flex:none;font-size:calc(10.5px*var(--fs-scale,1));font-weight:600;padding:1px 7px;border-radius:999px;background:rgba(48,209,88,.14);color:#1b7a2d}
.sb-badge.mock{background:rgba(120,130,145,.14);color:var(--text-2)}
.sb-text{font-size:calc(11.5px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.note.info{background:rgba(10,132,255,.07);color:#1a5aa8;border:1px solid rgba(10,132,255,.2)}
.note.info>span:first-child{font-weight:700}

.stage{display:flex;flex-direction:column;gap:10px;min-width:0;flex:none}
.pair{display:flex;gap:14px;align-items:flex-start;flex-wrap:nowrap}
.pair.col{flex-direction:column;align-items:center}
.pcol{flex:1 1 0;display:flex;flex-direction:column;align-items:center;gap:6px;min-width:0}
.pair.col .pcol{flex:none;width:100%}
.phd{display:flex;align-items:center;gap:8px;min-height:22px;width:100%;min-width:0}
.ptag{display:inline-flex;align-items:center;height:22px;padding:0 9px;border-radius:999px;font-size:calc(12px*var(--fs-scale,1));font-weight:600;white-space:nowrap;flex:none}
.ptag.before{background:rgba(120,130,145,.14);color:var(--text-2);border:1px solid var(--line-1)}
.ptag.after{background:rgba(10,132,255,.12);color:#0057c2;border:1px solid rgba(10,132,255,.22)}
.ptag.sm{height:20px;padding:0 7px}
.psub{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;min-width:0}
.device{flex:none;background:#fff;border:1px solid var(--line-1);border-radius:22px;padding:7px;box-shadow:0 14px 30px -22px rgba(0,30,80,.45)}
.device :deep(.spf-wrap){border:none;border-radius:16px;box-shadow:none;background:#fff}

.hi-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.6}
.hi-chip{padding:2px 8px;border-radius:999px;background:rgba(255,255,255,.92);border:1px solid var(--line-1);color:var(--text-2);font-size:calc(11.5px*var(--fs-scale,1))}

.all-list{display:flex;flex-direction:column;gap:10px}
.all-row{display:flex;gap:10px;align-items:flex-start;border:1px solid var(--line-1);border-radius:12px;padding:10px 12px;background:#fff}
.all-lbl{flex:0 0 102px;display:flex;flex-direction:column;gap:4px;font-size:calc(13px*var(--fs-scale,1));line-height:1.4;align-items:flex-start}
.all-lbl b{font-weight:600}
.kind-st{font-size:calc(11px*var(--fs-scale,1));color:var(--text-3)}
.kind-st.ind{color:#0057c2;font-weight:600}
.src-tag{font-size:calc(10.5px*var(--fs-scale,1));color:var(--text-3);background:rgba(120,130,145,.1);border-radius:4px;padding:0 5px}
.src-tag.real{color:#1b7a2d;background:rgba(48,209,88,.13)}
.all-go{padding:2px 0;font-size:calc(11.5px*var(--fs-scale,1))}
.all-frames{display:flex;gap:12px;flex-wrap:wrap}
.af{display:flex;flex-direction:column;gap:4px;align-items:flex-start}

/* 差异卡与独立配置概览 */
.diffcard{flex:none;background:#fff;border:1px solid var(--line-1);border-radius:12px;padding:10px 12px}
.diff-hd{display:flex;align-items:center;gap:8px;margin-bottom:6px;min-width:0}
.diff-title{font-size:calc(13px*var(--fs-scale,1));font-weight:600;color:var(--text-1);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.diff-n{flex:none;font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:#0057c2;background:rgba(10,132,255,.1);border-radius:999px;padding:1px 8px;font-variant-numeric:tabular-nums}
.diff-list{list-style:none;margin:0;padding:0;display:flex;flex-direction:column;gap:2px;max-height:200px;overflow-y:auto}
.diff-row{display:flex;align-items:center;gap:10px;padding:5px 6px;border-radius:7px}
.diff-row.link{cursor:pointer}
.diff-row.link:hover{background:rgba(10,132,255,.06)}
.d-label{flex:0 0 132px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.d-text{flex:1;min-width:0;font-size:calc(12px*var(--fs-scale,1));color:var(--text-1);font-variant-numeric:tabular-nums;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.d-undo{flex:none;border:none;background:transparent;color:#0057c2;font-size:calc(12px*var(--fs-scale,1));font-family:inherit;cursor:pointer;padding:2px 7px;border-radius:6px;opacity:0;transition:opacity var(--dur-1),background var(--dur-1)}
.diff-row:hover .d-undo,.d-undo:focus-visible{opacity:1}
.d-undo:hover{background:rgba(10,132,255,.1)}
.diff-empty{padding:8px 6px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);text-align:center;line-height:1.6}
.override-list{margin-top:8px;padding-top:8px;border-top:1px dashed var(--line-1)}
.ov-hd{font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:var(--text-2)}
.ov-hd .muted-12{font-weight:400;margin-left:4px}
.ov-chips{display:flex;flex-wrap:wrap;gap:6px;margin-top:6px}
.ov-chip{border:1px solid rgba(10,132,255,.28);background:#f2f8ff;color:#0057c2;border-radius:999px;padding:3px 10px;font-size:calc(11.5px*var(--fs-scale,1));font-family:inherit;cursor:pointer}
.ov-chip:hover{background:#e3f0ff}
.ks-grid{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:6px;margin-top:6px}
.ks-item{display:flex;flex-direction:column;align-items:flex-start;gap:2px;padding:7px 9px;border-radius:9px;border:1px solid var(--line-1);background:#fafbfc;cursor:pointer;font-family:inherit;text-align:left;min-width:0}
.ks-item.has{background:#f2f8ff;border-color:rgba(10,132,255,.28)}
.ks-t{font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:var(--text-1);display:flex;align-items:center;gap:6px}
.ks-t b{font-size:calc(10.5px*var(--fs-scale,1));color:#0057c2}
.ks-s{font-size:calc(11px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:100%}
.diff-foot{margin-top:8px;padding-top:8px;border-top:1px dashed var(--line-1);font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.5}

/* ============ 底栏 ============ */
.tw-ft{flex:none;min-height:62px;padding:10px 16px 10px 20px;display:flex;align-items:center;gap:12px;border-top:1px solid var(--line-1);background:#fff;flex-wrap:wrap}
.ft-left{flex:none;display:flex;align-items:center;gap:8px;min-width:0}
.ghost-danger{flex:none;border:none;background:transparent;color:#c0271e;font-size:calc(12px*var(--fs-scale,1));font-family:inherit;cursor:pointer;padding:5px 8px;border-radius:7px;white-space:nowrap}
.ghost-danger:hover:not(:disabled){background:rgba(255,69,58,.08)}
.ghost-danger:disabled{color:var(--text-3);opacity:.55;cursor:default}
.clear-confirm{display:inline-flex;align-items:center;gap:8px;padding:4px 8px;border-radius:9px;background:rgba(255,69,58,.07);flex-wrap:wrap}
.clear-confirm-txt{font-size:calc(12px*var(--fs-scale,1));color:#a3251c;white-space:nowrap}
.ft-state{flex:1;display:flex;align-items:center;gap:8px;justify-content:center;flex-wrap:wrap;min-width:0}
.ft-state.confirm{justify-content:flex-end}
.st-txt{font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);font-weight:500;white-space:nowrap}
.st-txt.warn{color:#a86500}
.st-time{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:220px}
.ft-right{flex:none;display:flex;align-items:center;gap:8px}
.warn-txt{font-size:calc(12.5px*var(--fs-scale,1));color:#a86500;font-weight:600;white-space:nowrap}
.tw-ft .btn{min-height:32px;padding:5px 14px}

.tip-pop{position:fixed;z-index:9999;max-width:310px;padding:8px 10px;border-radius:9px;background:#1d1d1f;color:#fff;font-size:calc(12px*var(--fs-scale,1));line-height:1.55;box-shadow:0 10px 28px rgba(0,0,0,.28);transform:translate(-50%,0);pointer-events:none;white-space:pre-line}
.tip-pop.above{transform:translate(-50%,-100%)}

@media (max-width:1180px){
  .tw-left{flex-basis:380px;width:380px;max-width:380px}
  .ks-grid{grid-template-columns:repeat(2,minmax(0,1fr))}
}
</style>
