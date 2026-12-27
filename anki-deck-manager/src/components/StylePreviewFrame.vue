<script setup>
// 手机 / 桌面视口样式预览框：把 CSS + 样卡 HTML 装进 sandbox iframe。
// 支持按 scale 等比缩小（用于「全部题型」缩略总览）。
//
// 说明：iframe 用 :key=docKey 绑定文档内容指纹——srcdoc 在挂载瞬间连续变更时，个别情况下
// 浏览器不会重绘已加载的旧文档；换成按指纹重建 iframe 可以保证 srcdoc 与渲染始终一致。
// CSS 尚未就绪（空串）时只显示占位，不渲染 iframe。
import { computed } from 'vue'
import { buildPreviewDoc } from '../styleSamples'

const props = defineProps({
  css: { type: String, default: '' },
  body: { type: String, default: '' },
  width: { type: Number, default: 390 },
  height: { type: Number, default: 640 },
  scale: { type: Number, default: 1 },
  night: { type: Boolean, default: false },
  // 是否允许在缩放后的 iframe 内滚动查看完整卡片（缩略总览保持不可交互）
  interactive: { type: Boolean, default: false },
})

const ready = computed(() => !!props.css)
const doc = computed(() => buildPreviewDoc(props.css, props.body, { night: props.night }))
const docKey = computed(() => {
  const s = doc.value
  let h = 5381
  for (let i = 0; i < s.length; i++) h = ((h * 33) ^ s.charCodeAt(i)) >>> 0
  return `${s.length}:${h.toString(16)}`
})
const wrapStyle = computed(() => ({
  width: `${Math.round(props.width * props.scale)}px`,
  height: `${Math.round(props.height * props.scale)}px`,
}))
const frameStyle = computed(() => ({
  width: `${props.width}px`,
  height: `${props.height}px`,
  transform: props.scale !== 1 ? `scale(${props.scale})` : 'none',
  pointerEvents: (props.interactive || props.scale === 1) ? 'auto' : 'none',
}))
</script>

<template>
  <div class="spf-wrap" :style="wrapStyle">
    <iframe v-if="ready" :key="docKey" class="spf-frame" sandbox="allow-scripts" :srcdoc="doc" :style="frameStyle"></iframe>
    <div v-else class="spf-empty">样式加载中…</div>
  </div>
</template>

<style scoped>
.spf-wrap{position:relative;overflow:hidden;border:1px solid var(--border);border-radius:14px;background:#fff;box-shadow:0 10px 26px -18px rgba(0,20,50,.45);flex:0 0 auto}
.spf-frame{position:absolute;left:0;top:0;border:none;background:#fff;transform-origin:top left;display:block}
.spf-empty{position:absolute;inset:0;display:flex;align-items:center;justify-content:center;font-size:calc(12px * var(--fs-scale, 1));color:var(--text-3)}
</style>