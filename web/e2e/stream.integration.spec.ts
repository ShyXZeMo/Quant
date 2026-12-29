import { expect, test } from '@playwright/test'
import { base, fits, connect, headers, shot, startWorkspace } from './harness'

startWorkspace()
test('离线长回测从运行图表切回正式报告', async ({ page }) => {
  test.setTimeout(180_000)
  const errors: string[] = []
  const offsets: number[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('response', (r) => {
    if (r.url().includes('/job/timeline?')) offsets.push(+new URL(r.url()).searchParams.get('after')!)
    if (r.status() >= 500) errors.push(r.url())
  })
  await page.setViewportSize({ width: 1440, height: 950 })
  await connect(page)
  const revision = (await (await page.request.get(base + '/api/desk/profiles')).json()).revision
  const submit = await page.request.post(base + '/api/desk/backtest', {
    headers: { ...headers, 'X-Quant-Tape': 'sample' },
    data: {
      strategy_id: 'UT-A1',
      revision,
      exchange: 'gate',
      symbol: 'ETH_USDT',
      start: '2026-01-01T00:00',
      end: '2026-12-01T00:00',
      sample_seconds: 60,
      research_settings: { initial_usdt: 3000 },
    },
  })
  expect(submit.ok(), await submit.text()).toBeTruthy()
  const job = await submit.json()
  await page.goto(base + '/research/#job=' + job.id)
  const replay = page.locator('#view-replay')
  const list = page.locator('#order-list .order-row')
  const done = page.locator('#status')
  await expect(replay).toHaveClass(/ir-preview/, { timeout: 90000 })
  await expect(list.nth(5)).toBeVisible({ timeout: 30000 })
  await expect.poll(() => offsets.some((x) => x > 0), { timeout: 15000 }).toBeTruthy()
  await expect(page.locator('#ir-live')).toHaveText('暂停跟随')
  await fits(page)
  await shot(page, 'integration')
  const wide = page.locator('#ir-frames button[value="4h"]')
  await wide.click()
  await expect(wide).toHaveAttribute('aria-pressed', 'true')
  await page.locator('#ir-frames button[value="30m"]').click()
  await list.nth(1).click()
  await expect(page.locator('#order-detail')).toBeVisible()
  await expect(page.locator('#ir-live')).toHaveText('跟随回测')
  await shot(page, 'integration-focus')
  await page.locator('#ir-live').click()
  await expect(done).toHaveText('已完成', { timeout: 120000 })
  await expect(replay).not.toHaveClass(/ir-preview/)
  await expect(wide).toBeHidden()
  await expect(page.locator('#report-tabs')).toBeVisible()
  const final = await (await page.request.get(base + '/api/desk/job?id=' + job.id)).json()
  const matches = final.result.order_fills.length
  expect(matches).toBeGreaterThan(10)
  await shot(page, 'integration-final')
  console.log('Received', offsets.length, 'updates and', matches, 'final receipts')
  expect(errors).toEqual([])
})
