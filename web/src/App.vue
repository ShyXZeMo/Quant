<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { CircleAlert, CircleCheck, X } from '@lucide/vue'
import { error, fail, message } from './api'
import {
  active,
  fromHash,
  loadAccounts,
  loadJobs,
  online,
  page,
  preparePanel,
  titles,
  user,
} from './workspace'
import { dirty } from './studio'
import Preferences from './views/Preferences.vue'
import Market from './views/Market.vue'
import Indicators from './views/Indicators.vue'
import Templates from './views/Strategies.vue'
import Jobs from './views/Jobs.vue'
import Reports from './views/Reports.vue'
import Ledger from './views/Trading.vue'
const props = defineProps<{ workspace: string }>()
const pages = {
  settings: Preferences,
  market: Market,
  indicators: Indicators,
  templates: Templates,
  jobs: Jobs,
  reports: Reports,
  ledger: Ledger,
}
const settings = computed(() => page.value === 'settings')
const ready = ref(false)
const pending = ref(false)
let sequence = 0
let timer: number | undefined
async function load() {
  const attempt = ++sequence
  pending.value = true
  ready.value = false
  try {
    await preparePanel(props.workspace)
    if (attempt === sequence) ready.value = true
  } catch (reason) {
    if (attempt === sequence) fail(reason)
  } finally {
    if (attempt === sequence) pending.value = false
  }
}
async function refresh() {
  if (pending.value || settings.value) return
  if (!ready.value) return load()
  try {
    await preparePanel(props.workspace)
  } catch (reason) {
    fail(reason)
  }
}
function change() {
  if (location.hash !== '#settings' && !location.hash.startsWith('#tools/')) return
  const target = fromHash()
  if (page.value === target && ready.value) return
  const switched = (target === 'settings') !== settings.value
  page.value = target
  error.value = ''
  message.value = ''
  if (switched || !ready.value) void load()
}
let polling = false
async function poll() {
  if (document.hidden || !ready.value || settings.value || polling) return
  polling = true
  try {
    if (active.value.length || page.value === 'jobs' || !online.value) await loadJobs()
    if (page.value === 'ledger') await loadAccounts()
  } catch {
    online.value = false
  } finally {
    polling = false
  }
}
onMounted(() => {
  page.value = fromHash()
  void load()
  window.addEventListener('hashchange', change)
  window.addEventListener('qx:panel-refresh', refresh)
  timer = window.setInterval(poll, 2400)
})
onUnmounted(() => {
  sequence++
  window.removeEventListener('hashchange', change)
  window.removeEventListener('qx:panel-refresh', refresh)
  clearInterval(timer)
})
</script>
<template>
  <div
    class="panel-stack content"
    :class="{ 'studio-mode': page === 'templates' || page === 'indicators' }"
  >
    <div v-if="error" class="error-bar" role="alert">
      <CircleAlert :size="16" />
      <span>{{ error }}</span>
      <button v-if="!ready" class="secondary small" @click="load">重试</button>
      <button v-else class="icon" aria-label="关闭提示" @click="error = ''"><X :size="14" /></button>
    </div>
    <div v-if="message" class="toast" role="status">
      <CircleCheck :size="16" />
      {{ message }}
    </div>
    <p v-if="pending" role="status">正在加载…</p>
    <template v-else-if="ready && user">
      <div v-if="!settings" class="section-tabs glass tool-tabs" role="navigation" aria-label="研究工具">
        <a
          v-for="(name, key) in titles"
          :key="key"
          :href="'#tools/' + key"
          :aria-current="page === key ? 'page' : undefined"
        >
          {{ name }}
        </a>
        <small v-if="dirty">任务模板有未保存的修改</small>
      </div>
      <component :is="pages[page]" />
    </template>
  </div>
</template>
<style src="./styles/base.css"></style>
<style src="./styles/workspace.css"></style>
<style src="./styles/market.css"></style>
<style src="./styles/studio.css"></style>
<style src="./styles/mobile.css"></style>
<style>
:host {
  display: block;
  max-width: 100%;
  min-width: 0;
  background: transparent;
}
.panel-stack {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: var(--gap);
}
.tool-tabs {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px;
  padding: 6px;
}
.tool-tabs a {
  display: block;
  padding: 8px 13px;
  font-weight: 600;
  color: var(--muted);
  border-radius: 6px;
  text-decoration: none;
}
.tool-tabs a:is(:hover, [aria-current]) {
  background: #a2d37a18;
  color: var(--lime);
}
.tool-tabs small {
  margin-left: auto;
}
.error-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 12px;
  border: 1px solid #9b5948;
  background: #391f18;
  color: #ffc9be;
  border-radius: 10px;
  overflow-wrap: anywhere;
}
.error-bar span {
  flex: 1;
}
</style>
