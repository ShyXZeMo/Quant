import { test, expect } from '@playwright/test'
import { chooseVariant } from './composition'
import { base, connect, fits, learningRoot, shot, startWorkspace } from './harness'
import { createHash } from 'node:crypto'
import { join } from 'node:path'
import { cpSync, mkdirSync, writeFileSync, readFileSync } from 'node:fs'

startWorkspace()

function source(home: string, refresh = true, start = 1704067200) {
  const folder = join(home, 'datasets', 'Synthetic')
  mkdirSync(folder, { recursive: true })
  mkdirSync(join(home, 'profiles'), { recursive: true })
  const files: Record<string, string> = {}
  const until = start + 10800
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
      refresh: refresh ? { trade_volume: 0.01, source_volume: 1 } : undefined,
    }),
  )
  const other = join(home, 'datasets', 'Second')
  cpSync(folder, other, { recursive: true })
  const market = JSON.parse(readFileSync(join(other, 'market.json'), 'utf8'))
  writeFileSync(join(other, 'market.json'), JSON.stringify({ ...market, venue: 'okx' }))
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
  const ids = ['Synthetic-Flow', 'Synthetic-Source', 'Synthetic-Dual']
  for (const [i, id] of ids.entries()) {
    const projection = structuredClone(policy)
    if (i === 1) {
      projection.dataset = 'Second'
      Object.assign(projection.context, { venue: 'okx', tick_size: 0.05, lot_size: 0.1 })
      projection.reference.cooldown = 19
      projection.context.cap = 440
      projection.protection.pilot_bps = 48
    }
    writeFileSync(
      join(home, 'profiles', id + '.json'),
      JSON.stringify({
        ...baseProfile,
        rules: { ...baseProfile.rules, hedge: i === 2 },
        id,
        name: '信号与撮合 ' + i,
        components: {},
        projection,
      }),
    )
  }
  const core = 'Synthetic-Core'
  ids.push(core)
  writeFileSync(
    join(home, 'profiles', core + '.json'),
    JSON.stringify({ ...baseProfile, id: core, name: '普通条件策略' }),
  )
  writeFileSync(
    join(home, 'library.json'),
    JSON.stringify({ profiles: ids, datasets: ['Synthetic', 'Second'] }),
  )
}

test('精细分仓数据来源可独立聚合和排序，保留逐笔及十秒采样', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Flow"]').click()
  await page.locator('[data-strategy-step="1"]').click()
  const group = page.locator('#strategy-aggregate')
  await group.locator('summary').click()
  const price = group.locator('[data-channel=price]')
  const volume = group.locator('[data-channel=volume]')
  await expect(group.locator('small')).toContainText('逐笔行情')
  await price.getByLabel('信号价格多选方式').selectOption('priority')
  await price.locator('[value=gate]').click()
  await price.locator('[value=okx]').click()
  await price.getByRole('button', { name: '上移 OKX' }).click()
  await volume.locator('[value=binance]').click()
  await volume.locator('[value=gate]').click()
  await expect(group.locator('summary')).toContainText('信号价格 OKX → Gate · 成交量 Gate + 币安')
  const backfill = page.locator('#strategy-backfill')
  await backfill.locator('summary').click()
  await backfill.locator('[value=bitget]').click()
  const config = {
    price: { mode: 'priority', exchanges: ['okx', 'gate'] },
    volume: { mode: 'custom', exchanges: ['gate', 'binance'] },
  }
  await page.setViewportSize({ width: 375, height: 812 })
  await fits(page)
  await page.locator('[data-strategy-step="5"]').click()
  await expect(page.locator('#strategy-review')).toContainText('OKX → Gate')
  expect(await page.evaluate(() => readDraft())).toMatchObject({
    data_sources: config,
    backfill_exchanges: ['bitget'],
    projection: { context: { interval: 10, venue: 'gate' }, dataset: 'Synthetic' },
  })
  // Reopening a serialized profile must not sort priorities, lose the plan
  // when a projection is present, or leak the previous editor's defaults.
  await page.evaluate(() => {
    const copy = JSON.parse(JSON.stringify(readDraft()))
    copy.rules.indicator_library.push({
      id: 'position_total',
      name: '持仓量',
      expression: 'OI_AT(0)',
      pane: 'separate',
    })
    editProfile(copy)
  })
  await page.locator('[data-strategy-step="1"]').click()
  await expect(group.locator('summary')).toContainText('信号价格 OKX → Gate · 成交量 Gate + 币安')
  await group.locator('summary').click()
  await expect(price.getByLabel('信号价格多选方式')).toHaveValue('priority')
  await price.getByLabel('信号价格多选方式').selectOption('custom')
  await expect(price.locator('ol')).toBeHidden()
  await price.getByLabel('信号价格多选方式').selectOption('priority')
  await expect(price.locator('li').first()).toContainText('OKX')
  const oi = group.locator('[data-channel=open_interest]')
  await oi.getByLabel('持仓量多选方式').selectOption('priority')
  await oi.locator('[value=binance]').click()
  await oi.locator('[value=bitget]').click()
  await expect(group.locator('summary')).toContainText('持仓量 币安 → Bitget')
  const plan = { ...config, open_interest: { mode: 'priority', exchanges: ['binance', 'bitget'] } }
  expect(await page.evaluate(() => readDraft())).toMatchObject({
    data_sources: plan,
    backfill_exchanges: ['bitget'],
  })
  await oi.locator('[value=default]').click()
  await expect(group.locator('summary')).toContainText('持仓量 OKX → Gate')
  await expect(backfill.locator('summary')).toContainText('Bitget')
  await oi.locator('[value=binance]').click()
  await oi.locator('[value=bitget]').click()
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.locator('[data-strategy-step="5"]').click()
  const save = page.waitForResponse((r) => r.url().endsWith('/profiles/save'))
  await page.locator('#save-profile').click()
  const saved = await save
  expect(saved.ok(), await saved.text()).toBe(true)
  await expect(page.locator('#profile-message')).toContainText('已保存')
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Flow"]').click()
  await page.locator('[data-strategy-step="1"]').click()
  await expect(group.locator('summary')).toContainText('持仓量 币安 → Bitget')
  await page.locator('[data-strategy-step="5"]').click()
  await page.locator('#launch-mode').selectOption('paper')
  const preview = page.waitForResponse((r) => r.url().endsWith('/api/desk/runner/preview'))
  await page.locator('#activate-profile').click()
  const response = await preview
  expect(response.ok(), await response.text()).toBe(true)
  expect(await response.json()).toMatchObject({
    sample_seconds: 10,
    runtime: { matching: 'trades' },
    result: { data_sources: plan, realtime: true, signal_source: 'account' },
  })
  await expect(page.locator('#batch-signal')).toBeDisabled()
  await expect(page.locator('#batch-sample')).toHaveValue('10')
  await expect(page.locator('#batch-matching')).toHaveValue('trades')
  await expect(page.locator('#batch-evaluation option[value=trade]')).toBeEnabled()
  expect((await (await page.request.get(base + '/api/desk/runners')).json()).tasks).toEqual([])
  await page.locator('#batch-close').click()
  await page.route('**/api/desk/backtest', (route) =>
    route.continue({
      postData: JSON.stringify({ ...route.request().postDataJSON(), lookup_only: true }),
    }),
  )
  await page.locator('[data-strategy-step="5"]').click()
  const research = page.waitForRequest((req) => req.url().endsWith('/api/desk/backtest'))
  await page.locator('#strategy-backtest').click()
  await expect(page.locator('#profile')).toHaveValue('Synthetic-Flow')
  await expect(page.locator('#bt-sampling')).toHaveValue('10')
  await expect(page.locator('#bt-matching')).toHaveValue('trades')
  await expect(page.locator('#bt-aggregate summary')).toContainText('信号价格 OKX → Gate')
  expect((await research).postDataJSON()).toMatchObject({
    data_sources: plan,
    sample_seconds: 10,
    signal_source: 'gate',
    runtime: { matching: 'trades' },
  })
  expect(errors).toEqual([])
})

declare function editProfile(profile: unknown): void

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
  await expect(page.locator('#launch-mode-note')).toContainText('默认 10 秒采样')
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
  await expect(page.locator('#batch-sample')).toBeEnabled()
  await expect(page.locator('#batch-sample')).toHaveValue('10')
  await expect(page.locator('#batch-description')).toContainText('逐笔模拟成交')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  expect(detail.result).toMatchObject({ signal_source: 'account', signal_exchange: null })
  const signal = page.locator('#batch-signal')
  await expect(signal).toHaveValue('account')
  await shot(page, 'precision-launch')
  const amount = page.locator('.batch-target input[type=number]').first()
  await amount.fill('742')
  const change = async (id: string, value: string) => {
    const answer = page.waitForResponse((r) => r.url().endsWith('/api/desk/runner/preview'))
    await page.locator('#batch-' + id).selectOption(value)
    const result = await answer
    expect(result.ok(), await result.text()).toBe(true)
    await expect(amount).toHaveValue('742')
    return result.json()
  }
  expect(await change('signal', 'okx')).toMatchObject({ result: { signal_exchange: 'okx' } })
  expect(await change('sample', '1')).toMatchObject({ sample_seconds: 1 })
  for (const [value, rate] of [
    ['trade', 'trade'],
    ['200', '200ms'],
    ['close', 'close'],
    ['20', '20ms'],
  ]) {
    expect(await change('evaluation', value)).toMatchObject({
      sample_seconds: 1,
      runtime: { evaluation: rate, matching: 'trades' },
      result: { signal_exchange: 'okx' },
    })
  }
  expect(await change('matching', 'bars')).toMatchObject({
    sample_seconds: 1,
    runtime: { evaluation: '20ms', matching: 'bars' },
    result: { signal_exchange: 'okx' },
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.locator('#batch-submit')).toBeEnabled()
  expect(
    await page
      .locator('dialog[open]')
      .last()
      .evaluate((el) => el.scrollWidth <= el.clientWidth + 1),
  ).toBe(true)
  await shot(page, 'clock-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  const pinned = page.waitForResponse(
    (r) =>
      r.url().endsWith('/api/desk/runner/preview') &&
      r.request().postDataJSON().signal_source === 'strategy',
  )
  await signal.selectOption('strategy')
  expect((await (await pinned).json()).result).toMatchObject({
    signal_source: 'strategy',
    signal_exchange: 'gate',
  })
  await expect(page.locator('#batch-description')).toContainText('原始信号')
  await page.locator('#batch-strategy').selectOption('Synthetic-Dual')
  await expect(signal).toHaveValue('account')
  await expect(page.locator('#batch-description')).toContainText('双向共享预算')
  for (const env of ['demo', 'live']) {
    await page.locator('#batch-mode').selectOption(env)
    await expect(page.locator('#batch-description')).toContainText('交易所回执')
    await expect(page.locator('#batch-matching')).toHaveValue('exchange')
    await expect(page.locator('#batch-matching')).toBeDisabled()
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
  for (const change of [{ source: 'sample' }, { sample_seconds: 7 }, { symbol: 'BTC_USDT' }]) {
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
  const venues = ['gate', 'bitget', 'okx', 'binance']
  for (const exchange of venues.slice(1)) {
    const handle = await post('accounts/save', {
      exchange,
      environment: 'paper',
      label: '合成行情验证 ' + exchange,
    })
    expect(handle.ok()).toBeTruthy()
    const a = await handle.json()
    targets.push({ ...targets[0], account_id: a.id, revision: a.revision })
  }
  for (const position_mode of ['single', 'dual']) {
    for (const signal_source of ['account', 'strategy']) {
      const strategy_id = position_mode === 'dual' ? 'Synthetic-Dual' : 'Synthetic-Flow'
      const prepared = await post('runner/prepare', {
        direct: { ...direct, strategy_id, signal_source },
        targets,
      })
      const rows = await prepared.json()
      expect(prepared.ok(), JSON.stringify(rows)).toBe(true)
      expect(rows.map((r: { exchange: string }) => r.exchange).sort()).toEqual([...venues].sort())
      for (const { job_id, exchange } of rows) {
        const snapshot = await (await page.request.get(base + '/api/desk/job?id=' + job_id)).json()
        expect(snapshot).toMatchObject({
          exchange,
          profile_id: strategy_id,
          profile: {
            projection: { context: { venue: 'gate', cap: 1200 } },
            rules: { hedge: position_mode === 'dual' },
          },
          result: {
            position_mode,
            signal_source,
            signal_exchange: signal_source === 'account' ? exchange : 'gate',
            exchange_block: null,
            capital: 800,
            max_notional_usdt: 1080,
          },
        })
      }
    }
  }
  const configured = {
    ...direct,
    signal_source: 'bitget',
    sample_seconds: 5,
    runtime: { evaluation: 'trade', matching: 'bars' },
  }
  const frozen = await post('runner/prepare', { direct: configured, targets })
  expect(frozen.ok(), await frozen.text()).toBe(true)
  for (const item of await frozen.json()) {
    const stored = await (await page.request.get(base + '/api/desk/job?id=' + item.job_id)).json()
    expect(stored).toMatchObject({
      sample_seconds: 5,
      runtime: configured.runtime,
      exchange: item.exchange,
      result: { signal_exchange: 'bitget' },
      profile: { projection: { context: { interval: 10, venue: 'gate' } } },
    })
  }
  const repeat = await post('runner/preview', direct)
  expect((await repeat.json()).result).toMatchObject({ capital: 1000, max_notional_usdt: 1200 })
  await page.locator('[data-strategy-step="4"]').click()
  const mode = page.locator('#cmp-position')
  await expect(mode.locator('[data-mode="single"]')).toHaveAttribute('aria-pressed', 'true')
  await mode.locator('[data-mode="dual"]').click()
  expect(await page.evaluate(() => readDraft().rules.hedge)).toBe(true)
  await expect(mode.locator('[data-mode="dual"]')).toHaveAttribute('aria-pressed', 'true')
  await shot(page, 'precision-budget')
  await mode.locator('[data-mode="single"]').click()
  expect(await page.evaluate(() => readDraft().rules.hedge)).toBe(false)
  await page.locator('[data-strategy-step="1"]').click()
  const reuse = page.locator('#cmp-reuse')
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-library="saved"]').click()
  const copy = async (key: string) => {
    await reuse.locator('[data-component-key=stage]').selectOption(key)
    await chooseVariant(page, key === 'signalClock' ? '间隔 19 秒' : '上限 440 USDT')
    await reuse.getByRole('button', { name: '应用到草稿' }).click()
    await expect(reuse.locator('.cmp-reused')).toContainText('已应用到草稿')
    return page.evaluate(() => readDraft().projection)
  }
  const first = await copy('signalClock')
  expect(first).toMatchObject({
    dataset: 'Synthetic',
    context: { venue: 'gate', tick_size: 0.01, lot_size: 0.001 },
  })
  expect(first.reference.cooldown).toBe(19)
  expect(first.context.cap).toBe(1200)
  const second = await copy('matching')
  expect(second).toMatchObject({
    dataset: 'Synthetic',
    context: { venue: 'gate', tick_size: 0.01, lot_size: 0.001 },
  })
  expect(second.reference.cooldown).toBe(19)
  expect(second.context.cap).toBe(440)
  await reuse.getByRole('button', { name: '撤销应用' }).click()
  expect(await page.evaluate(() => readDraft().projection)).toEqual(first)
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Core"]').click()
  await page.locator('[data-strategy-step="1"]').click()
  const ordinary = await page.evaluate(() => readDraft())
  expect(ordinary.projection).toBeUndefined()
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-library="saved"]').click()
  const own = await copy('matching')
  expect(own.context.cap).toBe(440)
  expect(own).toMatchObject({
    dataset: 'Second',
    context: { venue: 'okx', tick_size: 0.05, lot_size: 0.1 },
  })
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
  rules: { groups: unknown; hedge: boolean }
  projection: { reference: { cooldown: number }; context: { cap: number } }
}

test('联动与分级保护可使用共享双向额度，固定分配保留原比例', async ({ page }) => {
  await connect(page)
  await page.goto(base + '/#strategies')
  await page.locator('#profile-list [data-profile-id="ETH-A1"]').click()
  await page.locator('#copy-profile').click()
  const id = await page.locator('#p-id').inputValue()
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('#cmp-position [data-mode="dual"]').click()
  await page.locator('[data-risk-tab=allocation]').click()
  await expect(page.locator('#stage-sharing')).toHaveValue('shared')
  await expect(page.locator('#stage-long-pct')).toBeHidden()
  await expect(page.locator('#stage-budget-note')).toContainText('剩余预算')
  await expect(page.locator('#stage-exit-method option[value=bands]')).toBeEnabled()
  await expect(page.locator('#module-field-entry option[value=adaptive]')).toBeEnabled()
  const save = async () => {
    const response = page.waitForResponse((r) => r.url().endsWith('/profiles/save'), { timeout: 12000 })
    await page.locator('#save-profile').click()
    const r = await response
    const updated = await r.json()
    expect(r.ok(), JSON.stringify(updated)).toBe(true)
    return [...updated.managed_profiles, ...updated.factor_profiles].find((p) => p.id === id)
  }
  const saved = await save()
  expect(saved.execution_modules.context.hedge).toBe(true)
  expect(saved.execution_modules.context.long_pct).toBeUndefined()
  const edit = async () => {
    await page.reload()
    await page.locator('#profile-list [data-profile-id="' + id + '"]').click()
    await page.locator('[data-strategy-step="4"]').click()
    await page.locator('[data-risk-tab=allocation]').click()
    await expect(page.locator('#stage-hedge')).toHaveValue('dual')
  }
  await edit()
  await page.locator('#stage-sharing').selectOption('split')
  await page.locator('#stage-long-pct').fill('36')
  await expect(page.locator('#stage-short-pct')).toHaveValue('64')
  const split = await save()
  expect(split.execution_modules.context.long_pct).toBe(36)
  await edit()
  await expect(page.locator('#stage-sharing')).toHaveValue('split')
  await expect(page.locator('#stage-long-pct')).toHaveValue('36')
})

test('公开行情页按报告的 OKX 原始归档回放 10 秒成交', async ({ page }) => {
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  await page.evaluate((id) => localStorage.setItem('qx.tape.' + id, 'public'), workspace)
  // The archive and job are real test fixtures. No public exchange is needed.
  await page.route('**/api/desk/**', (route) => {
    const req = route.request()
    const url = new URL(req.url())
    if (
      req.headers()['x-quant-tape'] === 'public' &&
      (/\/terminal\//.test(url.pathname) || url.pathname.endsWith('/symbols'))
    ) {
      return route.continue({ headers: { ...req.headers(), 'x-quant-tape': 'sample' } })
    }
    return route.continue()
  })
  await page.goto(
    base + '/research/#profile=Synthetic-Source&start=2024-01-01T00:00&end=2024-01-01T03:00&sample=10',
  )
  await expect(page.locator('#profile')).toHaveValue('Synthetic-Source')
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 25000 })
  await expect(page.locator('#ir-venue')).toHaveValue('okx')
  const seconds = page.locator('#ir-frames button[value="10s"]')
  await expect(seconds).toBeEnabled()
  const bars = page.waitForResponse(
    (r) =>
      r.url().includes('terminal/candles?') &&
      r.url().includes('interval=10s') &&
      /^[a-f0-9]{64}$/.test(r.request().headers()['x-quant-tape'] || ''),
  )
  await seconds.click()
  const snapshot = await (await bars).json()
  expect(snapshot).toMatchObject({ symbol: 'ETH_USDT', exchange: 'okx', interval: '10s', step: 10 })
  expect(snapshot.bars.length).toBeGreaterThan(0)
  await expect(seconds).toHaveAttribute('aria-pressed', 'true')
})

declare const QuantTerminal: { flow: (snapshot: unknown) => void }

test('运行阶段显示共享额度和独立的多空保护线', async ({ page }) => {
  await connect(page)
  await page.goto(base + '/#run')
  await expect(page.locator('#terminal-task-control')).toBeVisible()
  await page.locator('#run-node-execution').click()
  await page.evaluate(() =>
    QuantTerminal.flow({
      active: true,
      more: [],
      symbol: 'ETH_USDT',
      job: {
        direct: true,
        exchange: 'okx',
        sample_seconds: 10,
        result: { realtime: true, position_mode: 'dual', signal_exchange: 'gate' },
      },
      task: { state: 'running', feed_state: 'streaming', follow: true },
      activity: {
        legs: [
          { position: { lots: 4, avg: 100, stop: 92 } },
          { position: { lots: 2, avg: 100, stop: 108 } },
        ],
        view: { fills: 2, pending: 0 },
        requirements: {
          source: 'projection',
          price: 100,
          mark: 100,
          ts: 1704067200,
          signal_exchange: 'gate',
          shared_budget: { cap: 750, notional: 600, reserved_risk: 48 },
          matching: { fallbacks: 0 },
          allocations: [
            { side: 'long', lots: 4, planned: 6, stop: 92, pullback: 97, target: 104 },
            { side: 'short', lots: 2, planned: 3, stop: 108, pullback: 103, target: 96 },
          ],
        },
      },
    }),
  )
  const panel = page.locator('#run-stage-execution .qx-position-budget')
  await expect(panel).toBeVisible()
  await expect(panel.locator('meter')).toHaveJSProperty('value', 600)
  await expect(panel.locator('meter')).toHaveJSProperty('max', 750)
  await expect(panel).toContainText('150')
  await expect(panel.locator('[data-side=long]')).toContainText('持有 4 手')
  await expect(panel.locator('[data-side=long]')).toContainText('92')
  await expect(panel.locator('[data-side=short]')).toContainText('持有 2 手')
  await expect(panel.locator('[data-side=short]')).toContainText('108')
  await expect(page.locator('#run-stage-data .qx-stage')).toContainText('Gate')
  await expect(page.locator('#run-stage-data .qx-stage')).toContainText('OKX')
  if (process.env.QX_SHOTS) {
    await page.locator('#run-stage-execution').screenshot({
      path: join(process.env.QX_SHOTS, 'precision-positions.png'),
      animations: 'disabled',
    })
  }
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(panel.locator('.qx-position-card')).toHaveCount(2)
  expect(await panel.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
})

test('不同执行方式共用仓位表单并原样保留逐笔配置', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  await page.goto(base + '/#strategies')
  await page.reload()
  const edit = async (id: string) => {
    await page.locator('#profile-list [data-profile-id="' + id + '"]').click()
    await page.locator('[data-strategy-step="4"]').click()
    await page.locator('[data-risk-tab="size"]').click()
    for (const key of [
      'execution-family',
      'sizing-method',
      'stage-leverage',
      'contract-margin-mode',
      'cmp-position',
    ]) {
      await expect(page.locator('#sizing-settings #' + key)).toBeVisible()
    }
    await expect(page.locator('#cmp-limits [data-component-key=leverage]')).toHaveCount(0)
    await expect(page.locator('[data-rule-field=hedge]')).toHaveCount(0)
    await fits(page)
  }
  const snapshot = () => page.evaluate(() => readDraft())
  await edit('Synthetic-Core')
  const ordinary = await snapshot()
  const route = page.locator('#execution-family')
  await expect(route).toHaveValue('native')
  await shot(page, 'budget-basic')
  await page.locator('#cmp-position [data-mode=dual]').click()
  expect((await snapshot()).rules.hedge).toBe(true)
  await page.locator('#cmp-position [data-mode=single]').click()
  expect(await snapshot()).toEqual(ordinary)
  await route.selectOption('precise')
  await expect(route).toHaveValue('precise')
  await expect(page.locator('#cmp-limits')).toBeVisible()
  await route.selectOption('native')
  expect(await snapshot()).toEqual(ordinary)
  await page.reload()
  await edit('ETH-A1')
  await expect(route).toHaveValue('stage')
  await shot(page, 'budget-linked')
  await edit('Synthetic-Flow')
  await expect(route).toHaveValue('precise')
  await expect(page.locator('#cmp-limits')).toBeVisible()
  await expect(page.locator('#cmp-stage-size')).toBeVisible()
  const before = await snapshot()
  await route.selectOption('native')
  await expect(page.locator('#cmp-limits')).toHaveCount(0)
  await route.selectOption('precise')
  expect(await snapshot()).toEqual(before)
  for (const id of ['allocation', 'stop', 'take', 'exit', 'performance']) {
    await page.locator('[data-risk-tab="' + id + '"]').click()
    await expect(page.locator('#cmp-stage-' + id + ' .cmp-card').first()).toBeVisible()
  }
  await page.locator('[data-risk-tab="size"]').click()
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'budget-precise-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.locator('#contract-margin-mode').selectOption('crossed')
  await page.locator('#stage-leverage').fill('4')
  await page.locator('#cmp-position [data-mode=dual]').click()
  const updated = await snapshot()
  expect(updated).toEqual({
    ...before,
    margin_mode: 'crossed',
    rules: { ...before.rules, hedge: true, leverage: 4 },
    projection: { ...before.projection, context: { ...before.projection.context, leverage: 4 } },
  })
  await page.locator('[data-strategy-step="5"]').click()
  await expect(page.locator('#cmp-cost')).toBeVisible()
  await expect(page.locator('#cmp-cost')).toContainText('回测成本')
  const saved = page.waitForResponse((r) => r.url().endsWith('/profiles/save'))
  await page.locator('#save-profile').click()
  const response = await saved
  expect(response.ok(), await response.text().then((t) => t.slice(0, 220))).toBeTruthy()
  await page.reload()
  await edit('Synthetic-Flow')
  expect(await snapshot()).toEqual(updated)
  expect(errors).toEqual([])
})

test('标准模板无需其他策略，基础与精细撮合均能逐项预览、应用、校验及撤销', async ({ page }) => {
  test.setTimeout(180000)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  let requests = 0
  await page.route('**/api/desk/profiles/templates', async (route) => {
    requests++
    await route.abort()
  })
  const panel = page.locator('#cmp-reuse')
  const snap = () => page.evaluate(() => readDraft())
  for (const id of ['Synthetic-Core', 'Synthetic-Flow']) {
    await page.route('**/api/desk/profiles', async (route) => {
      const response = await route.fetch(),
        data = await response.json()
      data.factor_profiles = data.factor_profiles.filter((v: { id: string }) => v.id === id)
      data.profiles = []
      data.managed_profiles = []
      data.active = id
      await route.fulfill({ response, json: data })
    })
    await page.goto(base + '/#strategies')
    await page.reload()
    await page.locator('#profile-list [data-profile-id="' + id + '"]').click()
    await page.locator('[data-strategy-step="1"]').click()
    const before = await snap()
    await panel.locator('.cmp-open').click()
    await expect(panel.locator('[data-library=standard]')).toHaveAttribute('aria-pressed', 'true')
    await expect(panel).not.toContainText('来源策略')
    await expect(panel).not.toContainText('Synthetic-')
    await expect(panel.locator('[data-component-key=from]')).toHaveCount(0)
    const module = panel.locator('[data-component-key=stage]')
    const variant = panel.locator('[data-component-key=variant]')
    const stages = await module
      .locator('option')
      .evaluateAll((o) => o.map((e) => (e as HTMLOptionElement).value))
    expect(stages).toEqual(
      expect.arrayContaining(['direction', 'recovery', 'basis', 'rules', 'part-entry', 'part-clock']),
    )
    if (id === 'Synthetic-Flow')
      expect(stages).toEqual(expect.arrayContaining(['fineStop', 'fineTake', 'fineCosts']))
    await module.selectOption('direction')
    await chooseVariant(page, '每日更新')
    await panel.locator('.cmp-preview summary').click()
    await expect(panel.locator('.cmp-diff')).toBeVisible()
    await expect(panel.locator('.cmp-diff')).toContainText('每日更新')
    await expect(panel.locator('.cmp-diff')).toContainText('预热月数')
    await expect(panel.locator('.cmp-diff')).not.toContainText(/warmup_months|horizons_hours|penalty/)
    expect(await snap()).toEqual(before)
    await shot(page, 'module-templates')
    await page.setViewportSize({ width: 390, height: 844 })
    await fits(page)
    await shot(page, 'module-templates-mobile')
    await page.setViewportSize({ width: 1440, height: 960 })
    for (const stage of stages) {
      await module.selectOption(stage)
      const count = await variant.locator('option').count()
      for (let i = 0; i < count; i++) {
        await variant.selectOption({ index: i })
        const label = id + '/' + stage + '/' + i
        await panel.getByRole('button', { name: '应用到草稿' }).click()
        await expect(panel.locator('.cmp-reused'), label).toContainText('已应用到草稿')
        const normalized = await page
          .evaluate(async () => {
            const draft = readDraft()
            const value = await QuantDesk.read('profiles/normalize', draft)
            return RecipeLibrary.same(value, draft)
          })
          .catch((e) => {
            throw new Error(label + ' ' + e)
          })
        expect(normalized, label).toBe(true)
        await panel.getByRole('button', { name: '撤销应用' }).click()
        expect(await snap(), label).toEqual(before)
      }
    }
    await page.unroute('**/api/desk/profiles')
  }
  expect(requests).toBe(0)
  expect(errors).toEqual([])
})
declare const QuantDesk: { read(path: string, draft: unknown): Promise<unknown> }
declare const RecipeLibrary: { same(a: unknown, b: unknown): boolean }

test('可重建的短快照支持跨日回测，工作台、日历和提交范围一致', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  const home = learningRoot(workspace)
  const cut = (Math.floor(Date.now() / 86400000) - 2) * 86400
  source(home, true, cut)
  // The date picker needs only a provenance record. No public exchange
  // call or signal computation is part of this form/validation test.
  const root = join(home, 'datasets', 'Synthetic')
  const manifest = join(root, 'market.json')
  const m = JSON.parse(readFileSync(manifest, 'utf8'))
  const bytes = Buffer.from(JSON.stringify({ cut }))
  const name = 'price/' + cut + '.json'
  mkdirSync(join(root, 'price'))
  writeFileSync(join(root, name), bytes)
  m.files[name] = createHash('sha256').update(bytes).digest('hex')
  writeFileSync(manifest, JSON.stringify({ ...m, models: [cut], reference: 'BTC_USDT' }))
  writeFileSync(
    join(root, 'training.json'),
    JSON.stringify({
      version: 'public-price-v1',
      prepared: m.until,
      model: m.files[name].slice(0, 12),
      from: cut - 26 * 86400,
      cut,
      samples: 2400,
      calibration: 300,
    }),
  )
  await page.route('**/api/desk/backtest', (route) => {
    const body = route.request().postDataJSON()
    return route.continue({ postData: JSON.stringify({ ...body, lookup_only: true }) })
  })
  await page.goto(base + '/#strategies')
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Flow"]').click()
  await page.locator('[data-strategy-step="5"]').click()
  await page.locator('#strategy-backtest').click()
  await expect(page.locator('#profile')).toHaveValue('Synthetic-Flow')
  await expect(page.locator('#date-range')).toContainText('7 天')
  const start = page.locator('#start'),
    end = page.locator('#end')
  const day = (days: number) => new Date((cut - days * 86400) * 1000).toISOString().slice(0, 10)
  expect((await start.getAttribute('min'))! < day(30)).toBeTruthy()
  expect((await end.getAttribute('max'))! > day(0)).toBeTruthy()
  await page.locator('#bt-period').click()
  for (const days of [1, 7, 14, 30, 90, 180]) {
    await expect(page.locator('#bt-period-presets [data-days="' + days + '"]')).toBeEnabled()
  }
  const trial = (span: number) =>
    page.waitForResponse((r) => {
      if (!r.url().endsWith('/desk/backtest')) return false
      const b = r.request().postDataJSON()
      return (
        b.signal_source === 'gate' &&
        b.exchange === 'gate' &&
        Date.parse(b.end + 'Z') - Date.parse(b.start + 'Z') === span * 86400000
      )
    })
  const full = trial(30)
  await page.locator('#bt-period-presets [data-days="30"]').click()
  expect((await full).ok()).toBeTruthy()
  await expect(page.locator('#date-range')).toContainText('30 天')
  const custom = trial(11)
  await start.fill(day(16))
  await end.fill(day(5))
  expect((await custom).ok()).toBeTruthy()
  await expect(start).toHaveValue(day(16))
  await expect(end).toHaveValue(day(5))
  await expect(page.locator('#date-range')).toContainText('11 天')
  await page.locator('#start-clock').fill('09:15:20')
  await page.locator('#end-clock').fill('09:15:20')
  await page.locator('#bt-more').click()
  await expect(page.locator('#bt-signal')).toHaveValue('gate')
  await page.locator('#bt-signal').selectOption('okx')
  await expect(page.locator('#date-range')).toHaveAttribute('data-invalid', 'false')
  await expect(page.locator('#date-range')).toContainText('11 天')
  await expect(page.locator('#start-clock')).toHaveValue(/^09:15(:00)?$/)
  await expect(start).toHaveValue(day(16))
  await expect(end).toHaveValue(day(5))
  await page.locator('#bt-more').click()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.locator('#bt-period').click()
  await expect(page.locator('#bt-period-presets [data-days="30"]')).toBeEnabled()
  await fits(page)
  await shot(page, 'history-calendar-mobile')
  await page.locator('#bt-period').click()
  await page.setViewportSize({ width: 1440, height: 960 })
  // Even inside the seed interval, the default stays on public candles.
  await page.goto(base + '/#strategies')
  const exact = page.waitForResponse((r) => {
    if (!r.url().endsWith('/desk/backtest')) return false
    const b = r.request().postDataJSON()
    return b.strategy_id === 'Synthetic-Flow' && b.signal_source === 'gate' && !b.workspace_snapshot
  })
  await page.goto(
    base +
      '/research/#profile=Synthetic-Flow&start=' +
      day(0) +
      'T00:00&end=' +
      day(0) +
      'T03:00&sample=10',
  )
  expect((await exact).ok()).toBeTruthy()
  await expect(page.locator('#date-range')).toContainText('3 小时')
  await expect(page.locator('#bt-signal')).toHaveValue('gate')
  const pinned = page.waitForResponse((r) => {
    if (!r.url().endsWith('/desk/backtest')) return false
    const b = r.request().postDataJSON()
    return b.workspace_snapshot === true && !b.signal_source
  })
  await page.locator('#bt-more').click()
  await page.locator('#bt-signal').selectOption('workspace')
  expect((await pinned).ok()).toBeTruthy()
  await expect(start).toHaveAttribute('min', day(0))
  await page.locator('#bt-more').click()
  await page.locator('#profile').selectOption('Synthetic-Source')
  await expect(start).toHaveAttribute('min', day(0))
  await expect(end).toHaveAttribute('max', day(0))
  await page.locator('#bt-period').click()
  await expect(page.locator('#bt-period-presets [data-days="7"]')).toBeDisabled()
  expect(errors).toEqual([])
})

test('普通策略在更多设置独立选择逐笔归档、采样、评估和撮合并还原报告', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.stack || e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  await page.goto(
    base + '/research/#profile=Synthetic-Core&start=2024-01-01T00:00&end=2024-01-01T03:00&sample=10',
  )
  await expect(page.locator('#profile')).toHaveValue('Synthetic-Core')
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 25000 })
  await page.locator('#bt-more').click()
  const origin = page.locator('#bt-signal')
  await expect(origin).toBeEnabled()
  await expect(page.locator('#bt-origin')).toContainText('K 线估算')
  await expect(origin.locator('option')).toHaveCount(7)
  const run = page.waitForResponse((r) => {
    if (!r.url().endsWith('/desk/backtest')) return false
    const b = r.request().postDataJSON()
    return (
      !b.lookup_only &&
      b.trade_archive === 'Second' &&
      b.runtime?.evaluation === '20ms' &&
      b.runtime?.matching === 'trades'
    )
  })
  await origin.selectOption('ticks:Second')
  await page.locator('#bt-sampling').selectOption('5')
  await page.locator('#bt-evaluation').selectOption('20')
  await page.locator('#bt-matching').selectOption('trades')
  const response = await run
  expect(response.ok(), await response.text()).toBe(true)
  const job = await response.json()
  expect(response.request().postDataJSON()).toMatchObject({
    exchange: 'okx',
    sample_seconds: 5,
    trade_archive: 'Second',
  })
  expect(job.public_history).toBe(false)
  expect(job.playback).toMatchObject({
    requested_seconds: 5,
    covered_windows: 1080,
    total_windows: 1080,
    estimated: false,
  })
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 30000 })
  await expect(page.locator('#ir-venue')).toHaveValue('okx')
  await expect(page.locator('#bt-origin')).toContainText('逐笔覆盖')
  await shot(page, 'research-clock')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'research-clock-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.goto(base + '/#strategies')
  await page.goto(base + '/research/#job=' + job.id)
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 25000 })
  await expect(origin).toHaveValue('ticks:Second')
  await expect(page.locator('#bt-sampling')).toHaveValue('5')
  await expect(page.locator('#bt-evaluation')).toHaveValue('20')
  await expect(page.locator('#bt-matching')).toHaveValue('trades')
  await expect(page.locator('.bt-resolution')).toContainText('100.00%')
  await expect(page.locator('.bt-resolution')).toContainText('20 毫秒')
  await page.locator('#bt-more').click()
  await expect(origin).toBeVisible()
  const estimated = page.waitForResponse((r) => {
    if (!r.url().endsWith('/desk/backtest')) return false
    const b = r.request().postDataJSON()
    return (
      !b.lookup_only && !b.trade_archive && b.sample_seconds === 5 && b.runtime?.evaluation === '20ms'
    )
  })
  await origin.selectOption('sample')
  const res = await estimated
  expect(res.ok(), await res.text()).toBe(true)
  expect((await res.json()).playback).toMatchObject({
    estimated: true,
    requested_seconds: 5,
    effective_seconds: 10,
    covered_windows: 0,
  })
  await expect(page.locator('.bt-resolution')).toContainText('K 线估算', { timeout: 25000 })
  await expect(page.locator('.bt-resolution')).toContainText('请求 5 秒 · 实际 10 秒')
  await expect(page.locator('.bt-resolution')).toContainText('收盘评估')
  await expect(page.locator('#bt-sampling')).toHaveValue('5')
  await expect(page.locator('#bt-evaluation')).toHaveValue('20')
  expect(errors).toEqual([])
})

test('校准策略能定位多年前的历史多空，账本没有下单也能开关图层', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace), false)
  await page.evaluate((id) => localStorage.setItem('qx.tape.' + id, 'public'), workspace)
  const path = join(learningRoot(workspace), 'profiles', 'Synthetic-Flow.json')
  const profile = JSON.parse(readFileSync(path, 'utf8'))
  profile.rules.indicator_library.push({
    id: 'range',
    name: '波幅',
    expression: 'ATR(14)',
    pane: 'price',
  })
  writeFileSync(path, JSON.stringify(profile))
  // The first view has no public observations past January 2024.
  // Keep the real signal API and substitute only the chart candles.
  let publicEnd = 0
  await page.route('**/api/desk/**', async (route) => {
    const req = route.request(),
      url = new URL(req.url())
    if (req.headers()['x-quant-tape'] !== 'public') return route.continue()
    if (url.pathname.endsWith('/terminal/candles')) {
      const interval = url.searchParams.get('interval') || '5m'
      const step = (
        { '1m': 60, '5m': 300, '15m': 900, '30m': 1800, '1h': 3600, '4h': 14400, '1d': 86400 } as Record<
          string,
          number
        >
      )[interval]
      const end =
        Number(url.searchParams.get('before')) ||
        publicEnd ||
        Math.floor(Date.now() / 1000 / step) * step
      const bars = Array.from({ length: 360 }, (_, i) => ({
        ts: end - (360 - i) * step,
        open: 100,
        high: 101,
        low: 99,
        close: 100.2,
        volume: 1,
      }))
      return route.fulfill({
        json: {
          symbol: 'ETH_USDT',
          interval,
          step,
          source: 'public',
          network: 'mainnet',
          exchange: 'gate',
          bars,
          has_more: true,
          forming: false,
          stale: false,
        },
      })
    }
    if (url.pathname.endsWith('/terminal/signals') && req.postDataJSON().profile?.projection) {
      return route.continue()
    }
    if (url.pathname.includes('/terminal/') || url.pathname.endsWith('/symbols')) {
      return route.continue({ headers: { ...req.headers(), 'x-quant-tape': 'sample' } })
    }
    return route.continue()
  })
  await page.goto(
    base + '/research/#profile=Synthetic-Flow&start=2024-01-01T00:00&end=2024-01-01T03:00&sample=10',
  )
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 25000 })
  await page.goto(base + '/#run')
  const chart = page.locator('#terminal-chart')
  const settings = page.getByRole('button', { name: 'K 线设置', exact: true })
  await settings.click()
  const selector = page.locator('#tc-strategy-source')
  await selector.selectOption('Synthetic-Flow')
  const jump = page.locator('.tc-history-options .tc-direction-jump')
  await expect(jump).toBeVisible()
  await expect(jump).toContainText('2024/')
  await expect(page.locator('.tc-history-options')).toContainText('此区间无信号数据')
  const past = page.waitForResponse(
    (r) =>
      r.url().endsWith('/terminal/signals') &&
      r.request().postDataJSON().start <= 1704067200 &&
      r.request().postDataJSON().end > 1704067200,
  )
  await jump.click()
  const records = await (await past).json()
  expect(records.projection).toBe(true)
  expect(records.chart_version).toBe(2)
  expect(records.sample_seconds).toBe(10)
  expect(records.rows.length).toBeGreaterThan(1)
  const marker = chart.locator('.tc-trade-marker[aria-label*="历史多"]')
  await expect(marker.first()).toBeVisible()
  await expect(marker.first()).toHaveAttribute('aria-label', /校准后.*非实际成交/)
  await expect(chart.locator('[data-kind=fill]')).toHaveCount(0)
  await expect(marker.first()).toHaveAttribute('aria-label', /2024\//)
  await expect(chart.locator('.tc-marker-legend')).toContainText('Synthetic-Flow')
  await expect(page.locator('.tc-layer-item .is-off-scale').filter({ hasText: '波幅' })).toBeVisible()
  await expect(page.locator('.tc-layer-item .is-off-scale').filter({ hasText: '收盘' })).toHaveCount(0)
  await marker.first().press('Enter')
  const summary = page.locator('#tc-decision .tc-decision-summary')
  await expect(summary).toContainText('行情重算')
  await expect(summary).not.toContainText('指标推算')
  const dragBar = page.locator('#tc-decision .chart-float-grip')
  await expect(dragBar).toBeVisible()
  const markerGrip = (await dragBar.boundingBox())!
  const mx = markerGrip.x + markerGrip.width / 2,
    my = markerGrip.y + markerGrip.height / 2
  await page.mouse.move(mx, my)
  await page.mouse.down()
  await page.mouse.move(mx + (mx > 600 ? -80 : 80), my + 20, { steps: 5 })
  await page.mouse.up()
  await expect(page.locator('#tc-decision')).toHaveAttribute('data-moved', 'true')
  expect(Math.abs((await dragBar.boundingBox())!.x - markerGrip.x)).toBeGreaterThan(35)
  await summary.click()
  await expect(page.locator('#tc-decision')).toHaveAttribute('data-view', 'detail')
  await shot(page, 'movable-signal')
  await page.keyboard.press('Escape')
  await shot(page, 'calibrated-history')
  await settings.click()
  const layer = page.getByRole('switch', { name: /历史多空/ })
  await layer.uncheck()
  await expect(marker).toHaveCount(0)
  await layer.check()
  await expect(marker.first()).toBeVisible()
  await selector.selectOption('Synthetic-Source')
  await expect(marker).toHaveCount(0)
  await expect(jump).toBeHidden()
  await selector.selectOption('')
  await page.keyboard.press('Escape')
  // A historical fixture cannot be selected as a running strategy.
  // Enable its real-time capability and keep this second viewport inside
  // the fixture, so the worker never needs a public network request.
  const marketPath = join(learningRoot(workspace), 'datasets', 'Synthetic', 'market.json')
  const market = JSON.parse(readFileSync(marketPath, 'utf8'))
  publicEnd = market.until
  market.refresh = { trade_volume: 0.01, source_volume: 1 }
  writeFileSync(marketPath, JSON.stringify(market))
  await page.reload()
  await page.getByRole('combobox', { name: '切换策略' }).selectOption('Synthetic-Flow')
  await settings.click()
  await expect(selector).toHaveValue('')
  await expect(jump).toBeVisible()
  await jump.click()
  await expect(marker.first()).toBeVisible()
  await expect(chart.locator('[data-kind=fill]')).toHaveCount(0)
  expect(errors).toEqual([])
})

test('预览 K 线冷启动自动生成历史多空，补内部缺口并在后台完成后替换候选', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  const end = Math.floor((Date.now() / 1000 - 20) / 300) * 300
  source(learningRoot(workspace), false, end - 10800)
  const fixture = join(learningRoot(workspace), 'profiles', 'Synthetic-Flow.json')
  const profile = JSON.parse(readFileSync(fixture, 'utf8'))
  profile.rules.warmup = 310
  // A stored float can come back from JSON.stringify as a whole number.
  // The chart must still enqueue a cold build for this saved profile.
  const stored = JSON.stringify(profile).replace('"price_buffer_bps":0,', '"price_buffer_bps":0.0,')
  expect(stored).toContain('"price_buffer_bps":0.0,')
  writeFileSync(fixture, stored)
  let warmed = false
  await page.evaluate((id) => localStorage.setItem('qx.tape.' + id, 'public'), workspace)
  const missing = end - 6 * 300
  let repairs = 0,
    raw = 0
  const reads: Array<[number, number]> = []
  await page.route('**/api/desk/**', async (route) => {
    const req = route.request(),
      url = new URL(req.url())
    if (req.headers()['x-quant-tape'] !== 'public') return route.continue()
    if (url.pathname.endsWith('/terminal/candles')) {
      const interval = url.searchParams.get('interval') || '5m'
      const step = (
        { '1m': 60, '5m': 300, '15m': 900, '30m': 1800, '1h': 3600, '4h': 14400, '1d': 86400 } as Record<
          string,
          number
        >
      )[interval]
      const before = Number(url.searchParams.get('before'))
      const through = before || Math.floor(end / step) * step
      if (before === missing + 300) repairs++
      // Limit ordinary chart pagination to one page. The strategy's
      // invisible warm-up must then be requested at its own resolution.
      const empty = before > 0 && before <= end - 360 * step && !url.searchParams.has('start')
      const bars = Array.from({ length: empty ? 0 : 360 }, (_, i) => ({
        ts: through - (360 - i) * step,
        open: 100,
        high: 101,
        low: 99,
        close: 100.2,
        volume: 1,
      })).filter((b) => !!before || b.ts !== missing)
      return route.fulfill({
        json: {
          symbol: 'ETH_USDT',
          interval,
          step,
          source: 'public',
          network: 'mainnet',
          exchange: 'gate',
          bars,
          has_more: !empty,
          forming: false,
          stale: false,
          as_of: end,
        },
      })
    }
    if (url.pathname.endsWith('/terminal/signals') || url.pathname.endsWith('/terminal/candidates')) {
      const body = req.postDataJSON()
      if (body.profile.id === 'Synthetic-Flow') {
        if (body.visible) reads.push(body.visible)
        else if (body.bars) {
          raw++
          const prior = body.warmup
          if (prior?.length === 310 && prior.at(-1).ts + 300 === body.bars[0].ts) warmed = true
        }
        return route.continue()
      }
    }
    if (url.pathname.includes('/terminal/') || url.pathname.endsWith('/symbols'))
      return route.continue({ headers: { ...req.headers(), 'x-quant-tape': 'sample' } })
    return route.continue()
  })
  await page.goto(base + '/#run')
  const chart = page.locator('#terminal-chart')
  await page.locator('.tc-frames [data-frame="5m"]:visible').first().click()
  await page.getByRole('button', { name: 'K 线设置', exact: true }).click()
  await page.locator('#tc-strategy-source').selectOption('Synthetic-Flow')
  await page.keyboard.press('Escape')
  await expect.poll(() => repairs).toBe(1)
  const confirmed = chart.locator('.tc-trade-marker[aria-label*="行情重算"]')
  await expect(confirmed.first()).toBeVisible({ timeout: 18000 })
  expect(reads.length).toBeGreaterThanOrEqual(2)
  expect(reads.some(([a, b]) => a < end && b >= end)).toBe(true)
  expect(raw).toBeGreaterThan(0)
  expect(warmed).toBe(true)
  const candidates = chart.locator('.tc-trade-marker[data-kind="preview"]')
  await expect(candidates.first()).toBeVisible()
  await expect(candidates.first()).toHaveAttribute('aria-label', /K 线预览多.*非实际成交/s)
  await expect(candidates.first()).toHaveCSS('background-image', /repeating-linear-gradient/)
  await expect(confirmed.first()).toHaveAttribute('aria-label', /非实际成交/)
  await expect(chart.locator('[data-kind="fill"]')).toHaveCount(0)
  await shot(page, 'cold-chart-directions')
  await page.getByRole('button', { name: 'K 线设置', exact: true }).click()
  await page.getByRole('switch', { name: 'K 线候选预览' }).uncheck()
  await expect(candidates).toHaveCount(0)
  await expect(confirmed.first()).toBeAttached()
  await page.getByRole('switch', { name: /历史多空/ }).uncheck()
  await expect(confirmed).toHaveCount(0)
  expect(repairs).toBe(1)
  expect(errors).toEqual([])
})

declare function isComputedChart(page: unknown, exchange: string): boolean

test('历史多空仅接受当前行情重算结果，拒绝旧页与其他交易所', async ({ page }) => {
  await page.goto(base)
  const accepted = await page.evaluate(() => {
    const data = {
      projection: true,
      chart_version: 2,
      exchange: 'gate',
      signal_version: 'current',
      rows: [{ ts: 910, pulse: 900, price: 2100, side: 1 }],
      coverage: [[600, 1200]],
      chart: { rows: [], coverage: [], estimated: [] },
    }
    return [
      data,
      { ...data, chart_version: undefined },
      { ...data, chart_version: 1 },
      { ...data, chart: undefined },
      { ...data, exchange: 'okx' },
      { ...data, signal_version: '' },
    ].map((p) => isComputedChart(p, 'gate'))
  })
  expect(accepted).toEqual([true, false, false, false, false, false])
})

declare function projectionSamples(page: unknown, start: number, end: number, samples: Set<number>): void

test('历史多空图例只统计可见区间实际采用的行情精度', async ({ page }) => {
  await page.goto(base)
  const periods = await page.evaluate(() => {
    const profile = {
      sample_seconds: 10,
      coverage: [[600, 1200]],
      chart: {
        estimated: [
          { start: 1200, end: 1800, seconds: 60 },
          { start: 1800, end: 2400, seconds: 300 },
        ],
      },
    }
    return [
      [0, 600],
      [600, 1200],
      [1200, 1800],
      [1800, 2400],
      [1190, 1810],
    ].map(([a, b]) => {
      const samples = new Set<number>()
      projectionSamples(profile, a, b, samples)
      return [...samples].sort((x, y) => x - y)
    })
  })
  expect(periods).toEqual([[], [10], [60], [300], [10, 60, 300]])
})

test('精细分仓源码与动作公式往返，缺数据可保存而回测须匹配归档', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('dialog', (d) => void d.accept())
  await connect(page)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  source(learningRoot(workspace))
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Flow"]').click()
  await page.locator('#script-profile').click()
  const code = page.locator('#script-code'),
    status = page.locator('#script-message')
  await expect(status).toContainText('编译通过')
  const initial = await code.inputValue()
  expect(initial).toContain('module projection.entry_rules = []')
  const text = initial
    .replace(
      'module projection.entry_rules = []',
      'on entry "first_rule" when side > 0 => pilot_lots = 2',
    )
    .replace('module projection.dataset = "Synthetic"', 'module projection.dataset = "Detached"')
  expect(text).toContain('"Detached"')
  await code.fill(text)
  await page.locator('#script-compile').click()
  await expect(status).toContainText('编译通过')
  await page.locator('#script-apply').click()
  await expect(page.locator('#script-dialog')).toBeHidden()
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('[data-risk-tab=size]').click()
  const panel = page.locator('#cmp-limits')
  const rule = panel.locator('.cmp-rule').first()
  if (!(await rule.isVisible())) await panel.locator('.cmp-open').click()
  if (!(await rule.locator('.cmp-write').isVisible())) await rule.locator('summary').click()
  await rule.getByRole('button', { name: '改用公式' }).click()
  const pilot = rule.locator('[data-component-key=pilot_lots]')
  await expect(pilot).toHaveValue('2')
  const formula = 'MAX(1,FLOOR(order.principal / order.factor / 10))'
  await pilot.fill(formula)
  await page.locator('#save-profile').click()
  await expect(page.locator('#save-profile')).toBeDisabled()
  const rows = await (await page.request.get(base + '/api/desk/profiles')).json()
  const p = rows.factor_profiles.find((r: { id: string }) => r.id === 'Synthetic-Flow')
  expect(p.projection.entry_rules[0].compute.pilot_lots).toBe(formula)
  expect(p.projection.entry_rules[0].set?.pilot_lots).toBeUndefined()
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Synthetic-Flow"]').click()
  await page.locator('#script-profile').click()
  await expect(status).toContainText('编译通过')
  expect(await code.inputValue()).toContain('pilot_lots := ' + formula)
  await page.keyboard.press('Escape')
  await expect(page.locator('#script-dialog')).toBeHidden()
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('[data-risk-tab=size]').click()
  if (!(await rule.isVisible())) await panel.locator('.cmp-open').click()
  if (!(await rule.locator('.cmp-write').isVisible())) await rule.locator('summary').click()
  await expect(pilot).toHaveValue(formula)
  await rule.getByRole('button', { name: '改用数值' }).click()
  await pilot.fill('3')
  await expect(page.locator('#factor-replay-note')).toContainText('请在数据输入')
  expect(errors).toEqual([])
})
