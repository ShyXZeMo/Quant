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

test('升级还原只显示汇总，按原配置重跑得到新报告，历史记录不变', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  const data = { username: '汇总验证', password }
  const register = await page.request.post(base + '/api/auth/register', { headers, data })
  expect(register.ok()).toBeTruthy()
  const user = await register.json()
  const id = await sampleReport(page)
  const get = async (key: string) => {
    const response = await page.request.get(base + '/api/desk/job?id=' + key)
    expect(response.ok()).toBeTruthy()
    return response.json()
  }
  const original = await get(id)
  expect(original.result.order_fills.length).toBeGreaterThan(0)
  const rerun = () => page.request.post(base + '/api/desk/job/rerun', { headers, data: { id } })
  const repeated = await rerun()
  expect(repeated.ok(), await repeated.text()).toBeTruthy()
  const full = await repeated.json()
  expect(full.id).not.toBe(id)
  expect(full.strategy_fingerprint).toEqual(original.strategy_fingerprint)
  await expect.poll(async () => (await get(full.id)).status, { timeout: 30000 }).toBe('done')
  expect((await get(full.id)).result.order_fills).toEqual(original.result.order_fills)
  expect((await get(id)).result).toEqual(original.result)
  await restartFromCompactBackup(true)
  const login = await page.request.post(base + '/api/auth/login', { headers, data })
  expect((await login.json()).workspace).toBe(user.workspace)
  const saved = await get(id)
  expect(saved.summary_only).toBe(true)
  for (const key of [
    'capital',
    'ending',
    'net_pnl',
    'return_pct',
    'trades',
    'max_drawdown_pct',
    'fees',
    'funding',
    'win_rate_pct',
  ]) {
    expect(saved.result[key]).toEqual(original.result[key])
  }
  for (const key of ['order_fills', 'daily_equity', 'detail_csv', 'signals', 'archive', 'curve'])
    expect(saved.result[key]).toBeUndefined()
  const requests: string[] = []
  const record = (r: { url(): string }) => {
    if (r.url().includes('/terminal/candles')) requests.push(r.url())
  }
  page.on('request', record)
  await page.goto(base + '/research/#job=' + id)
  await expect(page.locator('#ir-empty')).toContainText('历史回测汇总')
  await expect(page.locator('#report-tabs')).toBeHidden()
  await expect(page.locator('#report-orders')).toBeHidden()
  await expect(page.locator('#ir-restored')).toBeHidden()
  await expect(page.locator('#result')).toContainText('最大回撤')
  await expect(page.locator('#result')).toContainText('手续费')
  await expect(page.locator('#result .dd-study')).toHaveCount(0)
  const again = page.getByRole('button', { name: '按原配置重新回测' })
  await expect(again).toBeInViewport()
  await expect(page.locator('#view-replay')).toBeHidden()
  await expect(page.locator('#research-divider .divider-grip')).toBeHidden()
  await shot(page, 'summary-restore')
  await page.setViewportSize({ width: 390, height: 844 })
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth),
  ).toBeLessThanOrEqual(1)
  await expect(page.locator('#ir-market')).toBeHidden()
  await expect(page.locator('#research-divider')).toBeHidden()
  await expect(again).toBeInViewport()
  await expect(page.locator('#result .result-metrics')).toBeInViewport()
  await shot(page, 'summary-mobile')
  expect(requests).toEqual([])
  page.off('request', record)
  await page.setViewportSize({ width: 1440, height: 960 })
  const sent = page.waitForResponse((r) => r.url().endsWith('/api/desk/job/rerun'))
  await again.click()
  const response = await sent
  expect(response.ok(), await response.text()).toBeTruthy()
  const next = await response.json()
  expect(next.id).not.toBe(id)
  for (const key of [
    'profile',
    'exchange',
    'symbol',
    'start',
    'end',
    'sample_seconds',
    'research_settings',
    'source',
  ])
    expect(next[key]).toEqual(original[key])
  await expect(page).toHaveURL(new RegExp('#job=' + next.id + '$'))
  await expect(page.locator('#report-tabs')).toBeVisible({ timeout: 30000 })
  await expect(page.locator('#view-replay')).toBeVisible()
  await expect(page.locator('#research-divider .divider-grip')).toBeVisible()
  const fresh = await get(next.id)
  expect(fresh.summary_only).toBe(false)
  expect(fresh.result.order_fills).toEqual(original.result.order_fills)
  expect(fresh.result.daily_equity).toEqual(original.result.daily_equity)
  await page.goto(base + '/research/#job=' + id)
  await expect(again).toBeVisible()
  await expect(page.locator('#order-list .order-row')).toHaveCount(0)
  expect((await get(id)).result).toEqual(saved.result)
  expect(errors).toEqual([])
})
