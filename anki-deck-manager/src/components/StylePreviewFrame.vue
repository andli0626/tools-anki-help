<script setup>
// 手机 / 桌面视口样式预览框：把 CSS + 卡片 HTML 装进 sandbox iframe。
// 支持等比缩放与可选「手机外框」（状态栏 + 底部 Home 指示条），手机模式附加 AnkiDroid 常见的 .android 类。
import { computed } from 'vue'
import { buildPreviewDoc } from '../styleSamples'

const props = defineProps({
  css: { type: String, default: '' },
  body: { type: String, default: '' },
  width: { type: Number, default: 390 },
  height: { type: Number, default: 640 },
  scale: { type: Number, default: 1 },
  night: { type: Boolean, default: false },
  chrome: { type: Boolean, default: false },
  deviceTitle: { type: String, default: '' },
  interactive: { type: Boolean, default: false },
})

const STATUS_H = 26
const HOME_H = 16
const ready = computed(() => !!props.css)
const isMobile = computed(() => props.width <= 480)
const extraH = computed(() => (props.chrome ? STATUS_H + HOME_H : 0))
const totalInnerH = computed(() => props.height + extraH.value)
const doc = computed(() => {
  // 通过 bodyClass 让模拟手机端与 AnkiDroid 一样带 .android（如删除按钮在移动端自动隐藏规则生效）
  const cls = ['card', props.night ? 'nightMode' : '', isMobile.value ? 'android' : ''].filter(Boolean).join(' ')
  return buildPreviewDoc(props.css, props.body, { night: props.night, bodyClass: cls })
})
const docKey = computed(() => {
  const s = doc.value
  let h = 5381
  for (let i = 0; i < s.length; i++) h = ((h * 33) ^ s.charCodeAt(i)) >>> 0
  return `${s.length}:${h.toString(16)}`
})
const wrapStyle = computed(() => ({
  width: `${Math.round(props.width * props.scale)}px`,
  height: `${Math.round(totalInnerH.value * props.scale)}px`,
}))
const innerStyle = computed(() => ({
  width: `${props.width}px`,
  height: `${totalInnerH.value}px`,
  transform: props.scale !== 1 ? `scale(${props.scale})` : 'none',
}))
const frameStyle = computed(() => ({
  width: `${props.width}px`,
  height: `${props.height}px`,
  pointerEvents: (props.interactive || props.scale === 1) ? 'auto' : 'none',
}))
</script>

<template>
  <div class="spf-wrap" :class="{ 'has-chrome': chrome, night }" :style="wrapStyle">
    <div class="spf-inner" :style="innerStyle">
      <div v-if="chrome" class="phone-status">
        <span class="ps-time">9:41</span>
        <span class="ps-deck">{{ deviceTitle || 'Anki' }}</span>
        <span class="ps-icons" aria-hidden="true">
          <i class="sig"><b></b><b></b><b></b><b></b></i>
          <i class="batt"></i>
        </span>
      </div>
      <iframe v-if="ready" :key="docKey" class="spf-frame" sandbox="allow-scripts" :srcdoc="doc" :style="frameStyle"></iframe>
      <div v-else class="spf-empty" :style="{ height: `${height}px` }">样式加载中…</div>
      <div v-if="chrome" class="phone-home"><i></i></div>
    </div>
  </div>
</template>

<style scoped>
.spf-wrap{position:relative;overflow:hidden;border:1px solid var(--border);border-radius:14px;background:#fff;box-shadow:0 10px 26px -18px rgba(0,20,50,.45);flex:0 0 auto}
.spf-wrap.has-chrome{background:#f5f5f7}
.spf-wrap.has-chrome.night{background:#16181b}
.spf-inner{position:absolute;left:0;top:0;transform-origin:top left;display:flex;flex-direction:column}
.phone-status{flex:none;height:26px;padding:0 12px;display:flex;align-items:center;justify-content:space-between;background:#f5f5f7;color:#1d1d1f;font:600 10px/1 -apple-system,BlinkMacSystemFont,"PingFang SC",sans-serif;user-select:none}
.has-chrome.night .phone-status{background:#16181b;color:#f2f2f7}
.ps-time{font-variant-numeric:tabular-nums;min-width:44px}
.ps-deck{flex:1;min-width:0;text-align:center;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-weight:500;opacity:.72;padding:0 6px}
.ps-icons{display:flex;align-items:center;gap:5px;min-width:44px;justify-content:flex-end}
.sig{display:inline-flex;align-items:flex-end;gap:1px;height:9px}
.sig b{display:block;width:2px;background:currentColor;border-radius:1px}
.sig b:nth-child(1){height:3px}.sig b:nth-child(2){height:5px}.sig b:nth-child(3){height:7px}.sig b:nth-child(4){height:9px}
.batt{display:inline-block;width:16px;height:8px;border:1.2px solid currentColor;border-radius:2px;position:relative;opacity:.85}
.batt::after{content:'';position:absolute;left:1px;top:1px;bottom:1px;width:10px;background:currentColor;border-radius:1px}
.spf-frame{border:none;background:#fff;display:block;flex:none}
.spf-empty{display:flex;align-items:center;justify-content:center;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-3)}
.phone-home{flex:none;height:16px;display:flex;align-items:center;justify-content:center;background:#f5f5f7}
.has-chrome.night .phone-home{background:#16181b}
.phone-home i{display:block;width:108px;height:4px;border-radius:999px;background:rgba(29,29,31,.78)}
.has-chrome.night .phone-home i{background:rgba(242,242,247,.8)}
</style>
