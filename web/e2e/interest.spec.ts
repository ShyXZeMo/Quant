import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { resolve } from 'node:path'
import { base, headers, connect, submitJob, marketCache, startWorkspace, fits } from './harness'

startWorkspace()

test('native jobs retain large open interest arrays without a browser import page', async ({ page }) => {
  const job = JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8'))
  job.strategy.indicators.push({ id: 'open_qty', name: '合约持仓量', expression: 'OI_AT(0)' })
  job.data.open_interest = Array.from({ length: 20000 }, (_, i) => ({
    ts: 1704067500 - (19999 - i) * 300,
    value: 40000 + i * 0.0625,
  }))
  await connect(page)
  const id = await submitJob(page, job)
  const result = await page.request.get(base + '/api/jobs/' + id + '/files/job.json')
  expect(JSON.stringify((await result.json()).data.open_interest)).toEqual(
    JSON.stringify(job.data.open_interest),
  )
})

for (const symbol of ['BTC_USDT', 'ETH_USDT']) {
  test('saved ' + symbol + ' uses only verified Binance daily data in the studio', async ({ page }) => {
    const errors: string[] = []
    page.on('pageerror', (e) => errors.push(e.message))
    await connect(page)
    const me = await (await page.request.get(base + '/api/me')).json()
    execFileSync(
      process.env.QX_PYTHON || 'python',
      [resolve('e2e/daily_fixture.py'), marketCache(me.workspace), symbol],
      { windowsHide: true },
    )
    const minute = symbol === 'ETH_USDT'
    const source = [
      'qxs 1',
      'strategy DAILY "日档测试"',
      'symbol ' + symbol,
      'period 15m',
      'set leverage = 20',
      'set warmup = 48',
      'set timing = close',
      'use oi_qty',
      ...(minute ? ['plot protective_line "止损线" = 2998'] : []),
      'long = oi_qty > 0 && TIME == ' + Date.UTC(2025, 1, 10, 0, 15) / 1000,
      'short = oi_qty < 0',
      'set replay.capital_usdt = 3000',
      'set replay.start_month = 202502',
      'set replay.end_month = 202502',
    ].join('\n')
    const compile = await page.request.post(base + '/api/desk/profiles/compile', {
      headers,
      data: { source },
    })
    expect(compile.ok(), await compile.text()).toBeTruthy()
    const { profile } = await compile.json()
    const before = await (await page.request.get(base + '/api/desk/profiles')).json()
    const save = await page.request.post(base + '/api/desk/profiles/save', {
      headers,
      data: { profile, revision: before.revision, create_only: true },
    })
    expect(save.ok(), await save.text()).toBeTruthy()
    const { revision } = await save.json()
    await page.goto(base + '/#strategies/DAILY')
    await expect(page.locator('#daily-open')).toBeEnabled()
    await page.locator('#daily-open').click()
    await expect(page.locator('#daily-strategy')).toContainText(symbol)
    await expect(page.locator('#daily-source')).toContainText('合约持仓量')
    await expect(page.locator('#daily-capital')).toHaveValue('3000')
    await expect(page.locator('#daily-start')).toHaveValue('2025-02-01T00:00')
    await page.locator('#daily-close').click()
    await page.locator('[data-strategy-step="5"]').click()
    await expect(page.locator('#history-capital')).toHaveValue('3000')
    await page.locator('#strategy-backtest').click()
    await expect(page.locator('#daily-dialog')).toBeVisible()
    await expect(page.locator('#daily-capital')).toHaveValue('3000')
    await page.locator('#daily-start').fill('2025-02-10T08:00')
    await page.locator('#daily-end').fill('2025-02-11T08:00')
    if (symbol === 'ETH_USDT') await page.setViewportSize({ width: 370, height: 780 })
    await fits(page)
    const task = page.waitForResponse((r) => r.url().endsWith('/api/desk/backtest'))
    await page.locator('#daily-submit').click()
    const response = await task
    expect(response.ok(), await response.text()).toBeTruthy()
    expect(response.request().headers()['x-quant-tape']).toBe('public')
    expect(response.request().postDataJSON()).toMatchObject({
      revision,
      symbol,
      strategy_id: 'DAILY',
      exchange: 'binance',
      require_daily: true,
      start: '2025-02-10T00:00',
      end: '2025-02-11T00:00',
      sample_seconds: minute ? 60 : 300,
      research_settings: { initial_usdt: 3000, leverage: 20 },
    })
    const job = await response.json()
    expect(job.source).toBe('binance-daily')
    for (const [path, tape] of [
      ['backtest', 'sample'],
      ['follow', 'public'],
    ]) {
      const rejected = await page.request.post(base + '/api/desk/' + path, {
        headers: { ...headers, 'X-Quant-Tape': tape },
        data: response.request().postDataJSON(),
      })
      expect(rejected.status()).toBe(422)
      expect((await rejected.json()).error).toContain('日档')
    }
    await expect(page.locator('#daily-status')).toContainText('回测完成', { timeout: 30000 })
    await expect(page.locator('#qx-source-name')).toHaveText('示例行情')
    await expect(page.locator('#daily-report')).toHaveAttribute(
      'href',
      base + '/research/#job=' + job.id,
    )
    const record = await (await page.request.get(base + '/api/desk/job?id=' + job.id)).json()
    expect(record.result.replacements).toEqual([])
    expect(record.result.notes.join(' ')).toContain('metrics')
    const snapshot = await (
      await page.request.get(base + '/api/jobs/' + job.id + '/files/job.json')
    ).json()
    expect(snapshot.data.open_interest.at(-1)).toMatchObject({
      ts: Date.UTC(2025, 1, 11) / 1000,
      value: 3000,
    })
    expect(snapshot.data.trade_from).toBe(Date.UTC(2025, 1, 10) / 1000)
    if (minute) {
      await page.locator('#daily-review').click()
      await expect(page.locator('#entry-factor')).toHaveValue('protective_line')
      await page.locator('#entry-run').click()
      await expect(page.locator('#entry-state')).toContainText('1 次入场 · 止盈 0 · 止损 1')
      await expect(page.locator('#entry-review tbody td').nth(4)).toHaveText('3000.01')
      await expect(page.locator('#entry-review tbody td').nth(11)).toHaveText('2997.99')
      await fits(page)
      const download = page.waitForEvent('download')
      await page.locator('#entry-csv').click()
      const path = await (await download).path()
      expect(readFileSync(path, 'utf8')).toContain('2025-02-10 08:15')
      await page.locator('#entry-slip').fill('0')
      await expect(page.locator('#entry-csv')).toBeHidden()
      await page.locator('#entry-run').click()
      await expect(page.locator('#entry-review tbody td').nth(4)).toHaveText('3000')
      await page.locator('#entry-close').click()
    } else await expect(page.locator('#daily-review')).toBeHidden()
    await page.locator('#daily-report').click()
    await expect(page.locator('#status')).toHaveText('已完成')
    if (minute) {
      await page.locator('#order-review').click()
      await expect(page.locator('#entry-factor')).toHaveValue('protective_line')
      await page.locator('#entry-run').click()
      await expect(page.locator('#entry-state')).toContainText('1 次入场')
      await page.locator('#entry-close').click()
    }
    expect((await (await page.request.get(base + '/api/desk/jobs')).json()).research_jobs).toHaveLength(
      1,
    )
    expect((await (await page.request.get(base + '/api/desk/follows')).json()).follows).toEqual([])
    expect(errors).toEqual([])
  })
}
