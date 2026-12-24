import { computed, ref, shallowRef } from 'vue'
import { api, error, notify, workspaceId } from './api'
import type { Access, Archive, Entry, Job, JobRow, Ledger, Page } from './types'

export const titles = {
  market: '行情导入',
  templates: '任务模板',
  indicators: '指标文件',
  jobs: '批量回测',
  reports: '研究报告',
  ledger: '模拟账本',
} satisfies Record<Exclude<Page, 'settings'>, string>
export function fromHash(): Page {
  if (location.hash === '#settings') return 'settings'
  const route = location.hash.slice('#tools/'.length)
  return Object.hasOwn(titles, route) ? (route as Page) : 'market'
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
export const accounts = shallowRef<Ledger[]>([])
export const online = ref(true)
export const engineVersion = ref('')
export const strategies = computed(() => assets.value.filter((a) => a.kind === 'strategy'))
export const libraries = computed(() => assets.value.filter((a) => a.kind === 'indicators'))
export function go(route: Page) {
  location.hash = route === 'settings' ? 'settings' : 'tools/' + route
  page.value = route
  window.scrollTo(0, 0)
}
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

// The original trading desk owns authentication and page navigation.
// Loading preferences must not fetch templates, quotes, accounts or reports.
export async function preparePanel(workspace: string) {
  if (!workspace) throw new Error('工作区已切换，请刷新页面。')
  error.value = ''
  workspaceId.value = workspace
  if (user.value?.workspace !== workspace) {
    const me = await api<Access>('/me')
    if (me.workspace !== workspace) throw new Error('工作区已切换，请刷新页面。')
    user.value = me
  }
  if (page.value !== 'settings') {
    await Promise.all([
      loadJobs(),
      loadAssets(),
      loadMarket(),
      loadAccounts(),
      api<Job[]>('/templates').then((rows) => {
        examples.value = rows
      }),
    ])
  }
}
declare const QuantSession: { announce(): void; refresh(): void }
window.addEventListener('qx:leaving-session', () => {
  workspaceId.value = ''
  user.value = null
})
window.addEventListener('session-expired', QuantSession.refresh)
export function hasDeskEdits() {
  return !document.dispatchEvent(new Event('qx:unsaved', { cancelable: true }))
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
