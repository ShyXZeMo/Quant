<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import {
  LogOut,
  UserRound,
  UserPlus,
  Ticket,
  UsersRound,
  ShieldCheck,
  LockKeyhole,
  FolderOpen,
  FolderLock,
  Check,
  ChevronRight,
  RefreshCw,
  RadioTower,
} from '@lucide/vue'
import { api, notify } from '../api'
import { endSession, user, writable, engineVersion, hasDeskEdits } from '../workspace'
import type { Space } from '../types'

import SoftwareUpdate from './SoftwareUpdate.vue'
import type { Software } from './useSoftwareUpdate'
import Invitations from './Invitations.vue'
import MarketSources from './MarketSources.vue'
const admin = computed(
  () => user.value?.admin && writable.value && user.value?.workspace === user.value?.home,
)
const tabs = computed(() => [
  { id: 'spaces', text: '工作区与共享', icon: UsersRound },
  ...(admin.value ? [{ id: 'invitations', text: '邀请码', icon: Ticket }] : []),
  ...(admin.value ? [{ id: 'feeds', text: '行情接口', icon: RadioTower }] : []),
  { id: 'password', text: '账号安全', icon: ShieldCheck },
  { id: 'software', text: '软件更新', icon: RefreshCw },
])
const section = ref('spaces')
const legacyUpgrade = ref('')
const backupNotice = ref('')
function clearUpgradeNotice() {
  legacyUpgrade.value = ''
  backupNotice.value = ''
}
try {
  const marker = sessionStorage.getItem('qx:updated')
  if (marker) {
    if (/^\d+\.\d+\.\d+$/.test(marker)) legacyUpgrade.value = marker
    backupNotice.value = sessionStorage.getItem('qx:backup-notice') || ''
    sessionStorage.removeItem('qx:backup-notice')
    sessionStorage.removeItem('qx:updated')
    section.value = 'software'
  }
} catch {
  /* Browser storage is optional. */
}
const software = ref<Software>()
const spaces = ref<Space[]>([])
const viewers = ref<string[]>([])
const viewer = ref('')
const current = ref('')
const next = ref('')
const confirmPassword = ref('')
const pending = ref(false)
async function load() {
  const [available, names] = await Promise.all([
    api<Space[]>('/auth/spaces'),
    api<string[]>('/auth/shares'),
  ])
  spaces.value = available
  viewers.value = names
}
function canLeave() {
  return !hasDeskEdits() || window.confirm('切换工作区或退出登录将丢失未保存的修改。确定继续吗？')
}
async function share(name: string, grant: boolean) {
  if (!grant && !window.confirm('撤销「' + name + '」的只读访问权限？')) return
  await api('/auth/shares', grant ? 'POST' : 'DELETE', { username: name })
  viewer.value = ''
  await load()
  notify(grant ? '已开放只读访问' : '已撤销只读访问')
}
async function password() {
  if (next.value !== confirmPassword.value) throw new Error('两次输入的新密码不一致')
  if (!canLeave()) return
  pending.value = true
  try {
    await endSession('password', { current: current.value, next: next.value })
  } finally {
    pending.value = false
  }
}
onMounted(load)
</script>
<template>
  <div class="preferences">
    <aside class="pref-sidebar">
      <div class="pref-identity">
        <span class="pref-avatar">{{ user?.username?.slice(0, 1).toUpperCase() }}</span>
        <div>
          <b>{{ user?.username }}</b>
          <small>{{ admin ? '管理员 · 个人工作区' : writable ? '个人工作区' : '只读共享' }}</small>
        </div>
        <button
          class="icon pref-exit"
          title="退出登录"
          aria-label="退出登录"
          @click="canLeave() && endSession('logout')"
        >
          <LogOut :size="16" />
        </button>
      </div>
      <nav aria-label="设置分类" class="pref-nav">
        <button
          v-for="tab in tabs"
          :key="tab.id"
          :aria-current="section === tab.id ? 'page' : undefined"
          @click="section = tab.id"
        >
          <component :is="tab.icon" :size="17" />
          {{ tab.text }}
          <ChevronRight :size="14" />
        </button>
      </nav>
      <div class="pref-local">
        <img src="/quantxzemo.png" width="24" height="24" alt="" />
        <b>QuantXZeMo</b>
        <span>v{{ software?.version || engineVersion }}</span>
      </div>
    </aside>
    <div class="pref-main" v-show="section === 'spaces'">
      <section class="pref-block">
        <div class="pref-heading">
          <div>
            <h2>工作区</h2>
            <p>切换当前查看的策略、报告和运行记录。</p>
          </div>
          <span class="pref-count">{{ spaces.length }} 个</span>
        </div>
        <div class="pref-rows">
          <div v-for="s in spaces" :key="s.workspace" class="pref-line">
            <span class="pref-symbol">
              <FolderLock v-if="s.workspace !== user?.home" :size="18" />
              <FolderOpen v-else :size="18" />
            </span>
            <div>
              <b>{{ s.username }}</b>
              <small>
                {{ s.workspace === user?.home ? '我的工作区 · 可管理' : '共享工作区 · 仅查看' }}
              </small>
            </div>
            <span v-if="s.workspace === user?.workspace" class="pref-active">
              <Check :size="14" />
              当前工作区
            </span>
            <button
              v-else
              class="secondary small"
              @click="canLeave() && endSession('spaces', { workspace: s.workspace })"
            >
              进入 ↗
            </button>
          </div>
        </div>
        <details class="pref-detail">
          <summary>工作区信息</summary>
          <code class="hash">{{ user?.workspace }}</code>
        </details>
      </section>
      <section class="pref-block" v-if="writable">
        <div class="pref-heading">
          <div>
            <h2>只读共享</h2>
            <p>允许已注册的账号查看和导出策略、行情、报告与模拟账本。</p>
          </div>
          <span class="pref-count">{{ viewers.length }} 人</span>
        </div>
        <form class="pref-share" @submit.prevent="share(viewer, true)">
          <input
            autocomplete="off"
            placeholder="输入对方的用户名"
            aria-label="授权用户名"
            maxlength="48"
            required
            v-model.trim="viewer"
          />
          <button class="primary" :disabled="!viewer">
            <UserPlus :size="16" />
            添加授权
          </button>
        </form>
        <div v-if="!viewers.length" class="pref-empty">
          <LockKeyhole :size="15" />
          当前仅你自己可访问
        </div>
        <div v-else class="pref-rows">
          <div v-for="v in viewers" :key="v" class="pref-line">
            <span class="pref-symbol"><UserRound :size="17" /></span>
            <div>
              <b>{{ v }}</b>
              <small>只读成员</small>
            </div>
            <button class="link danger" @click="share(v, false)">撤销</button>
          </div>
        </div>
      </section>
    </div>
    <div class="pref-main" v-show="section === 'password'">
      <form class="pref-block pref-password" @submit.prevent="password">
        <div class="pref-heading">
          <div>
            <h2>修改密码</h2>
            <p>修改后所有设备都需要重新登录。</p>
          </div>
          <span class="pref-symbol"><ShieldCheck :size="19" /></span>
        </div>
        <input
          class="visually-hidden"
          name="username"
          autocomplete="username"
          :value="user?.username"
          readonly
          tabindex="-1"
        />
        <label>
          当前密码
          <input
            type="password"
            autocomplete="current-password"
            required
            maxlength="128"
            v-model="current"
          />
        </label>
        <label>
          新密码
          <input
            type="password"
            autocomplete="new-password"
            required
            minlength="8"
            maxlength="128"
            placeholder="至少 8 个字符"
            v-model="next"
          />
        </label>
        <label>
          确认新密码
          <input
            type="password"
            autocomplete="new-password"
            required
            minlength="8"
            maxlength="128"
            v-model="confirmPassword"
          />
        </label>
        <div class="pref-actions">
          <button class="primary" :disabled="pending">保存并重新登录</button>
        </div>
      </form>
    </div>
    <Invitations v-if="admin && section === 'invitations'" :site="software" />
    <MarketSources v-if="admin && section === 'feeds'" />
    <SoftwareUpdate
      v-show="section === 'software'"
      :active="section === 'software'"
      :legacy-upgrade="legacyUpgrade"
      :backup-notice="backupNotice"
      @consumed="clearUpgradeNotice"
      @state="software = $event"
    />
  </div>
</template>
<style src="../styles/preferences.css"></style>
