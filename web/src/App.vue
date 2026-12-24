<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { CircleAlert, CircleCheck, Menu, RefreshCw, X } from '@lucide/vue'
import { error, message } from './api'
import {
  bootstrap,
  booting,
  engineVersion,
  examples,
  endSession,
  go,
  menu,
  online,
  page,
  ready,
  refresh,
  titles,
  user,
  active,
  loadJobs,
  syncedAt,
  loadAccounts,
} from './workspace'
import { dirty } from './studio'
import Navigation from './components/Navigation.vue'
import Login from './views/Login.vue'
import Overview from './views/Overview.vue'
import Market from './views/Market.vue'
import Indicators from './views/Indicators.vue'
import Strategies from './views/Strategies.vue'
import Jobs from './views/Jobs.vue'
import Reports from './views/Reports.vue'
import Trading from './views/Trading.vue'
import Events from './views/Events.vue'
import Preferences from './views/Preferences.vue'

const pages = {
  overview: Overview,
  market: Market,
  indicators: Indicators,
  strategies: Strategies,
  editor: Strategies,
  jobs: Jobs,
  reports: Reports,
  trading: Trading,
  events: Events,
  settings: Preferences,
}
const studio = computed(() => ['indicators', 'strategies', 'editor'].includes(page.value))
const research = computed(() => ['jobs', 'reports'].includes(page.value))
const updating = ref(false)
const lastSync = computed(() => syncedAt.value?.toLocaleTimeString('zh-CN', { hour12: false }) || '—')
async function reload() {
  updating.value = true
  try {
    await refresh()
    error.value = ''
  } finally {
    updating.value = false
  }
}
function beforeUnload(event: BeforeUnloadEvent) {
  if (ready.value && dirty.value) {
    event.preventDefault()
    event.returnValue = ''
  }
}
let timer: number
let polls = 0
let pending = false
async function poll() {
  if (!ready.value || document.hidden || pending || updating.value) return
  pending = true
  try {
    polls++
    if (active.value.length || page.value === 'jobs' || !online.value || polls % 7 === 0)
      await loadJobs()
    if (page.value === 'trading' && polls % 3 === 0) await loadAccounts()
  } catch {
    online.value = false
  } finally {
    pending = false
  }
}
watch(page, () => {
  if (ready.value) error.value = ''
})
onMounted(async () => {
  window.addEventListener('beforeunload', beforeUnload)
  await bootstrap()
  timer = window.setInterval(poll, 2200)
})
onUnmounted(() => {
  clearInterval(timer)
  window.removeEventListener('beforeunload', beforeUnload)
})
watch(
  [page, ready],
  () => {
    document.title = (ready.value ? titles[page.value] : '工作台账号') + ' · QuantXZeMo'
  },
  { immediate: true },
)
</script>

<template>
  <main v-if="booting" class="login"><p role="status">正在连接工作台…</p></main>
  <Login v-else-if="!ready" />
  <main v-else-if="!examples.length" class="login">
    <section class="login-form">
      <h1>工作台暂时无法加载</h1>
      <p role="alert">{{ error || '暂时无法获取策略模板，请稍后重试。' }}</p>
      <div class="actions">
        <button class="primary" @click="bootstrap">重试</button>
        <button class="secondary" @click="endSession('logout')">退出登录</button>
      </div>
    </section>
  </main>
  <div v-else class="shell">
    <div v-if="error" class="toast error" role="alert">
      <CircleAlert :size="18" />
      <span>{{ error }}</span>
      <button class="icon" aria-label="关闭错误" @click="error = ''"><X :size="16" /></button>
    </div>
    <div v-else-if="message" role="status" class="toast">
      <CircleCheck :size="18" />
      {{ message }}
    </div>
    <Navigation />
    <main class="content" :class="{ 'studio-mode': studio, 'terminal-mode': page === 'trading' }">
      <div class="title-row" :class="{ 'mobile-only': studio || page === 'trading' }">
        <div class="title">
          <button class="icon mobile-only" aria-label="打开导航" @click="menu = true">
            <Menu :size="20" />
          </button>
          <h1>{{ titles[page] }}</h1>
        </div>
        <div class="sync">
          <span class="status-pill" :class="{ down: !online }">
            <i />
            {{ online ? '服务在线' : '连接中断' }}
          </span>
          <time>{{ lastSync }}</time>
          <button
            :disabled="updating"
            class="icon"
            title="刷新工作区"
            aria-label="刷新工作区"
            @click="reload"
          >
            <RefreshCw :size="15" :class="{ spinning: updating }" />
          </button>
        </div>
      </div>
      <div v-if="user?.role === 'viewer'" class="note shared-note">
        正在只读查看「{{ user.owner }}」的工作区
        <button class="link" @click="go('settings')">切换工作区 ↗</button>
      </div>
      <div class="section-tabs glass" v-if="studio || research">
        <template v-if="studio">
          <button :class="{ on: page !== 'indicators' }" @click="go('strategies')">策略库</button>
          <button :class="{ on: page === 'indicators' }" @click="go('indicators')">因子库</button>
        </template>
        <template v-else>
          <button :class="{ on: page === 'jobs' }" @click="go('jobs')">回测任务</button>
          <button :class="{ on: page === 'reports' }" @click="go('reports')">研究报告</button>
          <span class="grow"></span>
          <button class="link" @click="go('strategies')">编辑策略 ↗</button>
        </template>
      </div>
      <component :is="pages[page]" />
      <footer>
        <b>QuantXZeMo</b>
        <span>v{{ engineVersion }}</span>
        <span class="grow" />
        <span>策略研究 · 模拟执行</span>
      </footer>
    </main>
  </div>
</template>
