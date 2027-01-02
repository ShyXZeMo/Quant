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
  // Load the viewer before starting the worker. Otherwise a fast local run
  // can finish during navigation, before the first progress poll is possible.
  await page.goto(base + '/research/#records')
  await expect(page.locator('#history-count')).toContainText('已显示')
  const revision = (await (await page.request.get(base + '/api/desk/profiles')).json()).revision
  const submit = await page.request.post(base + '/api/desk/backtest', {
    headers: { ...headers, 'X-Quant-Tape': 'sample' },
    data: {
      strategy_id: 'UT-A1',
      revision,
      exchange: 'gate',
      symbol: 'ETH_USDT',
      start: '2026-06-01T00:00',
      end: '2026-12-01T00:00',
      // Give the viewer multiple real chunks even on a release build, while
      // keeping the display grid fine enough to exercise 30m and 4h.
      sample_seconds: 10,
      research_settings: { initial_usdt: 3000 },
    },
  })
  expect(submit.ok(), await submit.text()).toBeTruthy()
  const job = await submit.json()
  // The worker may finish while the order panel is being exercised. Once
  // incremental receipts are visible, hold the next poll until the UI checks
  // finish. All progress and the final report come from the real server.
  const endpoint = '**/api/desk/job?id=' + job.id
  let resume!: () => void
  const ready = new Promise<void>((resolve) => {
    resume = resolve
  })
  let holding = false
  await page.route(endpoint, async (route) => {
    if (
      !holding &&
      offsets.some((x) => x > 0) &&
      (await page.locator('#order-list .order-row').count()) >= 6
    ) {
      holding = true
      await ready
    }
    await route.continue()
  })
  await page.goto(base + '/research/#job=' + job.id)
  const replay = page.locator('#view-replay')
  const list = page.locator('#order-list .order-row')
  const done = page.locator('#status')
  const wide = page.locator('#ir-frames button[value="4h"]')
  try {
    await expect(replay).toHaveClass(/ir-preview/, { timeout: 90000 })
    await expect(list.nth(5)).toBeVisible({ timeout: 30000 })
    await expect.poll(() => offsets.some((x) => x > 0), { timeout: 15000 }).toBeTruthy()
    await expect.poll(() => holding).toBeTruthy()
    await expect(page.locator('#ir-live')).toHaveText('暂停跟随')
    await fits(page)
    await shot(page, 'integration')
    await wide.click()
    await expect(wide).toHaveAttribute('aria-pressed', 'true')
    await page.locator('#ir-frames button[value="30m"]').click()
    await list.nth(1).click()
    await expect(page.locator('#order-detail')).toBeVisible()
    await expect(page.locator('#ir-live')).toHaveText('跟随回测')
    await shot(page, 'integration-focus')
    await page.locator('#ir-live').click()
  } finally {
    resume()
  }
  await expect(done).toHaveText('已完成', { timeout: 120000 })
  await page.unroute(endpoint)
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
