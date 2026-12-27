<script setup>
import { computed, onMounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { message } from './ui.js'
import { confirmDialog } from './syncConfirm.js'
import { useAutoSyncAfterManage } from './syncSettings.js'
import LocalServiceCard from './LocalServiceCard.vue'
import ThirdPartyCard from './ThirdPartyCard.vue'

const emit = defineEmits(['changed'])
// embedded=true：作为「设置 → 同步服务」分区内嵌渲染，隐藏大标题，仅保留说明行与右侧操作区
const props = defineProps({ embedded: { type: Boolean, default: false } })

const status = ref(null)
const loading = ref(false)
const globalBusy = ref(false)
const childBusy = ref(false)
const syncOut = ref('')
const syncMeta = ref({ cls: 'outline', text: '未执行' })
const syncingNow = ref(false)
const webProfile = ref('')
const webUser = ref('')
const webPass = ref('')
const webBusy = ref(false)
const showWebLogin = ref(false)

const { enabled: autoSyncEnabled, set: setAutoSyncAfterManage } = useAutoSyncAfterManage()

const current = computed(() => status.value?.current_target || {
  kind: 'unknown', label: '未检测', display_url: '', profile: '', username_masked: '', has_sync_key: false, reachable: null, note: '',
})
const isCurrentWeb = computed(() => current.value.kind === 'ankiweb')
const serviceStateText = computed(() => ({ running: '本机服务运行中', stopped: '本机服务已停止', partial: '本机服务部分启用', undeployed: '本机服务未部署' }[status.value?.service_state] || '本机服务状态未知'))
const outputOpen = ref(false)
watch(syncOut, v => { if (v) outputOpen.value = true })

const heroTheme = computed(() => ({ ankiweb: 'web', local: 'local', third_party: 'third', other: 'other' }[current.value.kind] || 'web'))

const heroAccount = computed(() => {
  const c = current.value
  if (c.kind === 'ankiweb') {
    const acc = status.value?.ankiweb_state?.sync_user_masked || c.username_masked
    return acc ? `账号 ${acc}` : ''
  }
  return c.username_masked ? `账号 ${c.username_masked}` : ''
})

const targetTag = computed(() => {
  switch (current.value.kind) {
    case 'ankiweb': return { text: 'Anki 官方', cls: 'blue' }
    case 'local': return { text: '本机自建', cls: 'green' }
    case 'third_party': return { text: '三方自建', cls: 'green' }
    case 'other': return { text: '自定义地址', cls: 'warn' }
    default: return { text: '未检测', cls: 'outline' }
  }
})

const reachTag = computed(() => {
  if (current.value.reachable === true) return { text: current.value.kind === 'local' ? '本机服务在线' : '服务在线', cls: 'green' }
  if (current.value.reachable === false) return { text: '服务不可达', cls: 'red' }
  if (current.value.kind === 'ankiweb') return current.value.has_sync_key ? { text: '已存登录凭证', cls: 'green' } : { text: '需登录 AnkiWeb', cls: 'warn' }
  return { text: '状态未知', cls: 'outline' }
})

const reachNoteText = computed(() => {
  if (current.value.kind === 'ankiweb') {
    return status.value?.ankiweb_state?.credentials_saved
      ? `官方登录凭证已就绪`
      : '未检测到已保存的 AnkiWeb 凭证快照；切换时可填写官方邮箱密码登录，或在 Anki 内手动登录。'
  }
  return current.value.note || ''
})

async function refresh(silent = false) {
  if (!silent) loading.value = true
  try {
    const s = await invoke('sync_server_status')
    status.value = s
    if (!webProfile.value) webProfile.value = s.active_profile || ''
  } catch (e) {
    syncMeta.value = { cls: 'red', text: '读取失败' }
    syncOut.value = String(e)
  } finally {
    loading.value = false
  }
}

function onChildResult(r) {
  if (!r) return
  if (r.autoSync) {
    syncMeta.value = r.autoSync.ok ? { cls: 'green', text: '自动同步成功' } : { cls: r.autoSync.skipped ? 'warn' : 'red', text: r.autoSync.skipped ? '待手动同步' : '自动同步未完成' }
    syncOut.value = r.autoSync.output || r.autoSync.message || ''
  } else if (r.output) {
    syncMeta.value = { cls: r.ok ? 'green' : 'red', text: r.ok ? '完成' : '失败' }
    syncOut.value = r.output
  }
}

async function onChildBusyChange(v) {
  childBusy.value = !!v
}

async function syncCurrent() {
  if (syncingNow.value || globalBusy.value || childBusy.value || webBusy.value) return
  syncingNow.value = true
  syncMeta.value = { cls: 'blue', text: '同步中…' }
  try {
    const r = await invoke('sync_server_sync_now')
    syncMeta.value = r.ok ? { cls: 'green', text: '同步成功' } : { cls: 'red', text: '同步未完成' }
    syncOut.value = r.output || r.message || ''
    if (r.ok) message.success(`已同步到${r.target_label || '当前服务'}`)
    else message.warning(r.message || '同步未完成')
    emit('changed', { anki: true })
  } catch (e) {
    syncMeta.value = { cls: 'red', text: '同步失败' }
    syncOut.value = String(e)
    message.error(String(e))
  } finally {
    syncingNow.value = false
    refresh(true)
  }
}

async function switchToAnkiWeb() {
  if (webBusy.value || globalBusy.value || syncingNow.value) return
  const hasNewLogin = !!webPass.value
  if (hasNewLogin && !webUser.value.trim()) {
    message.warning('填写 AnkiWeb 密码时，请同时填写 AnkiWeb 邮箱/账号')
    return
  }
  if (!hasNewLogin && !status.value?.ankiweb_state?.credentials_saved) {
    const okFill = await confirmDialog({
      title: '未找到已保存的 AnkiWeb 凭证',
      content: '当前没有可自动还原的 AnkiWeb 登录凭证。你可以：\n• 点「取消」，展开下方「填写 AnkiWeb 账号密码」输入官方邮箱和密码一键登录；\n• 点「仍然切换」，仅切到官方服务器地址，之后在 Anki 中手动登录 AnkiWeb。',
      okText: '仍然切换',
    })
    if (!okFill) { showWebLogin.value = true; return }
  } else {
    const ok = await confirmDialog({
      title: '切换到 Anki 官方服务（AnkiWeb）',
      content: `将 Anki 同步目标切到 AnkiWeb 官方服务器${hasNewLogin ? '（使用刚填写的账号密码重新登录获取凭证）' : '（还原已保存的 AnkiWeb 登录凭证）'}。\n切换前会自动备份 prefs21.db；完成后自动打开 Anki 并同步一次。\n\n本机自建服务进程不会被停止（如需停止请到本机卡片单独操作）。`,
    })
    if (!ok) return
  }
  webBusy.value = true
  globalBusy.value = true
  try {
    const r = await invoke('sync_switch_target', {
      input: {
        kind: 'ankiweb',
        username: hasNewLogin ? webUser.value.trim() : null,
        password: hasNewLogin ? webPass.value : null,
        profile: webProfile.value || null,
      },
    })
    webPass.value = ''
    onChildResult(r)
    const autoOk = r?.autoSync?.ok
    if (autoOk) message.success('已切换到 Anki 官方服务并完成同步')
    else message.warning(r?.autoSync?.message || '已切换到 Anki 官方服务')
    emit('changed', { anki: true })
  } catch (e) {
    const msg = typeof e === 'string' ? e : String(e)
    syncMeta.value = { cls: 'red', text: '切换失败' }
    syncOut.value = msg
    message.error(msg)
    emit('result', { ok: false })
  } finally {
    webBusy.value = false
    globalBusy.value = false
    refresh(true)
  }
}

function toggleAutoSync(val) {
  setAutoSyncAfterManage(!!val)
  message.info(val ? '已开启：管理操作后将自动同步到当前同步目标' : '已关闭：管理后自动同步')
}

onMounted(() => refresh())
</script>

<template>
  <div class="sync-page">
    <!-- 标准页头：标题 + 全局开关与刷新 -->
    <div class="page-hd sync-page-hd">
      <div>
        <h1 v-if="!props.embedded">同步服务</h1>
        <div class="desc">统一管理 Anki 的同步目标，连上服务后即可把本机修改同步回去</div>
      </div>
      <div class="right sync-hd-right">
        <div class="auto-sync-ctrl" title="开启后，在状态、分组、命名等页面完成修改时会自动同步到当前服务" @click="toggleAutoSync(!autoSyncEnabled)">
          <span>管理后自动同步</span>
          <span class="switch" :class="{ on: autoSyncEnabled }" role="switch" :aria-checked="autoSyncEnabled"><i></i></span>
        </div>
        <button class="btn small" :disabled="loading || syncingNow || globalBusy" @click="refresh(false)">{{ loading ? '刷新中…' : '刷新状态' }}</button>
      </div>
    </div>

    <!-- 当前生效目标 Hero 状态卡 -->
    <div class="glass current-target-bar sync-hero" :class="`theme-${heroTheme}`">
      <div class="ct-hero-ico">
        <svg v-if="heroTheme === 'web'" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M17.5 19H6.5a4 4 0 1 1 .6-7.95A6 6 0 0 1 18.7 9.5 4.75 4.75 0 0 1 17.5 19Z"/></svg>
        <svg v-else-if="heroTheme === 'local'" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01"/></svg>
        <svg v-else viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M7 8h13l-3.5-3.5M17 16H4l3.5 3.5"/></svg>
      </div>
      <div class="ct-left">
        <div class="ct-eyebrow">
          <span>当前 Anki 同步目标</span>
          <span class="tag" :class="reachTag.cls">{{ reachTag.text }}</span>
        </div>
        <div class="ct-title-line">
          <strong>{{ current.label }}</strong>
          <code class="ct-url">{{ current.display_url }}</code>
        </div>
        <div class="ct-meta-chips">
          <span class="ct-chip">Profile · {{ current.profile || '—' }}</span>
          <span v-if="heroAccount" class="ct-chip">{{ heroAccount }}</span>
          <span v-if="current.kind === 'ankiweb'" class="ct-chip muted-chip">{{ status?.ankiweb_state?.credentials_saved ? '官方凭证已就绪' : '需登录官方账号' }}</span>
          <span v-else-if="current.kind === 'local'" class="ct-chip muted-chip">{{ serviceStateText }}</span>
          <span v-else-if="current.kind === 'other'" class="ct-chip warn-chip">未保存为三方常用配置</span>
        </div>
      </div>
      <div class="ct-actions">
        <button class="btn primary ct-sync-btn" :disabled="syncingNow || globalBusy || childBusy || webBusy" @click="syncCurrent">
          <span class="ct-sync-ico" :class="{ spin: syncingNow }">⟳</span>
          {{ syncingNow ? '正在同步…' : '同步到当前服务' }}
        </button>
        <span class="ct-action-hint">把本机 Anki 改动写回当前目标</span>
      </div>
    </div>

    <div v-if="!status?.helper_ok && status" class="note warn" style="margin-bottom:12px">
      <span>读取客户端同步配置时遇到问题：{{ status.helper_error }}。三方自建切换与自动还原需要本机安装桌面版 Anki。</span>
    </div>

    <!-- 三类服务卡片 -->
    <div class="sync-three-grid">
      <!-- 卡片 A：Anki 官方服务 -->
      <div class="glass card sync-type-card web-card" :class="{ 'is-current': isCurrentWeb }">
        <div class="sync-card-head">
          <div class="sync-card-title">
            <span class="sync-ico ico-web">
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M17.5 19H6.5a4 4 0 1 1 .6-7.95A6 6 0 0 1 18.7 9.5 4.75 4.75 0 0 1 17.5 19Z"/></svg>
            </span>
            <span>Anki 官方服务</span>
          </div>
          <div class="sync-card-tags">
            <span v-if="isCurrentWeb" class="tag green current-pill">当前同步目标</span>
            <span v-else class="tag outline">官方云端</span>
          </div>
        </div>
        <div class="sync-card-sub">Anki 官方 AnkiWeb 通道，适合跨设备、跨网络稳定同步。</div>

        <div class="info-grid">
          <div class="info-cell">
            <span class="info-k">登录凭证</span>
            <span class="info-v" :style="status?.ankiweb_state?.credentials_saved ? 'color:#1c8a3e' : 'color:#a86500'">
              {{ status?.ankiweb_state?.credentials_saved ? '凭证已就绪' : '未找到凭证' }}
            </span>
            <span class="info-s">{{ status?.ankiweb_state?.sync_user_masked || '需登录后保存' }}</span>
          </div>
          <div class="info-cell">
            <span class="info-k">客户端指向</span>
            <span class="info-v">{{ isCurrentWeb ? 'AnkiWeb' : (current.label || '其他服务') }}</span>
            <span class="info-s">{{ isCurrentWeb ? '当前正在使用官方同步' : '尚未指向官方服务' }}</span>
          </div>
        </div>

        <label class="tp-field profile-field">
          <span>Anki Profile</span>
          <select class="input" v-model="webProfile" :disabled="webBusy || globalBusy">
            <option value="">自动（当前激活）</option>
            <option v-for="pn in (status?.profile_names || [])" :key="pn" :value="pn">{{ pn }}</option>
          </select>
        </label>

        <details class="advanced-box web-login-details" :open="showWebLogin" @toggle="showWebLogin = $event.target.open">
          <summary>凭证过期或需更换账号？使用邮箱密码登录</summary>
          <div class="adv-body">
            <input class="input" v-model="webUser" autocomplete="off" placeholder="AnkiWeb 邮箱" :disabled="webBusy || globalBusy" />
            <input class="input" type="password" v-model="webPass" autocomplete="new-password" placeholder="AnkiWeb 密码（不保存，仅换取凭证）" :disabled="webBusy || globalBusy" />
          </div>
        </details>

        <div class="soft-tip">
          <span class="soft-tip-ico">ⓘ</span>
          <span>切回官方会自动还原原登录凭证并同步，<b>不会停止</b>本机自建服务进程。</span>
        </div>

        <div class="card-actions sync-btn-row">
          <button class="btn small primary flex-grow" :disabled="webBusy || globalBusy || syncingNow" @click="isCurrentWeb ? syncCurrent() : switchToAnkiWeb()">
            {{ (webBusy || syncingNow) ? '处理中…' : (isCurrentWeb ? '立即同步到 AnkiWeb' : '切换到 Anki 官方服务') }}
          </button>
        </div>
      </div>

      <!-- 卡片 B：本机自建服务 -->
      <LocalServiceCard :status="status || {}" :global-busy="globalBusy || childBusy || webBusy || syncingNow" @refresh="refresh(true)" @result="onChildResult" @busy-change="onChildBusyChange" />

      <!-- 卡片 C：三方自建服务 -->
      <ThirdPartyCard :status="status || {}" :global-busy="globalBusy || childBusy || webBusy || syncingNow" @refresh="refresh(true)" @result="onChildResult" @busy-change="onChildBusyChange" />
    </div>

    <!-- 底部：三步工作流说明 + 可折叠同步输出 -->
    <div class="glass card workflow-card">
      <div class="wf-head">
        <div class="wf-head-left">
          <span class="wf-title">管理改动如何同步到服务</span>
          <span class="wf-sub">本机管理 → 统一同步 → 写回当前目标</span>
        </div>
        <div class="wf-head-right">
          <span class="tag" :class="syncMeta.cls">{{ syncMeta.text }}</span>
          <button class="link-btn" @click="outputOpen = !outputOpen">{{ outputOpen ? '收起日志' : '查看日志' }}</button>
        </div>
      </div>
      <div class="workflow-steps">
        <div class="wf-step">
          <span class="wf-num">1</span>
          <div>
            <div class="wf-step-t">在本机 Anki 管理</div>
            <div class="wf-step-s">状态、分组、删除、命名、体检压缩都先作用于本机集合</div>
          </div>
        </div>
        <div class="wf-arrow">→</div>
        <div class="wf-step">
          <span class="wf-num">2</span>
          <div>
            <div class="wf-step-t">触发同步</div>
            <div class="wf-step-s">点击「同步到当前服务」，或开启上方「管理后自动同步」</div>
          </div>
        </div>
        <div class="wf-arrow">→</div>
        <div class="wf-step">
          <span class="wf-num">3</span>
          <div>
            <div class="wf-step-t">写回当前目标服务</div>
            <div class="wf-step-s">自动推送至当前连接的 AnkiWeb、本机自建或三方自建服务</div>
          </div>
        </div>
      </div>
      <template v-if="outputOpen">
        <pre v-if="syncOut" class="log-out" style="margin-top:10px;max-height:180px">{{ syncOut }}</pre>
        <div v-else class="log-empty">暂无同步记录 · 点击「同步到当前服务」或切换任一同步目标后，执行结果与耗时将显示在这里</div>
      </template>
    </div>
  </div>
</template>
