import { expect, test } from '@playwright/test'
import { base, connect, fits, shot, startWorkspace } from './harness'

startWorkspace()

// Use the report's real order ledger. Only the report and public feed are fixtures.
declare const state: {
  session: { user: { id: string } }
  revision: unknown
  orders: {
    attach: (report: unknown) => void
    current: () => { status: string; exchange: string } | null
  }
}
declare function setTester(open: boolean, scroll: boolean): void
declare function showReport(tab: string): void

test('订单逐笔取自各自的报告平台，切换时清空旧窗口并区分聚合成交', async ({ page }) => {
  await connect(page)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  const queried: string[] = []
  const ts = 1704067201
  await page.route('**/api/desk/**', async (route) => {
    const req = route.request(),
      url = new URL(req.url())
    if (url.pathname === '/api/desk/terminal/candles' && req.headers()['x-quant-tape'] === 'public') {
      const { exchange, symbol, interval, before } = Object.fromEntries(url.searchParams)
      const bars = Array.from({ length: 240 }, (_, i) => {
        const t = Number(before) - (240 - i) * 300
        const price = 100 + Math.sin(t / 1800)
        return {
          ts: t,
          open: price,
          high: price + 1,
          low: price - 1,
          close: 100 + Math.sin((t + 300) / 1800),
          volume: 10,
        }
      })
      return route.fulfill({
        json: {
          exchange,
          symbol,
          interval,
          bars,
          source: 'public',
          stale: false,
          forming: false,
          has_more: false,
        },
      })
    }
    if (url.pathname !== '/api/desk/terminal/prints') {
      return route.continue({ headers: { ...req.headers(), 'x-quant-tape': 'sample' } })
    }
    const exchange = url.searchParams.get('exchange')
    queried.push(
      [
        exchange,
        url.searchParams.get('symbol'),
        url.searchParams.get('ts'),
        req.headers()['x-quant-tape'],
      ].join('/'),
    )
    const data = {
      exchange,
      ts,
      symbol: 'ETH_USDT',
      radius: exchange === 'gate' ? 120 : 8,
      unit: exchange === 'gate' || exchange === 'okx' ? '张' : 'ETH',
      aggregated: exchange === 'binance',
      complete: exchange !== 'bitget',
      rows: [
        [ts * 1000 - 12, 100, -2, '9999'],
        [ts * 1000 + 135, 101, 1, '10000'],
      ],
    }
    if (exchange === 'gate') {
      expect(req.headers().accept).toContain('application/x-ndjson')
      const frames = [
        { pending: true },
        { pending: true, month: '202401', received: 2012, total: 4024 },
        { ...data, archived: true },
      ]
      return route.fulfill({
        contentType: 'application/x-ndjson',
        body: frames.map((f) => JSON.stringify(f) + '\n').join(''),
      })
    }
    await route.fulfill({ json: data })
  })
  await page.goto(base + '/research/#draft')
  await page.waitForFunction(() => state.revision != null && !!state.orders)
  const attach = (exchange: string, source = 'public', publicHistory?: boolean) =>
    page.evaluate(
      ({ exchange, source, publicHistory, ts }) => {
        localStorage.setItem('qx.tape.' + state.session.user.id, 'public')
        setTester(true, true)
        state.orders.attach({
          exchange,
          symbol: 'ETH_USDT',
          status: 'done',
          source,
          public_history: publicHistory,
          result: {
            start: ts - 1 - 36000,
            end: ts - 1 + 18000,
            order_fills: [
              { ts, price: 100.5, qty: 0.25, unit: 'ETH', side: 'long', action: 'open', trade_id: '42' },
            ],
          },
        })
        const scope = document.querySelector<HTMLSelectElement>('#order-scope')!
        scope.value = 'all'
        scope.dispatchEvent(new Event('change'))
        showReport('orders')
      },
      { exchange, source, publicHistory, ts },
    )
  const link = page.locator('.order-prints:visible').first()
  await attach('gate', 'sample')
  await expect(link).toBeDisabled()
  // A private snapshot and a public factor replay use the same model hash.
  const model = 'derived-' + 'a'.repeat(64)
  await attach('gate', model, false)
  await expect(link).toBeDisabled()
  await attach('gate', model)
  await expect(link).toBeDisabled()
  await attach('gate', 'local', false)
  await expect(link).toBeDisabled()
  await attach('gate', 'public', false)
  await expect(link).toBeDisabled()
  await attach('gate')
  await expect(link).toBeEnabled()
  const venues = [
    ['gate', 'Gate', '张'],
    ['bitget', 'Bitget', 'ETH'],
    ['okx', 'OKX', '张'],
    ['binance', '币安', 'ETH'],
  ]
  for (const [venue, platform, unit] of venues) {
    if (venue === 'gate') await attach(venue, model, true)
    else await attach(venue)
    await expect(page.locator('#print-view')).toBeHidden()
    await link.click()
    await expect(page.locator('#print-order')).toContainText(platform + ' · ETH_USDT')
    await expect(page.locator('#print-note')).toContainText('数量单位 ' + unit)
    await expect(page.locator('#print-title')).toHaveText(
      venue === 'gate' ? '逐笔成交 · 官方月档' : venue === 'binance' ? '聚合成交' : '逐笔成交',
    )
    await expect(page.locator('#print-caption')).toContainText(
      venue === 'gate' ? '各 2 分钟' : '各 8 秒',
    )
    await expect(page.locator('.print-marker.print-active')).toContainText('模拟')
    await page.waitForFunction(
      (v) => {
        const chart = state.orders.current()
        return chart?.status === 'ready' && chart.exchange === v
      },
      venue,
      { timeout: 9000 },
    )
    await page.locator('#print-prev').click()
    await expect(page.locator('.print-active')).toContainText('卖出')
    await page.locator('#print-anchor').click()
    await page.locator('#print-next').click()
    await expect(page.locator('.print-active')).toContainText('买入')
    if (venue === 'bitget') await expect(page.locator('#print-message')).toContainText('不完整')
  }
  expect(queried).toEqual(venues.map(([venue]) => [venue, 'ETH_USDT', ts, 'public'].join('/')))
  await fits(page)
  await shot(page, 'report-prints')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await page.locator('#print-back').click()
  await expect(link).toBeVisible()
  expect(errors).toEqual([])
})
