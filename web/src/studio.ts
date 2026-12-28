import { computed, ref, shallowRef, watch } from 'vue'
import { api, asset, copy, notify, snapshot } from './api'
import { archives, assets, examples, go, launch, loadAssets, loadMarket, strategies } from './workspace'
import type {
  Archive,
  Entry,
  Group,
  Indicator,
  Inspection,
  Job,
  JobRow,
  Strategy,
  Simulation,
} from './types'

export const current = ref<Job>()
export const step = ref(0)
export const check = shallowRef<Inspection>()
export const working = ref(false)
export const savedRevision = ref(0)
export const draftRevision = ref(0)
export const sourceId = ref('')
export const notes = ref<string[]>([])
const savedText = ref('')
const includesSetup = ref(false)
const lastDraft = ref('')
export const matchesSaved = computed(
  () =>
    savedRevision.value > 0 &&
    current.value?.strategy.id === sourceId.value &&
    JSON.stringify(includesSetup.value ? current.value : current.value.strategy) === savedText.value,
)
export const dirty = computed(() => !!current.value && JSON.stringify(current.value) !== lastDraft.value)
document.addEventListener('qx:unsaved', (event) => {
  if (dirty.value || working.value) event.preventDefault()
})
export const emptyGroup = (): Group => ({ mode: 'all', threshold: 1, rows: [] })
export function newId() {
  return 's-' + crypto.getRandomValues(new Uint32Array(2)).join('-')
}
export const byAsset = (kind: string, id: string, draft = false) =>
  assets.value.find((a) => a.kind === kind && a.asset === id && a.draft === draft)

// A slow startup fetch must not replace a newer selection or edits to the current job.
let selection = 0
watch(
  current,
  () => {
    selection++
    check.value = undefined
  },
  { deep: true },
)
function begin(job: Job, revision = 0, draft = 0, published?: Job | Strategy, warnings: string[] = []) {
  includesSetup.value = !!published && 'strategy' in published
  savedText.value = published ? JSON.stringify(published) : ''
  current.value = copy(job)
  step.value = 0
  sourceId.value = job.strategy.id
  savedRevision.value = revision
  draftRevision.value = draft
  lastDraft.value = JSON.stringify(job)
  notes.value = warnings
  go('templates')
}
function replaceCurrent() {
  if (dirty.value && !window.confirm('当前有未保存的修改。确定放弃并切换模板吗？')) return false
  selection++
  return true
}
export function template(job: Job) {
  if (!replaceCurrent()) return
  const item = copy(job)
  item.strategy.id = newId()
  begin(item)
}
export function createStrategy() {
  if (!replaceCurrent()) return
  const item = copy(examples.value[0])
  const s = item.strategy
  s.id = newId()
  s.name = '未命名策略'
  s.indicators = []
  s.groups = {
    long: emptyGroup(),
    short: emptyGroup(),
    market: emptyGroup(),
    exit_long: emptyGroup(),
    exit_short: emptyGroup(),
  }
  s.risk.stop_long = '2'
  s.risk.stop_short = '2'
  s.risk.take_long = null
  s.risk.take_short = null
  s.risk.cooldown_secs = 0
  begin(item)
}
export function dataFor(s: Strategy) {
  const sample = examples.value.find(
    (e) =>
      e.strategy.symbol === s.symbol &&
      s.period_secs % e.data.interval_secs === 0 &&
      (s.timing === 'close' || e.data.interval_secs < s.period_secs),
  )
  const archive = archives.value.find(
    (a) => a.instrument.symbol === s.symbol && s.period_secs % a.interval_secs === 0,
  )
  if (sample) return copy(sample)
  if (archive) {
    const job = copy(examples.value[0])
    job.instrument = copy(archive.instrument)
    job.data = { archive: archive.id, version: archive.id, interval_secs: archive.interval_secs }
    return job
  }
  return { ...copy(examples.value[0]), data: { version: '', interval_secs: 60, bars: [] } }
}
export async function openEntry(entry: Entry, duplicate = false) {
  if (!replaceCurrent()) return
  if (
    !duplicate &&
    !entry.draft &&
    !dirty.value &&
    sourceId.value === entry.asset &&
    savedRevision.value === entry.revision &&
    matchesSaved.value
  )
    return
  const request = selection
  const doc = await asset<Job | Strategy>(entry)
  if (request !== selection) return
  const content = doc.content
  const job: Job = 'strategy' in content ? content : { ...dataFor(content), strategy: content }
  if (duplicate) {
    job.strategy.id = newId()
    job.strategy.name += ' · 副本'
    begin(job)
    return
  }
  const saved = byAsset('strategy', entry.asset)
  const draft = byAsset('strategy', entry.asset, true)
  const latest = !entry.draft
    ? content
    : saved
      ? (await asset<Job | Strategy>(saved)).content
      : undefined
  const warnings =
    'strategy' in content ? [] : ['该版本仅含策略。请核对本次行情来源、合约单位和模拟成本。']
  if (request === selection) begin(job, saved?.revision, draft?.revision, latest, warnings)
}
export async function editSnapshot(row: JobRow) {
  if (!replaceCurrent()) return
  const request = selection
  const job = await snapshot(row)
  if (request !== selection) return
  job.strategy.id = newId()
  job.strategy.name += ' · 复核'
  begin(job)
}
export async function importText(text: string) {
  if (!replaceCurrent()) return
  const request = selection
  const payload = JSON.parse(text)
  if (!payload || typeof payload !== 'object') throw new Error('导入文件需包含策略或任务对象')
  let job: Job
  let warnings: string[] = []
  if ('data' in payload || 'instrument' in payload || payload.format === 'quantxzemo.job.v1') {
    job = await api<Job>('/check-job?normalize=true', 'POST', payload)
    if (job.data.archive && !archives.value.some((a) => a.id === job.data.archive))
      warnings.push('此工作区缺少原行情归档，请选择有效数据源。')
  } else {
    const data = await api<{ strategy: Strategy; simulation: Simulation | null; notes: string[] }>(
      '/import',
      'POST',
      payload,
    )
    job = dataFor(data.strategy)
    job.strategy = data.strategy
    job.simulation = data.simulation || job.simulation
    warnings = data.notes
  }
  if (request !== selection) return
  if (strategies.value.some((entry) => entry.asset === job.strategy.id)) {
    job.strategy.id = newId()
    warnings.push('同名 ID 已存在，已分配新 ID。')
  }
  begin(job, 0, 0, undefined, warnings)
}
export async function validate() {
  if (!current.value) return
  const original = JSON.stringify(current.value)
  const result = await api<Inspection>('/check-job', 'POST', current.value)
  if (JSON.stringify(current.value) !== original) throw new Error('验证期间有修改，请重新验证')
  check.value = result
  return result
}
// Store long inline tapes once in the workspace's immutable Parquet store.
async function archiveLargeTape(job: Job) {
  if (!job.data.bars?.length || job.data.archive || new Blob([JSON.stringify(job)]).size <= 448 * 1024)
    return
  const original = job.data
  const archive = await api<Archive>('/market', 'POST', {
    instrument: job.instrument,
    interval_secs: original.interval_secs,
    bars: original.bars,
  })
  await loadMarket()
  if (job !== current.value || job.data !== original)
    throw new Error('归档期间行情来源已变更，请重新保存')
  job.data = { ...original, bars: undefined, archive: archive.id }
}

export async function save(draft: boolean) {
  const job = current.value
  if (!job || working.value) return
  working.value = true
  try {
    await archiveLargeTape(job)
    const original = JSON.stringify(job)
    const s = copy(job.strategy)
    const same = sourceId.value === s.id
    const base = same ? (draft ? draftRevision.value : savedRevision.value) : 0
    const body = copy(job)
    const res = await api<{ revision: number }>(
      '/assets/strategy/' + encodeURIComponent(s.id) + '?draft=' + draft,
      'PUT',
      { base, name: s.name, content: body },
    )
    if (job !== current.value) {
      await loadAssets()
      return
    }
    if (!same) {
      savedRevision.value = 0
      draftRevision.value = 0
      sourceId.value = s.id
    }
    if (draft) {
      draftRevision.value = res.revision
    } else {
      includesSetup.value = true
      savedText.value = original
      savedRevision.value = res.revision
    }
    lastDraft.value = original
    notify(draft ? '草稿已保存' : '已发布版本 v' + res.revision + '，包含行情和模拟设置')
    await loadAssets()
  } finally {
    working.value = false
  }
}
export async function runCurrent() {
  if (!current.value || working.value) return
  working.value = true
  try {
    await validate()
    await launch(current.value, matchesSaved.value ? savedRevision.value : null)
  } finally {
    working.value = false
  }
}
export function mergeIndicators(target: Indicator[], incoming: Indicator[]) {
  for (const row of incoming) {
    const found = target.find((i) => i.id.toLowerCase() === row.id.toLowerCase())
    if (found && found.expression !== row.expression)
      throw new Error('存在不同定义的指标 ' + row.id + '，请先改名')
  }
  const missing = incoming.filter(
    (row) => !target.some((i) => i.id.toLowerCase() === row.id.toLowerCase()),
  )
  target.push(...copy(missing))
  return missing.length
}
