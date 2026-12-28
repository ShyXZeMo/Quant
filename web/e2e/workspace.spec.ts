import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { base, headers, connect, startWorkspace, sampleReport, submitJob, fits } from './harness'
startWorkspace()

test('removed tools and legacy bookmarks lead to the normal desk or reports', async ({ page }) => {
  await connect(page)
  for (const [hash, expected] of [
    ['templates', 'strategies'],
    ['indicators', 'strategies'],
    ['market', 'strategies'],
    ['ledger', 'run'],
  ]) {
    await page.goto(base + '/#tools/' + hash)
    await expect(page).toHaveURL(base + '/#' + expected)
    await expect(page.locator('#view-' + expected)).toBeVisible()
    await expect(page.locator('qx-utilities,.tool-tabs,[href*="#tools/"]')).toHaveCount(0)
    await expect(page).not.toHaveTitle(/研究工具/)
  }
  const id = await sampleReport(page)
  for (const url of ['/#tools/reports', '/#tools/jobs', '/lab/#jobs', '/lab/#reports']) {
    await page.goto(base + url)
    await expect(page).toHaveURL(base + '/research/#records')
    await expect(page.locator('#history')).toContainText('ETH_USDT')
    await expect(page.locator('[href*="#tools/"]')).toHaveCount(0)
    await expect(page.locator('#history button').first()).toBeVisible()
  }
  await page.goto(base + '/research/#job=' + id)
  await expect(page.locator('#status')).toHaveText('已完成')
})

test('both JSON market formats and CSV reuse the same private tape without changing the selected source', async ({
  page,
}) => {
  const job = JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8'))
  await connect(page)
  let id = ''
  for (const route of ['/#strategies', '/research/#records']) {
    await page.goto(base + route)
    await page.locator('#qx-source-open').click()
    await page.locator('#qx-import-toggle').click()
    const form = page.locator('#qx-import')
    await form.locator('[name=interval_secs]').fill('60')
    const cols = Object.keys(job.data.bars[0]).filter((n) => typeof job.data.bars[0][n] === 'number')
    const csv = [
      cols.join(','),
      ...job.data.bars.map((b: Record<string, number>) => cols.map((n) => b[n]).join(',')),
    ].join('\n')
    for (const payload of [job.data.bars, { bars: job.data.bars }, csv]) {
      const csvFile = typeof payload === 'string'
      await form.locator('[type=file]').setInputFiles({
        name: csvFile ? 'data.csv' : 'data.json',
        mimeType: csvFile ? 'text/csv' : 'application/json',
        buffer: Buffer.from(csvFile ? payload : JSON.stringify(payload)),
      })
      const uploaded = page.waitForResponse(
        (r) => r.url().endsWith('/api/market') && r.request().method() === 'POST',
      )
      await form.locator('button[type=submit]').click()
      const res = await uploaded
      expect(res.ok(), await res.text()).toBeTruthy()
      id ||= (await res.json()).id
      expect((await res.json()).id).toBe(id)
      await expect(page.locator('#qx-source')).toHaveValue(id)
      await expect(page.locator('#qx-source option[value="' + id + '"]')).toHaveCount(1)
      await expect(page.locator('#qx-source-name')).toHaveText('示例行情')
      await expect(page.locator('#qx-import-status')).toContainText('已写入私有归档')
    }
    await page.setViewportSize({ width: 390, height: 800 })
    await fits(page)
    await page.keyboard.press('Escape')
    await page.setViewportSize({ width: 1440, height: 960 })
  }
  expect((await (await page.request.get(base + '/api/market')).json()).private).toHaveLength(1)
})

test('invalid CSV and unsupported job fields are refused before a job is created', async ({ page }) => {
  await connect(page)
  await page.locator('#qx-source-open').click()
  await page.locator('#qx-import-toggle').click()
  await page.locator('#qx-import [type=file]').setInputFiles({
    name: 'bad.csv',
    mimeType: 'text/csv',
    buffer: Buffer.from('ts,open,high,low,close,volume\n0,1,1,1,1,'),
  })
  await page.locator('#qx-import button[type=submit]').click()
  await expect(page.locator('#qx-import-status')).toContainText('第 2 行')
  const bad = await page.request.post(base + '/api/jobs', {
    headers,
    data: { job: JSON.parse(readFileSync(resolve('../examples/rising.json'), 'utf8')), arbitrary: true },
  })
  expect(bad.ok()).toBe(false)
  expect((await (await page.request.get(base + '/api/market')).json()).private).toHaveLength(0)
})

test('existing native benchmark, ledger and downloadable snapshot remain available via API', async ({
  page,
}) => {
  await connect(page)
  const templates = await (await page.request.get(base + '/api/templates')).json()
  const id = await submitJob(page, templates[2])
  const snapshot = await page.request.get(base + '/api/jobs/' + id + '/files/job.json')
  expect((await snapshot.json()).instrument.symbol).toBe('DEMO_USDT')
  const replay = await page.request.post(base + '/api/execution', { headers, data: { job_id: id } })
  expect(replay.ok(), await replay.text()).toBeTruthy()
  expect(JSON.stringify(await replay.json())).toContain('1016.379')
  const ledger = await (await page.request.get(base + '/api/execution')).json()
  expect(ledger).toHaveLength(1)
})
