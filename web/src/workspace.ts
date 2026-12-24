import { computed, ref, shallowRef } from 'vue'
import { api, error, fail, notify, workspaceId, HttpError } from './api'
import type { Access, Archive, Entry, Job, JobRow, Ledger, News, Page } from './types'

export const titles = {
  overview: '交易总览',
  market: '行情中心',
  indicators: '因子库',
  strategies: '策略工作台',
  editor: '策略工作台',
  jobs: '回测研究',
  reports: '研究报告',
  trading: '交易运行',
  events: '事件情报',
  settings: '账号设置',
} satisfies Record<Page, string>
function fromHash(): Page {
  const route = location.hash.slice(1)
  if (route === 'run') return 'trading'
  if (route === 'backtest') return 'jobs'
  if (Object.hasOwn(titles, route)) return route as Page
  return 'overview'
}
export const page = ref<Page>(fromHash())
export const user = ref<Access | null>(null)
export const writable = computed(() => user.value?.role === 'editor')
export const examples = shallowRef<Job[]>([])
export const jobs = shallowRef<JobRow[]>([])
export const moreJobs = ref(false)
export const loadingHistory = ref(false)
export const assets = shallowRef<Entry[]>([])
export const market = shallowRef<{ private: Archive[]; shared: Archive[] }>({ private: [], shared: [] })
export const archives = computed(() => [...market.value.private, ...market.value.shared])
export const selectedBatch = ref('')
export const selectedReport = ref('')
export const completed = computed(() => jobs.value.filter((j) => j.status === 'completed'))
export const active = computed(() =>
  jobs.value.filter((j) => j.status === 'queued' || j.status === 'running'),
)
export const busy = ref(false)
export const ready = ref(false)
export const booting = ref(true)
export const allowUpgrade = ref(false)
export const accounts = shallowRef<Ledger[]>([])
export const syncedAt = ref<Date>()
export const news = shallowRef<News[]>([])
export const online = ref(true)
export const menu = ref(false)
export const engineVersion = ref('')
export const strategies = computed(() => assets.value.filter((a) => a.kind === 'strategy'))
export const libraries = computed(() => assets.value.filter((a) => a.kind === 'indicators'))
export function go(route: Page) {
  menu.value = false
  page.value = route
  location.hash = route
  window.scrollTo(0, 0)
}
window.addEventListener('hashchange', () => {
  page.value = fromHash()
  menu.value = false
})
export function report(row: JobRow) {
  selectedReport.value = row.id
  go('reports')
}
let jobRequest = 0
let latestResponse = 0
export async function loadJobs() {
  const request = ++jobRequest
  try {
    const head = await api<JobRow[]>('/jobs')
    if (request < latestResponse) return
    latestResponse = request
    const last = head.at(-1)
    const boundary = last && head.length === 100 ? jobs.value.findIndex((j) => j.id === last.id) : -1
    if (boundary < 0) {
      jobs.value = head
      moreJobs.value = head.length === 100
    } else {
      jobs.value = [...head, ...jobs.value.slice(boundary + 1)]
    }
    online.value = true
  } catch (e) {
    if (request < latestResponse) return
    online.value = false
    throw e
  }
}
export async function loadHistory() {
  const before = jobs.value.at(-1)?.id
  if (!before || loadingHistory.value || !moreJobs.value) return
  loadingHistory.value = true
  try {
    const rows = await api<JobRow[]>('/jobs?before=' + before)
    if (jobs.value.at(-1)?.id === before) {
      jobs.value = [...jobs.value, ...rows]
      moreJobs.value = rows.length === 100
    }
  } finally {
    loadingHistory.value = false
  }
}
export async function loadAssets() {
  assets.value = await api<Entry[]>('/assets')
}
export async function loadMarket() {
  market.value = await api<typeof market.value>('/market')
}
export async function loadAccounts() {
  accounts.value = await api<Ledger[]>('/execution')
}

export async function loadNews() {
  const to = Math.floor(Date.now() / 1000)
  news.value = (
    await api<News[]>(
      '/events?from=' + Math.floor((Date.now() - 6 * 86400000) / 86400000) * 86400 + '&to=' + to,
    )
  ).reverse()
}

export async function refresh() {
  await Promise.all([loadJobs(), loadAssets(), loadMarket(), loadAccounts(), loadNews()])
  syncedAt.value = new Date()
}

async function enter(access: Access) {
  workspaceId.value = access.workspace
  user.value = access
  error.value = ''
  online.value = true
  const panels = await Promise.allSettled([
    api<Job[]>('/templates').then((rows) => (examples.value = rows)),
    fetch('/health', { cache: 'no-store' })
      .then((r) => r.json())
      .then((health) => (engineVersion.value = health.version)),
    refresh(),
  ])
  ready.value = true
  for (const panel of panels) {
    if (panel.status === 'rejected') {
      fail(panel.reason)
      break
    }
  }
}

export async function bootstrap() {
  booting.value = true
  try {
    const access = await api<Access>('/me')
    await enter(access)
  } catch (e) {
    if (e instanceof HttpError && e.status === 401) {
      const options = await api<{ import_local: boolean }>('/auth/options')
      allowUpgrade.value = options.import_local
    } else {
      online.value = false
      fail(e)
    }
  } finally {
    booting.value = false
  }
}

declare const QuantSession: { announce(): void; refresh(): void }
window.addEventListener('qx:leaving-session', () => {
  booting.value = true
  ready.value = false
  workspaceId.value = ''
  user.value = null
  history.replaceState(null, '', location.pathname)
})
window.addEventListener('session-expired', QuantSession.refresh)
export async function authenticate(
  mode: 'login' | 'register',
  username: string,
  password: string,
  importLocal = false,
) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const access = await api<Access>('/auth/' + mode, 'POST', {
      username,
      password,
      import_local: importLocal,
    })
    if (mode === 'login') sessionStorage.setItem('qx.verifyOnLogin', access.workspace)
    QuantSession.announce()
    go('overview')
    await enter(access)
  } catch (e) {
    fail(e)
  } finally {
    busy.value = false
  }
}
export async function endSession(path: 'logout' | 'spaces' | 'password', body?: object) {
  await api('/auth/' + path, 'POST', body)
  QuantSession.announce()
  QuantSession.refresh()
}
export async function launch(
  job: Job,
  source_revision: number | null = null,
  resume_from: string | null = null,
) {
  const result = await api<{ id: string }>('/jobs', 'POST', { job, source_revision, resume_from })
  selectedBatch.value = ''
  notify('任务 ' + result.id.slice(0, 8) + ' 已由服务器接收')
  await loadJobs()
  go('jobs')
  return result.id
}
export async function cancel(row: JobRow) {
  await api('/jobs/' + row.id, 'DELETE')
  await loadJobs()
  notify('已取消任务')
}
