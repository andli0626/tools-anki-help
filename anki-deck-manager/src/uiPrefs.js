// AnkiHub 界面字体偏好：按显示器逻辑分辨率推荐基准字号 + 用户缩放（85%–150%）
// 仅作用于桌面端界面文字，不修改 Anki 卡片样式，不写入 settings.json。
import { reactive } from 'vue'

export const SCALE_MIN = 0.85
export const SCALE_MAX = 1.5
export const SCALE_STEP = 0.05
export const SCALE_PRESETS = [0.9, 1, 1.1, 1.25, 1.4]
const STORAGE_KEY = 'ankihub:ui-font'
const LEGACY_PX = 13 // 旧版基准字号，用于换算 --fs-scale

const state = reactive({
  mode: 'auto', // auto | custom
  scale: 1,
  screenW: 0,
  screenH: 0,
  dpr: 1,
  recommended: 14,
  effectivePx: 14,
  ready: false,
})

export function recommendedBase(screenWidth) {
  const w = Number(screenWidth || 0)
  if (w <= 0) return 14
  if (w < 1280) return 13
  if (w < 1400) return 13.5
  if (w < 1600) return 14
  if (w < 1920) return 15
  return 15.5
}

export function clampScale(v) {
  const n = Number(v)
  if (!Number.isFinite(n)) return 1
  const snapped = Math.round(n / SCALE_STEP) * SCALE_STEP
  return Math.min(SCALE_MAX, Math.max(SCALE_MIN, Number(snapped.toFixed(2))))
}

function readScreen() {
  try {
    state.screenW = Math.round(window.screen?.width || window.innerWidth || 0)
    state.screenH = Math.round(window.screen?.height || window.innerHeight || 0)
    state.dpr = Number(window.devicePixelRatio || 1)
  } catch (e) {
    state.screenW = 1440
    state.screenH = 900
    state.dpr = 1
  }
  state.recommended = recommendedBase(state.screenW)
}

function load() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return
    const o = JSON.parse(raw)
    if (o && o.mode === 'custom') {
      state.mode = 'custom'
      state.scale = clampScale(o.scale)
    } else {
      state.mode = 'auto'
      state.scale = 1
    }
  } catch (e) {
    state.mode = 'auto'
    state.scale = 1
  }
}

function save() {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify({ mode: state.mode, scale: state.scale }))
  } catch (e) { /* localStorage 不可用时仅当次生效 */ }
}

export function applyUiPrefs() {
  readScreen()
  const base = state.recommended
  const eff = base * state.scale
  state.effectivePx = eff
  const root = document.documentElement
  // 旧样式全部以 13px 为基准，--fs-scale 让所有 font-size 按比例联动
  root.style.setProperty('--ui-base-fs', base + 'px')
  root.style.setProperty('--ui-font-scale', String(state.scale))
  root.style.setProperty('--fs-scale', String(Number((eff / LEGACY_PX).toFixed(4))))
  const pct = Math.round(eff / base * 100)
  root.dataset.fontScale = pct >= 140 ? 'xl' : pct >= 125 ? 'lg' : pct >= 110 ? 'md' : 'sm'
  root.dataset.uiFontMode = state.mode
}

export function initUiPrefs() {
  readScreen()
  load()
  applyUiPrefs()
  state.ready = true
  try {
    window.addEventListener('resize', () => {
      const before = state.screenW
      readScreen()
      // 自动模式下窗口跨屏移动时重算推荐基准
      if (before !== state.screenW && state.mode === 'auto') applyUiPrefs()
    })
  } catch (e) { /* ignore */ }
}

export function setUiScale(v) {
  const s = clampScale(v)
  state.scale = s
  state.mode = Math.abs(s - 1) < 0.001 ? 'auto' : 'custom'
  save()
  applyUiPrefs()
}

export function stepUiScale(delta) {
  setUiScale(state.scale + delta)
}

export function resetUiFont() {
  state.mode = 'auto'
  state.scale = 1
  save()
  applyUiPrefs()
}

export function useUiPrefs() {
  return state
}

export function scaleText() {
  return `${state.recommended}px × ${Math.round(state.scale * 100)}% = ${Number((state.effectivePx % 1 ? state.effectivePx.toFixed(1) : state.effectivePx))}px`
}