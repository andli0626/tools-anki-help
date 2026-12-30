<script setup>
// 微调弹窗：左栏参数（按后端 schema 动态渲染）+ 右栏实时前后对比预览。
// 口径约定（v1.13 界面优化）：
//  - 「未保存改动」= 当前表单 vs 已保存参数 → 管保存按钮 / 底栏状态 / 分组与导航徽标；
//  - 「对比基准」= 右侧「微调前」跟谁比（已保存参数 / 默认参数）→ 只管预览与差异卡；
//  - 计数统一按「参数项」计（gap 项算 1 项），左栏徽标与差异卡口径一致。
import { ref, reactive, computed, watch, onMounted, onUnmounted, nextTick } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import StylePreviewFrame from './StylePreviewFrame.vue'
import { STYLE_SAMPLES, STYLE_SAMPLE_MAP } from '../styleSamples'

const props = defineProps({
  asset: { type: Object, required: true },
  view: { type: Object, required: true },
})
const emit = defineEmits(['close', 'saved', 'reset'])

const schema = computed(() => props.view?.schema || null)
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
const savedParams = computed(() => props.view?.params || {})
const savedKeyCount = computed(() => Object.keys(savedParams.value || {}).length)
const legacyItems = computed(() => (schema.value?.groups || []).find(g => g.id === 'legacySpacing')?.items || [])
const legacySaved = computed(() => legacyItems.value.some(it => savedParams.value?.[it.key] != null))
const legacyConverted = ref(false)
const legacySummary = computed(() => legacyItems.value
  .filter(it => savedParams.value?.[it.key] != null)
  .map(it => `${it.label.replace(/（旧）$/, '')} ${savedParams.value[it.key]}px`)
  .join('、'))
const groups = computed(() => (schema.value?.groups || []).filter(
  g => g.id !== 'legacySpacing' || (legacySaved.value && !legacyConverted.value)
))
const presets = computed(() => schema.value?.presets || [])
const items = computed(() => groups.value.flatMap(g => g.items || []))
const itemMap = computed(() => Object.fromEntries(items.value.map(i => [i.key, i])))
const splitMode = ref(false) // false：上下联动；true：分别调段前 / 段后

const form = reactive({})
const baseMode = ref(savedKeyCount.value > 0 ? 'saved' : 'default') // default | saved
const baseCss = ref('')
const baseErr = ref('')
const rendered = ref(null)
const renderErr = ref('')
const rendering = ref(false)
const saving = ref(false)
const err = ref('')
const pendingClose = ref(false)
const confirmClear = ref(false)

// 预览控制
const previewKind = ref('qa') // qa/mcq/judge/cloze/code/rich/all
const previewWidth = ref(390) // 390 | 768
const previewNight = ref(false)

const fmtH = v => (v == null ? '—' : (Math.round(Number(v) * 100) / 100).toString())
const isGap = it => it.control === 'gap'
const gapBase = it => Number(it.base ?? 0)

function baseValue(it) {
  if (it.control === 'range') return it.default != null ? it.default : (it.base ?? it.min)
  return it.default
}
function formFromSparse(sparse) {
  const f = {}
  for (const it of items.value) {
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
  for (const it of items.value) {
    if (isGap(it)) {
      const b = gapBase(it)
      const bv = f[it.beforeKey]
      const av = f[it.afterKey]
      if (bv != null && bv !== b) out[it.beforeKey] = bv
      if (av != null && av !== b) out[it.afterKey] = av
      continue
    }
    const v = f[it.key]
    if (v == null) continue
    if (it.default == null) {
      if (v !== baseValue(it)) out[it.key] = v
    } else if (v !== it.default) {
      out[it.key] = v
    }
  }
  return out
}
function canon(obj) {
  const keys = Object.keys(obj).sort()
  return JSON.stringify(keys.map(k => [k, obj[k]]))
}
function assignForm(f) {
  for (const it of items.value) {
    if (isGap(it)) {
      form[it.beforeKey] = f[it.beforeKey]
      form[it.afterKey] = f[it.afterKey]
    } else {
      form[it.key] = f[it.key]
    }
  }
}

const sparseForm = computed(() => sparseOf(form))
const dirty = computed(() => canon(sparseForm.value) !== canon(savedParams.value))
const savedForm = computed(() => formFromSparse(savedParams.value))
const defaultForm = computed(() => formFromSparse({}))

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
function baseForm() {
  return baseMode.value === 'default' ? defaultForm.value : savedForm.value
}

/**
 * 逐「参数项」比较两份完整表单，返回差异列表：
 *  { id, label, text, base } —— base 为「还原到 refF」需写回的值（null 表示不可还原）
 */
function diffBetween(curF, refF) {
  const out = []
  for (const it of items.value) {
    if (isGap(it)) {
      const bb = refF[it.beforeKey]
      const aa = refF[it.afterKey]
      const fb = curF[it.beforeKey]
      const fa = curF[it.afterKey]
      if (bb === fb && aa === fa) continue
      const unit = it.unit || ''
      let text
      if (fb === fa) {
        const from = bb === aa ? `${fmtH(bb)}${unit}` : `${fmtH(bb)} / ${fmtH(aa)}${unit}`
        text = `${from} → ${fmtH(fb)}${unit}`
      } else {
        const parts = []
        if (bb !== fb) parts.push(`段前 ${fmtH(bb)} → ${fmtH(fb)}${unit}`)
        if (aa !== fa) parts.push(`段后 ${fmtH(aa)} → ${fmtH(fa)}${unit}`)
        text = parts.join(' · ')
      }
      out.push({
        id: it.key,
        label: it.label,
        text,
        base: { [it.beforeKey]: bb, [it.afterKey]: aa },
      })
      continue
    }
    const a = refF[it.key]
    const b = curF[it.key]
    if (a !== b) {
      out.push({
        id: it.key,
        label: it.label,
        text: `${fmtVal(it, a)} → ${fmtVal(it, b)}`,
        base: { [it.key]: a },
      })
    }
  }
  return out
}

/** 未保存改动：当前表单 vs 已保存参数（决定保存按钮 / 底栏 / 徽标）。 */
const unsavedList = computed(() => diffBetween(form, savedForm.value))
const unsavedSet = computed(() => new Set(unsavedList.value.map(d => d.id)))
/** 基准差异：当前表单 vs 对比基准（决定右栏差异卡与机位副标题）。 */
const baseDiff = computed(() => {
  const list = diffBetween(form, baseForm())
  if (legacyConverted.value) {
    list.push({ id: '__legacy', label: '旧版单向间距', text: '已转为「文字上下间距」（保存后生效）', base: null })
  }
  return list
})
const baseSet = computed(() => new Set(baseDiff.value.map(d => d.id)))
/** 已保存参数里相对默认值改过的参数项数。 */
const savedItemCount = computed(() => diffBetween(savedForm.value, defaultForm.value).length)

function isChanged(it) {
  return baseSet.value.has(it.key)
}
function unsavedCountInGroup(g) {
  return (g.items || []).filter(it => unsavedSet.value.has(it.key)).length
}
function oldText(it) {
  if (!isChanged(it)) return ''
  const bf = baseForm()
  if (isGap(it)) {
    const b = bf[it.beforeKey]
    const a = bf[it.afterKey]
    return b === a ? `${fmtH(b)}${it.unit || ''}` : `${fmtH(b)} / ${fmtH(a)}${it.unit || ''}`
  }
  return fmtVal(it, bf[it.key])
}

// ---------------- 分组折叠 / 导航 ----------------

const navGroups = computed(() => groups.value.filter(g => g.id !== 'legacySpacing'))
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

// 差异卡点击 → 左栏对应参数行定位并闪烁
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
  const left = Math.min(window.innerWidth - 150, Math.max(150, r.left + r.width / 2))
  const above = r.bottom + 110 > window.innerHeight
  tip.text = text
  tip.left = left
  tip.top = above ? r.top - 8 : r.bottom + 8
  tip.above = above
  tip.show = true
}
function hideTip() {
  tip.show = false
}

// ---------------- 预设 / 重置 / 还原 ----------------

function sameVal(a, b) {
  if (typeof a === 'number' || typeof b === 'number') return Math.abs(Number(a) - Number(b)) < 1e-6
  return a === b
}
function presetActive(p) {
  const vals = p.values || {}
  const keys = Object.keys(vals)
  if (!keys.length) return false
  return keys.every(k => (k in form) && sameVal(form[k], vals[k]))
}
const SHORT_LABEL = { fontQuestion: '题干字体', fontBody: '正文字体', fontCode: '代码字体' }
function shortVal(s) { return String(s).replace(/（[^）]*）/g, '').trim() || String(s) }
function presetItems(p) {
  return Object.entries(p.values || {}).map(([k, v]) => {
    const it = itemMap.value[k]
    return { key: k, label: it?.label || k, value: it ? fmtVal(it, v) : String(v) }
  })
}
function presetSummary(p) {
  const arr = presetItems(p)
  const head = arr.slice(0, 2).map(x => `${SHORT_LABEL[x.key] || x.label} ${shortVal(x.value)}`).join(' · ')
  return arr.length > 2 ? `${head} 等 ${arr.length} 项` : head
}
function presetTitle(p) {
  return `将调整 ${presetItems(p).length} 项：\n` + presetItems(p).map(x => `${x.label} → ${shortVal(x.value)}`).join('\n')
}
function applyPreset(p) {
  for (const [k, v] of Object.entries(p.values || {})) {
    if (k in form) form[k] = v
  }
}
function resetForm() {
  assignForm(formFromSparse({}))
}
function resetItem(it) {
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
  for (const [k, v] of Object.entries(d.base)) form[k] = v
}
function restoreAll() {
  assignForm(baseForm())
}
function isGapSymmetric(it) {
  return form[it.beforeKey] === form[it.afterKey]
}
function setGapSymmetric(it, v) {
  const n = v == null || Number.isNaN(Number(v)) ? gapBase(it) : Number(v)
  form[it.beforeKey] = n
  form[it.afterKey] = n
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
  const v = Number(form[key])
  if (!Number.isFinite(v)) { form[key] = baseValue(it); return }
  const min = it.min ?? -Infinity
  const max = it.max ?? Infinity
  form[key] = Math.round(Math.min(max, Math.max(min, v)) * 100) / 100
}
function clampField(it) {
  clampKey(it, it.key)
}
function applyQuickScale(g, q) {
  const scaleItem = (g.items || []).find(it => it.key === 'contentGapScale')
  if (scaleItem) form.contentGapScale = q.value
}
function isQuickScaleActive(q) {
  const cur = form.contentGapScale != null ? Number(form.contentGapScale) : 1.0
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
    const view = await invoke('style_set_tweak', { assetId: props.asset.id, params: sparseForm.value })
    emit('saved', { view, customized: Object.keys(view.params || {}).length > 0 })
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

// ---------------- 历史兼容层开关（全局设置，随一键替换写入） ----------------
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
    await loadBaseCss()
    await doRender()
  } catch (e) {
    ev.target.checked = !enabled
    err.value = String(e)
  } finally { compatBusy.value = false }
}

// ---------------- 预览 CSS（基准 / 当前） ----------------

let baseSeq = 0
async function loadBaseCss() {
  const seq = ++baseSeq
  baseErr.value = ''
  try {
    const params = baseMode.value === 'default' ? {} : { ...savedParams.value }
    const r = await invoke('style_read_css', { assetId: props.asset.id, params })
    if (seq === baseSeq) baseCss.value = r.css
  } catch (e) {
    if (seq === baseSeq) { baseErr.value = String(e); baseCss.value = '' }
  }
}

let renderSeq = 0
let renderTimer = null
async function doRender() {
  const seq = ++renderSeq
  rendering.value = true
  renderErr.value = ''
  try {
    const r = await invoke('style_read_css', { assetId: props.asset.id, params: sparseForm.value })
    if (seq === renderSeq) rendered.value = r
  } catch (e) {
    if (seq === renderSeq) { renderErr.value = String(e); rendered.value = null }
  } finally {
    if (seq === renderSeq) rendering.value = false
  }
}
function scheduleRender() {
  clearTimeout(renderTimer)
  renderTimer = setTimeout(doRender, 150)
}

watch(baseMode, loadBaseCss)
watch(sparseForm, scheduleRender, { deep: true })

const afterCss = computed(() => rendered.value?.css || '')
// 开启删除按钮时，预览的「微调后」样卡末尾同步追加按钮（与一键替换注入模板的按钮一致）
const DELETE_BTN_PREVIEW = '<button type="button" class="ah-del-card" onclick="return false;">删除此卡</button>'
const withDeleteBtn = (body) => (form.showDeleteButton ? `${body}\n${DELETE_BTN_PREVIEW}` : body)

// ---------------- 尺寸 / 响应式 ----------------

const stageEl = ref(null)
const stageW = ref(0)
let stageRo = null
const frameScale = computed(() => {
  const avail = (stageW.value > 0 ? stageW.value : 720) - 46 // 2×(设备框左右 7+边框 1) + 列间距 14
  const s = avail / 2 / previewWidth.value
  return Math.max(0.3, Math.min(1, Math.round(s * 1000) / 1000))
})
const frameHeight = computed(() => (previewWidth.value >= 700 ? 560 : 680))
const allScale = 0.5
const curSample = computed(() => STYLE_SAMPLE_MAP[previewKind.value] || STYLE_SAMPLES[0])
const kindOptions = [...STYLE_SAMPLES.map(s => ({ id: s.id, label: s.label })), { id: 'all', label: '全部题型' }]

// 窄窗 / 大字号档：左右栏改为「调参数 / 看效果」切换，避免互相挤压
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

// 同步初始化表单与分组展开态（避免首帧控件无值）
assignForm(formFromSparse(savedParams.value))
for (const g of groups.value) openGroups[g.id] = (g.id === 'textSpacing')

onMounted(async () => {
  window.addEventListener('keydown', onEsc)
  window.addEventListener('resize', syncNarrow)
  syncNarrow()
  if (typeof MutationObserver !== 'undefined' && document.documentElement) {
    docMo = new MutationObserver(syncNarrow)
    docMo.observe(document.documentElement, { attributes: true, attributeFilter: ['data-font-scale'] })
  }
  await loadCompatInfo()
  await loadBaseCss()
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
        <span class="tw-state" :class="{ warn: unsavedList.length > 0 }">
          <i class="st-dot" :class="{ warn: unsavedList.length > 0 }"></i>
          <template v-if="unsavedList.length">未保存改动 {{ unsavedList.length }} 项</template>
          <template v-else-if="savedItemCount">已保存 {{ savedItemCount }} 项微调</template>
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
          <div class="tw-nav" role="tablist" aria-label="参数分组">
            <button
              v-for="g in navGroups" :key="g.id" class="nav-pill" :class="{ on: activeGroup === g.id }"
              role="tab" :aria-selected="activeGroup === g.id" @click="goGroup(g)"
            >
              {{ NAV_LABEL[g.id] || g.label }}
              <i v-if="unsavedCountInGroup(g)" class="pill-n">{{ unsavedCountInGroup(g) }}</i>
            </button>
          </div>

          <div ref="leftEl" class="tw-scroll" @scroll.passive="onLeftScroll">
            <!-- 快速预设 -->
            <div class="preset-sec">
              <div class="sec-hd">快速预设</div>
              <div class="preset-grid">
                <button
                  v-for="p in presets" :key="p.id" class="preset-card" :class="{ on: presetActive(p) }"
                  :title="presetTitle(p)" @click="applyPreset(p)"
                >
                  <span class="pc-top"><b>{{ p.label }}</b><span v-if="presetActive(p)" class="pc-ok">✓</span></span>
                  <span class="pc-sub">{{ presetSummary(p) }}</span>
                </button>
              </div>
              <div class="preset-foot">
                <span class="muted-12">只改预设涉及的参数，其余保持当前值</span>
                <button class="ghost-btn" title="把左侧全部参数还原为默认值（不影响已保存的微调）" @click="resetForm">↺ 全部还原为默认</button>
              </div>
            </div>

            <div v-if="!schema" class="note warn">
              <span>!</span><span>后端未返回参数 schema（AnkiHub 版本不匹配？），请升级后重试。</span>
            </div>

            <!-- 分组卡片 -->
            <section v-for="g in groups" :key="g.id" :ref="el => setGroupEl(g.id, el)" class="gcard">
              <button class="gcard-hd" :aria-expanded="!!openGroups[g.id]" @click="toggleGroup(g.id)">
                <span class="gname">{{ g.label }}</span>
                <span v-if="unsavedCountInGroup(g)" class="gbadge">未保存 {{ unsavedCountInGroup(g) }}</span>
                <span class="gchev" :class="{ open: !!openGroups[g.id] }">›</span>
              </button>

              <div v-show="openGroups[g.id]" class="gcard-bd">
                <div v-if="g.id === 'textSpacing' && legacySaved && !legacyConverted" class="legacy-note">
                  <div class="ln-txt"><b>检测到旧版单向间距：</b>{{ legacySummary }}，当前仍按旧规则生效。</div>
                  <button class="mini-btn" @click="convertLegacy">转为上下间距</button>
                </div>

                <div class="rows">
                  <div
                    v-for="it in g.items" :key="it.key" :ref="el => setRowEl(it.key, el)"
                    class="prow"
                    :class="{
                      ch: isChanged(it),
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
                      <span v-if="isChanged(it) && (it.control === 'range' || it.control === 'gap')" class="oldval">原 {{ oldText(it) }}</span>
                      <span class="sp"></span>

                      <!-- 顶部右侧：值控件 -->
                      <span v-if="it.control === 'range'" class="num-box">
                        <input
                          class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                          v-model.number="form[it.key]" @blur="clampField(it)"
                        />
                        <span class="num-unit">{{ it.unit || '' }}</span>
                      </span>
                      <span v-else-if="it.control === 'gap' && !splitMode && isGapSymmetric(it)" class="num-box">
                        <input
                          class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                          :value="form[it.afterKey]"
                          @input="setGapSymmetric(it, Number($event.target.value))"
                          @blur="setGapSymmetric(it, Number($event.target.value))"
                        />
                        <span class="num-unit">{{ it.unit || '' }}</span>
                      </span>
                      <label v-else-if="it.control === 'bool'" class="sw">
                        <input type="checkbox" v-model="form[it.key]" />
                        <span class="sw-track"><span class="sw-thumb"></span></span>
                        <span class="sw-txt">{{ form[it.key] ? '开启' : '关闭' }}</span>
                      </label>

                      <button
                        class="row-reset" :disabled="!isChanged(it)" title="恢复默认值" aria-label="恢复默认值"
                        @click="resetItem(it)"
                      >↺</button>
                    </div>

                    <!-- 第二行：滑杆 / 下拉 / 颜色 -->
                    <template v-if="it.control === 'range'">
                      <input
                        class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                        :value="form[it.key]" :style="{ '--pct': pct(it, form[it.key]) + '%' }"
                        @input="form[it.key] = Number($event.target.value)"
                      />
                    </template>

                    <template v-else-if="it.control === 'gap'">
                      <template v-if="!splitMode">
                        <input
                          v-if="isGapSymmetric(it)" class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                          :value="form[it.afterKey]" :style="{ '--pct': pct(it, form[it.afterKey]) + '%' }"
                          @input="setGapSymmetric(it, Number($event.target.value))"
                        />
                        <div v-else class="asym-bar">
                          <span>不对称：前 {{ form[it.beforeKey] }} / 后 {{ form[it.afterKey] }} {{ it.unit || '' }}</span>
                          <span class="sp"></span>
                          <button class="mini-btn" @click="setGapSymmetric(it, form[it.afterKey])">设为对称</button>
                        </div>
                      </template>
                      <template v-else>
                        <div class="gap-line">
                          <span class="gap-pre">段前</span>
                          <input
                            class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                            v-model.number="form[it.beforeKey]" :style="{ '--pct': pct(it, form[it.beforeKey]) + '%' }"
                          />
                          <span class="num-box sm">
                            <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                              v-model.number="form[it.beforeKey]" @blur="clampKey(it, it.beforeKey)" />
                            <span class="num-unit">{{ it.unit || '' }}</span>
                          </span>
                        </div>
                        <div class="gap-line">
                          <span class="gap-pre">段后</span>
                          <input
                            class="range" type="range" :min="it.min" :max="it.max" :step="it.step"
                            v-model.number="form[it.afterKey]" :style="{ '--pct': pct(it, form[it.afterKey]) + '%' }"
                          />
                          <span class="num-box sm">
                            <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step"
                              v-model.number="form[it.afterKey]" @blur="clampKey(it, it.afterKey)" />
                            <span class="num-unit">{{ it.unit || '' }}</span>
                          </span>
                        </div>
                      </template>
                    </template>

                    <template v-else-if="it.control === 'select'">
                      <select class="sel" v-model="form[it.key]">
                        <option v-for="o in it.options" :key="o.value" :value="o.value">{{ o.label }}</option>
                      </select>
                    </template>

                    <template v-else-if="it.control === 'color'">
                      <div class="color-row">
                        <input type="color" class="color-input" v-model="form[it.key]" aria-label="颜色" />
                        <span class="mono-12">{{ form[it.key] }}</span>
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
              <summary>了解覆盖层与生效范围</summary>
              <p>微调以「确定性覆盖层」追加在内置基础 CSS 末尾，不改基础 CSS；参数全部为默认时不产生覆盖层（与原始样式字节一致）。覆盖层位于 <code>@media</code> 之后，因此调过的字号 / 间距在桌面与手机端都按微调值生效。</p>
            </details>

            <div v-if="err" class="note danger" style="margin-top:10px"><span>✕</span><span>{{ err }}</span></div>
          </div>
        </div>

        <!-- 右：实时预览 -->
        <div v-show="!narrow || pane === 'preview'" class="tw-right">
          <div class="tb-card">
            <div class="seg kinds-seg" role="tablist" aria-label="预览题型">
              <button
                v-for="k in kindOptions" :key="k.id" :class="{ on: previewKind === k.id }"
                role="tab" :aria-selected="previewKind === k.id" @click="previewKind = k.id"
              >{{ k.label }}</button>
            </div>
            <div class="opt-row">
              <div class="opt-grp">
                <span class="opt-lbl">对比对象</span>
                <div class="seg sm">
                  <button :class="{ on: baseMode === 'default' }" @click="baseMode = 'default'">默认参数</button>
                  <button
                    :class="{ on: baseMode === 'saved' }"
                    :title="savedKeyCount ? '与上次保存的微调对比' : '尚未保存过微调，与默认参数相同'"
                    @click="baseMode = 'saved'"
                  >已保存参数</button>
                </div>
              </div>
              <div class="opt-grp">
                <span class="opt-lbl">视口</span>
                <div class="seg sm">
                  <button :class="{ on: previewWidth === 390 }" @click="previewWidth = 390">手机 390</button>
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
              <span v-if="rendering" class="render-state"><i class="spin"></i>渲染中…</span>
            </div>
          </div>

          <div v-if="renderErr" class="note danger"><span>✕</span><span>预览渲染失败：{{ renderErr }}</span></div>
          <div v-else-if="baseErr" class="note danger"><span>✕</span><span>基准渲染失败：{{ baseErr }}</span></div>

          <div ref="stageEl" class="stage">
            <!-- 单题型：微调前 / 微调后 并排 -->
            <template v-if="previewKind !== 'all'">
              <div class="pair">
                <div class="pcol">
                  <div class="phd">
                    <span class="ptag before">微调前</span>
                    <span class="psub">{{ baseMode === 'default' ? '默认参数 · 基础样式' : (savedItemCount ? `已保存参数 · ${savedItemCount} 项` : '已保存参数 · 无微调') }}</span>
                  </div>
                  <div class="device">
                    <StylePreviewFrame :css="baseCss" :body="curSample.body" :width="previewWidth" :height="frameHeight" :scale="frameScale" :night="previewNight" interactive />
                  </div>
                </div>
                <div class="pcol">
                  <div class="phd">
                    <span class="ptag after">微调后</span>
                    <span class="psub">{{ rendering ? '渲染中…' : (baseDiff.length ? `含 ${baseDiff.length} 处改动` : '与基准一致') }}</span>
                  </div>
                  <div class="device">
                    <StylePreviewFrame :css="afterCss" :body="withDeleteBtn(curSample.body)" :width="previewWidth" :height="frameHeight" :scale="frameScale" :night="previewNight" interactive />
                  </div>
                </div>
              </div>
              <div class="hi-row">
                <span class="hi-lbl">该题型最敏感：</span>
                <span v-for="h in curSample.highlights" :key="h" class="hi-chip">{{ h }}</span>
              </div>
            </template>

            <!-- 全部题型：6 行 × 前/后 缩略 -->
            <template v-else>
              <div class="all-list">
                <div v-for="s in STYLE_SAMPLES" :key="s.id" class="all-row">
                  <div class="all-lbl">
                    <b>{{ s.label }}</b>
                    <span class="muted-12">{{ s.highlights[0] }}</span>
                  </div>
                  <div class="all-frames">
                    <div class="af">
                      <span class="ptag before sm">微调前</span>
                      <StylePreviewFrame :css="baseCss" :body="s.body" :width="390" :height="500" :scale="allScale" :night="previewNight" />
                    </div>
                    <div class="af">
                      <span class="ptag after sm">微调后</span>
                      <StylePreviewFrame :css="afterCss" :body="withDeleteBtn(s.body)" :width="390" :height="500" :scale="allScale" :night="previewNight" />
                    </div>
                  </div>
                </div>
                <div class="hi-row">「全部题型」按手机 390 宽度缩略（0.5×）展示，便于一眼对比 6 类样卡的整体观感；细看请切回单题型。</div>
              </div>
            </template>
          </div>

          <!-- 差异卡 -->
          <div class="diffcard">
            <div class="diff-hd">
              <span class="diff-title">与「{{ baseMode === 'default' ? '默认参数' : '已保存参数' }}」的差异</span>
              <span class="diff-n">{{ baseDiff.length }} 处</span>
              <span class="sp"></span>
              <button v-if="baseDiff.length" class="ghost-btn" @click="restoreAll">全部还原到基准</button>
            </div>
            <ul v-if="baseDiff.length" class="diff-list">
              <li
                v-for="d in baseDiff" :key="d.id" class="diff-row" :class="{ link: !!d.base }"
                @click="d.base && locateItem(d.id)"
              >
                <span class="d-label" :title="d.label">{{ d.label }}</span>
                <span class="d-text" :title="d.text">{{ d.text }}</span>
                <button v-if="d.base" class="d-undo" @click.stop="restoreItem(d)">还原</button>
              </li>
            </ul>
            <div v-else class="diff-empty">还没有改动 —— 拖动左侧滑杆，或点上方预设试试</div>
            <div class="diff-foot">
              有效 CSS：{{ rendered ? `${rendered.chars.toLocaleString()} 字符 · md5 ${rendered.md5.slice(0, 8)}` : '—' }}{{ rendered?.overridden ? ' · 含微调覆盖层' : '' }}{{ rendered?.compat ? ` · 含历史兼容层 v${rendered.compatVersion}（+${rendered.compatChars} 字符）` : '' }}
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
              class="ghost-danger" :disabled="saving || !savedKeyCount"
              :title="savedKeyCount ? '清除已保存的全部微调，回到基础样式' : '当前没有已保存的微调'"
              @click="confirmClear = true"
            >清除已保存的微调</button>
          </template>
          <div v-else class="clear-confirm">
            <span class="clear-confirm-txt">将清除已保存的全部微调并回到基础样式？</span>
            <button class="btn small" @click="confirmClear = false">取消</button>
            <button class="btn small danger" :disabled="saving" @click="doResetSaved">确认清除</button>
          </div>
        </div>

        <div class="ft-state" :class="{ confirm: pendingClose }">
          <template v-if="pendingClose">
            <span class="warn-txt">有 {{ unsavedList.length }} 项改动未保存</span>
            <button class="btn small" @click="pendingClose = false">继续编辑</button>
            <button class="btn small primary" @click="emit('close')">放弃并关闭</button>
          </template>
          <template v-else>
            <i class="st-dot" :class="{ warn: dirty }"></i>
            <span class="st-txt" :class="{ warn: dirty }">{{ dirty ? `${unsavedList.length} 项未保存` : '与已保存参数一致' }}</span>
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
.tw-modal{width:min(1240px,96vw);height:min(880px,92vh);display:flex;flex-direction:column;overflow:hidden;border-radius:20px;border:1px solid rgba(255,255,255,.85);background:rgba(255,255,255,.965);box-shadow:var(--shadow-pop);backdrop-filter:blur(30px) saturate(160%);color:var(--text-1)}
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
.tw-left{flex:0 0 400px;width:400px;max-width:400px;min-height:0;display:flex;flex-direction:column;background:#fff;border-right:1px solid var(--line-1)}
.tw-right{flex:1;min-width:0;min-height:0;overflow-y:auto;background:#f4f5f7;padding:14px 16px 20px;display:flex;flex-direction:column;gap:10px;scrollbar-width:thin;scrollbar-color:rgba(120,130,145,.35) transparent}
.tw-right::-webkit-scrollbar,.tw-scroll::-webkit-scrollbar,.diff-list::-webkit-scrollbar{width:8px;height:8px}
.tw-right::-webkit-scrollbar-thumb,.tw-scroll::-webkit-scrollbar-thumb,.diff-list::-webkit-scrollbar-thumb{background:rgba(120,130,145,.32);border-radius:999px;border:2px solid transparent;background-clip:content-box}
/* 窄窗 / 大字号档：单面板切换 */
.tw-body.narrow{flex-direction:column}
.tw-body.narrow .tw-left,.tw-body.narrow .tw-right{flex:1 1 auto;width:100%;max-width:none;min-height:0}
.tw-body.narrow .tw-left{border-right:none}

/* ============ 左栏：分组导航 ============ */
.tw-nav{flex:none;display:flex;align-items:center;gap:6px;padding:10px 14px;border-bottom:1px solid var(--line-1);background:#fff;overflow-x:auto;scrollbar-width:none}
.tw-nav::-webkit-scrollbar{display:none}
.nav-pill{flex:none;height:28px;padding:0 11px;border-radius:999px;border:1px solid var(--line-1);background:rgba(120,130,145,.08);color:var(--text-2);font-family:inherit;font-size:calc(12px*var(--fs-scale,1));cursor:pointer;display:inline-flex;align-items:center;gap:5px;white-space:nowrap;transition:background var(--dur-1) var(--spring),border-color var(--dur-1),color var(--dur-1)}
.nav-pill:hover{background:#fff;border-color:var(--line-2)}
.nav-pill.on{background:rgba(10,132,255,.11);border-color:rgba(10,132,255,.4);color:#0057c2;font-weight:600}
.nav-pill:focus-visible{outline:2px solid #0a84ff;outline-offset:2px}
.pill-n{font-style:normal;min-width:18px;height:18px;padding:0 5px;border-radius:999px;background:#0a84ff;color:#fff;font-size:calc(12px*var(--fs-scale,1));line-height:18px;text-align:center;font-weight:600;font-variant-numeric:tabular-nums}

/* ============ 左栏：滚动区 ============ */
.tw-scroll{flex:1;min-height:0;overflow-y:auto;padding:14px 14px 24px;position:relative;scrollbar-width:thin;scrollbar-color:rgba(120,130,145,.35) transparent}

/* 快速预设 */
.sec-hd{font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:var(--text-3);letter-spacing:.04em;margin-bottom:8px}
.preset-grid{display:grid;grid-template-columns:1fr 1fr;gap:8px}
.preset-card{display:flex;flex-direction:column;gap:3px;align-items:stretch;text-align:left;padding:9px 11px;border-radius:11px;border:1px solid var(--line-1);background:#fff;cursor:pointer;font-family:inherit;min-width:0;transition:border-color var(--dur-1),background var(--dur-1),box-shadow var(--dur-1)}
.preset-card:hover{border-color:rgba(10,132,255,.35);background:#fafcff}
.preset-card.on{border-color:rgba(10,132,255,.55);background:#f2f8ff;box-shadow:0 0 0 2px rgba(10,132,255,.1)}
.preset-card:focus-visible{outline:2px solid #0a84ff;outline-offset:2px}
.pc-top{display:flex;align-items:center;justify-content:space-between;gap:6px}
.pc-top b{font-size:calc(13px*var(--fs-scale,1));font-weight:600;color:var(--text-1)}
.pc-ok{color:#0a84ff;font-weight:700;font-size:calc(12px*var(--fs-scale,1))}
.pc-sub{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.4;overflow:hidden;text-overflow:ellipsis;display:-webkit-box;-webkit-line-clamp:2;-webkit-box-orient:vertical}
.preset-foot{display:flex;align-items:center;justify-content:space-between;gap:8px;margin-top:8px;flex-wrap:wrap}
.ghost-btn{flex:none;border:none;background:transparent;color:#0a6fd6;font-size:calc(12px*var(--fs-scale,1));font-family:inherit;cursor:pointer;padding:4px 7px;border-radius:7px;white-space:nowrap;transition:background var(--dur-1)}
.ghost-btn:hover{background:rgba(10,132,255,.09)}
.ghost-btn:focus-visible{outline:2px solid #0a84ff;outline-offset:2px}

/* 分组卡片 */
.gcard{border:1px solid var(--line-1);border-radius:12px;background:#fff;margin-top:10px;overflow:hidden}
.gcard-hd{width:100%;display:flex;align-items:center;gap:8px;padding:11px 12px;border:none;background:transparent;cursor:pointer;font-family:inherit;text-align:left}
.gcard-hd:hover{background:rgba(0,0,0,.015)}
.gcard-hd:focus-visible{outline:2px solid #0a84ff;outline-offset:-2px}
.gname{font-size:calc(13px*var(--fs-scale,1));font-weight:650;color:var(--text-1)}
.gbadge{font-size:calc(12px*var(--fs-scale,1));font-weight:500;color:#a86500;background:rgba(255,159,10,.16);border-radius:999px;padding:1px 8px;white-space:nowrap}
.gchev{margin-left:auto;color:var(--text-3);font-size:calc(16px*var(--fs-scale,1));line-height:1;transition:transform var(--dur-2) var(--spring);display:inline-block}
.gchev.open{transform:rotate(90deg)}
.gcard-bd{padding:0 10px 10px}
.legacy-note{display:flex;align-items:center;gap:8px;justify-content:space-between;padding:8px 10px;border-radius:9px;background:rgba(255,159,10,.11);color:#8a5208;font-size:calc(12px*var(--fs-scale,1));line-height:1.5;margin-bottom:6px}
.ln-txt{min-width:0;flex:1}
.mini-btn{flex:none;height:26px;padding:0 10px;border-radius:8px;border:1px solid rgba(0,0,0,.12);background:#fff;color:var(--text-2);font-family:inherit;font-size:calc(12px*var(--fs-scale,1));cursor:pointer}
.mini-btn:hover{background:#f7f7f9}

/* 参数行 */
.rows{display:flex;flex-direction:column;gap:4px;margin-top:2px}
.prow{padding:7px 8px;border-radius:10px;position:relative;transition:background var(--dur-1)}
.prow.ch{background:#f3f8ff;box-shadow:inset 3px 0 0 #0a84ff}
.prow.flash{animation:rowFlash 1.5s var(--spring)}
@keyframes rowFlash{0%{box-shadow:inset 3px 0 0 #0a84ff,0 0 0 0 rgba(10,132,255,.45)}25%{box-shadow:inset 3px 0 0 #0a84ff,0 0 0 5px rgba(10,132,255,.3)}100%{box-shadow:inset 3px 0 0 #0a84ff,0 0 0 0 rgba(10,132,255,0)}}
.prow.master{background:#f5f9ff;border:1px solid rgba(10,132,255,.18);border-radius:11px;padding:10px 11px;margin-bottom:2px}
.prow.master.ch{box-shadow:none;background:#eef5ff}
.prow-top{display:flex;align-items:center;gap:6px;min-height:28px}
.plabel{font-size:calc(13px*var(--fs-scale,1));color:var(--text-2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;min-width:0}
.prow.ch .plabel{font-weight:600;color:var(--text-1)}
.tip-i{flex:none;width:18px;height:18px;border-radius:50%;border:1px solid var(--line-2);color:var(--text-3);font-size:calc(12px*var(--fs-scale,1));line-height:15px;text-align:center;cursor:help;font-style:normal;user-select:none;font-family:Georgia,serif}
.tip-i:hover,.tip-i:focus-visible{background:#f1f5fb;color:#0057c2;border-color:rgba(10,132,255,.4);outline:none}
.oldval{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap}
.num-box{flex:none;display:inline-flex;align-items:center;gap:3px;height:28px;width:82px;padding:0 6px 0 8px;border:1px solid var(--line-2);border-radius:8px;background:#fff;transition:border-color var(--dur-1),box-shadow var(--dur-1)}
.num-box:focus-within{border-color:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.16)}
.num-box.sm{width:68px}
.num{flex:1;min-width:0;width:100%;border:none;outline:none;background:transparent;text-align:right;font-family:inherit;font-size:calc(13px*var(--fs-scale,1));font-weight:600;color:var(--text-1);font-variant-numeric:tabular-nums;padding:0;-moz-appearance:textfield;appearance:textfield}
.num::-webkit-outer-spin-button,.num::-webkit-inner-spin-button{-webkit-appearance:none;margin:0}
.num-unit{flex:none;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3)}
.row-reset{flex:none;width:26px;height:26px;border:none;border-radius:7px;background:transparent;color:var(--text-3);font-size:calc(14px*var(--fs-scale,1));font-family:inherit;cursor:pointer;display:inline-flex;align-items:center;justify-content:center;line-height:1;transition:background var(--dur-1),color var(--dur-1)}
.row-reset:hover{background:rgba(10,132,255,.1);color:#0057c2}
.row-reset:focus-visible{outline:2px solid #0a84ff;outline-offset:1px}
.row-reset:disabled{opacity:0;visibility:hidden;pointer-events:none}

/* 滑杆（自绘） */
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

/* 下拉 / 颜色 */
.sel{width:100%;height:30px;margin-top:4px;appearance:none;-webkit-appearance:none;border:1px solid var(--line-2);border-radius:8px;background:#fff url("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='10' height='6' viewBox='0 0 10 6'%3E%3Cpath d='M1 1l4 4 4-4' fill='none' stroke='%236e6e73' stroke-width='1.5' stroke-linecap='round' stroke-linejoin='round'/%3E%3C/svg%3E") no-repeat right 10px center;padding:0 28px 0 10px;font-family:inherit;font-size:calc(13px*var(--fs-scale,1));color:var(--text-1);cursor:pointer;outline:none}
.sel:focus{border-color:#0a84ff;box-shadow:0 0 0 3px rgba(10,132,255,.16)}
.color-row{display:flex;align-items:center;gap:8px;margin-top:4px}
.color-input{width:44px;height:28px;padding:2px;border:1px solid var(--line-2);border-radius:8px;background:#fff;cursor:pointer}
.mono-12{font-family:ui-monospace,Menlo,monospace;font-size:calc(12px*var(--fs-scale,1));color:var(--text-2)}

/* 开关（自绘） */
.sw{display:inline-flex;align-items:center;gap:7px;cursor:pointer;font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);position:relative;user-select:none}
.sw input{position:absolute;opacity:0;width:0;height:0}
.sw-track{position:relative;flex:none;width:38px;height:22px;border-radius:999px;background:rgba(120,130,145,.36);transition:background var(--dur-2)}
.sw-thumb{position:absolute;top:2px;left:2px;width:18px;height:18px;border-radius:50%;background:#fff;box-shadow:0 1px 3px rgba(0,0,0,.25);transition:transform var(--dur-2) var(--spring)}
.sw input:checked + .sw-track{background:#0a84ff}
.sw input:checked + .sw-track .sw-thumb{transform:translateX(16px)}
.sw input:focus-visible + .sw-track{box-shadow:0 0 0 3px rgba(10,132,255,.25)}
.sw-txt{white-space:nowrap}

/* 总控面板附带区 */
.master-extra{display:flex;flex-direction:column;gap:8px;margin-top:8px;padding-top:8px;border-top:1px dashed rgba(10,132,255,.22)}
.quick-row{display:grid;grid-template-columns:auto minmax(0,1fr) minmax(0,1fr);gap:5px 6px;align-items:center}
.quick-lbl{grid-row:span 2;align-self:center;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3)}
.qbtn{height:26px;padding:0 6px;border-radius:8px;border:1px solid var(--line-2);background:#fff;color:var(--text-2);font-family:inherit;font-size:calc(12px*var(--fs-scale,1));cursor:pointer;display:inline-flex;align-items:center;justify-content:center;gap:3px;white-space:nowrap;transition:border-color var(--dur-1),background var(--dur-1)}
.qbtn b{font-weight:600;font-variant-numeric:tabular-nums}
.qbtn:hover{border-color:rgba(10,132,255,.4)}
.qbtn.on{border-color:#0a84ff;background:#eaf4ff;color:#0057c2}
.qbtn.on b{color:#0a84ff}
.master-foot{display:flex;align-items:center;justify-content:space-between;gap:8px;flex-wrap:wrap}

/* 覆盖层说明（折叠） */
.tw-about{margin-top:12px;border:1px solid var(--line-1);border-radius:10px;background:#fafbfc}
.tw-about summary{cursor:pointer;list-style:none;padding:9px 11px;font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:var(--text-2);display:flex;align-items:center;gap:6px}
.tw-about summary::-webkit-details-marker{display:none}
.tw-about summary::before{content:'ⓘ';color:var(--text-3);font-weight:400}
.tw-about p{padding:0 11px 10px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.6}
.tw-about code{font-family:ui-monospace,Menlo,monospace;font-size:calc(12px*var(--fs-scale,1))}

/* ============ 右栏 ============ */
.tb-card{flex:none;background:#fff;border:1px solid var(--line-1);border-radius:12px;padding:10px 12px;display:flex;flex-direction:column;gap:8px}
.kinds-seg{flex-wrap:wrap;align-self:flex-start;max-width:100%}
.seg{background:rgba(120,130,145,.12);border-radius:9px;padding:2px;gap:2px}
.seg button{font-family:inherit;font-size:calc(12.5px*var(--fs-scale,1));padding:4px 11px;border-radius:7px;line-height:1.35}
.seg button:hover{color:var(--text-1)}
.seg.sm button{padding:3px 9px;font-size:calc(12px*var(--fs-scale,1))}
.seg button:focus-visible{outline:2px solid #0a84ff;outline-offset:1px}
.opt-row{display:flex;align-items:center;gap:14px;flex-wrap:wrap}
.opt-grp{display:inline-flex;align-items:center;gap:6px}
.opt-lbl{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap}
.render-state{display:inline-flex;align-items:center;gap:6px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);margin-left:auto}
.spin{width:10px;height:10px;border-radius:50%;border:2px solid rgba(10,132,255,.25);border-top-color:#0a84ff;animation:spin .7s linear infinite}
@keyframes spin{to{transform:rotate(360deg)}}

.stage{display:flex;flex-direction:column;gap:10px;min-width:0;flex:none}
.pair{display:flex;gap:14px;align-items:flex-start;flex-wrap:nowrap}
.pcol{display:flex;flex-direction:column;gap:6px;min-width:0}
.phd{display:flex;align-items:center;gap:8px;min-height:22px;min-width:0}
.ptag{display:inline-flex;align-items:center;height:22px;padding:0 9px;border-radius:999px;font-size:calc(12px*var(--fs-scale,1));font-weight:600;white-space:nowrap;flex:none}
.ptag.before{background:rgba(120,130,145,.14);color:var(--text-2);border:1px solid var(--line-1)}
.ptag.after{background:rgba(10,132,255,.12);color:#0057c2;border:1px solid rgba(10,132,255,.22)}
.ptag.sm{height:20px;padding:0 7px}
.psub{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;min-width:0}
.device{flex:none;background:#fff;border:1px solid var(--line-1);border-radius:22px;padding:7px;box-shadow:0 14px 30px -22px rgba(0,30,80,.45)}
.device :deep(.spf-wrap){border:none;border-radius:16px;box-shadow:none;background:#fff}

.hi-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);line-height:1.6}
.hi-lbl{color:var(--text-3)}
.hi-chip{padding:2px 8px;border-radius:999px;background:rgba(255,255,255,.92);border:1px solid var(--line-1);color:var(--text-2);font-size:calc(12px*var(--fs-scale,1));white-space:nowrap}

.all-list{display:flex;flex-direction:column;gap:10px}
.all-row{display:flex;gap:10px;align-items:flex-start;border:1px solid var(--line-1);border-radius:12px;padding:9px 11px;background:#fff}
.all-lbl{flex:0 0 96px;display:flex;flex-direction:column;gap:3px;font-size:calc(13px*var(--fs-scale,1));line-height:1.4}
.all-lbl b{font-weight:600}
.all-frames{display:flex;gap:8px;flex-wrap:wrap}
.af{display:flex;flex-direction:column;gap:4px;align-items:flex-start}

/* 差异卡 */
.diffcard{flex:none;background:#fff;border:1px solid var(--line-1);border-radius:12px;padding:10px 12px}
.diff-hd{display:flex;align-items:center;gap:8px;margin-bottom:6px;min-width:0}
.diff-title{font-size:calc(13px*var(--fs-scale,1));font-weight:600;color:var(--text-1);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.diff-n{flex:none;font-size:calc(12px*var(--fs-scale,1));font-weight:600;color:#0057c2;background:rgba(10,132,255,.1);border-radius:999px;padding:1px 8px;font-variant-numeric:tabular-nums}
.diff-list{list-style:none;margin:0;padding:0;display:flex;flex-direction:column;gap:2px;max-height:216px;overflow-y:auto}
.diff-row{display:flex;align-items:center;gap:10px;padding:5px 6px;border-radius:7px;transition:background var(--dur-1)}
.diff-row.link{cursor:pointer}
.diff-row.link:hover{background:rgba(10,132,255,.06)}
.d-label{flex:0 0 136px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.d-text{flex:1;min-width:0;font-size:calc(12px*var(--fs-scale,1));color:var(--text-1);font-variant-numeric:tabular-nums;white-space:nowrap;overflow:hidden;text-overflow:ellipsis}
.d-undo{flex:none;border:none;background:transparent;color:#0057c2;font-size:calc(12px*var(--fs-scale,1));font-family:inherit;cursor:pointer;padding:2px 7px;border-radius:6px;opacity:0;transition:opacity var(--dur-1),background var(--dur-1)}
.diff-row:hover .d-undo,.d-undo:focus-visible{opacity:1}
.d-undo:hover{background:rgba(10,132,255,.1)}
.diff-empty{padding:10px 6px;font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);text-align:center}
.diff-foot{margin-top:8px;padding-top:8px;border-top:1px dashed var(--line-1);font-size:calc(12px*var(--fs-scale,1));color:var(--text-3)}

/* ============ 底栏 ============ */
.tw-ft{flex:none;min-height:62px;padding:10px 16px 10px 20px;display:flex;align-items:center;gap:12px;border-top:1px solid var(--line-1);background:#fff;flex-wrap:wrap}
.ft-left{flex:none;display:flex;align-items:center;gap:8px;min-width:0}
.ghost-danger{flex:none;border:none;background:transparent;color:#c0271e;font-size:calc(12px*var(--fs-scale,1));font-family:inherit;cursor:pointer;padding:5px 8px;border-radius:7px;white-space:nowrap;transition:background var(--dur-1)}
.ghost-danger:hover:not(:disabled){background:rgba(255,69,58,.08)}
.ghost-danger:disabled{color:var(--text-3);opacity:.55;cursor:default}
.clear-confirm{display:inline-flex;align-items:center;gap:8px;padding:4px 8px;border-radius:9px;background:rgba(255,69,58,.07);flex-wrap:wrap}
.clear-confirm-txt{font-size:calc(12px*var(--fs-scale,1));color:#a3251c;white-space:nowrap}
.ft-state{flex:1;display:flex;align-items:center;gap:8px;justify-content:center;flex-wrap:wrap;min-width:0}
.ft-state.confirm{justify-content:flex-end}
.st-txt{font-size:calc(12px*var(--fs-scale,1));color:var(--text-2);font-weight:500;white-space:nowrap}
.st-txt.warn{color:#a86500}
.st-time{font-size:calc(12px*var(--fs-scale,1));color:var(--text-3);white-space:nowrap;overflow:hidden;text-overflow:ellipsis;max-width:260px}
.ft-right{flex:none;display:flex;align-items:center;gap:8px}
.warn-txt{font-size:calc(12.5px*var(--fs-scale,1));color:#a86500;font-weight:600;white-space:nowrap}
.tw-ft .btn{min-height:32px;padding:5px 14px}

/* 提示气泡 */
.tip-pop{position:fixed;z-index:9999;max-width:290px;padding:8px 10px;border-radius:9px;background:#1d1d1f;color:#fff;font-size:calc(12px*var(--fs-scale,1));line-height:1.55;box-shadow:0 10px 28px rgba(0,0,0,.28);transform:translate(-50%,0);pointer-events:none;white-space:pre-line}
.tip-pop.above{transform:translate(-50%,-100%)}

/* 中等宽度：左栏收窄 */
@media (max-width:1180px){
  .tw-left{flex-basis:360px;width:360px;max-width:360px}
}
</style>