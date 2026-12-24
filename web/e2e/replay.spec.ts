import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { startWorkspace, connect, fits, shot } from './harness'

startWorkspace()

test('use a completed benchmark for Kelly sizing and re-open the published job', async ({ page }) => {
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
  await page.locator('qx-utilities').getByRole('link', { name: '批量回测' }).click()
  await page.locator('qx-utilities input[type=file]').setInputFiles({
    name: 'manual.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify(job)),
  })
  const gotoSizing = () =>
    page
      .locator('qx-utilities')
      .getByRole('button', { name: /^04.*仓位与风控/ })
      .click()
  await gotoSizing()
  await page.locator('qx-utilities').getByLabel('仓位算法').selectOption('historical')
  await page.locator('qx-utilities').getByLabel('最少结算样本').fill('20')
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /手基准回测/ })
    .click()
  const select = page.locator('qx-utilities').getByLabel('选择样本回测')
  await expect(select).toContainText('30 笔平仓', { timeout: 20000 })
  await select.selectOption({ index: 1 })
  await expect(page.locator('qx-utilities .basis-panel .facts')).toContainText('30 笔')
  await shot(page, 'basis')
  await page.locator('qx-utilities').getByRole('button', { name: '保存版本' }).click()
  await expect(page.locator('qx-utilities .editor-title .tag')).toContainText('已发布')
  await page.reload()
  await gotoSizing()
  await expect(page.locator('qx-utilities .basis-panel .facts')).toContainText('30 笔')
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^05.*验证与运行/ })
    .click()
  await page.locator('qx-utilities').getByRole('button', { name: '提交回测' }).click()
  await expect(page.locator('qx-utilities .jobs-table .completed')).toHaveCount(2, { timeout: 20000 })
  await page.locator('qx-utilities').getByRole('button', { name: '报告', exact: true }).first().click()
  await expect(page.locator('qx-utilities tbody tr').first()).toBeVisible()
  await expect(page.locator('qx-utilities').getByRole('heading', { name: '仓位依据' })).toBeVisible()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /查看最近/ })
    .click()
  await expect(page.locator('qx-utilities tbody tr').filter({ hasText: '样本不足' })).toHaveCount(20)
  await expect(page.locator('qx-utilities tbody tr').filter({ hasText: '20 笔' }).last()).toContainText(
    '%',
  )
  await page.locator('qx-utilities').getByRole('button', { name: '查看样本回测' }).click()
  await expect(page.locator('qx-utilities').getByRole('heading', { name: '仓位依据' })).toHaveCount(0)
  await fits(page)
})

test('compact layouts fit the viewport and all actions remain reachable', async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 780 })
  await connect(page)
  await page.locator('qx-utilities').getByRole('button', { name: '切换模板', exact: true }).click()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /双均线趋势/ })
    .click()
  for (const width of [320, 390, 768, 900, 1024, 1366]) {
    await page.setViewportSize({ width, height: 840 })
    for (const section of ['数据输入', '市场过滤', '信号与入场', '仓位与风控', '验证与运行']) {
      const step = page.locator('qx-utilities .steps button').filter({ hasText: section })
      await step.click()
      await expect(step).toBeInViewport()
      await fits(page)
    }
  }
})
