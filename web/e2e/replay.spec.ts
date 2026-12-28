import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { startWorkspace, connect, fits, base, submitJob } from './harness'

startWorkspace()

test('a completed benchmark for Kelly sizing survives a snapshot round trip', async ({ page }) => {
  const job = JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8'))
  const head = job.data.bars[0]
  job.strategy.groups.long = { mode: 'all', rows: [{ formula: 'price == 101' }] }
  job.strategy.groups.exit_long = { mode: 'all', rows: [{ formula: 'price == 100' }] }
  job.strategy.name = '平仓样本校验'
  job.data.version = 'manual-sequence'
  job.data.bars = Array.from({ length: 90 }, (_, i) => {
    const exit = Math.floor(i / 3) % 4 === 0 ? 98 : 105
    return {
      ...head,
      ts: head.ts + i * 60,
      liquidity_lots: null,
      open: [100, 100, exit][i % 3],
      close: [101, 100, 99][i % 3],
      high: 110,
      low: 95,
    }
  })
  await connect(page)
  const seed = await submitJob(page, job)
  const basis = await (await page.request.get(base + '/api/jobs/' + seed + '/basis')).json()
  expect(basis.points).toHaveLength(30)
  const next = await submitJob(page, {
    ...job,
    basis,
    strategy: { ...job.strategy, sizing: { method: 'historical', min_trades: 20, fraction: 0.5 } },
  })
  const frozen = async (id: string) =>
    (await page.request.get(base + '/api/jobs/' + id + '/files/job.json')).json()
  expect((await frozen(next)).basis).toEqual(basis)
  expect((await frozen(seed)).basis ?? null).toBeNull()
})

test('compact layouts keep the strategy editor and settings reachable', async ({ page }) => {
  await connect(page)
  for (const width of [320, 390, 768, 900, 1024, 1366]) {
    await page.setViewportSize({ width, height: 840 })
    await page.goto(base + '/#strategies')
    await expect(page.locator('#strategy-edit-name')).toBeVisible()
    if (width <= 820) {
      await expect(page.locator('#choose-profile')).toHaveAttribute('aria-expanded', 'false')
      await page.locator('#choose-profile').click()
    }
    await expect(page.locator('#profile-list')).toBeVisible()
    await fits(page)
    if (width <= 820) {
      await page.locator('#close-picker').click()
      await expect(page.locator('#profile-list')).toBeHidden()
    }
    await page.goto(base + '/#settings')
    await expect(page.locator('.pref-active')).toBeVisible()
    await fits(page)
  }
})
