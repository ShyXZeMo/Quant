import { test, expect } from '@playwright/test'
import {
  base,
  headers,
  password,
  restartFromCompactBackup,
  sampleReport,
  shot,
  startWorkspace,
} from './harness'

startWorkspace()

test('精简备份还原后可用原账号查看成交和回撤，不为原报告替换行情', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (error) => errors.push(error.message))
  const data = { username: '恢复测试', password }
  const register = await page.request.post(base + '/api/auth/register', { headers, data })
  expect(register.ok()).toBeTruthy()
  const account = await register.json()
  const id = await sampleReport(page)
  const report = async () =>
    (await (await page.request.get(base + '/api/desk/job?id=' + id)).json()).result
  const original = await report()
  expect(original.order_fills.length).toBeGreaterThan(0)
  expect(original.archive).toBeTruthy()
  await restartFromCompactBackup()
  const login = await page.request.post(base + '/api/auth/login', { headers, data })
  expect((await login.json()).workspace).toBe(account.workspace)
  const restored = await report()
  expect(restored.archive_omitted).toBe(true)
  for (const field of [
    'archive',
    'order_fills',
    'daily_equity',
    'max_drawdown_pct',
    'net_pnl',
    'summary_csv',
  ]) {
    expect(restored[field]).toEqual(original[field])
  }
  const requests: string[] = []
  await page.route('**/api/desk/terminal/candles*', (route) => {
    requests.push(route.request().url())
    return route.abort()
  })
  await page.goto(base + '/research/#job=' + id)
  await expect(page.locator('#ir-empty')).toContainText('精简备份未保存原始 K 线')
  const overview = page.locator('#ir-restored')
  await expect(overview).toBeVisible()
  await expect(overview.getByRole('slider')).toHaveCount(2)
  await expect(page.locator('#ir-market')).toBeHidden()
  await overview.getByRole('button', { name: /定位采样最大回撤/ }).click()
  const lines = overview.getByRole('slider')
  await expect(lines.last()).toHaveAttribute(
    'aria-valuenow',
    (await lines.first().getAttribute('aria-valuenow'))!,
  )
  await expect(page.locator('#order-scope')).toHaveValue('all')
  await expect(page.locator('#order-scope')).toBeDisabled()
  await expect(page.locator('#order-list .order-row').first()).toBeVisible()
  await page.locator('#first-order').click()
  await expect(page.locator('#order-detail')).toBeVisible()
  await expect(page.locator('#order-review')).toBeHidden()
  await shot(page, 'compact-orders')
  await page.locator('[data-report="drawdown"]').click()
  await expect(page.locator('#result')).toContainText('回撤')
  await expect(page.locator('#result a[href^="#replay/"]')).toHaveCount(0)
  await shot(page, 'compact-drawdown')
  await page.setViewportSize({ width: 390, height: 844 })
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth),
  ).toBeLessThanOrEqual(1)
  await shot(page, 'compact-mobile')
  expect(requests).toEqual([])
  expect(errors).toEqual([])
})
