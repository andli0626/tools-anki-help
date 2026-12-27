<script setup>
import { computed, reactive, ref, watch } from 'vue'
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
const pwInputRef = ref(null)
const testResult = ref(null)
const connectMsg = ref('')

const form = reactive({
  id: '',
  name: '',
  url: '',
  username: '',
  password: '',
  profile: '',
  saveProfile: true,
})

watch(() => [props.status?.profile_names, props.status?.active_profile], () => {
  if (!form.profile && Array.isArray(props.status?.profile_names) && props.status.profile_names.length) {
    form.profile = props.status.active_profile || props.status.profile_names[0]
  }
}, { immediate: true, deep: true })

const profiles = computed(() => props.status?.third_party_profiles || [])
const current = computed(() => props.status?.current_target || {})
const isThirdActive = computed(() => current.value.kind === 'third_party')
const autoPrefilled = ref(false)

function normTargetUrl(raw) {
  let s = String(raw || '').trim().toLowerCase()
  if (!s) return ''
  if (!s.includes('://')) s = 'http://' + s
  try {
    const u = new URL(s)
    let path = u.pathname || '/'
    if (!path.endsWith('/')) path += '/'
    return `${u.protocol}//${u.host}${path}`
  } catch {
    return s
  }
}

function sameProfileTarget(a, b) {
  return normTargetUrl(a?.url) === normTargetUrl(b?.url)
    && String(a?.username || '').trim().toLowerCase() === String(b?.username || '').trim().toLowerCase()
}

// 当前表单是否对应某个内置默认配置（用于判断可留空密码）
const matchedBuiltinProfile = computed(() => profiles.value.find(p =>
  p.builtin && sameProfileTarget(p, { url: form.url, username: form.username })
) || null)
const formUsesDefaultPassword = computed(() => !!matchedBuiltinProfile.value?.has_default_password)
const formBuiltinWithoutPassword = computed(() => !!matchedBuiltinProfile.value && !matchedBuiltinProfile.value.has_default_password)

function preferredProfile() {
  const id = props.status?.default_third_party_profile_id
  return profiles.value.find(p => p.id === id)
    || profiles.value.find(p => p.is_preferred)
    || profiles.value[0]
}

watch(() => props.status, () => {
  if (autoPrefilled.value) return
  if (!profiles.value.length) return
  autoPrefilled.value = true
  if (form.url.trim() || form.id) return
  // 当前已是三方目标时回填当前目标；否则默认带入首选内置配置（不自动切换）
  if (current.value.kind === 'third_party' && current.value.saved_profile_id) {
    const active = profiles.value.find(p => p.id === current.value.saved_profile_id)
    if (active) {
      fillFromProfile(active, true)
      return
    }
  }
  const def = preferredProfile()
  if (def) fillFromProfile(def, true)
}, { immediate: true, deep: true })

const quickAddrs = computed(() => {
  const list = props.status?.service?.addresses || []
  const seen = new Set()
  const out = []
  for (const a of list) {
    if (a.kind !== 'lan' && a.kind !== 'zt' && a.kind !== 'zerotier') continue
    if (String(a.url).includes('0.0.0.0')) continue
    if (seen.has(a.url)) continue
    seen.add(a.url)
    out.push({ kind: (a.kind === 'zt' || a.kind === 'zerotier') ? 'ZeroTier' : '局域网', url: a.url })
  }
  return out
})

function resetForm(keepPw = false) {
  form.id = ''
  form.name = ''
  form.url = ''
  form.username = ''
  if (!keepPw) form.password = ''
  form.saveProfile = true
  testResult.value = null
  connectMsg.value = ''
}

function fillFromProfile(p, auto = false) {
  form.id = p.id
  form.name = p.name
  form.url = p.url
  form.username = p.username || ''
  form.profile = p.profile || props.status?.active_profile || ''
  form.password = ''
  form.saveProfile = true
  testResult.value = null
  if (p.has_default_password) {
    connectMsg.value = auto
      ? `已预置默认服务「${p.name}」，已内置默认密码，直接点「连接并设为当前服务」即可。`
      : `已填入「${p.name}」，已内置默认密码，可直接连接（手输密码将覆盖默认密码）。`
  } else if (auto) {
    connectMsg.value = `已预置默认服务「${p.name}」，请输入同步密码后连接。`
  } else {
    connectMsg.value = `已填入「${p.name}」，密码未保存，请输入密码后连接（或先点测试连接）。`
  }
}

function adoptOtherTarget() {
  form.url = current.value.url || ''
  form.username = ''
  form.password = ''
  form.name = ''
  testResult.value = null
  connectMsg.value = '已带入当前外部自定义地址，补全账号密码后可保存并切换。'
  pwInputRef.value?.focus()
}

async function testConn() {
  if (anyBusy.value) return
  if (!form.url.trim()) {
    message.warning('请先填写三方自建服务地址')
    return
  }
  busy.value = 'test'
  try {
    testResult.value = await invoke('third_party_test', {
      url: form.url.trim(),
      username: form.username.trim() || null,
      password: form.password || null,
      profile: form.profile || null,
    })
  } catch (e) {
    testResult.value = { ok: false, reachable: false, message: String(e), health_message: String(e) }
  } finally {
    busy.value = ''
  }
}

async function saveForm(silent = false) {
  if (!form.url.trim()) {
    message.warning('请填写三方自建服务地址')
    return null
  }
  if (!form.username.trim()) {
    message.warning('请填写同步账号')
    return null
  }
  const r = await invoke('third_party_save', {
    input: {
      id: form.id || null,
      name: form.name.trim() || null,
      url: form.url.trim(),
      username: form.username.trim(),
      profile: form.profile || null,
    },
  })
  form.id = r.id || form.id
  if (!silent) {
    message.success('已保存三方服务配置（未保存密码）')
    emit('refresh')
  }
  return r
}

async function onSaveClick() {
  if (anyBusy.value) return
  busy.value = 'save'
  try {
    await saveForm(false)
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}

async function connectPayload(url, username, name, saveIt) {
  return invoke('sync_switch_target', {
    input: {
      kind: 'third_party',
      url,
      name: name || null,
      username,
      password: form.password,
      profile: form.profile || null,
      saveProfile: saveIt,
    },
  })
}

async function connectCurrentForm() {
  if (anyBusy.value) return
  if (!form.url.trim() || !form.username.trim()) {
    message.warning('请填写三方自建服务地址和同步账号')
    return
  }
  if (!form.password && !formUsesDefaultPassword.value) {
    message.warning(formBuiltinWithoutPassword.value
      ? '当前安装包未内置默认密码，请输入同步密码'
      : '请输入同步密码（密码不会保存到配置文件）')
    pwInputRef.value?.focus()
    return
  }
  await doConnect(
    () => connectPayload(form.url.trim(), form.username.trim(), form.name.trim(), form.saveProfile),
    {
      title: '连接并切换到三方自建服务',
      content: `目标服务：${form.url.trim()}\n同步账号：${form.username.trim()}\n\n执行内容：\n1. 验证账号密码（向该服务登录换取同步凭证）；\n2. 若 Anki 正在运行会先退出，修改前自动备份 prefs21.db 并保留原 AnkiWeb 凭证快照；\n3. 切换客户端同步目标后自动打开 Anki 并同步一次；\n4. 之后可继续使用 AnkiHub 的牌组/状态/分组/命名等功能管理，完成后点「同步到当前服务」写回该服务。\n\n不会启停三方服务器进程，也不会停止你本机正在运行的自建服务。`,
    },
  )
}

async function connectFromRow(p) {
  if (anyBusy.value) return
  fillFromProfile(p)
  if (!p.has_default_password) {
    form.password = ''
    pwInputRef.value?.focus()
    message.info(`已填入「${p.name}」的地址与账号，请在该行输入对应同步密码后点「连接并设为当前服务」`)
  } else {
    message.info(`已填入「${p.name}」，已内置默认密码，直接点「连接并设为当前服务」即可`)
  }
}

async function doConnect(fn, confirmOpts) {
  busy.value = 'connect'
  try {
    const ok = await confirmDialog({ title: confirmOpts.title, content: confirmOpts.content, okText: '连接并切换' })
    if (!ok) return
    // 用户确认期间可能又点了其他按钮，防御性检查
    const r = await fn()
    form.password = '' // 内存中用完即清
    testResult.value = null
    const autoOk = r?.autoSync?.ok
    connectMsg.value = autoOk ? '已连接目标服务并完成自动同步。' : (r?.autoSync?.message || '已连接目标服务，可手动点击同步。')
    if (!autoOk) message.warning(r?.autoSync?.message || '已切换，但自动同步未完成，请稍后手动同步')
    else message.success('已连接三方自建服务并完成同步')
    emit('result', r)
    emit('refresh')
  } catch (e) {
    const msg = typeof e === 'string' ? e : String(e)
    connectMsg.value = msg
    emit('result', { ok: false, message: msg, output: msg })
    message.error(msg.length > 140 ? msg.slice(0, 140) + '…' : msg)
    emit('refresh')
  } finally {
    busy.value = ''
  }
}

async function removeProfile(p) {
  if (anyBusy.value) return
  const ok = await confirmDialog({
    title: '删除三方服务配置',
    content: `从 AnkiHub 常用列表移除「${p.name}」（${p.url}）？\n${p.builtin ? '这是预置默认配置，删除后不会自动恢复（可用「添加新服务」重新添加）。\n' : ''}这不会修改 Anki 当前的同步目标，也不会停止或删除服务器上的任何数据。`,
    okText: '删除',
    okType: 'error',
  })
  if (!ok || anyBusy.value) return
  busy.value = 'del:' + p.id
  try {
    await invoke('third_party_delete', { id: p.id })
    if (form.id === p.id) resetForm(true)
    emit('refresh')
  } catch (e) {
    message.error(String(e))
  } finally {
    busy.value = ''
  }
}
function shortAddr(u) {
  return String(u || '').replace(/^https?:\/\//i, '').replace(/\/$/, '')
}
function shortHost(u) {
  return shortAddr(u).replace(/:27701$/, '')
}
</script>

<template>
  <div class="glass card sync-type-card third-party-card" :class="{ 'is-current': isThirdActive }">
    <div class="sync-card-head">
      <div class="sync-card-title">
        <span class="sync-ico ico-third">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M7 8h13l-3.5-3.5M17 16H4l3.5 3.5"/></svg>
        </span>
        <span>三方自建服务</span>
      </div>
      <div class="sync-card-tags">
        <span v-if="isThirdActive" class="tag green current-pill">当前同步目标</span>
        <span v-else class="tag outline">{{ profiles.length }} 个常用配置</span>
      </div>
    </div>
    <div class="sync-card-sub">连接其他机器、NAS 或远程服务器上已有的同步服务（内网/域名均可）。</div>

    <div v-if="current.kind === 'other'" class="soft-tip warn-tip" style="margin-bottom:10px">
      <span class="soft-tip-ico">ⓘ</span>
      <span>Anki 当前指向未保存地址 <code>{{ current.url }}</code>。<a href="javascript:;" @click="adoptOtherTarget">带入表单</a></span>
    </div>

    <!-- 已保存列表 -->
    <div v-if="profiles.length" class="tp-list">
      <div v-for="p in profiles" :key="p.id" class="tp-item" :class="{ active: current.saved_profile_id === p.id && current.kind === 'third_party' }">
        <div class="tp-item-main">
          <div class="tp-item-name">
            <span>{{ p.name }}</span>
            <span v-if="p.is_preferred" class="tag blue" title="内置默认首选服务">默认</span>
            <span v-if="p.builtin" class="tag outline" title="初次安装/升级自动预置">预置</span>
            <span v-if="p.has_default_password" class="tag green" title="首次连接密码可留空">已内置密码</span>
            <span v-if="current.saved_profile_id === p.id && current.kind === 'third_party'" class="tag green">当前</span>
          </div>
          <div class="tp-item-url">{{ shortAddr(p.url) }}</div>
          <div class="tp-item-user">账号 {{ p.username_masked }}<span v-if="p.profile"> · {{ p.profile }}</span></div>
        </div>
        <div class="tp-item-ops">
          <button class="btn mini" :disabled="anyBusy" title="填入下方表单" @click="fillFromProfile(p)">填入</button>
          <button class="btn mini" :disabled="anyBusy" title="填入表单并聚焦密码框" @click="connectFromRow(p)">去连接</button>
          <button class="btn mini" :disabled="anyBusy" title="从常用列表删除" @click="removeProfile(p)">删</button>
        </div>
      </div>
    </div>

    <!-- 新增 / 编辑表单（内嵌面板） -->
    <div class="tp-form">
      <div class="tp-form-head">
        <span>{{ form.id ? '编辑服务配置' : '添加新服务' }}</span>
        <div class="tp-head-ops">
          <button class="link-btn" :disabled="anyBusy || !form.url.trim()" @click="onSaveClick">{{ busy === 'save' ? '保存中…' : '仅保存配置' }}</button>
          <button v-if="form.id || form.url" class="link-btn muted-link" :disabled="anyBusy" @click="resetForm(false)">清空</button>
        </div>
      </div>
      <div v-if="quickAddrs.length" class="tp-quick">
        <span class="tp-quick-label">快捷填入本机自建服务（完整端口自动带入）</span>
        <div class="tp-quick-chips">
          <button v-for="q in quickAddrs" :key="q.url" class="tp-chip-btn" :disabled="anyBusy" :title="'填入 ' + q.url" @click="form.url = q.url">{{ q.kind }} · {{ shortHost(q.url) }}</button>
        </div>
      </div>
      <label class="tp-field"><span>服务地址 <i>*</i></span><input class="input" v-model="form.url" placeholder="http://192.168.x.x:27701/ 或域名:端口" :disabled="anyBusy" /></label>
      <div class="tp-grid2">
        <label class="tp-field"><span>同步账号 <i>*</i></span><input class="input" v-model="form.username" autocomplete="off" placeholder="服务账号名" :disabled="anyBusy" /></label>
        <label class="tp-field"><span>同步密码 <i v-if="!formUsesDefaultPassword">*</i><span v-if="formUsesDefaultPassword" class="tag blue" style="margin-left:6px">已内置</span></span><input ref="pwInputRef" class="input" type="password" v-model="form.password" autocomplete="new-password" :placeholder="formUsesDefaultPassword ? '已内置默认密码，可留空直接连接' : '输入同步密码'" :disabled="anyBusy" /></label>
      </div>
      <div v-if="formUsesDefaultPassword" class="tp-default-hint">已内置默认密码：密码框留空即可直接连接（手输密码将覆盖默认密码，密码不会保存到配置文件）。</div>
      <div class="tp-grid2">
        <label class="tp-field"><span>备注名称</span><input class="input" v-model="form.name" placeholder="默认取主机:端口" :disabled="anyBusy" /></label>
        <label class="tp-field"><span>Anki Profile</span>
          <select class="input" v-model="form.profile" :disabled="anyBusy">
            <option value="">自动（当前激活）</option>
            <option v-for="pn in (status?.profile_names || [])" :key="pn" :value="pn">{{ pn }}</option>
          </select>
        </label>
      </div>
      <label class="save-profile-row">
        <input type="checkbox" v-model="form.saveProfile" :disabled="anyBusy" />
        <span>保存为常用配置</span>
        <span class="save-hint">不保存密码</span>
      </label>

      <div v-if="testResult" class="note" :class="testResult.ok ? 'info' : 'danger'" style="margin:6px 0">
        <span>
          {{ testResult.health_message || testResult.message }}
          <template v-if="testResult.latency_ms">（{{ testResult.latency_ms }} ms）</template>
          <template v-if="testResult.login_message">；{{ testResult.login_message }}</template>
        </span>
      </div>
      <div v-if="connectMsg" class="tp-conn-msg">{{ connectMsg }}</div>

      <div class="card-actions sync-btn-row" style="margin-top:10px">
        <button class="btn small primary flex-grow" :disabled="anyBusy" @click="connectCurrentForm">{{ busy === 'connect' ? '连接切换中…' : '连接并设为当前服务' }}</button>
        <button class="btn small" :disabled="anyBusy" @click="testConn">{{ busy === 'test' ? '测试中…' : '测试连接' }}</button>
      </div>
    </div>
  </div>
</template>
