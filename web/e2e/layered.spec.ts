import { test, expect } from '@playwright/test'
import { base, connect, learningRoot, shot, startWorkspace } from './harness'
import { createHash } from 'node:crypto'
import { join } from 'node:path'
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs'

startWorkspace()

function source(home: string) {
  const folder = join(home, 'datasets', 'Synthetic')
  mkdirSync(folder, { recursive: true })
  mkdirSync(join(home, 'profiles'), { recursive: true })
  const files: Record<string, string> = {}
  const start = 1704067200,
    until = start + 10800
  const part = (key: string, bytes: Buffer) => {
    writeFileSync(join(folder, key), bytes)
    files[key] = createHash('sha256').update(bytes).digest('hex')
  }
  const series = (key: string, n: number, row: (i: number) => number[]) => {
    const data = Array.from({ length: n }, (_, i) => row(i)).flat()
    const buf = Buffer.alloc(data.length * 8)
    data.forEach((x, i) => buf.writeDoubleLE(x, i * 8))
    part(key, buf)
  }
  series('bars.bin', 1081, (i) => [start + i * 10, 100, start + (i - 1) * 10, 100, 101, 99, 12])
  series('marks.bin', 1081, (i) => [start + i * 10, 100])
  series('source_300.bin', 437, (i) => [start + (i - 400) * 300, 100, 101, 99, 100, 360])
  series('trades.bin', 1080, (i) => [(start + i * 10 + 1) * 1e6, 100, 12])
  part('coverage.bin', Buffer.alloc(1080, 1))
  part('funding.bin', Buffer.alloc(0))
  writeFileSync(
    join(folder, 'market.json'),
    JSON.stringify({
      version: 1,
      venue: 'gate',
      symbol: 'ETH_USDT',
      interval: 10,
      start,
      until,
      files,
      models: [],
      refresh: { trade_volume: 0.01, source_volume: 1 },
    }),
  )
  const baseProfile = JSON.parse(readFileSync('../config/workbench.json', 'utf8')).factor_profiles[0]
  const policy = JSON.parse(readFileSync('../tests/fixtures/calibrated.json', 'utf8')).execution_modules
  delete policy.calibrated
  Object.assign(policy.context, { interval: 10, lot_size: 0.001, tick_size: 0.01 })
  Object.assign(baseProfile.rules, {
    contract: 'ETH_USDT',
    hedge: false,
    first: true,
    leverage: 3,
    minutes: 5,
    warmup: 20,
    clean_warmup: 20,
    indicator_library: [{ id: 'px', name: '收盘', expression: 'close', pane: 'price' }],
    groups: {
      exit_long: { mode: 'all', threshold: 1, rows: [] },
      exit_short: { mode: 'all', threshold: 1, rows: [] },
      market: { mode: 'all', threshold: 1, rows: [] },
      long: { mode: 'all', threshold: 1, rows: [{ formula: 'cur.px > 0', weight: 1 }] },
      short: { mode: 'all', threshold: 1, rows: [{ formula: 'cur.px < 0', weight: 1 }] },
    },
    risk: {
      size: '0.5',
      stop_long: '3',
      stop_short: '3',
      trailing: false,
      activation: '1',
      giveback: '50',
      wick: '0',
      tighten: [],
    },
  })
  Object.assign(policy, {
    dataset: 'Synthetic',
    sample_closes: true,
    max_open_delay_secs: 5,
    price_buffer_bps: 0,
    entry_rules: [],
    pullback_rules: [],
    reference: {
      notional: 100,
      accounting: policy.costs.simulation,
      leverage: 3,
      capacity: 1,
      stop_atr: 2,
      take_atr: 3,
      stop_band: [0.03, 0.06],
      take_band: [0.01, 0.04],
      cooldown: 0,
      loss_limit: 0,
      require_free: false,
      memory: [],
      target: [],
      candle: [],
      quote: [{ name: 'timed', when: 'age >= 180', set: { close: '1' } }],
    },
  })
  const ids = ['Synthetic-Flow', 'Synthetic-Source']
  for (const [i, id] of ids.entries()) {
    const projection = structuredClone(policy)
    if (i) {
      projection.reference.cooldown = 19
      projection.context.cap = 440
      projection.protection.pilot_bps = 48
    }
    writeFileSync(
      join(home, 'profiles', id + '.json'),
      JSON.stringify({ ...baseProfile, id, name: '信号与撮合 ' + i, components: {}, projection }),
    )
  }
  const core = 'Synthetic-Core'
  ids.push(core)
  writeFileSync(
    join(home, 'profiles', core + '.json'),
    JSON.stringify({ ...baseProfile, id: core, name: '普通条件策略' }),
  )
  writeFileSync(join(home, 'library.json'), JSON.stringify({ profiles: ids, datasets: ['Synthetic'] }))
}

test('实时参照和精细撮合可以独立复用，三种环境均从保存版本直接预览', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.stack || e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  const catalog = await (await page.request.get(base + '/api/desk/profiles')).json()
  expect(catalog.component_status['Synthetic-Flow']?.realtime).toBe(true)
  await page.goto(base + '/#strategies')
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Flow"]').click()
  await page.locator('[data-strategy-step="5"]').click()
  await expect(page.locator('#activate-profile')).toBeVisible()
  expect(errors).toEqual([])
  await expect(page.locator('#p-id')).toHaveValue('Synthetic-Flow')
  await expect(page.locator('#launch-mode-note')).toContainText('10 秒实时信号')
  await page.locator('#launch-mode').selectOption('paper')
  const request = page.waitForResponse((r) => r.url().endsWith('/api/desk/runner/preview'))
  await page.locator('#activate-profile').click()
  const response = await request
  const detail = await response.json()
  expect(response.ok(), JSON.stringify(detail)).toBe(true)
  expect(detail.result).toMatchObject({
    realtime: true,
    exchange_block: null,
    position_mode: 'single',
    capital: 1000,
    leverage: 3,
    max_notional_usdt: 1200,
  })
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await expect(page.locator('#batch-sample')).toBeDisabled()
  await expect(page.locator('#batch-sample')).toHaveValue('10')
  await expect(page.locator('#batch-description')).toContainText('逐笔模拟成交')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await shot(page, 'precision-launch')
  for (const env of ['demo', 'live']) {
    await page.locator('#batch-mode').selectOption(env)
    await expect(page.locator('#batch-description')).toContainText('交易所回执')
    await expect(page.locator('#batch-block')).toBeHidden()
    await expect(page.locator('#batch-submit')).toBeDisabled()
  }
  await page.locator('#batch-close').click()

  // Freeze a paper snapshot, without submitting a task or connecting a venue.
  const post = (path: string, data: unknown) =>
    page.request.post(base + '/api/desk/' + path, { headers: { 'X-QuantXZeMo': '1' }, data })
  const direct = response.request().postDataJSON()
  const account = await post('accounts/save', {
    exchange: 'gate',
    environment: 'paper',
    label: '合成行情验证',
  })
  expect(account.ok()).toBeTruthy()
  const { id, revision } = await account.json()
  const targets = [{ account_id: id, revision, initial_usdt: 800, leverage: 3, max_notional_usdt: 1080 }]
  for (const change of [{ source: 'sample' }, { sample_seconds: 60 }, { symbol: 'BTC_USDT' }]) {
    const bad = await post('runner/prepare', { direct: { ...direct, ...change }, targets })
    expect(bad.ok(), JSON.stringify(change)).toBe(false)
  }
  const prepared = await post('runner/prepare', { direct, targets })
  const data = await prepared.json()
  expect(prepared.ok(), JSON.stringify(data)).toBe(true)
  expect(data).toHaveLength(1)
  const job = await (await page.request.get(base + '/api/desk/job?id=' + data[0].job_id)).json()
  expect(job).toMatchObject({
    direct: true,
    exchange: 'gate',
    result: { realtime: true, capital: 800, max_notional_usdt: 1080 },
  })
  expect(job.profile.projection.context.cap).toBe(1200)
  expect(job.profile.projection.costs.simulation.capital).toBe(1000)
  const repeat = await post('runner/preview', direct)
  expect((await repeat.json()).result).toMatchObject({ capital: 1000, max_notional_usdt: 1200 })
  await page.locator('[data-strategy-step="1"]').click()
  const reuse = page.locator('#cmp-reuse')
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-component-key=from]').selectOption('Synthetic-Source')
  const copy = async (key: string) => {
    await reuse.locator('[data-component-key=stage]').selectOption(key)
    await reuse.getByRole('button', { name: '复制到草稿' }).click()
    await expect(reuse.locator('.cmp-reused')).toContainText('已复制到草稿')
    return page.evaluate(() => readDraft().projection)
  }
  const first = await copy('signalClock')
  expect(first.reference.cooldown).toBe(19)
  expect(first.context.cap).toBe(1200)
  const second = await copy('matching')
  expect(second.reference.cooldown).toBe(19)
  expect(second.context.cap).toBe(440)
  await reuse.getByRole('button', { name: '撤销复制' }).click()
  expect(await page.evaluate(() => readDraft().projection)).toEqual(first)
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Core"]').click()
  await page.locator('[data-strategy-step="1"]').click()
  const ordinary = await page.evaluate(() => readDraft())
  expect(ordinary.projection).toBeUndefined()
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-component-key=from]').selectOption('Synthetic-Source')
  const own = await copy('matching')
  expect(own.context.cap).toBe(440)
  expect(own.reference.cooldown).not.toBe(19)
  const combined = await copy('signalClock')
  expect(combined.reference.cooldown).toBe(19)
  expect(combined.context.cap).toBe(440)
  const save = page.waitForResponse((r) => r.url().endsWith('/profiles/save'), { timeout: 12000 })
  await page.locator('#save-profile').click()
  const saved = await save
  const updated = await saved.json()
  expect(saved.ok(), JSON.stringify(updated)).toBeTruthy()
  const core = updated.factor_profiles.find((p: { id: string }) => p.id === 'Synthetic-Core')
  expect(core.rules.groups).toEqual(ordinary.rules.groups)
  expect(core.projection).toEqual(combined)
  expect(updated.component_status[core.id].realtime).toBe(true)
  const current = await (await page.request.get(base + '/api/desk/runners')).json()
  expect(current.tasks).toEqual([])
  expect(errors).toEqual([])
})
declare function readDraft(): {
  rules: { groups: unknown }
  projection: { reference: { cooldown: number }; context: { cap: number } }
}
