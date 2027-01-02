import { test, expect, type Page } from '@playwright/test'
import { base, connect, headers, shot, fits, startWorkspace, sampleReport } from './harness'
import { checkPrincipal } from './composition'

startWorkspace()
async function post(page: Page, path: string, data: unknown) {
  const response = await page.request.post(base + '/api/desk/' + path, {
    headers: { ...headers, 'X-Quant-Tape': 'sample' },
    data,
  })
  expect(response.ok(), await response.text()).toBeTruthy()
  return response.json()
}
async function get(page: Page, path: string) {
  const response = await page.request.get(base + '/api/desk/' + path)
  expect(response.ok(), await response.text()).toBeTruthy()
  return response.json()
}
async function twoVersions(page: Page) {
  const oldId = await sampleReport(page)
  const original = await get(page, 'job?id=' + oldId)
  const newer = structuredClone(original.profile)
  newer.name = '版本测试乙'
  newer.rules.leverage = 4
  await post(page, 'profiles/save', { profile: newer, revision: original.revision })
  const newId = await sampleReport(page)
  const recent = await get(page, 'job?id=' + newId)
  expect(recent.strategy_fingerprint).not.toEqual(original.strategy_fingerprint)
  return { original, recent }
}

test('同策略版本的报告、回测订单、重跑和单策略恢复互相独立', async ({ page }) => {
  test.setTimeout(150000)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('dialog', (d) => void d.accept())
  await connect(page)
  const { original, recent } = await twoVersions(page)
  await page.goto(
    base +
      '/research/?history_profile=A3-1&history_version=' +
      original.strategy_fingerprint +
      '#records',
  )
  await expect(page.locator('#history-scope')).toContainText(original.strategy_fingerprint.slice(0, 10))
  await expect(page.locator('#history .job-record')).toHaveCount(1)
  await page.locator('#history-scope').click()
  const search = page.locator('#history-query')
  await expect(page.locator('#history .job-record')).toHaveCount(2)
  await search.fill(original.strategy_fingerprint.slice(0, 10))
  await expect(page.locator('#history .job-row')).toHaveCount(1)
  await expect(page.locator('#history')).toContainText('库 v0')
  await page.locator('#history .job-row').click()
  const select = page.locator('#snapshot-version')
  await expect(select).toHaveValue(original.strategy_fingerprint)
  await expect(select.locator('option')).toHaveCount(2)
  await expect(page.locator('#profile')).toHaveValue('snapshot:report')
  await expect(page.locator('#bt-leverage')).toHaveValue(String(original.profile.rules.leverage))
  await page.locator('[data-report=orders]').click()
  const writes: string[] = []
  page.on('request', (r) => {
    if (r.method() === 'POST' && r.url().includes('/api/desk/')) writes.push(r.url())
  })
  await select.selectOption(recent.strategy_fingerprint)
  await expect(page).toHaveURL(/#job=[a-f0-9]+$/)
  await expect(select).toHaveValue(recent.strategy_fingerprint)
  await expect(page.locator('#report-orders')).toBeVisible()
  await expect(page.locator('#bt-summary')).toContainText('版本测试乙')
  await expect(page.locator('#bt-leverage')).toHaveValue('4')
  await expect(page.locator('#snapshot-run')).toHaveValue(recent.id)
  expect(
    writes.filter((s) => s.includes('backtest') || s.includes('restore') || s.includes('start')),
  ).toEqual([])
  await select.selectOption(original.strategy_fingerprint)
  await expect(select).toHaveValue(original.strategy_fingerprint)
  await expect(select).toBeEnabled()
  await shot(page, 'report-versions')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'report-versions-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.locator('#snapshot-restore').click()
  await expect(page.locator('#snapshot-note')).toContainText('已恢复')
  const library = await get(page, 'profiles')
  expect(library.revision).toBe(2)
  expect(library.factor_profiles.find((r: { id: string }) => r.id === 'A3-1')).toEqual(original.profile)
  await select.selectOption(recent.strategy_fingerprint)
  await expect(select).toHaveValue(recent.strategy_fingerprint)
  const response = page.waitForResponse((r) => r.url().endsWith('/desk/job/rerun'))
  await page.locator('#snapshot-rerun').click()
  const rerun = await (await response).json()
  expect(rerun.id).not.toEqual(recent.id)
  expect(rerun.strategy_fingerprint).toBe(recent.strategy_fingerprint)
  await expect(page.locator('#snapshot-run')).toHaveValue(rerun.id, { timeout: 35000 })
  await expect(page.locator('#snapshot-run option')).toHaveCount(2)
  await page.locator('#snapshot-records').click()
  await expect(page.locator('#history .job-row')).toHaveCount(3)
  await search.fill('版本测试乙')
  await expect(page.locator('#history .job-row')).toHaveCount(2)
  await page.locator('#history-all').check()
  await expect(page.locator('#history-remove')).toContainText('2')
  await shot(page, 'search-and-remove')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'search-and-remove-mobile')
  await page.locator('#history-remove').click()
  await expect(page.locator('#history')).toContainText('没有匹配')
  await search.fill('')
  await expect(page.locator('#history .job-row')).toHaveCount(1)
  await expect(page.locator('#history')).toContainText(original.strategy_fingerprint.slice(0, 10))
  expect(errors).toEqual([])
})

test('版本筛选只读取历史交易账本并保留原任务', async ({ page }) => {
  test.setTimeout(180000)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  const { original, recent } = await twoVersions(page)
  const account = await post(page, 'accounts/save', {
    label: '独立回放',
    exchange: 'gate',
    environment: 'paper',
  })
  async function launch(job_id: string) {
    const t = await post(page, 'runner/start', {
      job_id,
      account_id: account.id,
      revision: 1,
      follow: false,
    })
    await expect
      .poll(
        async () =>
          (await get(page, 'runners?task_id=' + t.id)).tasks.find((x: { id: string }) => x.id === t.id)
            .state,
        { timeout: 60000 },
      )
      .toBe('finished')
    return t
  }
  const a = await launch(original.id)
  const b = await launch(recent.id)
  await page.goto(base + '/#run')
  await page.locator('.rail-task-link[data-task="' + b.id + '"]').click()
  await page.locator('#terminal-fills-title').click()
  const selector = page.locator('#activity-version')
  await expect(selector).toHaveValue(recent.strategy_fingerprint)
  await expect(selector.locator('option')).toHaveCount(2)
  expect(recent.result.order_fills).toHaveLength(0)
  expect(original.result.order_fills.length).toBeGreaterThan(0)
  await expect(page.locator('#activity-table')).toContainText('无符合筛选条件')
  const writes: string[] = []
  page.on('request', (r) => {
    if (r.method() === 'POST' && r.url().includes('/runner/')) writes.push(r.url())
  })
  await selector.selectOption(original.strategy_fingerprint)
  await expect(page.locator('#activity-version-note')).toContainText('只读历史账本')
  await expect(page.locator('#activity-source')).toHaveValue(a.id)
  await expect(page.locator('#activity-table')).toContainText('现金余额')
  await expect(page.locator('.rail-task-link[aria-pressed=true]')).toHaveAttribute('data-task', b.id)
  await page.locator('[data-ledger=orders]').click()
  await expect(page.locator('#activity-table')).toContainText('止损距离')
  await shot(page, 'ledger-version')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'ledger-version-mobile')
  await page.locator('#activity-current').click()
  await expect(page.locator('#activity-source')).toHaveValue(b.id)
  await expect(page.locator('#activity-version-note')).toBeEmpty()
  await expect(page.locator('#activity-table')).toContainText('无符合筛选条件')
  await expect(page.locator('#activity-table')).not.toContainText('止损距离')
  expect(writes).toEqual([])
  expect(errors).toEqual([])
})

test('精细分仓的本金模块可启停、切换上限与取整方式', async ({ page }) => {
  await connect(page)
  await checkPrincipal(page, base)
})

test('正常暂停归类为已暂停，异常回执仍会提醒，查看监控不发送核验请求', async ({ page }) => {
  await connect(page)
  const raw = await get(page, 'runners')
  const acc = {
    id: 'paused-demo',
    exchange: 'gate',
    label: '离线测试',
    environment: 'testnet',
    revision: 1,
  }
  const frozen = {
    id: 'direct-' + 'a'.repeat(32),
    profile_id: 'A3-1',
    name: '暂停测试',
    symbol: 'ETH_USDT',
    exchange: 'gate',
    source: 'sample',
    direct: true,
    account_id: acc.id,
    sample_seconds: 60,
  }
  const task = {
    id: 'e'.repeat(32),
    account_id: acc.id,
    job_id: frozen.id,
    state: 'reconcile',
    generation: 5,
    direct: true,
    follow: true,
    remote: true,
    symbol: frozen.symbol,
    unresolved_order: false,
    touched: 1798588800,
    error: '',
  }
  const sends: string[] = []
  await page.route('**/api/desk/runner/**', async (r) => {
    if (r.request().method() === 'POST') sends.push(r.request().url())
    await r.fulfill({ json: {} })
  })
  await page.route('**/api/desk/job?id=' + frozen.id, (r) =>
    r.fulfill({
      json: {
        ...frozen,
        profile: { id: 'A3-1', name: frozen.name },
        result: { capital: 10, leverage: 2, position_mode: 'dual' },
      },
    }),
  )
  await page.route('**/api/desk/runners**', (r) =>
    r.fulfill({
      json: {
        ...raw,
        runner_online: true,
        accounts: [acc],
        tasks: [task],
        direct_runs: [frozen],
        selected_task: r.request().url().includes('task_id=') ? task.id : null,
        activity: null,
      },
    }),
  )
  await page.goto(base + '/#run')
  await page.locator('.rail-task-link[data-task="' + task.id + '"]').click()
  await expect(page.locator('#qx-run-state')).toHaveText('已暂停')
  await expect(page.locator('.rail-task-link .task-status')).toHaveText('已暂停')
  await expect(page.locator('#terminal-config-pane')).not.toContainText('待对账')
  await expect(page.locator('#terminal-monitor-log')).toBeHidden()
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#run-stage-monitor')).toBeVisible()
  await expect(page.locator('#terminal-review-confirm')).toBeVisible()
  await expect(page.locator('#terminal-pause-note')).toContainText('不会平仓')
  await shot(page, 'paused')
  await page.locator('#terminal-fills-title').click()
  task.unresolved_order = true
  await page.locator('#activity-refresh').click()
  await expect(page.locator('#qx-run-state')).toHaveText('需核查委托')
  await expect(page.locator('#terminal-feedback')).toContainText('委托回执')
  task.unresolved_order = false
  task.error = '执行端中断'
  await page.locator('#activity-refresh').click()
  await expect(page.locator('#terminal-feedback')).toHaveText(task.error)
  await expect(page.locator('#qx-run-state')).toHaveText('需核查委托')
  expect(sends).toEqual([])
})
