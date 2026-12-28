import { expect, test } from '@playwright/test'
import { base, headers, password, shot, startWorkspace } from './harness'
startWorkspace('local')
test('运行图表连续移动只刷新悬浮数据，离开时清理光标', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  await page.addInitScript(() => {
    const get = Storage.prototype.getItem
    Storage.prototype.getItem = function (key: string) {
      return get.call(this, key) ?? (key.startsWith('qx.tape.') ? 'sample' : null)
    }
  })
  const account = await page.request.post(base + '/api/auth/register', {
    headers,
    data: { username: '交互测试', password },
  })
  expect(account.ok()).toBe(true)
  // Quote ticks and new signal pages legitimately repaint the canvas. Hold their
  // real requests while counting pointer-driven paints, then check live updates.
  let resume!: () => void
  const paused = new Promise<void>((resolve) => {
    resume = resolve
  })
  page.once('close', resume)
  await page.route(/\/api\/desk\/terminal\/(?:live|signals)(?:\?|$)/, async (route) => {
    await paused
    if (!page.isClosed()) await route.continue()
  })
  await page.goto(base + '/#run')
  const surface = page.locator('#terminal-chart-candles')
  await expect(surface).toHaveAttribute('aria-label', /成交量/)
  await page.evaluate(() => document.fonts.ready)
  // The first layout can still be replaced by the workspace's initial view.
  // Hovering the same pixel twice does not dispatch a second pointermove.
  const tip = page.locator('#tc-candle-tip')
  let offset = 1
  await expect(async () => {
    const box = await surface.boundingBox()
    if (!box) throw new Error('等待 K 线图表布局完成')
    offset = -offset
    await surface.hover({
      position: { x: box.width / 2 + offset, y: box.height / 2 },
      timeout: 1500,
    })
    await expect(tip).toBeVisible({ timeout: 1000 })
  }).toPass({ timeout: 10000 })
  await expect(tip.locator('time')).toHaveAttribute('datetime', /T/)
  await expect(tip.locator('[data-field="close"]')).toHaveText(/^[\d,]+\.\d{2}$/)
  // A refresh can land between a pointermove and its animation frame.
  // Do not send a second movement to rescue the first one.
  await surface.dispatchEvent('pointerleave', { pointerType: 'mouse' })
  await expect(tip).toBeHidden()
  await surface.evaluate((element) => {
    const box = element.getBoundingClientRect()
    element.dispatchEvent(
      new PointerEvent('pointermove', {
        pointerType: 'mouse',
        clientX: box.left + box.width * 0.46,
        clientY: box.top + box.height * 0.54,
      }),
    )
    // Reapply the current grid setting to force a synchronous chart paint.
    const grid = document.querySelector('.tc-settings-dialog input[aria-label="网格线"]')
    if (!grid) throw new Error('缺少图表网格设置')
    grid.dispatchEvent(new Event('change'))
  })
  await expect(tip).toBeVisible()
  const profile = await surface.evaluate(async (element) => {
    const canvas = element as HTMLCanvasElement
    const frame = () => new Promise<number>((r) => requestAnimationFrame(r))
    const { left, top, height, width } = canvas.getBoundingClientRect()
    const original = CanvasRenderingContext2D.prototype.clearRect
    let paints = 0
    CanvasRenderingContext2D.prototype.clearRect = function (...args) {
      if (this.canvas === canvas) paints++
      return original.apply(this, args)
    }
    const stamps = new Set<string>()
    const tooltipPrices = new Set<string>()
    const tip = document.querySelector('#tc-candle-tip time') as HTMLTimeElement
    const elapsed = []
    try {
      await frame()
      for (let i = 0; i < 32; i++) {
        const start = performance.now()
        for (let n = 0; n < 4; n++) {
          canvas.dispatchEvent(
            new PointerEvent('pointermove', {
              pointerType: 'mouse',
              clientX: left + width * (0.32 + (4 * i + n) * 0.0042),
              clientY: top + height * 0.54,
            }),
          )
        }
        elapsed.push(performance.now() - start)
        await frame()
        if (tip.dateTime) stamps.add(tip.dateTime)
        for (const amount of document.querySelectorAll(
          '#tc-candle-tip [data-field]:not([data-field="volume"])',
        )) {
          tooltipPrices.add(amount.textContent || '')
        }
      }
      return {
        paints,
        candles: stamps.size,
        // This ETH sample has a 0.01 tick. Raw floating-point noise must not widen the tooltip.
        prices: tooltipPrices.size,
        invalidPrices: [...tooltipPrices].filter((value) => !/^[\d,]+\.\d{2}$/.test(value)),
        dispatchMs: Math.round(elapsed.reduce((a, b) => a + b, 0)),
        slowestMs: Math.round(Math.max(...elapsed)),
      }
    } finally {
      CanvasRenderingContext2D.prototype.clearRect = original
    }
  })
  const live = page.waitForResponse(
    (response) => response.url().includes('/api/desk/terminal/live?') && response.ok(),
  )
  resume()
  console.log('pointer profile', JSON.stringify(profile))
  await expect(page.locator('#tc-candle-tip')).toBeVisible()
  await shot(page, 'pointer')
  await surface.dispatchEvent('pointerleave', { pointerType: 'mouse' })
  await expect(page.locator('#tc-candle-tip')).toBeHidden()
  await live
  await expect(surface).toHaveAttribute('aria-label', /示例 · 形成中/)
  expect(errors).toEqual([])
  expect(profile.prices).toBeGreaterThan(12)
  expect(profile.invalidPrices).toEqual([])
  expect(profile.candles).toBeGreaterThan(12)
  expect(profile.paints).toBeLessThan(9)
})
