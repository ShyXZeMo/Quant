<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { Check, Copy, Ticket, ShieldCheck, UserRound, RefreshCw, Plus, Ban, Link2 } from '@lucide/vue'
import { api, notify } from '../api'
import type { Software } from './useSoftwareUpdate'
defineProps<{ site?: Software }>()
type Role = 'member' | 'admin'
type Invite = {
  id: string
  suffix: string
  issuer: string
  role: Role
  redeemed: number
  quota: number
  expires: number
  state: 'active' | 'expired' | 'used' | 'revoked'
}
type List = { required: boolean; locked: boolean; items: Invite[] }
const labels = { active: '可使用', expired: '已过期', used: '已用完', revoked: '已撤销' }
const data = ref<List>()
const code = ref('')
const role = ref<Role>('member')
const days = ref(7)
const quota = ref(1)
const result = ref<{ id: string; code: string; role: Role }>()
const notice = ref('')
const pending = ref(false)
const showAll = ref(false)
const link = location.origin + '/#register'
const active = computed(() => data.value?.items.filter((i) => i.state === 'active') || [])
const rows = computed(() => (showAll.value ? data.value?.items || [] : active.value))
async function load() {
  const status = await api<List>('/auth/invitations')
  data.value = status
  if (!status.items.some((i) => i.state === 'active' && i.id === result.value?.id))
    result.value = undefined
}
async function run(fn: () => Promise<void>) {
  if (pending.value) return
  pending.value = true
  notice.value = ''
  try {
    await fn()
  } catch (e) {
    notice.value = e instanceof Error ? e.message : String(e)
  } finally {
    pending.value = false
  }
}
function changeMode() {
  const next = !data.value?.required
  if (!next && !window.confirm('开放注册后，访问本站的人无需邀请码即可创建普通账号。继续开放注册？'))
    return
  void run(async () => {
    await api('/auth/registration', 'POST', { required: next })
    await load()
  })
}
function create() {
  void run(async () => {
    const created = await api<{ id: string; code: string }>('/auth/invitations', 'POST', {
      code: code.value,
      role: role.value,
      days: days.value,
      quota: role.value === 'admin' ? 1 : quota.value,
    })
    result.value = { ...created, role: role.value }
    code.value = ''
    role.value = 'member'
    quota.value = 1
    showAll.value = false
    await load()
  })
}
function revoke(i: Invite) {
  if (!window.confirm('撤销尾号「' + i.suffix + '」的邀请？已注册的账号不会受影响。')) return
  void run(async () => {
    await api('/auth/invitations', 'DELETE', { id: i.id })
    if (i.id === result.value?.id) result.value = undefined
    showAll.value = true
    await load()
  })
}
async function copy(text: string) {
  try {
    await navigator.clipboard.writeText(text)
    notify('已复制')
  } catch {
    notice.value = '浏览器无法复制，请选中内容后手动复制。'
  }
}
onMounted(() => run(load))
</script>

<template>
  <div class="pref-main invites">
    <section class="pref-block">
      <header class="pref-heading">
        <div>
          <h2>注册邀请</h2>
          <p v-if="data">
            {{
              data.required
                ? '新用户需在注册页填写邀请码。'
                : '当前开放普通注册，管理员邀请仍需填写邀请码。'
            }}
          </p>
        </div>
        <span class="pref-count" v-if="data?.locked">仅限邀请</span>
        <button
          class="secondary small"
          type="button"
          v-else-if="data"
          :disabled="pending"
          @click="changeMode"
        >
          {{ data.required ? '开放注册' : '仅限邀请' }}
        </button>
      </header>
      <form @submit.prevent="create">
        <fieldset :disabled="pending || !data">
          <legend>账号权限</legend>
          <div class="invite-roles">
            <button
              v-for="item in ['member', 'admin'] as const"
              :key="item"
              type="button"
              :aria-pressed="role === item"
              @click="role = item"
            >
              <component :is="item === 'admin' ? ShieldCheck : UserRound" :size="17" />
              <b>{{ item === 'admin' ? '管理员' : '普通用户' }}</b>
              <Check v-if="role === item" :size="15" />
              <small>
                {{
                  item === 'member'
                    ? '管理自己的工作区'
                    : site?.backup_transfer
                      ? '管理邀请、升级全站，下载并核验清理全站升级备份'
                      : site?.backup_download
                        ? '管理邀请、升级全站并下载所有账号的备份'
                        : site?.managed
                          ? '管理邀请与站点升级'
                          : '管理自己的工作区与注册邀请'
                }}
              </small>
            </button>
          </div>
          <div class="invite-fields">
            <label>
              个性化邀请码
              <input
                v-model.trim="code"
                :minlength="role === 'admin' ? 12 : 8"
                maxlength="48"
                autocomplete="off"
                spellcheck="false"
                :placeholder="role === 'admin' ? '至少 12 位，留空自动生成' : '至少 8 位，留空自动生成'"
              />
            </label>
            <label>
              有效期
              <select v-model.number="days">
                <option v-for="n in [1, 3, 7, 14, 30]" :key="n" :value="n">{{ n }} 天</option>
              </select>
            </label>
            <label>
              使用名额
              <input
                v-if="role === 'member'"
                type="number"
                min="1"
                max="100"
                v-model.number="quota"
                required
              />
              <input v-else value="1 人" disabled />
            </label>
          </div>
          <div class="invite-actions">
            <button type="button" class="secondary small" @click="copy(link)" :title="link">
              <Link2 :size="15" />
              复制注册链接
            </button>
            <button class="primary">
              <Plus :size="16" />
              创建邀请码
            </button>
          </div>
        </fieldset>
      </form>
      <div v-if="result" class="invite-created" role="status">
        <div>
          <b>{{ result.role === 'admin' ? '管理员邀请码' : '普通用户邀请码' }}</b>
          <small>离开后只显示尾号</small>
        </div>
        <code>{{ result.code }}</code>
        <button class="secondary small" @click="copy(result.code)">
          <Copy :size="14" />
          复制邀请码
        </button>
      </div>
      <p v-if="notice" class="invite-error" role="alert">{{ notice }}</p>
    </section>
    <section class="pref-block">
      <header class="pref-heading">
        <div>
          <h2>
            邀请码记录
            <span class="pref-count">{{ active.length }} 个有效</span>
          </h2>
        </div>
        <div class="invite-tools">
          <button class="secondary small" @click="showAll = !showAll">
            {{ showAll ? '只看有效' : '全部记录' }}
          </button>
          <button
            class="icon"
            title="刷新邀请记录"
            aria-label="刷新邀请记录"
            :disabled="pending"
            @click="run(load)"
          >
            <RefreshCw :size="15" />
          </button>
        </div>
      </header>
      <div v-if="rows.length" class="pref-rows">
        <div v-for="item in rows" :key="item.id" class="invite-row">
          <div>
            <b>•••• {{ item.suffix }}</b>
            <small>{{ item.role === 'admin' ? '管理员' : '普通用户' }} · {{ item.issuer }} 创建</small>
          </div>
          <div>
            <span :class="{ 'pref-active': item.state === 'active' }">
              {{ labels[item.state] }} · {{ item.redeemed }} / {{ item.quota }}
            </span>
            <small>
              {{ new Date(item.expires * 1000).toLocaleString('zh-CN', { hour12: false }) }} 到期
            </small>
          </div>
          <button
            v-if="item.state === 'active'"
            class="secondary small"
            :disabled="pending"
            @click="revoke(item)"
          >
            <Ban :size="14" />
            撤销
          </button>
        </div>
      </div>
      <div v-else class="invite-empty">
        <Ticket :size="20" />
        {{ pending ? '正在读取邀请记录…' : showAll ? '暂无邀请记录' : '暂无可用邀请码' }}
      </div>
    </section>
  </div>
</template>

<style scoped>
.invites button {
  white-space: nowrap;
}
.invites fieldset {
  border: 0;
  padding: 0;
  min-width: 0;
  margin: 0;
}
.invites legend,
.invite-fields label {
  font-size: 13px;
  color: var(--second);
}
.invite-roles,
.invite-fields,
.invite-row,
.invite-created {
  display: grid;
  gap: 12px;
}
.invite-roles {
  grid-template-columns: 1fr 1fr;
  margin: 10px 0 18px;
}
.invite-roles button {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr) auto;
  align-items: center;
  text-align: left;
  white-space: normal;
  gap: 6px 8px;
  padding: 14px 15px;
  background: transparent;
  color: var(--second);
  border: 1px solid var(--line);
  border-radius: 10px;
}
.invite-roles button[aria-pressed='true'] {
  border-color: #729355;
  background: #222f20;
  color: var(--lime);
}
.invite-roles small {
  grid-column: 1/-1;
}
.invite-fields {
  grid-template-columns: minmax(170px, 2fr) minmax(85px, 1fr) minmax(85px, 1fr);
}
.invite-fields input,
.invite-fields select {
  display: block;
  min-height: 40px;
  width: 100%;
  min-width: 0;
  margin-top: 8px;
  font-size: 13px;
}
.invite-actions,
.invite-tools,
.invite-empty {
  display: flex;
  gap: 8px;
  align-items: center;
}
.invite-actions {
  margin-top: 20px;
  justify-content: space-between;
  flex-wrap: wrap;
}
.invite-created {
  margin-top: 18px;
  align-items: center;
  grid-template-columns: auto 1fr auto;
  background: #202e20;
  border-radius: 11px;
  padding: 15px;
  font-size: 13px;
}
.invite-created code {
  color: var(--lime);
  font-size: 15px;
  user-select: all;
}
.invites small {
  display: block;
  line-height: 1.6;
  font-size: 12px;
  font-weight: 400;
  color: var(--muted);
  margin-top: 3px;
}
.invites .invite-error {
  color: #ff967b;
  margin-top: 14px;
}
.invite-empty {
  padding: 24px 8px;
  border-radius: 10px;
  border: 1px dashed var(--line);
  color: var(--muted);
  justify-content: center;
  font-size: 13px;
}
.invite-row {
  padding: 15px 0;
  font-size: 13px;
  grid-template-columns: minmax(114px, 1fr) minmax(146px, 1.2fr) 76px;
  align-items: center;
}
.invite-row + .invite-row {
  border-top: 1px solid var(--line);
}
.invite-row b {
  font-family: var(--mono);
  font-weight: 500;
}
@media (max-width: 960px) {
  .invite-fields {
    grid-template-columns: 1fr 1fr;
  }
  .invite-fields label:first-child {
    grid-column: 1/-1;
  }
  .invite-created {
    grid-template-columns: 1fr;
  }
}
@media (max-width: 580px) {
  .invite-roles button {
    padding: 11px 9px;
    gap: 4px;
  }
  .invite-roles button svg:first-child {
    display: none;
  }
  .invite-row {
    grid-template-columns: 1fr auto;
    gap: 6px;
  }
  .invite-row button {
    grid-area: 1/2/3/3;
  }
  .invites .pref-heading {
    flex-wrap: wrap;
    gap: 8px;
  }
  .invite-roles {
    gap: 8px;
  }
  .invite-actions button {
    flex: 1;
  }
}
</style>
