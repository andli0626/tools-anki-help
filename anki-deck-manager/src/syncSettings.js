import { ref, onMounted, onUnmounted } from 'vue'

const KEY = 'ankihub:auto-sync-after-manage'
const EVT = 'ankihub-autosync-changed'

export function getAutoSyncAfterManage() {
  try { return localStorage.getItem(KEY) === '1' } catch { return false }
}

export function setAutoSyncAfterManage(val) {
  try { localStorage.setItem(KEY, val ? '1' : '0') } catch { /* ignore */ }
  window.dispatchEvent(new CustomEvent(EVT, { detail: !!val }))
}

export function useAutoSyncAfterManage() {
  const enabled = ref(getAutoSyncAfterManage())
  const onChange = e => { enabled.value = !!(e.detail) }
  const onStorage = e => { if (e.key === KEY) enabled.value = getAutoSyncAfterManage() }
  onMounted(() => {
    window.addEventListener(EVT, onChange)
    window.addEventListener('storage', onStorage)
  })
  onUnmounted(() => {
    window.removeEventListener(EVT, onChange)
    window.removeEventListener('storage', onStorage)
  })
  function set(v) { setAutoSyncAfterManage(!!v) }
  return { enabled, set }
}
