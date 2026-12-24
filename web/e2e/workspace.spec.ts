import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { startWorkspace, base, headers, connect, fits, shot, importJobSnapshot } from './harness'

startWorkspace()

test('desktop strategy version to downloadable report', async ({ page }) => {
  await connect(page)
  await fits(page)
  await shot(page, 'templates')
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /阳线入场/ })
    .click()
  await shot(page, 'studio')
  await page.locator('qx-utilities').getByLabel('策略名称').fill('测试模板')
  await page.locator('qx-utilities').getByRole('button', { name: '保存草稿' }).click()
  await expect(
    page.locator('qx-utilities .editor-title .tag').filter({ hasText: '草稿 #1' }),
  ).toBeVisible()
  await page.locator('qx-utilities').getByRole('button', { name: '保存版本' }).click()
  await expect(
    page.locator('qx-utilities .editor-title .tag').filter({ hasText: '已发布 v1' }),
  ).toBeVisible()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^03.*信号与入场/ })
    .click()
  await shot(page, 'signals')
  await expect(page.locator('qx-utilities').getByLabel('做多公式 1')).toHaveValue('cur.body > 0')
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^05.*验证与运行/ })
    .click()
  await expect(page.locator('qx-utilities').getByText('发布版本 v1', { exact: true })).toBeVisible()
  await page.locator('qx-utilities').getByRole('button', { name: '提交回测' }).click()
  await expect(page.locator('qx-utilities tbody tr').first()).toContainText('已完成', { timeout: 20000 })
  await page.locator('qx-utilities').getByRole('button', { name: '报告', exact: true }).first().click()
  await expect(page.locator('qx-utilities .metrics')).toContainText('1,016.3790')
  await expect(page.locator('qx-utilities tbody tr')).toHaveCount(4)
  await fits(page)
  expect(
    await page.locator('qx-utilities .plot').evaluate((el) => el.scrollWidth - el.clientWidth),
  ).toBeLessThanOrEqual(1)
  await shot(page, 'report')
  const download = page.waitForEvent('download')
  await page.locator('qx-utilities').getByRole('button', { name: '下载文件' }).click()
  const file = await download
  expect(JSON.parse(readFileSync(await file.path(), 'utf8')).strategy.name).toEqual('测试模板')
})

test('published inputs survive reopening, editing costs creates another revision', async ({ page }) => {
  await connect(page)
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /阳线入场/ })
    .click()
  await page.locator('qx-utilities').getByLabel('策略名称').fill('保存成本与联动')
  const review = () =>
    page
      .locator('qx-utilities')
      .getByRole('button', { name: /^05.*验证与运行/ })
      .click()
  await review()
  await page.locator('qx-utilities').getByLabel('单边手续费').fill('3.75')
  await page.locator('qx-utilities').getByLabel('初始资金').fill('4321')
  const publish = page.locator('qx-utilities').getByRole('button', { name: '保存版本' })
  await publish.click()
  await expect(page.locator('qx-utilities').getByText('已发布 v1', { exact: true })).toBeVisible()
  await page.reload()
  await page.locator('qx-utilities .profile-name').filter({ hasText: '保存成本与联动' }).first().click()
  await review()
  await expect(page.locator('qx-utilities').getByLabel('单边手续费')).toHaveValue('3.75')
  await expect(page.locator('qx-utilities').getByLabel('初始资金')).toHaveValue('4321')
  await expect(publish).toBeDisabled()
  await page.locator('qx-utilities').getByLabel('单边手续费').fill('3')
  await publish.click()
  await expect(page.locator('qx-utilities').getByText('已发布 v2', { exact: true })).toBeVisible()
  await page.locator('qx-utilities').getByRole('button', { name: '提交回测' }).click()
  const job = page.locator('qx-utilities tbody tr').filter({ hasText: '保存成本与联动' })
  await expect(job).toContainText('版本 v2')
  await expect(job).toContainText('已完成', { timeout: 20000 })
  await job.getByRole('button', { name: '报告', exact: true }).click()
  await expect(page.locator('qx-utilities .metrics')).toContainText('4,337.8137')
})

test('mobile navigation, conditions, indicator preview', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  await connect(page)
  await shot(page, 'mobile')
  await fits(page)
  await page.locator('qx-utilities').getByRole('button', { name: '切换模板', exact: true }).click()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /双均线趋势/ })
    .click()
  await fits(page)
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^04.*仓位与风控/ })
    .click()
  await expect(page.locator('qx-utilities').getByRole('heading', { name: '仓位预算' })).toBeVisible()
  await fits(page)
  await shot(page, 'position-mobile')
  await page.locator('qx-utilities').getByRole('link', { name: '指标文件' }).click()
  await page.locator('qx-utilities').getByRole('button', { name: '校验并预览' }).click()
  await expect(page.locator('qx-utilities tbody tr')).toHaveCount(8)
  await fits(page)
})

test('both JSON market formats use the same immutable archive', async ({ page }) => {
  await connect(page)
  await page.locator('qx-utilities').getByRole('link', { name: '行情导入', exact: true }).click()
  const job = JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8'))
  for (const payload of [job.data.bars, { bars: job.data.bars }]) {
    await page.locator('qx-utilities').getByRole('button', { name: '导入行情' }).click()
    await page.locator('qx-utilities').getByLabel('采样间隔（秒）').fill('60')
    await page.locator('qx-utilities input[type=file]').setInputFiles({
      name: 'data.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(payload)),
    })
    await page.locator('qx-utilities').getByRole('button', { name: '校验并归档' }).click()
    await expect(page.locator('qx-utilities').getByRole('button', { name: '校验并归档' })).toBeHidden()
    await expect(page.locator('qx-utilities tbody tr')).toHaveCount(1)
  }
  await fits(page)
})
test('server scan creates two isolated reports and resumes after closing the tab', async ({
  page,
  context,
}) => {
  await connect(page)
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /阳线入场/ })
    .click()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^05.*验证与运行/ })
    .click()
  await expect(page.locator('qx-utilities .success-line')).toContainText('输入已校验')
  await page.locator('qx-utilities').getByText('参数扫描', { exact: true }).click()
  await expect(page.locator('qx-utilities').getByText(/共 2 组/)).toBeVisible()
  await page.locator('qx-utilities').getByRole('button', { name: '提交扫描' }).click()
  await expect(page.locator('qx-utilities').getByLabel('扫描批次')).toBeVisible()
  const batch = await page.locator('qx-utilities').getByLabel('扫描批次').inputValue()
  await page.close()
  const another = await context.newPage()
  await connect(another)
  await another.locator('qx-utilities').getByRole('link', { name: '批量回测' }).click()
  await another.locator('qx-utilities').getByLabel('扫描批次').selectOption(batch)
  await expect(another.locator('qx-utilities tbody tr')).toHaveCount(2)
  await expect(another.locator('qx-utilities tbody tr .tag.completed')).toHaveCount(2, {
    timeout: 20000,
  })
  await expect(another.locator('qx-utilities .params').first()).toContainText('leverage')
  await fits(another)
  await shot(another, 'scan')
})

test('full job import rejects unsupported envelope fields', async ({ page }) => {
  await connect(page)
  await page.locator('qx-utilities').getByRole('link', { name: '批量回测' }).click()
  const job = JSON.parse(readFileSync(resolve('../examples/falling.json'), 'utf8'))
  const send = async (value: unknown) =>
    importJobSnapshot(page, {
      name: 'job.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(value)),
    })
  await send({ ...job, unknown_field: true })
  await expect(page.locator('qx-utilities').getByRole('alert')).toContainText('unknown_field')
  await page.locator('qx-utilities').getByLabel('关闭提示').click()
  await send(job)
  await expect(page.locator('qx-utilities').getByLabel('策略名称')).toHaveValue(job.strategy.name)
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^05.*验证与运行/ })
    .click()
  await expect(page.locator('qx-utilities .success-line')).toContainText('输入已校验')
})
test('extend report without mutating prior snapshot', async ({ page }) => {
  const job = JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8'))
  const prefix = structuredClone(job)
  prefix.data.bars = prefix.data.bars.slice(0, 3)
  await connect(page)
  const res = await page.request.post(base + '/api/jobs', {
    data: { job: prefix },
    headers,
  })
  expect(res.status()).toBe(202)
  const { id } = await res.json()
  await page.getByLabel('刷新工作区').click()
  await page.locator('qx-utilities').getByRole('link', { name: '批量回测' }).click()
  const row = page.locator('qx-utilities tbody tr').filter({ hasText: id.slice(0, 8) })
  await expect(row).toContainText('已完成', { timeout: 20000 })
  await row.getByRole('button', { name: '报告' }).click()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /查看最近/ })
    .click()
  await expect(page.locator('qx-utilities').getByText('首次可见', { exact: true })).toBeVisible()
  await page.locator('qx-utilities').getByText('基于此报告继续回测', { exact: true }).click()
  await page.locator('qx-utilities input[type=file]').setInputFiles(resolve('../examples/rising.json'))
  await page.locator('qx-utilities').getByRole('button', { name: '提交续算' }).click()
  const latest = page.locator('qx-utilities tbody tr').first()
  await expect(latest).toContainText('9 / 9', { timeout: 20000 })
  await expect(row).toContainText('3 / 3')
  await latest.getByRole('button', { name: '报告' }).click()
  await expect(page.locator('qx-utilities .metrics')).toContainText('1,016.3790')
})

test('linked inputs and a named model survive a draft reload', async ({ page }) => {
  await connect(page)
  await page.locator('qx-utilities').getByRole('link', { name: '批量回测' }).click()
  await importJobSnapshot(page, resolve('../examples/linked.json'))
  await expect(page.locator('qx-utilities').getByText('ref_spot.body')).toBeVisible()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^03.*信号与入场/ })
    .click()
  await page.locator('qx-utilities').getByText('高级选项 · 模型评分').click()
  await page.locator('qx-utilities').getByRole('checkbox', { name: '启用' }).check()
  const upload = page.locator('qx-utilities .studio input[type=file]')
  const model = {
    id: 'external',
    version: 'v2',
    trained_until: 0,
    bias: 0,
    logistic: false,
    features: [{ formula: 'cur.unknown_indicator', weight: 1 }],
  }
  const send = () =>
    upload.setInputFiles({
      name: 'model.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(model)),
    })
  await send()
  await expect(page.locator('qx-utilities').getByRole('alert')).toBeVisible()
  await expect(page.locator('qx-utilities').getByLabel('模型 ID')).toHaveValue('linear')
  await page.locator('qx-utilities').getByLabel('关闭提示').click()
  model.features[0]!.formula = 'price'
  await send()
  await expect(page.locator('qx-utilities').getByLabel('模型 ID')).toHaveValue('external')
  await page.locator('qx-utilities').getByRole('button', { name: '保存模型版本' }).click()
  await expect(page.locator('qx-utilities').getByRole('status')).toContainText('已保存冻结模型')
  await page.locator('qx-utilities').getByLabel('模型 ID').fill('changed')
  await page.locator('qx-utilities').getByRole('button', { name: '载入模型' }).click()
  await expect(page.locator('qx-utilities').getByLabel('模型 ID')).toHaveValue('external')
  await page.locator('qx-utilities').getByRole('button', { name: '保存草稿' }).click()
  await expect(page.locator('qx-utilities').getByText('草稿 #1', { exact: true })).toBeVisible()
  await page.reload()
  await page.locator('qx-utilities .profile-name').filter({ hasText: '联动参考' }).first().click()
  await expect(page.locator('qx-utilities').getByText('ref_spot.body')).toBeVisible()
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^05.*验证与运行/ })
    .click()
  await expect(page.locator('qx-utilities .success-line')).toContainText('输入已校验')
})

test('publishing large input stores one private tape and reopens it unchanged', async ({ page }) => {
  const job = JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8'))
  job.strategy.id = 'archive-check'
  job.strategy.name = '大样本归档'
  const prices = job.data.bars
  job.data.version = 'synthetic-test-v2'
  job.data.bars = Array.from({ length: 6200 }, (_, i) => ({
    ...prices[i % prices.length],
    ts: prices[0].ts + i * job.data.interval_secs,
  }))
  await connect(page)
  await page.locator('qx-utilities').getByRole('link', { name: '批量回测' }).click()
  await importJobSnapshot(page, {
    name: 'long.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify(job)),
  })
  await expect(page.locator('qx-utilities').getByLabel('策略名称')).toHaveValue(job.strategy.name)
  await page.locator('qx-utilities').getByRole('button', { name: '保存版本' }).click()
  await expect(page.locator('qx-utilities').getByText('已发布 v1', { exact: true })).toBeVisible()
  await page.reload()
  await page.locator('qx-utilities .profile-name').filter({ hasText: job.strategy.name }).first().click()
  await expect(
    page.locator('qx-utilities').getByLabel('行情来源').locator('option:checked'),
  ).toContainText('6200 根')
  await page
    .locator('qx-utilities')
    .getByRole('button', { name: /^05.*验证与运行/ })
    .click()
  await expect(page.locator('qx-utilities .success-line')).toContainText('输入已校验')
  const download = page.waitForEvent('download')
  await page.locator('qx-utilities').getByRole('button', { name: '导出完整任务' }).click()
  const saved = JSON.parse(readFileSync(await (await download).path(), 'utf8'))
  expect(saved.data.version).toBe('synthetic-test-v2')
  expect(saved.data.bars).toBeUndefined()
  expect(saved.data.archive).toMatch(/^[a-f0-9]{64}$/)
})
