<script setup>
// 微调弹窗：左栏参数（按后端 schema 动态渲染）+ 右栏实时前后对比预览。
// 参数变化 150ms 防抖调用 style_read_css 生成「当前」CSS；「基准」可选默认参数（基础 CSS）或已保存参数。
import { ref, reactive, computed, watch, onMounted, onUnmounted } from 'vue'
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
const savedParams = computed(() => props.view?.params || {})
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
const collapsedGroups = ['legacySpacing', 'card', 'switches']
const splitMode = ref(false) // false：上下联动；true：分别调段前 / 段后

const form = reactive({})
const baseMode = ref('default') // default | saved
const baseCss = ref('')
const baseErr = ref('')
const rendered = ref(null)
const renderErr = ref('')
const rendering = ref(false)
const saving = ref(false)
const err = ref('')
const pendingClose = ref(false)

// 预览控制
const previewKind = ref('qa') // qa/mcq/judge/cloze/code/all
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

function optionLabel(it, v) {
  const o = (it.options || []).find(x => x.value === v)
  return o ? o.label : String(v)
}
function fmtVal(it, v) {
  if (it.control === 'select') return optionLabel(it, v)
  if (it.control === 'bool') return v ? '开启' : '关闭'
  if (it.control === 'range') return `${fmtH(v)}${it.unit || ''}`
  return String(v)
}
function baseForm() {
  return baseMode.value === 'default' ? formFromSparse({}) : formFromSparse(savedParams.value)
}
function isGapSymmetric(it) {
  return form[it.beforeKey] === form[it.afterKey]
}
function setGapSymmetric(it, v) {
  const n = v == null || Number.isNaN(Number(v)) ? gapBase(it) : Number(v)
  form[it.beforeKey] = n
  form[it.afterKey] = n
}
function isChanged(it) {
  const baseF = baseForm()
  if (isGap(it)) {
    return form[it.beforeKey] !== baseF[it.beforeKey] || form[it.afterKey] !== baseF[it.afterKey]
  }
  return form[it.key] !== baseF[it.key]
}
function changedCountInGroup(g) {
  return (g.items || []).filter(it => isChanged(it)).length
}

/** 相对「预览基准」的改动摘要（用于右栏展示）。 */
const diffList = computed(() => {
  const baseF = baseForm()
  const out = []
  for (const it of items.value) {
    if (isGap(it)) {
      const ab = baseF[it.beforeKey]
      const aa = baseF[it.afterKey]
      const bb = form[it.beforeKey]
      const ba = form[it.afterKey]
      if (ab === bb && aa === ba) continue
      if (bb === ba) {
        const from = ab === aa ? `${fmtH(ab)}${it.unit || ''}` : `${fmtH(ab)} / ${fmtH(aa)}${it.unit || ''}`
        out.push(`${it.label}上下间距：${from} → ${fmtH(bb)}${it.unit || ''}`)
      } else {
        if (ab !== bb) out.push(`${it.label}段前：${fmtH(ab)}${it.unit || ''} → ${fmtH(bb)}${it.unit || ''}`)
        if (aa !== ba) out.push(`${it.label}段后：${fmtH(aa)}${it.unit || ''} → ${fmtH(ba)}${it.unit || ''}`)
      }
      continue
    }
    const a = baseF[it.key]
    const b = form[it.key]
    if (a !== b) out.push(`${it.label}：${fmtVal(it, a)} → ${fmtVal(it, b)}`)
  }
  if (legacyConverted.value) out.push('旧版单向间距已转为「文字上下间距」（保存后生效）')
  return out
})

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

const baseMd5 = ref('')
const afterCss = computed(() => rendered.value?.css || '')
const sameAsBase = computed(() => !!rendered.value && !!baseMd5.value && rendered.value.md5 === baseMd5.value)
watch(afterCss, async () => { await refreshBaseMd5() })
async function refreshBaseMd5() {
  try {
    const r = await invoke('style_tweak_fingerprint', { assetId: props.asset.id, params: baseMode.value === 'default' ? {} : { ...savedParams.value } })
    baseMd5.value = r.md5
  } catch (_) { baseMd5.value = '' }
}
watch(baseMode, refreshBaseMd5)

// ---------------- 交互 ----------------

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

// ---------------- 尺寸 ----------------
const frameScale = computed(() => Math.min(1, 336 / previewWidth.value))
const frameHeight = computed(() => (previewWidth.value >= 700 ? 760 : 600))
const allScale = 0.5
const curSample = computed(() => STYLE_SAMPLE_MAP[previewKind.value] || STYLE_SAMPLES[0])
const kindOptions = [...STYLE_SAMPLES.map(s => ({ id: s.id, label: s.label })), { id: 'all', label: '全部题型' }]

function onEsc(e) {
  if (e.key === 'Escape') { e.preventDefault(); tryClose() }
}
onMounted(async () => {
  window.addEventListener('keydown', onEsc)
  assignForm(formFromSparse(savedParams.value))
  await loadBaseCss()
  await refreshBaseMd5()
  await doRender()
})
onUnmounted(() => { clearTimeout(renderTimer); window.removeEventListener('keydown', onEsc) })
</script>

<template>
  <div class="mask" @click.self="tryClose">
    <div class="glass modal tm">
      <div class="tm-hd">
        <h3>微调样式参数</h3>
        <span class="tag warn">{{ asset.shortName }}</span>
        <span class="tm-sub">间距 · 字体 · 字号 实时调整，右侧即看前后对比</span>
        <button class="x" @click="tryClose">✕</button>
      </div>

      <div class="tm-body">
        <!-- 左：参数 -->
        <div class="tm-left">
          <div class="preset-row">
            <span class="muted small">快速预设：</span>
            <button v-for="p in presets" :key="p.id" class="btn small" @click="applyPreset(p)">{{ p.label }}</button>
            <button class="btn small" @click="resetForm">恢复默认</button>
          </div>

          <div v-if="!schema" class="note warn">
            <span>!</span><span>后端未返回参数 schema（AnkiHub 版本不匹配？），请升级后重试。</span>
          </div>

          <details v-for="g in groups" :key="g.id" class="tgroup" :open="!collapsedGroups.includes(g.id)">
            <summary>
              <span class="gname">{{ g.label }}</span>
              <span v-if="changedCountInGroup(g)" class="gcount">已改 {{ changedCountInGroup(g) }} 项</span>
            </summary>

            <!-- 文字上下间距：快捷档 / 旧版兼容提示 / 分开调段前段后 -->
            <template v-if="g.id === 'textSpacing'">
              <div v-if="g.quickScale?.length" class="quick-row">
                <span class="quick-lbl">快捷档</span>
                <button v-for="q in g.quickScale" :key="q.id" class="btn small" :class="{ primary: isQuickScaleActive(q) }" @click="applyQuickScale(g, q)">{{ q.label }} {{ q.value }}×</button>
              </div>
              <div v-if="legacySaved && !legacyConverted" class="legacy-note">
                <div class="ln-txt"><b>检测到旧版单向间距：</b>{{ legacySummary }}，当前仍按旧规则生效。</div>
                <button class="btn small" @click="convertLegacy">转为上下间距</button>
              </div>
              <label class="chk-inline adv-toggle"><input type="checkbox" v-model="splitMode" /><span>分开调段前 / 段后</span></label>
              <div class="group-tip">上下间距 = 段前 / 段后；单独设置的类型优先于总控缩放。相邻块取较大值，首块上方 / 末块下方不叠加（外留白由「卡片上下内边距」控制）。</div>
            </template>

            <div class="trows">
              <div v-for="it in g.items" :key="it.key" class="trow" :class="{ ch: isChanged(it) }">
                <span class="tlabel">{{ it.label }}</span>
                <div class="tctl">
                  <!-- 文字上下间距（段前/段后成对） -->
                  <template v-if="it.control === 'gap'">
                    <template v-if="!splitMode">
                      <div v-if="isGapSymmetric(it)" class="cline">
                        <input class="range" type="range" :min="it.min" :max="it.max" :step="it.step" :value="form[it.afterKey]" @input="setGapSymmetric(it, Number($event.target.value))" />
                        <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step" :value="form[it.afterKey]" @input="setGapSymmetric(it, Number($event.target.value))" />
                        <span class="unit">{{ it.unit || '' }}</span>
                        <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                      </div>
                      <div v-else class="cline">
                        <span class="asym-badge">不对称：前 {{ form[it.beforeKey] }} / 后 {{ form[it.afterKey] }} {{ it.unit || '' }}</span>
                        <button class="btn small" @click="setGapSymmetric(it, form[it.afterKey])">设为对称</button>
                        <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                      </div>
                    </template>
                    <template v-else>
                      <div class="cline">
                        <span class="gap-prefix">段前</span>
                        <input class="range" type="range" :min="it.min" :max="it.max" :step="it.step" v-model.number="form[it.beforeKey]" />
                        <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step" v-model.number="form[it.beforeKey]" />
                        <span class="unit">{{ it.unit || '' }}</span>
                      </div>
                      <div class="cline gap-after">
                        <span class="gap-prefix">段后</span>
                        <input class="range" type="range" :min="it.min" :max="it.max" :step="it.step" v-model.number="form[it.afterKey]" />
                        <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step" v-model.number="form[it.afterKey]" />
                        <span class="unit">{{ it.unit || '' }}</span>
                        <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                      </div>
                    </template>
                    <div v-if="it.hint" class="thint">{{ it.hint }}<template v-if="it.base != null"> · 默认基线 {{ it.base }}px</template></div>
                  </template>

                  <!-- 数值滑杆 -->
                  <template v-else-if="it.control === 'range'">
                    <div class="cline">
                      <input class="range" type="range" :min="it.min" :max="it.max" :step="it.step" v-model.number="form[it.key]" />
                      <input class="num" type="number" :min="it.min" :max="it.max" :step="it.step" v-model.number="form[it.key]" />
                      <span class="unit">{{ it.unit || '' }}</span>
                      <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                    </div>
                    <div v-if="it.hint" class="thint">{{ it.hint }}<template v-if="it.base != null"> · 未设置时按基础样式</template></div>
                  </template>
                  <!-- 字体下拉 -->
                  <template v-else-if="it.control === 'select'">
                    <div class="cline">
                      <select class="sel" v-model="form[it.key]">
                        <option v-for="o in it.options" :key="o.value" :value="o.value">{{ o.label }}</option>
                      </select>
                      <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                    </div>
                    <div v-if="it.hint" class="thint">{{ it.hint }}</div>
                  </template>
                  <!-- 颜色 -->
                  <template v-else-if="it.control === 'color'">
                    <div class="cline">
                      <input type="color" class="color-input" v-model="form[it.key]" />
                      <span class="mono small">{{ form[it.key] }}</span>
                      <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                    </div>
                    <div v-if="it.hint" class="thint">{{ it.hint }}</div>
                  </template>
                  <!-- 开关 -->
                  <template v-else-if="it.control === 'bool'">
                    <div class="cline">
                      <label class="chk-inline"><input type="checkbox" v-model="form[it.key]" /><span>{{ form[it.key] ? '开启' : '关闭' }}</span></label>
                      <button class="mini" :disabled="!isChanged(it)" title="恢复默认" @click="resetItem(it)">↺</button>
                    </div>
                    <div v-if="it.hint" class="thint">{{ it.hint }}</div>
                  </template>
                </div>
              </div>
            </div>
          </details>

          <div class="note info" style="margin-top:10px">
            <span>ℹ</span>
            <span>微调以「确定性覆盖层」追加在内置基础 CSS 末尾，不改基础 CSS；参数全部为默认时不产生覆盖层（与原始 v2 字节一致）。覆盖层位于 <code>@media</code> 之后，因此调过的字号 / 间距在桌面与手机端都按微调值生效。</span>
          </div>
          <div v-if="err" class="note danger" style="margin-top:8px"><span>✕</span><span>{{ err }}</span></div>
        </div>

        <!-- 右：实时预览 -->
        <div class="tm-right">
          <div class="tm-bar">
            <label class="barl">基准
              <select class="sel sm" v-model="baseMode">
                <option value="default">默认参数（基础 CSS）</option>
                <option value="saved">已保存参数</option>
              </select>
            </label>
            <label class="barl">宽度
              <select class="sel sm" v-model.number="previewWidth">
                <option :value="390">手机 390</option>
                <option :value="768">桌面 768</option>
              </select>
            </label>
            <label class="chk-inline"><input type="checkbox" v-model="previewNight" /><span>夜间</span></label>
          </div>
          <div class="kinds">
            <button v-for="k in kindOptions" :key="k.id" class="btn small" :class="{ primary: previewKind === k.id }" @click="previewKind = k.id">{{ k.label }}</button>
          </div>

          <div v-if="renderErr" class="note danger" style="margin-bottom:8px"><span>✕</span><span>预览渲染失败：{{ renderErr }}</span></div>
          <div v-else-if="baseErr" class="note danger" style="margin-bottom:8px"><span>✕</span><span>基准渲染失败：{{ baseErr }}</span></div>

          <!-- 单题型：前 / 后 并排 -->
          <template v-if="previewKind !== 'all'">
            <div class="pair">
              <div class="pcol">
                <div class="phd"><span class="tag outline">基准（微调前）</span><span class="muted small">{{ baseMode === 'default' ? '默认参数 · 基础 CSS' : '已保存参数' }}</span></div>
                <StylePreviewFrame :css="baseCss" :body="curSample.body" :width="previewWidth" :height="frameHeight" :scale="frameScale" :night="previewNight" />
              </div>
              <div class="pcol">
                <div class="phd"><span class="tag green">当前（微调后）</span><span class="muted small">{{ rendering ? '渲染中…' : (rendered?.overridden ? `含覆盖层 ${rendered.overrideChars} 字符` : '无覆盖层') }}</span></div>
                <StylePreviewFrame :css="afterCss" :body="curSample.body" :width="previewWidth" :height="frameHeight" :scale="frameScale" :night="previewNight" />
              </div>
            </div>
            <div class="tip">该题型最能看出：{{ curSample.highlights.join(' · ') }}</div>
          </template>

          <!-- 全部题型：5 行 × 前/后 缩略 -->
          <template v-else>
            <div class="all-list">
              <div v-for="s in STYLE_SAMPLES" :key="s.id" class="all-row">
                <div class="all-lbl">
                  <b>{{ s.label }}</b>
                  <span class="muted small">{{ s.highlights[0] }}</span>
                </div>
                <div class="all-frames">
                  <div class="af"><span class="tag outline">前</span><StylePreviewFrame :css="baseCss" :body="s.body" :width="390" :height="500" :scale="allScale" :night="previewNight" /></div>
                  <div class="af"><span class="tag green">后</span><StylePreviewFrame :css="afterCss" :body="s.body" :width="390" :height="500" :scale="allScale" :night="previewNight" /></div>
                </div>
              </div>
            </div>
            <div class="tip">「全部题型」按手机 390 宽度缩略（0.5×）展示，便于一眼对比 6 类样卡的整体观感；需要细看请切回单题型。</div>
          </template>

          <div v-if="sameAsBase" class="note info" style="margin-top:8px"><span>ℹ</span><span>当前参数与基准一致，左右预览相同。</span></div>
          <div class="diffbox">
            <div class="sub-hd">相对基准的改动（{{ diffList.length }} 项）</div>
            <ul v-if="diffList.length">
              <li v-for="d in diffList" :key="d">{{ d }}</li>
            </ul>
            <div v-else class="muted small">暂无改动</div>
            <div class="muted small" style="margin-top:6px">
              有效 CSS：{{ rendered ? `${rendered.chars.toLocaleString()} 字符 · md5 ${rendered.md5.slice(0, 8)}` : '—' }}
              <template v-if="rendered?.overridden"> · 含微调覆盖层</template>
            </div>
          </div>
        </div>
      </div>

      <div class="tm-ft">
        <button class="btn small" :disabled="saving" @click="resetSaved">重置已保存的微调</button>
        <span class="state">{{ dirty ? `已改动 ${diffList.length} 项（尚未保存）` : '与已保存参数一致' }}<template v-if="view.updatedAt"> · 上次保存 {{ view.updatedAt }}</template></span>
        <span style="flex:1"></span>
        <template v-if="pendingClose">
          <span class="warn-txt">有未保存的改动，确定放弃？</span>
          <button class="btn" @click="pendingClose = false">继续编辑</button>
          <button class="btn primary" @click="emit('close')">放弃并关闭</button>
        </template>
        <template v-else>
          <button class="btn" @click="tryClose">取消</button>
          <button class="btn primary" :disabled="saving || rendering || !dirty || !!renderErr" @click="save">{{ saving ? '保存中…' : '保存微调' }}</button>
        </template>
      </div>
    </div>
  </div>
</template>

<style scoped>
.muted{color:var(--text-3)}
.small{font-size:calc(11px * var(--fs-scale, 1))}
.mono{font-family:ui-monospace,Menlo,monospace}
.sub-hd{font-size:calc(12px * var(--fs-scale, 1));font-weight:650;margin-bottom:4px}
.mask{position:fixed;inset:0;background:rgba(15,23,42,.38);backdrop-filter:blur(4px);z-index:100;display:flex;align-items:center;justify-content:center;padding:18px}
.modal{padding:16px 18px}
.tm{width:min(1240px,96vw);max-height:94vh;display:flex;flex-direction:column;overflow:hidden}
.tm-hd{display:flex;align-items:center;gap:8px;margin-bottom:10px;flex-wrap:wrap}
.tm-hd h3{font-size:calc(15px * var(--fs-scale, 1));font-weight:650}
.tm-sub{font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.tm-hd .x{margin-left:auto;border:none;background:transparent;font-size:calc(15px * var(--fs-scale, 1));color:var(--text-3);cursor:pointer}
.tm-body{display:flex;gap:16px;min-height:0;flex:1}
.tm-left{flex:0 0 430px;max-width:430px;overflow:auto;padding-right:6px;font-size:calc(12.5px * var(--fs-scale, 1));line-height:1.6;color:var(--text-2)}
.tm-right{flex:1;min-width:0;overflow:auto;border-left:1px solid var(--border);padding-left:16px}
.preset-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-bottom:8px}
.tgroup{border-top:1px solid var(--border);padding:8px 0 4px}
.tgroup summary{cursor:pointer;font-size:calc(12.5px * var(--fs-scale, 1));font-weight:650;color:var(--text-2);display:flex;align-items:center;gap:8px;list-style:none;user-select:none}
.tgroup summary::-webkit-details-marker{display:none}
.tgroup summary::before{content:'▸';font-size:calc(10px * var(--fs-scale, 1));color:var(--text-3);transition:transform .12s}
.tgroup[open] summary::before{transform:rotate(90deg)}
.gcount{font-size:calc(10.5px * var(--fs-scale, 1));font-weight:500;color:#a4620a;background:rgba(255,159,10,.14);border-radius:10px;padding:0 7px}
.quick-row{display:flex;align-items:center;gap:6px;flex-wrap:wrap;margin-top:8px}
.quick-lbl{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.legacy-note{display:flex;align-items:center;gap:8px;justify-content:space-between;margin-top:8px;padding:7px 9px;border-radius:9px;background:rgba(255,159,10,.11);color:#8a5208;font-size:calc(11.5px * var(--fs-scale, 1));line-height:1.5}
.ln-txt{min-width:0;flex:1}
.adv-toggle{margin-top:8px}
.group-tip{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);line-height:1.55;margin-top:4px}
.gap-prefix{flex:none;width:28px;font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3)}
.gap-after{margin-top:4px}
.asym-badge{font-size:calc(11.5px * var(--fs-scale, 1));color:#a4620a;background:rgba(255,159,10,.12);border-radius:8px;padding:2px 8px;white-space:nowrap}
.trows{display:flex;flex-direction:column;gap:9px;margin-top:8px}
.trow{display:grid;grid-template-columns:132px minmax(0,1fr);gap:8px;align-items:start}
.trow.ch .tlabel{color:#a4620a;font-weight:600}
.tlabel{font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2);padding-top:3px}
.tctl{min-width:0}
.cline{display:flex;align-items:center;gap:6px}
.range{flex:1;min-width:0;accent-color:#0a84ff}
.num{width:58px;height:26px;border:1px solid var(--border);border-radius:6px;padding:0 4px;font-size:calc(12px * var(--fs-scale, 1));text-align:right;background:#fff;color:var(--text-1)}
.unit{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);width:18px}
.sel{height:28px;border:1px solid var(--border);border-radius:7px;padding:0 6px;font-size:calc(12px * var(--fs-scale, 1));background:#fff;color:var(--text-1);flex:1;min-width:0}
.sel.sm{flex:none;width:auto;height:26px}
.color-input{width:44px;height:26px;padding:0;border:1px solid var(--border);border-radius:6px;background:transparent;cursor:pointer}
.mini{flex:none;width:24px;height:24px;border:1px solid var(--border);border-radius:6px;background:#fff;color:var(--text-2);cursor:pointer;font-size:calc(12px * var(--fs-scale, 1));line-height:1}
.mini:disabled{opacity:.3;cursor:default}
.chk-inline{display:inline-flex;align-items:center;gap:5px;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-2)}
.thint{font-size:calc(10.5px * var(--fs-scale, 1));color:var(--text-3);margin-top:2px;line-height:1.5}
.tm-bar{display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:8px}
.barl{display:inline-flex;align-items:center;gap:5px;font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.kinds{display:flex;gap:6px;flex-wrap:wrap;margin-bottom:10px}
.pair{display:flex;gap:12px;align-items:flex-start}
.pcol{display:flex;flex-direction:column;gap:6px;min-width:0}
.phd{display:flex;align-items:center;gap:8px}
.tip{font-size:calc(11px * var(--fs-scale, 1));color:var(--text-3);margin-top:8px;line-height:1.6}
.all-list{display:flex;flex-direction:column;gap:10px}
.all-row{display:flex;gap:10px;align-items:flex-start;border:1px solid var(--border);border-radius:12px;padding:8px 10px;background:rgba(255,255,255,.45)}
.all-lbl{flex:0 0 92px;display:flex;flex-direction:column;gap:3px;font-size:calc(12px * var(--fs-scale, 1));line-height:1.45}
.all-frames{display:flex;gap:8px;flex-wrap:wrap}
.af{display:flex;flex-direction:column;gap:4px;align-items:flex-start}
.diffbox{margin-top:10px;border:1px solid var(--border);border-radius:10px;padding:8px 10px;background:rgba(255,255,255,.5);font-size:calc(12px * var(--fs-scale, 1))}
.diffbox ul{margin:0;padding-left:18px;line-height:1.7}
.tm-ft{display:flex;align-items:center;gap:8px;margin-top:12px;padding-top:10px;border-top:1px solid var(--border);flex-wrap:wrap}
.state{font-size:calc(11.5px * var(--fs-scale, 1));color:var(--text-3)}
.warn-txt{font-size:calc(12px * var(--fs-scale, 1));color:#a4620a;font-weight:600}
.note.info{background:rgba(10,132,255,.08);color:#1c5fb8}
.note.warn{background:rgba(255,159,10,.1);color:#a4620a}
.note.danger{background:rgba(255,69,58,.1);color:#c0271f}
.note{display:flex;gap:6px;padding:8px 10px;border-radius:9px;font-size:calc(11.5px * var(--fs-scale, 1));line-height:1.6}
.note code{font-family:ui-monospace,Menlo,monospace;font-size:calc(11px * var(--fs-scale, 1))}
@media (max-width:1100px){
  .tm-body{flex-direction:column}
  .tm-left{flex:none;max-width:none;max-height:38vh}
  .tm-right{border-left:none;padding-left:0;border-top:1px solid var(--border);padding-top:10px}
}
</style>