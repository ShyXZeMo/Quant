import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { connect, importJobSnapshot, startWorkspace } from './harness'

startWorkspace()

test('大样本持仓量随回测任务导入、归档、发布和重新打开', async ({ page }) => {
  test.setTimeout(180000)
  const real = process.env.QX_OI_JOB
  const job = JSON.parse(readFileSync(resolve(real || '../examples/rising.json'), 'utf8'))
  if (!real) {
    job.strategy.indicators.push({ id: 'open_qty', name: '合约持仓量', expression: 'OI_AT(0)' })
    job.data.open_interest = Array.from({ length: 20000 }, (_, i) => ({
      ts: 1704067500 - (19999 - i) * 300,
      value: 40000 + i * 0.0625,
    }))
  }
  const points = job.data.open_interest
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const desk = page.locator('qx-utilities')
  await desk.getByRole('link', { name: '批量回测' }).click()
  await importJobSnapshot(
    page,
    real || {
      name: 'oi.job.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(job)),
    },
  )
  await expect(desk.getByTestId('interest-span')).toContainText(points.length + ' 条', {
    timeout: 45000,
  })
  const file = page.waitForEvent('download')
  await desk.getByRole('button', { name: '导出持仓量' }).click()
  const path = await (await file).path()
  expect(JSON.stringify(JSON.parse(readFileSync(path, 'utf8')))).toEqual(JSON.stringify(points))
  const picker = page.waitForEvent('filechooser')
  await desk.getByRole('button', { name: '导入持仓量' }).click()
  await (
    await picker
  ).setFiles({ name: 'oi.json', mimeType: 'application/json', buffer: readFileSync(path) })
  await expect(desk.getByText(/已读取 .* 条持仓量/)).toBeVisible({ timeout: 20000 })
  await desk.getByRole('button', { name: '保存版本' }).click()
  await expect(desk.getByText('已发布 v1', { exact: true })).toBeVisible({ timeout: 45000 })
  await page.reload()
  await desk.locator('.profile-name').filter({ hasText: job.strategy.name }).first().click()
  await expect(desk.getByTestId('interest-span')).toContainText(points.length + ' 条', {
    timeout: 30000,
  })
  await desk.getByRole('button', { name: /^05.*验证与运行/ }).click()
  await expect(desk.locator('.success-line')).toContainText('持仓量 ' + points.length + ' 条', {
    timeout: 30000,
  })
  const download = page.waitForEvent('download')
  await desk.getByRole('button', { name: '导出完整任务' }).click()
  const restored = JSON.parse(readFileSync(await (await download).path(), 'utf8'))
  expect(JSON.stringify(restored.data.open_interest)).toEqual(JSON.stringify(points))
  if (real) {
    expect(restored.data.archive).toMatch(/^[a-f0-9]{64}$/)
    expect(restored.data.trade_from).toBe(job.data.trade_from)
    await desk.getByRole('button', { name: '提交回测' }).click()
    await expect(desk.locator('tbody tr').first()).toContainText('已完成', { timeout: 90000 })
  }
  expect(errors).toEqual([])
})

test('模板自动加载较慢时，不能覆盖之后的手动选择或重置当前步骤', async ({ page }) => {
  await connect(page)
  const desk = page.locator('qx-utilities')
  const name = desk.getByRole('textbox', { name: '策略名称' })
  await name.fill('自动载入的旧版本')
  await desk.getByRole('button', { name: '保存版本' }).click()
  await expect(desk.getByText('已发布 v1', { exact: true })).toBeVisible()

  const query = /\/assets\/strategy\/[^?]+\?draft=false&revision=1$/
  let release!: () => void
  const gate = new Promise<void>((resolve) => (release = resolve))
  await page.route(
    query,
    async (route) => {
      const response = await route.fetch()
      await gate
      await route.fulfill({ response })
    },
    { times: 1 },
  )
  const requested = page.waitForRequest(query)
  await page.reload()
  const pending = await requested
  const builtin = desk.locator('button.profile.profile-name').first()
  const headline = await builtin.locator('strong').innerText()
  await builtin.click()
  await expect(name).toHaveValue(headline)
  await desk.getByRole('button', { name: /^05.*验证与运行/ }).click()
  await expect(desk.locator('.success-line')).toBeVisible()
  release()
  const response = await pending.response()
  expect(await response?.finished()).toBeNull()
  // Exercise the review after the slow response has reached the browser.
  await desk.getByRole('button', { name: '重新验证' }).click({ timeout: 3000 })
  await expect(name).toHaveValue(headline)
  await expect(desk.getByRole('heading', { name: '运行快照' })).toBeVisible()
})
