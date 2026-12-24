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
  await page.goto(base + '/#run')
  const surface = page.locator('#terminal-chart-candles')
  await expect(surface).toHaveAttribute('aria-label', /成交量/)
  await page.evaluate(() => document.fonts.ready)
  await page.waitForTimeout(550)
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
      for (let i = 0; i < 32; i++) {
        await frame()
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
        cleanPrices:
          tooltipPrices.size > 0 && [...tooltipPrices].every((value) => /^[\d,]+\.\d{2}$/.test(value)),
        dispatchMs: Math.round(elapsed.reduce((a, b) => a + b, 0)),
        slowestMs: Math.round(Math.max(...elapsed)),
      }
    } finally {
      CanvasRenderingContext2D.prototype.clearRect = original
    }
  })
  console.log('pointer profile', JSON.stringify(profile))
  await expect(page.locator('#tc-candle-tip')).toBeVisible()
  await shot(page, 'pointer')
  await surface.dispatchEvent('pointerleave', { pointerType: 'mouse' })
  await expect(page.locator('#tc-candle-tip')).toBeHidden()
  expect(errors).toEqual([])
  expect(profile.cleanPrices).toBe(true)
  expect(profile.candles).toBeGreaterThan(12)
  expect(profile.paints).toBeLessThan(9)
})
