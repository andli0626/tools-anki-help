<script setup>
import { computed, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { message } from './ui.js'
import { confirmDialog } from './syncConfirm.js'

const props = defineProps({
  status: { type: Object, default: () => ({}) },
  globalBusy: { type: Boolean, default: false },
})
const emit = defineEmits(['refresh', 'result', 'busy-change'])

const busy = ref('')
const anyBusy = computed(() => !!busy.value || props.globalBusy)
watch(busy, v => emit('busy-change', !!v))
const svc = computed(() => props.status?.service || {})
const serviceState = computed(() => props.status?.service_state || 'unknown')
const isCurrent = computed(() => props.status?.current_target?.kind === 'local')
const installed = computed(() => !!props.status?.installed)
const portDraft = ref(svc.value.port || 27701)

const svcMeta = computed(() => ({
  running: { text: '服务运行中', cls: 'green' },
  stopped: { text: '服务已停止', cls: 'outline' },
  partial: { text: '服务部分启用', cls: 'red' },
  undeployed: { text: '未部署', cls: 'outline' },
  unknown: { text: '未检测', cls: 'outline' },
}[serviceState.value] || { text: '未检测', cls: 'outline' }))

const isExternal = computed(() => {
  const h = String(svc.value.host || '')
  return h === '0.0.0.0' || h === '::'
})

const canExpose = computed(() => props.status?.can_expose !== false)

const passwordCheck = ref('')
const securityLevel = computed(() => {
  const p = passwordCheck.value
  if (!p) return null
  const strong = p.length >= 12 && /[a-zA-Z]/.test(p) && /[0-9]/.test(p)
  return strong ? { text: '强密码', cls: 'green' } : { text: '偏弱', cls: 'red' }
})

const stopConfirmOpen = ref(false)
const stopSwitchWeb = ref(true)
const showLogs = ref(false)
const logLines = ref([])
const logPath = ref('')
const logLoading = ref(false)

const addresses = computed(() => (svc.value.addresses || []).map(a => ({ ...a, label: ({ local: '本机', lan: '局域网', zt: 'ZeroTier', zerotier: 'ZeroTier' }[a.kind] || a.kind), displayUrl: String(a.url || '').replace(/^https?:\/\//i, '').replace(/\/$/, '') })))
const portChanged = computed(() => Number(portDraft.value) !== Number(svc.value.port || 27701))

async function runAction(key, fn, { confirmTitle, confirmContent, okText = '继续', okType = 'primary' } = {}) {
  if (anyBusy.value) return
  if (confirmTitle) {
    const ok = await confirmDialog({ title: confirmTitle, content: confirmContent, okText, okType })
    if (!ok || anyBusy.value) return
  }
  busy.value = key
  try {
    const r = await fn()
    emit('result', r)
    emit('refresh')
    return r
  } catch (e) {
    const msg = typeof e === 'string' ? e : (e?.message || String(e))
    message.error(msg.length > 160 ? msg.slice(0, 160) + '…' : msg)
    emit('result', { ok: false, message: msg, output: msg })
  } finally {
    busy.value = ''
  }
}

function activateLocal() {
  const port = svc.value.port || 27701
  return runAction('switch', () => invoke('sync_switch_target', { input: { kind: 'local' } }), {
    confirmTitle: '切换到本机自建服务',
    confirmContent: `将把 Anki 同步目标切到本机自建服务（http://127.0.0.1:${port}/）：\n1. 启动本机服务并开启开机自启（若未启动）；\n2. 若 Anki 正在运行会先退出，修改前自动备份配置；\n3. 重新打开 Anki 并自动同步一次。\n\n不会影响三方自建服务本身。`,
  })
}

function requestStop() {
  stopSwitchWeb.value = true
  stopConfirmOpen.value = true
}

function confirmStopLocal() {
  const toWeb = stopSwitchWeb.value
  stopConfirmOpen.value = false
  return runAction('stop', () => invoke('local_service_stop', { switchClientToAnkiweb: toWeb }), {
    confirmTitle: toWeb ? '停止本机服务并切回 AnkiWeb' : '仅停止本机服务进程',
    confirmContent: toWeb
      ? '将停止本机自建同步服务、关闭开机自启，并把 Anki 同步目标切回 Anki 官方服务（AnkiWeb），同时备份原配置。\n\n如果你的其他设备（手机等）还在用这台电脑同步，请取消并选择「仅停止本机服务进程」。'
      : '仅停止本机 launchd 同步服务进程，不修改 Anki 客户端的同步目标。\n\n注意：停止后客户端若仍指向 127.0.0.1 本机地址，将无法完成同步，直到服务重新启动或切换目标。',
    okText: toWeb ? '停止并切回 AnkiWeb' : '仅停止服务',
    okType: 'error',
  })
}

function toggleExpose() {
  if (!canExpose.value || anyBusy.value) return
  const next = !isExternal.value
  runAction('expose', () => invoke('sync_server_set_expose', { enable: next }), {
    confirmTitle: next ? '允许局域网 / ZeroTier 访问本机服务' : '切回仅本机访问',
    confirmContent: next
      ? '监听地址将改为 0.0.0.0，同一局域网或 ZeroTier 网络中的设备都能连接本机同步端口（明文 HTTP）。请确认同步账号密码足够强。'
      : '监听地址将改回 127.0.0.1，仅本机可访问。若 Anki 正在运行会退出后重开（仅 macOS）。',
  })
}

function restartService() {
  runAction('restart', () => invoke('sync_server_restart'), {
    confirmTitle: '重启本机自建服务',
    confirmContent: '将重启本机 launchd 自建同步服务进程（不影响客户端当前指向的其他同步目标）。',
  })
}

function savePort() {
  const p = Number(portDraft.value)
  if (!Number.isInteger(p) || p < 1024 || p > 65535) {
    message.error('端口应为 1024–65535 之间的整数')
    return
  }
  runAction('port', () => invoke('sync_server_set_port', { port: p }), {
    confirmTitle: '修改本机服务端口',
    confirmContent: `本机服务端口将从 ${svc.value.port} 改为 ${p}。若客户端仍指向本机服务，将同步更新本机地址并重启服务。`,
  })
}

function copyAddr(url) {
  navigator.clipboard?.writeText(url).then(() => message.success('已复制：' + url)).catch(() => message.warning('复制失败，请手动复制：' + url))
}

async function toggleLogs() {
  showLogs.value = !showLogs.value
  if (showLogs.value) await loadLogs()
}

async function loadLogs() {
  logLoading.value = true
  try {
    const r = await invoke('sync_server_logs', { lines: 80 })
    logLines.value = r.lines || []
    logPath.value = r.path || ''
  } catch (e) {
    logLines.value = [String(e)]
  } finally {
    logLoading.value = false
  }
}

async function openDir() {
  try { await invoke('sync_server_open_dir') } catch (e) { message.error(String(e)) }
}
</script>

<template>
  <div class="glass card sync-type-card local-card" :class="{ 'is-current': isCurrent }">
    <div class="sync-card-head">
      <div class="sync-card-title">
        <span class="sync-ico ico-local">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01"/></svg>
        </span>
        <span>本机自建服务</span>
      </div>
      <div class="sync-card-tags">
        <span v-if="isCurrent" class="tag green current-pill">当前同步目标</span>
        <span v-else class="tag" :class="svcMeta.cls">{{ svcMeta.text }}</span>
      </div>
    </div>

    <div class="sync-card-sub">AnkiHub 在本机部署托管的同步服务，局域网设备可共同接入。</div>

    <div v-if="!installed" class="soft-tip warn-tip" style="margin-bottom:10px">
      <span class="soft-tip-ico">ⓘ</span>
      <span>未在 <code>~/AnkiSyncServer</code> 检测到部署，你仍可用右侧「三方自建服务」连接其他机器。</span>
    </div>

    <div class="info-grid">
      <div class="info-cell">
        <span class="info-k">服务监听</span>
        <span class="info-v mono-v">{{ svc.port || 27701 }} 端口</span>
        <span class="info-s">{{ isExternal ? '监听 0.0.0.0' : '监听 127.0.0.1' }}</span>
      </div>
      <div class="info-cell">
        <span class="info-k">运行状态</span>
        <span class="info-v">{{ svcMeta.text }}</span>
        <span class="info-s">开机自启{{ svc.launchd_disabled ? '已关闭' : (svc.loaded ? '已启用' : '未加载') }}</span>
      </div>
    </div>

    <div v-if="addresses.length" class="addr-panel">
      <div v-for="a in addresses" :key="a.url" class="addr-line">
        <span class="addr-kind" :class="`kind-${a.kind}`">{{ a.label }}</span>
        <code class="addr-url" :title="a.url">{{ a.displayUrl }}</code>
        <button class="btn mini ghost-copy" :disabled="anyBusy" @click="copyAddr(a.url)">复制</button>
      </div>
    </div>

    <div class="expose-row" @click="canExpose && !anyBusy && toggleExpose()">
      <div>
        <div class="expose-t">允许局域网 / ZeroTier 访问</div>
        <div class="expose-s">{{ isExternal ? '已开放给其他设备（明文 HTTP）' : '仅允许这台 Mac 本机连接' }}</div>
      </div>
      <span class="switch" :class="{ on: isExternal }" role="switch" :aria-checked="isExternal"><i></i></span>
    </div>

    <div class="soft-tip warn-tip" style="margin-bottom:10px">
      <span class="soft-tip-ico">!</span>
      <span>明文 HTTP 仅限可信内网，勿直接暴露公网；密码建议 12 位以上字母数字混合。</span>
    </div>

    <details class="advanced-box">
      <summary>高级：端口、密码强度自检与日志</summary>
      <div class="adv-body">
        <div class="retention-row">
          <span style="font-size:11.5px">监听端口</span>
          <input class="input retention-input" type="number" min="1024" max="65535" v-model.number="portDraft" :disabled="anyBusy" />
          <button class="btn small" :disabled="!portChanged || anyBusy || serviceState === 'partial'" @click="savePort">保存端口</button>
        </div>
        <div class="retention-row">
          <input class="input" type="password" v-model="passwordCheck" placeholder="输入当前同步密码检查强度（不上传）" style="flex:1" />
          <span v-if="securityLevel" class="tag" :class="securityLevel.cls">{{ securityLevel.text }}</span>
        </div>
        <div class="sync-btn-row" style="margin-top:0">
          <button class="btn small" :disabled="anyBusy" @click="toggleLogs">{{ showLogs ? '收起日志' : '查看服务日志' }}</button>
          <button v-if="showLogs" class="btn small" :disabled="logLoading" @click="loadLogs">{{ logLoading ? '刷新中…' : '刷新日志' }}</button>
          <button class="btn small" @click="openDir">打开运行目录</button>
        </div>
        <pre v-if="showLogs" class="log-out" style="max-height:180px">{{ logLines.join('\n') || '（暂无日志）' }}</pre>
      </div>
    </details>

    <div v-if="stopConfirmOpen" class="stop-panel">
      <div class="stop-title">停止本机自建服务</div>
      <label style="display:flex;gap:6px;align-items:center;font-size:11.5px;margin:6px 0">
        <input type="checkbox" v-model="stopSwitchWeb" :disabled="anyBusy" />
        同时把 Anki 同步目标切回 Anki 官方服务（默认勾选）
      </label>
      <div class="muted small" style="margin-bottom:8px">
        {{ stopSwitchWeb ? '将关闭服务与开机自启，并还原 AnkiWeb 登录凭证。' : '仅停止服务进程，Anki 客户端仍指向原地址（本机地址停服后将无法同步）。' }}
      </div>
      <div class="sync-btn-row" style="margin-top:0">
        <button class="btn small danger-soft" :disabled="anyBusy" @click="confirmStopLocal">{{ busy === 'stop' ? '处理中…' : '确认执行' }}</button>
        <button class="btn small" :disabled="anyBusy" @click="stopConfirmOpen = false">取消</button>
      </div>
    </div>

    <div class="card-actions sync-btn-row">
      <button class="btn small primary flex-grow" :disabled="anyBusy" @click="activateLocal">
        {{ busy === 'switch' ? '切换中…' : (isCurrent ? '启动服务并同步一次' : '设为当前同步目标') }}
      </button>
      <button v-if="serviceState === 'running' || serviceState === 'partial'" class="btn small danger-soft" :disabled="anyBusy" @click="requestStop">停止本机服务</button>
      <button v-if="serviceState === 'partial'" class="btn small" :disabled="anyBusy" @click="restartService">重启</button>
    </div>
  </div>
</template>
