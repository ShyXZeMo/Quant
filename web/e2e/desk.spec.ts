import { expect, test, type Page } from '@playwright/test'
import { base, fits, password, shot, startWorkspace } from './harness'

import { syntheticTape } from './calibrated'
import {
  checkSourcePreparation,
  checkProjectionCopy,
  checkTemplateCombinations,
  chooseVariant,
} from './composition'

startWorkspace()
let serial = 0

async function register(page: Page) {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('response', (r) => {
    if (r.status() >= 500) errors.push(r.url())
  })
  page.on('dialog', (dialog) => void dialog.accept())
  // Use the offline tape even when the browser has access to the public exchange.
  await page.context().addInitScript(() => {
    const original = Storage.prototype.getItem
    Storage.prototype.getItem = function (key: string) {
      return original.call(this, key) ?? (key.startsWith('qx.tape.') ? 'sample' : null)
    }
  })
  await page.goto(base + '/')
  await page.locator('#user-register-tab').click()
  await page.locator('#workspace-username').fill('工作台' + ++serial)
  await page.locator('#workspace-password').fill(password)
  await page.locator('#workspace-user-submit').click()
  await expect(page.locator('#workspace-user-dialog')).toBeHidden()
  await expect(page.locator('#qx-source-name')).toHaveText('示例行情')
  return errors
}

async function replay(
  page: Page,
  profile: string,
  start = '2026-12-15T14:58',
  end = '2026-12-22T14:58',
  seconds = 10,
) {
  const submit = page.waitForRequest(
    (req) => req.url().endsWith('/desk/backtest') && !req.postDataJSON().lookup_only,
    { timeout: 20000 },
  )
  await page.goto(
    base + '/research/#profile=' + profile + '&start=' + start + '&end=' + end + '&sample=' + seconds,
  )
  await expect(page.locator('#profile')).toHaveValue(profile)
  await page
    .locator('#submit:visible,#status:has-text("已完成"),#status:has-text("运行中")')
    .first()
    .waitFor({ timeout: 6000 })
    .catch(() => {})
  if ((await page.locator('#submit').isVisible()) && (await page.locator('#submit').isEnabled()))
    await page.locator('#submit').click()
  expect((await submit).postDataJSON()).toMatchObject({ strategy_id: profile, sample_seconds: seconds })
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 30000 })
}

test('账号下拉和设置始终使用原交易台导航，旧网址只做跳转', async ({ page }) => {
  const errors = await register(page)
  const menu = page.locator('#workspace-user-menu')
  const trigger = page.locator('#workspace-user-open')
  const header = page.locator('.workspace-sidebar nav a')
  const expected = ['交易总览', '交易运行', '策略工作台', '回测研究', '事件情报']
  await expect(header).toHaveText(expected)
  await expect(page.getByText('打开运行面板', { exact: false })).toHaveCount(0)
  await expect(page.locator('#view-overview .gate-account-panel')).toBeVisible()
  await trigger.click()
  await expect(menu).toBeVisible()
  await expect(menu.locator('button')).toHaveText(['账号设置', '退出登录'])
  await expect(page.locator('#workspace-user-dialog')).toBeHidden()
  await shot(page, 'user-popover')
  await page.keyboard.press('Escape')
  await expect(menu).toBeHidden()
  await trigger.click()
  await page.locator('#account-heading-name').click()
  await expect(menu).toBeHidden()
  await trigger.click()
  await menu.getByText('账号设置').click()
  await expect(page).toHaveURL(base + '/#settings')
  await expect(page.locator('.pref-active')).toHaveText('当前工作区')
  await expect(header).toHaveText(expected)
  await expect(page.getByText('返回交易台')).toHaveCount(0)
  await page.getByRole('button', { name: '软件更新', exact: true }).click()
  await expect(page.locator('.pref-product')).toContainText('QuantXZeMo')
  await shot(page, 'settings-integrated')
  await header.nth(2).click()
  await expect(page.locator('#profile-list')).toBeVisible()
  await expect(page.locator('#settings-panel')).toBeHidden()
  await page.locator('#copy-profile').click()
  await page.locator('#p-name').fill('打开设置后保留这个草稿')
  await trigger.click()
  await menu.getByText('账号设置').click()
  await expect(page.locator('.pref-active')).toBeVisible()
  await header.nth(2).click()
  await expect(page.locator('#p-name')).toHaveValue('打开设置后保留这个草稿')
  await expect(page.locator('#profile-history')).toBeDisabled()
  await page.goto(base + '/lab/#settings')
  await expect(page).toHaveURL(base + '/#settings')
  await expect(page.locator('.pref-active')).toBeVisible()
  await page.setViewportSize({ width: 390, height: 820 })
  await fits(page)
  await page.locator('#nav-open').click()
  await trigger.click()
  await expect(menu).toBeVisible()
  await shot(page, 'user-popover-mobile')
  await menu.locator('#workspace-user-gate').click()
  await expect(page.locator('#nav-drawer')).toBeHidden()
  await shot(page, 'settings-integrated-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.goto(base + '/research/')
  await expect(trigger).toContainText('工作台')
  await trigger.click()
  await expect(menu).toBeVisible()
  await menu.locator('#workspace-user-gate').click()
  await expect(page).toHaveURL(base + '/#settings')
  await expect(page.locator('.pref-active')).toBeVisible()
  expect(errors).toEqual([])
})

test('退出工作台时同时清空回测、账号设置与后退历史', async ({ page, context }) => {
  const errors = await register(page)
  const research = await context.newPage()
  const lab = await context.newPage()
  // All tabs use the same offline source. Also create a real cross-page
  // history entry that could otherwise restore a cached signed-in page.
  await research.goto(base + '/#strategies')
  await expect(research.locator('#copy-profile')).toBeVisible()
  await research.goto(base + '/research/')
  await expect(research.locator('#profile option')).toHaveCount(16)
  await expect(research.locator('#profile option[value^="SQ15-"]')).toHaveCount(0)
  await lab.goto(base + '/lab/#strategies')
  await expect(lab).toHaveURL(base + '/#strategies')
  await expect(lab.locator('#copy-profile')).toBeVisible()
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-logout').click()
  await expect(page.locator('#workspace-user-form')).toBeVisible()
  await expect(lab.locator('#workspace-user-form')).toBeVisible()
  await expect(lab.locator('.studio')).toHaveCount(0)
  await expect(research.locator('#workspace-user-form')).toBeVisible()
  await research.goBack()
  await expect(research.locator('#workspace-user-form')).toBeVisible()
  await expect(research.locator('#copy-profile')).toBeHidden()
  expect((await page.request.get(base + '/api/desk/accounts')).status()).toBe(401)
  expect(errors).toEqual([])
})

test('单策略版本历史可导出和复制，保留资金和保证金模式且不恢复整库', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  const profiles = async () => (await page.request.get(base + '/api/desk/profiles')).json()
  const download = async (selector: string) => {
    const next = page.waitForEvent('download')
    await page.locator(selector).click()
    const file = await next
    const stream = await file.createReadStream()
    let json = ''
    stream.setEncoding('utf8')
    for await (const chunk of stream) json += chunk
    return JSON.parse(json).profile
  }
  await expect(page.locator('#p-id')).toHaveValue('A3-1')
  const stored = (catalog: { factor_profiles: { id: string }[] }) =>
    catalog.factor_profiles.find((p) => p.id === 'A3-1')
  const initial = stored(await profiles())
  expect(await download('#export-profile')).toEqual(initial)
  await page.locator('[aria-controls="strategy-step-4"]').first().click()
  await page.locator('#contract-margin-mode').selectOption('crossed')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const saved = await profiles()
  expect(stored(saved)).toMatchObject({ margin_mode: 'crossed' })
  expect(await download('#export-profile')).toEqual(stored(saved))
  await page.locator('#profile-history').click()
  await expect(page.locator('#profile-versions li')).toHaveCount(2)
  await expect(page.locator('#profile-versions [aria-label="查看回测 v1"]')).toHaveAttribute(
    'href',
    /history_profile=A3-1&history_version=[a-f0-9]{64}#records$/,
  )
  expect(await download('#profile-versions [aria-label="导出 v0"]')).toEqual(initial)
  expect(await download('#profile-versions [aria-label="导出 v1"]')).toEqual(stored(saved))
  await shot(page, 'strategy-history')
  await page.setViewportSize({ width: 360, height: 790 })
  await fits(page)
  await shot(page, 'strategy-history-mobile')
  await page.locator('#profile-versions [aria-label="复制为新策略 v0"]').click()
  await expect(page.locator('#profile-history-dialog')).toBeHidden()
  await expect(page.locator('#profile-history')).toBeDisabled()
  await expect(page.locator('#p-id')).toHaveValue('A3-1-2')
  await expect(page.locator('#p-name')).toHaveValue(/副本$/)
  await expect(page.locator('#contract-margin-mode')).toHaveValue('inherit')
  await fits(page)
  expect(await profiles()).toEqual(saved)
  expect(errors).toEqual([])
})

test('GateQuant 工作台复制策略、五步配置、保存与历史恢复', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#copy-profile').click()
  for (let step = 2; step <= 5; step++) await page.locator('#strategy-next').click()
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const read = async () => (await page.request.get(base + '/api/desk/profiles')).json()
  expect((await read()).revision).toBe(1)
  await page.locator('#qx-source-open').click()
  await page.locator('#qx-history summary').click()
  await page.locator('#qx-revisions').selectOption('0')
  await page.locator('#qx-restore').click()
  await expect.poll(async () => (await read()).revision).toEqual(2)
  expect((await read()).factor_profiles.some((p: { id: string }) => p.id === 'A3-1-2')).toBeFalsy()
  expect(errors).toEqual([])
})

test('因子库修改 MACD、图表预览、价格回撤和斐波那契导出', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#editor-indicators-tab').click()
  await expect.poll(() => page.locator('#factor-list button').count()).toBeGreaterThan(45)
  await page.locator('#indicator-template').selectOption('macd')
  await page.locator('#indicator-add').click()
  const fast = page.locator('#indicator-library-rows input[type=number]:visible').first()
  await fast.fill('14')
  await fast.press('Tab')
  await page.locator('#save-indicator-catalog').click()
  await expect(page.locator('#indicator-library-message')).toContainText('已保存')
  await page.locator('#indicator-preview').click()
  await expect(page.locator('#indicator-chart-preview')).toContainText('ETH_USDT')
  await page.goto(base + '/research/#replay')
  // Pin a completed UTC+8 session. The current day can have just one candle.
  await expect(page.locator('#ir-date')).toHaveValue(/\d{4}-\d\d-\d\d/)
  await page.locator('#ir-date').fill('2026-12-18')
  await expect(page.locator('#ir-end')).toBeEnabled()
  await page.locator('#ir-end').click()
  await page.locator('#ir-basis').selectOption('low')
  await page.locator('#ir-min').selectOption('0.1')
  await expect(page.locator('#ir-min')).toHaveValue('0.1')
  await page.locator('#ir-min').selectOption('0')
  await expect(page.locator('#ir-list')).toContainText(/\d\d:\d\d/)
  await page.locator('#ir-fib').click()
  const chart = page.locator('#ir-chart')
  const b = (await chart.boundingBox())!
  for (const [x, y] of [
    [0.3, 0.16],
    [0.62, 0.48],
  ])
    await page.mouse.click(b.x + b.width * x, b.y + b.height * y)
  await expect(page.locator('.ir-study')).toContainText('斐波那契回撤')
  const csv = page.waitForEvent('download')
  await page.locator('#ir-export').click()
  expect((await csv).suggestedFilename()).toMatch(/ETH_USDT.+drawdown\.csv$/)
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  expect(errors).toEqual([])
})

test('回测、开仓依据、交易运行和三类流水使用同一份结果', async ({ page }) => {
  test.setTimeout(105000)
  const errors = await register(page)
  const frozenRequest = () =>
    page.waitForRequest(
      (r) =>
        r.url().includes('/api/desk/terminal/candles?') &&
        /^[a-f0-9]{64}$/.test(r.headers()['x-quant-tape'] || ''),
    )
  const replayChart = frozenRequest()
  await replay(page, 'A3-1')
  const tape = (await replayChart).headers()['x-quant-tape']
  const history = await (await page.request.get(base + '/api/desk/jobs')).json()
  const report = await (
    await page.request.get(base + '/api/desk/job?id=' + history.research_jobs[0].id)
  ).json()
  expect(tape).toBe(report.result.archive)
  await page.locator('[data-report=evidence]').click()
  await expect(page.locator('.qx-inspector')).toContainText('开仓依据')
  await expect(page.locator('.qx-inspector')).toContainText('LLV')
  const runChart = frozenRequest()
  await page.locator('#qx-open-run').click()
  await expect(page.locator('#qx-run-state')).toHaveText('待启动')
  expect((await runChart).headers()['x-quant-tape']).toBe(tape)
  await page.locator('#qx-params').click()
  await page.locator('#qx-run-confirm').click()
  await expect(page.locator('#qx-run-state')).toHaveText('已核对', { timeout: 70000 })
  await expect(page.locator('#terminal-account-error')).toBeEmpty()
  for (const step of ['data', 'regime', 'signal', 'execution', 'monitor']) {
    await page.locator('#run-node-' + step).click()
    await expect(page.locator('#run-stage-' + step)).toBeVisible()
    if (step === 'signal') {
      await expect(page.locator('#run-stage-signal .flow-path').first()).toBeVisible()
      await shot(page, 'signal-decision')
    }
  }
  await page.locator('#terminal-fills-title').click()
  await expect(page.locator('#activity-table')).toContainText('现金余额')
  await page.locator('[data-ledger=closed_trades]').click()
  await expect(page.locator('#activity-table')).toContainText('成交时间')
  await page.locator('[data-ledger=orders]').click()
  await expect(page.locator('#activity-table')).toContainText('止损距离')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.locator('#terminal-flow-title').click()
  await page.locator('#run-node-signal').click()
  await shot(page, 'signal-mobile')
  await fits(page)
  expect(errors).toEqual([])
})

test('选定 OKX 后，指标预览和 D2 报告沿用平台并显示多周期依据', async ({ page }) => {
  test.setTimeout(90000)
  const errors = await register(page)
  await page.locator('#qx-source-open').click()
  await page.locator('#qx-source-venue').selectOption('okx')
  const symbols = page.waitForResponse((r) => r.url().includes('/api/desk/symbols?exchange=okx'))
  await page.locator('#qx-source-confirm').click()
  expect((await symbols).ok()).toBeTruthy()
  await page.goto(base + '/#strategies')
  await page.locator('#editor-indicators-tab').click()
  await expect.poll(() => page.locator('#factor-list button').count()).toBeGreaterThan(45)
  const candles = page.waitForResponse((r) => r.url().includes('/api/desk/terminal/candles?'))
  await page.locator('#indicator-preview').click()
  expect((await (await candles).json()).exchange).toBe('okx')
  await expect(page.locator('#indicator-chart-preview')).toContainText('ETH_USDT')
  await replay(page, 'D2-1', '2026-10-01T00:00', '2026-10-08T00:00', 60)
  await expect(page.locator('#ir-venue')).toHaveValue('okx')
  const jobs = await (await page.request.get(base + '/api/desk/jobs')).json()
  expect(jobs.research_jobs[0].exchange).toBe('okx')
  await page.locator('[data-report=evidence]').click()
  const proof = page.locator('.qx-inspector')
  await expect(proof).toContainText('5 分钟量比')
  await expect(proof).toContainText('仅允许已有持仓加仓')
  await expect(proof).toContainText('vol_ratio >=')
  await page.locator('[data-report=metrics]').click()
  await expect(page.locator('.equity-chart a').first()).toHaveAttribute(
    'href',
    /^#replay\/okx\/ETH_USDT\//,
  )
  await page.locator('[data-report=data]').click()
  const downloaded = page.waitForEvent('download')
  await page.getByRole('button', { name: '下载报告 JSON' }).click()
  expect((await downloaded).suggestedFilename()).toMatch(/^okx-ETH_USDT-.*\.json$/)
  await page.locator('[data-report=evidence]').click()
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  expect(errors).toEqual([])
})

test('新建评分策略能在回测页按保存版本执行', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#new-profile').click()
  await page.locator('#p-name').fill('测试评分配置')
  await expect(page.locator('#signal-method')).toHaveCount(0)
  await page.locator('[data-strategy-step="3"]').click()
  const scores = page.locator('#cmp-direction-scores')
  await scores.getByRole('button', { name: '添加方向评分' }).click()
  await scores.getByRole('button', { name: '加入多空入场条件' }).click()
  await page.locator('[data-strategy-step="4"]').click()
  await expect(page.locator('#rule-sizing')).toContainText(/1 手约.*暂不可开仓/, { timeout: 15000 })
  await page.locator('#factor-step-4 [data-rule-field="size"]').fill('50')
  await expect(page.locator('#rule-sizing')).toContainText(/期初权益.*多头.*手.*空头.*手/, {
    timeout: 15000,
  })
  const saved = page.waitForResponse((r) => r.url().endsWith('/profiles/save'))
  await page.locator('#save-profile').click()
  expect((await saved).ok()).toBeTruthy()
  const profile = (
    await (await page.request.get(base + '/api/desk/profiles')).json()
  ).factor_profiles.find((p: { name: string }) => p.name === '测试评分配置')
  await replay(page, profile.id, '2026-10-01T00:00', '2026-10-04T00:00', 60)
  await page.locator('[data-report=evidence]').click()
  await expect(page.locator('.qx-inspector')).toContainText('开仓依据')
  expect(errors).toEqual([])
})

test('Gate 主网核验区分未保存的凭据、403 和只读快照', async ({ page }) => {
  const errors = await register(page)
  const a = {
    id: 'fixture-gate',
    revision: 1,
    exchange: 'gate',
    environment: 'live',
    label: '主网只读测试',
  }
  const snapshot = {
    checked_at: Math.floor(Date.now() / 1000),
    mode: 'single',
    equity: 48,
    available: 46,
    unrealized: -2,
    positions: [],
  }
  const requests: unknown[] = []
  const denied =
    'Gate 主网 · USDT 永续账户（HTTP 403 · IP_FORBIDDEN）请求 IP 不在该密钥的白名单中。请核对运行 QuantXZeMo 的电脑或服务器的公网出口 IP，保留白名单限制。'
  await page.route('**/api/desk/accounts', (route) =>
    route.fulfill({ json: { accounts: [{ ...a, snapshot }], live_enabled: false } }),
  )
  await page.route('**/api/desk/accounts/verify', (route) => {
    requests.push(route.request().postDataJSON())
    return route.fulfill(
      requests.length === 1
        ? { status: 422, json: { error: denied } }
        : { json: { ...a, snapshot: { ...snapshot, mode: 'view', equity: null } } },
    )
  })
  await page.goto(base + '/#run')
  await page.locator('#account-open').click()
  const status = page.locator('#account-result')
  const info = page.locator('#account-details')
  const verify = page.locator('#account-verify')
  await expect(page.locator('#account-selector')).toHaveValue(a.id)
  await expect(page.locator('#account-environment-note')).toContainText('绑定后自动只读核验')
  await expect(page.locator('#account-environment-note')).toContainText('永续合约读取权限')
  await expect(info).toContainText('单向持仓')
  await page.locator('#api-key').fill('fixture-unsaved')
  await verify.click()
  await expect(status).toContainText('新凭据尚未保存')
  await expect(page.locator('#api-key')).toHaveValue('fixture-unsaved')
  expect(requests).toHaveLength(0)
  await page.locator('#api-key').clear()
  await verify.click()
  await expect(status).toHaveText(denied)
  await expect(status).toHaveClass(/negative/)
  await expect(info).toBeEmpty()
  expect(requests).toEqual([{ id: a.id, revision: a.revision }])
  await page.setViewportSize({ width: 390, height: 844 })
  expect(
    await page.locator('#account-dialog').evaluate((node) => node.scrollWidth <= node.clientWidth + 1),
  ).toBe(true)
  await verify.click()
  await expect(status).toContainText('核验成功')
  await expect(status).not.toHaveClass(/negative/)
  await expect(info).toContainText('仅查看')
  await expect(info.locator('dd').first()).toHaveText('—')
  await expect(info).toContainText('暂不计算总权益')
  await expect(page.locator('#account-environment-note')).toContainText('绑定后自动只读核验')
  expect(requests).toHaveLength(2)
  expect(errors).toEqual([])
})

test('四平台五个账户分别补跑回测、批量启动和切换流水', async ({ page }) => {
  test.setTimeout(120_000)
  const errors = await register(page)
  await page.goto(base + '/#run')
  await page.locator('#account-open').click()
  for (const [i, venue] of ['gate', 'gate', 'bitget', 'okx'].entries()) {
    if (i) await page.locator('#account-add').click()
    await page.locator('#account-platform').selectOption(venue)
    await page.locator('#account-alias').fill('趋势策略' + (i + 1))
    await page.locator('#account-submit').click()
    await expect(page.locator('#account-result')).toContainText('趋势策略' + (i + 1))
  }
  await page.locator('#account-add').click()
  await page.locator('#account-mode').selectOption('live')
  await expect(page.locator('#account-environment-note')).toContainText('绑定后自动只读核验')
  await expect(page.locator('#api-key')).toBeVisible()
  await page.locator('#account-platform').selectOption('okx')
  await expect(page.locator('#api-passphrase')).toBeVisible()
  await page.locator('#account-close').click()
  await replay(page, 'A3-1', '2026-10-01T00:00', '2026-10-02T00:00', 60)
  await page.locator('[data-report=evidence]').click()
  await page.locator('#qx-open-run').click()
  await expect(page.locator('.rail-account')).toHaveCount(4)
  await page.locator('.rail-account .rail-account-add').first().click()
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  const history = await page.locator('#batch-profile option').nth(1).getAttribute('value')
  expect(history).toMatch(/^[a-f0-9]{32}$/)
  await page.locator('#batch-profile').selectOption(history!)
  await page.locator('#batch-follow').selectOption('fixed')
  const chosen = page.locator('.batch-target input[type=checkbox]')
  await expect(chosen).toHaveCount(4)
  for (let i = 0; i < 4; i++) await chosen.nth(i).check()
  const second = page.locator('.batch-target').nth(1)
  await second.locator('input[type=number]').first().fill('500')
  await page.locator('#batch-add-account').click()
  await page.locator('#account-platform').selectOption('binance')
  await page.locator('#account-alias').fill('趋势策略5')
  await page.locator('#account-submit').click()
  await expect(page.locator('.batch-target input:checked')).toHaveCount(5)
  await expect(second.locator('input[type=number]').first()).toHaveValue('500')
  await page.locator('#batch-submit').click()
  await expect(page.locator('#batch-ack')).toBeVisible({ timeout: 60000 })
  await expect(page.locator('.batch-result a')).toHaveCount(5)
  await expect(page.locator('#batch-confirm .approval-account')).toHaveCount(5)
  await page.locator('#batch-ack').check()
  const submitted = page.waitForResponse((r) => r.url().endsWith('/runner/batch'))
  await page.locator('#batch-accept').click()
  const tasks = await (await submitted).json()
  expect(new Set(tasks.map((t: { id: string }) => t.id)).size).toEqual(5)
  expect(new Set(tasks.map((t: { job_id: string }) => t.job_id)).size).toEqual(5)
  const cards = page.locator('.rail-task-link')
  await expect(cards).toHaveCount(5)
  await expect(cards.locator('.task-status')).toHaveText(Array(5).fill('已核对'), { timeout: 45000 })
  const labels = page.locator('.rail-account .rail-account-heading strong')
  const original = Array.from({ length: 5 }, (_, i) => '趋势策略' + (i + 1))
  await expect(labels).toHaveText(original)
  await page.locator('.rail-account').filter({ hasText: '趋势策略2' }).locator('.rail-task-link').click()
  await expect(page.locator('#qx-run-symbol')).toContainText('趋势策略2')
  await expect(labels).toHaveText(original)
  await expect(page.locator('#terminal-account-error')).toBeEmpty()
  const info = await (await page.request.get(base + '/api/desk/job?id=' + tasks[1].job_id)).json()
  expect(info.result.capital).toBe(500)
  const frozen = page.locator('[data-horizon="report"]')
  const horizon = page.locator('[data-chart-action="latest"]')
  await expect(frozen).toContainText(/回测依据 · 1 分钟采样/)
  await expect(horizon).toHaveText('回到最新')
  await horizon.click()
  await expect(horizon).toHaveText('回到任务')
  await expect(page.locator('[data-horizon="latest"]')).toBeVisible()
  await horizon.click()
  await expect(frozen).toContainText('回测依据 · 1 分钟采样')
  await page.reload()
  await expect(page.locator('#qx-run-symbol')).toContainText('趋势策略2')
  await expect(frozen).toContainText('回测依据 · 1 分钟采样')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.locator('#terminal-list-toggle[aria-expanded=false]').click()
  const rail = page.locator('.terminal-rail')
  const toggle = page.locator('#terminal-list-toggle')
  await expect(rail).toBeInViewport({ ratio: 0.98 })
  await shot(page, 'rail-mobile')
  const railBox = (await rail.boundingBox())!
  expect((await toggle.boundingBox())!.x).toBeGreaterThanOrEqual(railBox.x + railBox.width)
  await page.locator('.rail-account .rail-account-add').first().click()
  await expect(page.locator('#batch-submit')).toBeInViewport()
  const body = await page.locator('#batch-scroll').boundingBox()
  const footer = await page.locator('.batch-actions').boundingBox()
  expect(body!.y + body!.height).toBeLessThanOrEqual(footer!.y + 1)
  expect(await page.locator('#batch-scroll').evaluate((node) => node.scrollTop)).toBe(0)
  await fits(page)
  await page.locator('#batch-close').click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await page.locator('.rail-account').filter({ hasText: '趋势策略5' }).locator('.rail-task-link').click()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await fits(page)
  await page.reload()
  await expect(toggle).toHaveAttribute('aria-expanded', 'true')
  await toggle.click()
  await expect(rail).toBeHidden()
  await expect(toggle).toHaveAttribute('aria-expanded', 'false')
  await expect(page.locator('#qx-run-symbol')).toContainText('币安')
  await expect(page.locator('#terminal-account-error')).toBeEmpty()
  expect(errors).toEqual([])
})

test('历史权益预设和手填只进入回测，已保存版本和草稿都保留原策略启动金额', async ({ page }) => {
  const errors = await register(page)
  const profiles = async () => (await page.request.get(base + '/api/desk/profiles')).json()
  const catalog = await profiles()
  const original = catalog.factor_profiles.find((p: { id: string }) => p.id === 'A3-1')
  expect(catalog.research_defaults['A3-1'].initial_usdt).toBe(10)
  const originalBudget = original.rules.replay.capital_usdt
  expect(originalBudget).toBeGreaterThan(0)
  const preview = async () =>
    (
      await page.request.post(base + '/api/desk/runner/preview', {
        headers: { 'X-QuantXZeMo': '1', 'X-Quant-Tape': 'sample', 'X-Quant-Page': 'terminal' },
        data: {
          strategy_id: 'A3-1',
          revision: catalog.revision,
          symbol: 'ETH_USDT',
          sample_seconds: 60,
          source: 'sample',
        },
      })
    ).json()
  const open = async () => {
    await page.goto(base + '/#strategies')
    await expect(page.locator('#p-id')).toHaveValue('A3-1')
    await page.locator('[aria-controls="strategy-step-5"]').first().click()
  }
  // Keep even the unsaved draft local to this isolated workspace.
  await open()
  const budget = page.locator('#history-capital')
  const picks = page.locator('#history-equity button')
  await expect(budget).toHaveValue('10')
  await expect(picks).toHaveText(['10', '50', '100', '500', '1,000'])
  await page.locator('#history-equity [data-capital="100"]').click()
  await expect(budget).toHaveValue('100')
  await expect(picks.nth(2)).toHaveAttribute('aria-pressed', 'true')
  await shot(page, 'history-capital')
  await budget.fill('0')
  await page.locator('#strategy-backtest').click()
  await expect(budget).toBeFocused()
  await budget.fill('37.25')
  await expect(page.locator('#history-equity [aria-pressed="true"]')).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 820 })
  await fits(page)
  await shot(page, 'history-capital-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  const request = page.waitForRequest(
    (r) =>
      r.url().endsWith('/desk/backtest') && r.postDataJSON().research_settings?.initial_usdt === 37.25,
  )
  await page.locator('#strategy-backtest').click()
  await expect(page.locator('#bt-capital')).toHaveValue('37.25')
  expect((await request).postDataJSON().research_settings.initial_usdt).toBe(37.25)
  await open()
  await expect(budget).toHaveValue('10')
  await page.locator('[aria-controls="strategy-step-4"]').first().click()
  await page.locator('#contract-margin-mode').selectOption('crossed')
  await page.locator('#strategy-next').click()
  await page.locator('#history-equity [data-capital="100"]').click()
  const popup = page.waitForEvent('popup')
  await page.locator('#strategy-backtest').click()
  const draft = await popup
  await expect(draft.locator('#bt-capital')).toHaveValue('100')
  await draft.close()
  expect((await preview()).result.capital).toBe(originalBudget)
  expect(await profiles()).toEqual(catalog)
  expect(errors).toEqual([])
})

test('工作台第五步按当前策略选择账户，旧参数报告只能显式选取', async ({ page }) => {
  const errors = await register(page)
  await replay(page, 'A3-1', '2026-10-01T00:00', '2026-10-02T00:00', 60)
  await page.goto(base + '/#strategies')
  await expect(page.locator('#p-id')).toHaveValue('A3-1')
  for (let step = 2; step <= 5; step++) await page.locator('#strategy-next').click()
  await page.locator('#launch-mode').selectOption('demo')
  await page.locator('#activate-profile').click()
  await expect(page.locator('#batch-mode')).toHaveValue('demo')
  await expect(page.locator('#batch-strategy')).toHaveValue('A3-1')
  await expect(page.locator('#batch-risk')).toContainText('双向持仓')
  await page.locator('#batch-mode').selectOption('live')
  await expect(page.locator('#batch-feedback')).toContainText('请添加主网实盘账户')
  await expect(page.locator('#batch-policy')).toContainText('所有者确认')
  await expect(page.locator('#batch-description')).toContainText('公开行情')
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await expect(page.locator('#batch-submit')).toBeDisabled()
  const prior = (await page.locator('#batch-profile option').nth(1).getAttribute('value')) as string
  expect(prior).toMatch(/^[a-f0-9]{32}$/)
  await page.locator('#batch-close').click()
  await page.locator('[aria-controls="strategy-step-1"]').first().click()
  await page.locator('#strategy-identity summary').click()
  await page.locator('#p-name').fill('同编号的新配置')
  for (let step = 2; step <= 5; step++) await page.locator('#strategy-next').click()
  await page.locator('#launch-mode').selectOption('paper')
  await page.locator('#activate-profile').click()
  await expect(page.locator('#batch-mode')).toHaveValue('paper')
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await page.locator('#batch-profile').selectOption('')
  await expect(page.locator('#batch-create')).toBeVisible()
  await page.locator('#batch-profile').selectOption(prior)
  await expect(page.locator('#batch-description')).toContainText('历史快照')
  const state = await (await page.request.get(base + '/api/desk/runners')).json()
  expect(state.tasks).toEqual([])
  expect(state.live_enabled).toBe(false)
  expect(errors).toEqual([])
})

test('所有内置策略可以选择实盘环境，切换不授权也不发单', async ({ page }) => {
  test.setTimeout(90000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  const cards = page.locator('#profile-list [data-profile-id]')
  await expect(cards).toHaveCount(16)
  const ids = await cards.evaluateAll((rows) => rows.map((el) => el.getAttribute('data-profile-id')))
  expect(new Set(ids).size).toBe(16)
  expect(ids).toEqual(expect.arrayContaining(['HS-OI-BTC-N', 'HS-OI-ETH-N']))
  expect(ids).not.toContain('SQ15-BTC')
  expect(ids).not.toContain('SQ15-ETH')
  expect(ids.filter((id) => id?.startsWith('ETH-A1'))).toEqual(['ETH-A1'])
  for (let n = 2; n <= 5; n++) await page.locator('#strategy-next').click()
  for (const id of ids) {
    await page.locator('#profile-list [data-profile-id="' + id + '"]').click()
    const mode = page.locator('#launch-mode')
    await expect(mode, String(id)).toBeEnabled()
    await mode.selectOption('live')
    await expect(mode).toHaveValue('live')
    await expect(page.locator('#launch-mode-note')).toContainText('默认关闭')
    if (id === 'A3-1' || id === 'D2-1')
      await expect(page.locator('#launch-mode-note')).toContainText('双向持仓')
    await expect(page.locator('#activate-profile'), String(id)).toBeEnabled()
  }
  const state = await (await page.request.get(base + '/api/desk/runners')).json()
  expect(state.live_enabled).toBe(false)
  expect(state.tasks).toEqual([])
  expect(errors).toEqual([])
})

test('策略需要历史数据或保护止损时只说明一次原因，切换后恢复账户核对', async ({ page }) => {
  const errors = await register(page)
  const eligibility = '交易所执行要求多、空两个方向都设置保护止损。'
  const history = '历史校准指令仅限回测，不能启动交易账户。'
  const report = {
    id: 'frozen-test',
    profile_id: 'History-only',
    name: '旧回测',
    symbol: 'ETH_USDT',
    exchange: 'gate',
    start: '2026-01-01',
    end: '2026-01-02',
    source: 'calibrated',
    sample_seconds: 60,
  }
  const calls: string[] = []
  let failed = false
  const sample = {
    id: 'demo-review',
    label: '离线账户',
    environment: 'demo',
    revision: 1,
    exchange: 'gate',
    snapshot: {
      mode: 'single',
      checked_at: Math.floor(Date.now() / 1000),
      equity: 1000,
      available: 1000,
      positions: [],
    },
  }
  await page.route('**/api/desk/runners**', async (route) => {
    const response = await route.fetch()
    await route.fulfill({
      response,
      json: { ...(await response.json()), accounts: [sample], reports: [report] },
    })
  })
  await page.route('**/api/desk/job?id=frozen-test', (route) =>
    route.fulfill({
      json: {
        ...report,
        profile: { id: report.profile_id, projection: {} },
        result: { position_mode: 'single', exchange_block: history },
      },
    }),
  )
  await page.route('**/api/desk/runner/preview', async (route) => {
    const key = route.request().postDataJSON().strategy_id
    if (key === 'ETH-A1' && !failed) {
      failed = true
      return route.fulfill({ status: 422, json: { error: '读取暂时失败' } })
    }
    const response = await route.fetch()
    const data = await response.json()
    if (key === 'D2-1') data.result.exchange_block = eligibility
    await route.fulfill({ response, json: data })
  })
  await page.route(
    /\/api\/desk\/(?:accounts\/verify|runner\/(?:prepare|review|batch|limits))\b/,
    async (route) => {
      calls.push(route.request().url())
      await route.abort()
    },
  )
  await page.goto(base + '/#overview')
  await page.locator('.account-status .wallet-play').first().click()
  const pick = page.locator('#batch-strategy')
  const block = page.locator('#batch-block')
  const send = page.locator('#batch-submit')
  await pick.selectOption('D2-1')
  await expect(block).toContainText(eligibility)
  await expect(page.getByText(eligibility)).toHaveCount(1)
  await expect(page.locator('#batch-edit')).toHaveAttribute('href', '#strategies/D2-1')
  await expect(page.locator('#batch-reload')).toBeHidden()
  await expect(page.locator('#batch-targets .batch-target')).toHaveCount(0)
  await expect(page.locator('#batch-add-account')).toBeHidden()
  await expect(send).toBeDisabled()
  await page.setViewportSize({ width: 375, height: 760 })
  await pick.selectOption(report.profile_id)
  await expect(block).toContainText(history)
  await expect(page.locator('#batch-block-title')).toContainText('历史回测')
  await expect(page.locator('#batch-edit')).toBeHidden()
  await expect(page.locator('#batch-study')).toHaveAttribute('href', /job=frozen-test/)
  await expect(send).toBeDisabled()
  await fits(page)
  await pick.selectOption('ETH-A1')
  await expect(block).toContainText('读取暂时失败')
  await expect(page.locator('#batch-study')).toHaveAttribute('href', /profile=ETH-A1/)
  await page.locator('#batch-reload').click()
  await expect(block).toBeHidden()
  const budget = page.locator('#batch-targets .batch-target input[type=number]').first()
  await expect(budget).toHaveAttribute('aria-invalid', 'true')
  await expect(send).toBeDisabled()
  await budget.fill('10')
  await expect(send).toBeEnabled()
  await pick.selectOption('A3-1')
  await expect(block).toBeHidden()
  await expect(page.locator('#batch-targets .batch-target')).toHaveCount(1)
  await expect(page.locator('#batch-edit')).toBeHidden()
  await expect(send).toBeEnabled()
  expect(calls).toEqual([])
  expect(errors).toEqual([])
})

test('双向实盘按报告匹配账户，界面不改策略或开启执行', async ({ page }) => {
  const errors = await register(page)
  await replay(page, 'D2-1', '2026-10-01T00:00', '2026-10-02T00:00', 60)
  const path = base + '/api/desk/runners'
  const saved = await (await page.request.get(path)).json()
  const id = saved.reports.find((r: { profile_id: string }) => r.profile_id === 'D2-1').id
  const report = await (await page.request.get(base + '/api/desk/job?id=' + id)).json()
  expect(report.result.position_mode).toBe('dual')
  expect(report.result.exchange_block).toBeNull()
  await page.goto(base + '/#strategies')
  await page.locator('#profile-list [data-profile-id="D2-1"]').click()
  await expect(page.locator('#p-id')).toHaveValue('D2-1')
  for (let n = 2; n <= 5; n++) await page.locator('#strategy-next').click()
  await page.locator('#launch-mode').selectOption('live')
  // Synthetic accounts exist only in this read response. The server keeps its
  // offline tape, empty account store and default disabled live switch.
  await page.route('**/api/desk/runners', async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    data.accounts = ['dual', 'single', 'view', 'busy'].map((mode) => ({
      id: mode,
      environment: 'live',
      label: mode,
      exchange: 'gate',
      revision: 1,
      snapshot: {
        mode: mode === 'busy' ? 'dual' : mode,
        checked_at: Math.floor(Date.now() / 1000),
        available: 5000,
        positions: mode === 'busy' ? [{ size: 1 }] : [],
      },
    }))
    for (const r of data.reports) if (r.id === id) r.source = 'public'
    await route.fulfill({ response, json: data })
  })
  await page.locator('#activate-profile').click()
  await page.locator('#batch-profile').selectOption(id)
  const box = (id: string) => page.locator('#batch-targets input[data-account="' + id + '"]')
  await expect(box('dual')).toBeEnabled()
  await box('dual').check()
  await expect(box('single')).toBeEnabled()
  await expect(page.locator('.batch-mode-change')).toContainText('单向持仓 → 双向持仓')
  for (const other of ['view', 'busy']) await expect(box(other)).toBeDisabled()
  await expect(page.locator('#batch-risk')).toContainText('双向持仓')
  await expect(page.locator('#batch-policy')).toContainText('所有者确认')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await expect(page.locator('#batch-live-phrase')).toHaveCount(0)
  const after = await (await page.request.get(path)).json()
  expect(after.live_enabled).toBe(false)
  expect(after.tasks).toEqual([])
  expect(after.accounts).toEqual(saved.accounts)
  expect(errors).toEqual([])
})

test('ETH A1 无校准版可复制编辑、回测并按同一依据运行', async ({ page }) => {
  test.setTimeout(135000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  const tile = page.locator('#profile-list [data-profile-id="ETH-A1"]')
  await expect(tile).toContainText('无校准')
  await tile.click()
  await page.locator('#copy-profile').click()
  await expect(page.locator('#stage-reference')).toHaveValue('BTC_USDT')
  await expect(page.locator('#module-field-filter')).toHaveValue('basis')
  await expect(page.locator('#module-field-entry')).toHaveValue('adaptive')
  await expect(page.locator('#module-field-weighting option[value=model]')).toBeEnabled()
  await expect(page.locator('#module-field-pilot')).toHaveValue('20')
  await expect(page.locator('#module-field-deep_pullback')).toHaveValue('')
  await expect(page.locator('#module-field-budget')).toHaveValue('3')
  await expect(page.locator('#stage-margin-pct')).toHaveValue('10')
  await expect(page.locator('#stage-cap')).toHaveValue('7500')
  await expect(page.locator('#stage-leverage')).toHaveValue('200')
  for (let step = 2; step <= 4; step++) await page.locator('#strategy-next').click()
  await page.locator('[data-risk-tab=stop]').click()
  await expect(page.locator('#stage-exit-method')).toHaveValue('bands')
  await expect(page.locator('#stage-atr')).toHaveValue('11.5')
  await expect(page.locator('#stage-stop-max')).toBeVisible()
  await expect(page.locator('#stage-stop-max')).toHaveValue('3.98')
  await page.locator('[data-risk-tab=take]').click()
  await expect(page.locator('#stage-reward')).toHaveValue('1')
  await expect(page.locator('#stage-take-min')).toHaveValue('0.32')
  await page.locator('#strategy-next').click()
  await page.locator('#launch-mode').selectOption('live')
  await expect(page.locator('#launch-mode-note')).toContainText('实盘默认关闭')
  await expect(page.locator('#launch-mode-note')).not.toContainText('允许双向持仓')
  await page.locator('#launch-mode').selectOption('paper')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const catalog = await (await page.request.get(base + '/api/desk/profiles')).json()
  const copy = catalog.managed_profiles.find(
    (p: { name: string }) => p.name.includes('无校准') && p.name.endsWith('副本'),
  )
  expect(copy).toBeDefined()
  expect(copy.id).not.toBe('ETH-A1')
  expect(copy.execution_modules).toMatchObject({
    market: { filter: 'basis' },
    entry: { entry: 'adaptive', confirm: 300 },
    allocation: { pilot: 20, pullback: 0.007 },
    context: { cap: 7500, reference: 'BTC_USDT', opposite: 'ignore' },
  })
  expect(catalog.archive_only).not.toContain('ETH-A1')
  const presets = [...catalog.factor_profiles, ...catalog.managed_profiles].map(
    (p: { id: string }) => p.id,
  )
  expect(presets.filter((s: string) => s.startsWith('ETH-A1') && s !== copy.id)).toEqual(['ETH-A1'])
  expect(presets).toContain('UT-A1')
  expect(copy.execution_modules.context.atr_exits).toEqual({
    stop: [1.2, 3.98],
    take: [0.32, 1.8],
    take_multiple: 1,
  })
  expect(copy.execution_modules.context.atr_multiple).toBe(11.5)
  expect(copy.execution_modules.context.reward_risk).toBeUndefined()
  await replay(page, 'ETH-A1', '2026-10-01T00:00', '2026-10-08T00:00', 60)
  await page.locator('[data-report=evidence]').click()
  await expect(page.locator('.qx-inspector')).toContainText('基差分位')
  await expect(page.locator('.qx-inspector')).toContainText('信号 ATR')
  await page.locator('#qx-open-run').click()
  await expect(page.locator('#qx-run-state')).toHaveText('待启动')
  await page.locator('#qx-params').click()
  await page.locator('#qx-run-confirm').click()
  await expect(page.locator('#qx-run-state')).toHaveText('已核对', { timeout: 70000 })
  await expect(page.locator('#terminal-account-error')).toBeEmpty()
  expect(errors).toEqual([])
})

test('通用分仓从工作台保存，按交易所生成回测并启动', async ({ page }) => {
  test.setTimeout(60000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#copy-profile').click()
  for (let i = 2; i <= 4; i++) await page.locator('#strategy-next').click()
  await page.locator('#execution-family').selectOption('stage')
  await expect(page.locator('#stage-cap')).toHaveValue('50')
  await page.locator('#stage-cap').fill('80')
  await page.locator('[data-risk-tab="allocation"]').click()
  await expect(page.locator('#stage-hedge')).toHaveValue('dual')
  await expect(page.locator('#stage-sharing')).toHaveValue('shared')
  await expect(page.locator('#module-field-weighting option[value="model"]')).toBeEnabled()
  await page.locator('#module-field-pilot').fill('40')
  await page.locator('#module-field-addition').selectOption('standard')
  await page.locator('#strategy-next').click()
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  await page.locator('#activate-profile').click()
  await expect(page.locator('#batch-strategy')).toHaveValue('A3-1-2')
  await page.locator('#batch-profile').selectOption('')
  await page.locator('#batch-days').selectOption('1')
  await page.locator('#batch-platform').selectOption('okx')
  const submitted = page.waitForRequest(
    (r) => r.url().endsWith('/desk/backtest') && !r.postDataJSON().lookup_only,
  )
  await page.locator('#batch-create').click()
  expect((await submitted).postDataJSON()).toMatchObject({ strategy_id: 'A3-1-2', exchange: 'okx' })
  await page.locator('#batch-add-account').click({ timeout: 25000 })
  await expect(page.locator('#account-platform')).toHaveValue('okx')
  await page.locator('#account-alias').fill('分仓核算')
  await page.locator('#account-submit').click()
  await expect(page.locator('.batch-target input[type=checkbox]').first()).toBeChecked()
  await page.locator('#batch-submit').click()
  await page.locator('#batch-ack').check()
  const started = page.waitForResponse((r) => r.url().endsWith('/runner/batch'))
  await page.locator('#batch-accept').click()
  const [task] = await (await started).json()
  await expect(page.locator('#qx-run-symbol')).toContainText('OKX · ETH_USDT · 分仓核算')
  await expect(page.locator('#qx-run-state')).toContainText('已核对', { timeout: 20000 })
  const info = await (await page.request.get(base + '/api/desk/job?id=' + task.job_id)).json()
  expect(info.profile.execution_modules).toMatchObject({
    context: { cap: 80, hedge: true },
    allocation: { pilot: 40, addition: 'standard' },
  })
  await page.locator('#run-node-data').click()
  const rerun = page.waitForRequest((r) => r.url().endsWith('/desk/backtest'))
  await page.locator('.qx-replay-day:visible').first().click()
  const frozen = (await rerun).postDataJSON()
  expect(frozen.profile).toEqual(info.profile)
  expect(frozen.research_settings).toEqual(info.research_settings)
  expect(frozen.exchange).toBe('okx')
  expect(Date.parse(frozen.end + 'Z') - Date.parse(frozen.start + 'Z')).toEqual(86400000)
  await page.waitForURL('**/research/#job=*', { timeout: 20000 })
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 20000 })
  expect(errors).toEqual([])
})

test('首发经济数据可筛选、参与历史研究并随策略保存', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#events')
  await page.locator('#event-source').selectOption('BLS-CPI')
  await expect.poll(() => page.locator('#full-feed article').count()).toBeGreaterThan(0)
  await page.goto(base + '/#strategies')
  await page.locator('#copy-profile').click()
  await page.locator('#strategy-next').click()
  await page.locator('#event-factors > summary').first().click()
  await page.getByRole('button', { name: /非农/ }).first().click()
  await page.getByRole('button', { name: /历史事件回测与学习/ }).click()
  await page.getByRole('button', { name: '运行事件研究' }).click()
  await expect(page.locator('#event-results')).toContainText(/可配对行情 [1-9]/, { timeout: 20000 })
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const resources = await (await page.request.get(base + '/api/desk/profiles')).json()
  const copy = resources.factor_profiles.find((p: { id: string }) => p.id === 'A3-1-2')
  expect(copy.rules.events.rules.length).toBeGreaterThanOrEqual(3)
  expect(errors).toEqual([])
})

test('导入非 Gate 的半日归档只回放实际覆盖的完整 K 线', async ({ page }) => {
  const errors = await register(page)
  const instrument = {
    exchange: 'okx',
    symbol: 'BTC_USDT',
    tick_size: 0.1,
    lot_size: 0.01,
    contract_size: 0.01,
  }
  const start = Date.parse('2026-10-02T00:02:00Z') / 1000
  const bars = Array.from({ length: 183 }, (_, i) => ({
    ts: start + 60 * (i + 1),
    open: 60000 + i,
    close: 60000 + i + 1,
    low: 60000 + i - 35,
    high: 60000 + i + 25,
    volume: 11,
  }))
  const response = await page.request.post(base + '/api/market', {
    data: { instrument, interval_secs: 60, bars },
    headers: { 'X-QuantXZeMo': '1' },
  })
  expect(response.ok()).toBeTruthy()
  const { id } = await response.json()
  await page.locator('#qx-source-open').click()
  await page.locator('#qx-source').selectOption(id)
  await page.locator('#qx-source-confirm').click()
  await expect(page.locator('#qx-source-name')).toHaveText('本地归档')
  await page.goto(base + '/research/#replay')
  // Wait for the profile catalogue as well as the chart. Its public OI feed
  // must not relabel the already loaded archive or lock the source picker.
  await expect(page.locator('#profile')).toHaveValue('HS-OI-BTC-N')
  await expect(page.locator('#bt-signal')).toHaveValue('okx')
  await expect(page.locator('#bt-origin')).toContainText('OKX 公开行情')
  await expect(page.locator('#ir-coverage')).toContainText('36 根')
  await expect(page.locator('#qx-source-name')).toHaveText('本地归档')
  await expect(page.locator('#qx-source-open')).toBeEnabled()
  await expect(page.locator('#ir-venue')).toHaveValue('okx')
  await expect(page.locator('#ir-venue')).toBeDisabled()
  await expect(page.locator('#ir-symbol')).toHaveValue('BTC_USDT')
  await expect(page.locator('#ir-date')).toHaveValue('2026-10-02')
  const headers = { 'X-Quant-Tape': id }
  const candles = base + '/api/desk/terminal/candles?interval=5m'
  const result = await (await page.request.get(candles, { headers })).json()
  expect(result).toMatchObject({
    symbol: 'BTC_USDT',
    exchange: 'okx',
    network: 'archive',
    has_more: false,
  })
  expect(result.bars).toHaveLength(36)
  expect(result.bars[0].ts).toBe(start + 180)
  expect((await page.request.get(candles + '&exchange=gate', { headers })).status()).toBe(422)
  expect(errors).toEqual([])
})

test('全部历史保留分钟采样，覆盖四年以上的样例并通过后端校验', async ({ page }) => {
  const errors = await register(page)
  await replay(page, 'A3-1', '2026-10-01T00:00', '2026-10-02T00:00', 60)
  // Validate the full selection against the backend without running a
  // multi-million-bar job in every browser run. research_check.py executes it.
  await page.route('**/api/desk/backtest', async (route) => {
    const input = route.request().postDataJSON()
    const response = await route.fetch({ postData: { ...input, lookup_only: true } })
    await route.fulfill({ response })
  })
  await page.locator('#bt-period').click()
  const request = page.waitForRequest(
    (r) => r.url().endsWith('/desk/backtest') && r.postDataJSON().start.startsWith('2019-01-01'),
  )
  await page.locator('#bt-all-history').click()
  expect((await request).postDataJSON()).toMatchObject({
    start: '2019-01-01',
    end: '2026-10-02',
    sample_seconds: 60,
  })
  await expect(page.locator('#date-range')).toHaveAttribute('data-invalid', 'false')
  await expect(page.locator('#status')).toHaveText('待回测')
  expect(errors).toEqual([])
})

test('无回测直接启动，账户总览显示持仓和暂停状态，继续时沿用原账本', async ({ page }) => {
  test.setTimeout(70000)
  const errors = await register(page)
  const requests: string[] = []
  page.on('request', (req) => {
    if (req.method() === 'POST') requests.push(req.url().split('/desk/').pop()!)
  })
  await page.goto(base + '/#run')
  await expect(page.locator('#terminal-strategies,#run-show-strategies')).toHaveCount(0)
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#batch-strategy option')).toHaveCount(16)
  await expect(page.locator('#batch-strategy option[value^="SQ15-"]')).toHaveCount(0)
  await page.locator('#batch-strategy').selectOption('A3-1')
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await expect(page.locator('#batch-description')).toContainText('示例行情')
  await page.locator('#batch-add-account').click()
  await page.locator('#account-alias').fill('双向样例')
  await page.locator('#account-submit').click()
  await expect(page.locator('#batch-targets input[type=checkbox]')).toBeChecked()
  const launch = async () => {
    await expect(page.locator('#batch-ack')).toBeHidden()
    const started = page.waitForResponse((r) => r.url().endsWith('/runner/batch'))
    await page.locator('#batch-submit').click()
    const [task] = await (await started).json()
    await expect(page.locator('#qx-run-state')).toHaveText('跟随中', { timeout: 24000 })
    return task
  }
  const first = await launch()
  expect(first.job_id).toMatch(/^direct-/)
  await expect(page.locator('#terminal-account-error')).toBeEmpty()
  const ledgers = page.waitForResponse((response) => response.url().endsWith('/api/execution'))
  await page.goto(base + '/#overview')
  expect((await ledgers).ok()).toBe(true)
  await expect(page.locator('#account-switch-message')).toBeEmpty()
  await expect(page.locator('.account-status')).toContainText('双向样例')
  await expect(page.locator('.status-task')).toContainText('跟随中')
  await page.locator('.status-task').click()
  await expect(page).toHaveURL(/#run$/)
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#qx-run-state')).toHaveText('已暂停')
  await expect(page.locator('.rail-task-link')).toContainText('已暂停')
  await page.reload()
  await expect(page.locator('#qx-run-state')).toHaveText('已暂停')
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#batch-profile')).toHaveValue(first.job_id)
  const next = await launch()
  expect(next.id).toBe(first.id)
  await expect(page.locator('#qx-run-state')).toHaveText('跟随中')
  await expect(page.locator('.rail-task-remove')).toHaveCount(0)
  const remove = (generation: number) =>
    page.request.post(base + '/api/desk/runner/remove', {
      headers: { 'X-QuantXZeMo': '1' },
      data: { task_id: next.id, generation },
    })
  expect((await remove(next.generation)).ok()).toBe(false)
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('.rail-task-remove')).toBeVisible()
  expect((await remove(first.generation)).ok()).toBe(false)
  await page.locator('.rail-task-remove').click()
  await expect(page.locator('.rail-task-link')).toHaveCount(0)
  await page.reload()
  await expect(page.locator('#qx-run-state')).toHaveText('待启动')
  await expect(page.locator('.rail-task-link')).toHaveCount(0)
  await expect(page.locator('#batch-launch-open,#terminal-config-title')).toHaveCount(0)
  await page.getByRole('combobox', { name: '切换策略' }).selectOption('D2-1')
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#batch-strategy')).toHaveValue('D2-1')
  await page.locator('#batch-close').click()
  expect(requests).not.toContain('backtest')
  const state = await (await page.request.get(base + '/api/desk/runners')).json()
  expect(state.reports).toEqual([])
  expect(state.live_enabled).toBe(false)
  expect(errors).toEqual([])
})

test('启动前只核验所选过期账户，核验失败不提交任何任务', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  for (let i = 2; i <= 5; i++) await page.locator('#strategy-next').click()
  await page.locator('#launch-mode').selectOption('demo')
  let checks = 0,
    submits = 0
  await page.route('**/api/desk/runners', async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    data.accounts = ['chosen', 'untouched'].map((id) => ({
      id,
      label: id,
      environment: 'demo',
      exchange: 'gate',
      revision: 2,
      snapshot: { checked_at: 1, mode: 'single', positions: [], available: 800 },
    }))
    await route.fulfill({ response, json: data })
  })
  await page.route('**/api/desk/accounts/verify', async (route) => {
    checks++
    expect(route.request().postDataJSON()).toEqual({ id: 'chosen', revision: 2 })
    if (checks === 1) await route.fulfill({ status: 422, json: { error: '核验失败，测试停止' } })
    else
      await route.fulfill({
        json: {
          id: 'chosen',
          label: 'chosen',
          revision: 2,
          environment: 'demo',
          exchange: 'gate',
          snapshot: {
            checked_at: Math.floor(Date.now() / 1000),
            positions: [],
            mode: 'dual',
            available: 1000000,
          },
        },
      })
  })
  let reviews = 0
  await page.route('**/api/desk/runner/review', async (route) => {
    const body = route.request().postDataJSON()
    expect(body.inspect_settings).toBe(true)
    expect(body.targets.map((t: { account_id: string }) => t.account_id)).toEqual(['chosen'])
    ++reviews
    const latest = reviews === 2 ? 'single' : 'dual'
    await route.fulfill({
      json: {
        review_id: 'checked-' + reviews,
        checked_modes: { chosen: latest },
        settings_changes:
          latest === 'dual'
            ? []
            : [
                {
                  account_id: 'chosen',
                  symbol: 'ETH_USDT',
                  from: 'single',
                  to: 'dual',
                  margin: 'isolated',
                  leverage: 200,
                  current: [{ margin: 'isolated', leverage: 200, leverage_max: 200 }],
                },
              ],
      },
    })
  })
  await page.route('**/api/desk/runner/{prepare,batch}', async (route) => {
    submits++
    expect(route.request().url()).toContain('/runner/prepare')
    expect(route.request().postDataJSON().direct.source).toBe('public')
    await route.fulfill({
      json: [{ account_id: 'chosen', revision: 2, exchange: 'gate', job_id: 'direct-test' }],
    })
  })
  await page.locator('#activate-profile').click()
  const choice = page.locator('#batch-targets input[data-account="chosen"]')
  await choice.check()
  expect(checks).toBe(0)
  await page.locator('#batch-submit').click()
  await expect(page.locator('#batch-feedback')).toContainText('核验失败')
  expect(checks).toBe(1)
  expect(submits).toBe(0)
  expect(reviews).toBe(0)
  await expect(page.locator('#batch-ack')).toBeHidden()
  await page.locator('#batch-submit').click()
  await expect(page.locator('#batch-ack')).toBeVisible()
  expect(submits).toBe(1)
  expect(checks).toBe(2)
  await page.keyboard.press('Escape')
  await expect(page.locator('#batch-confirm')).toBeHidden()
  await choice.uncheck()
  await choice.check()
  await page.locator('#batch-submit').click()
  await expect(page.locator('#batch-ack')).toBeVisible()
  expect(submits).toBe(2)
  expect(reviews).toBe(2)
  expect(checks).toBe(2)
  await page.locator('#batch-ack').check()
  await page.locator('#batch-accept').click()
  const dialog = page.locator('#batch-position-dialog')
  await expect(dialog).toBeVisible()
  await expect(dialog).toContainText('单向持仓')
  await expect(dialog).toContainText('双向持仓')
  await expect(dialog).toContainText('ETH_USDT · 逐仓 · 目标 200×')
  await expect(dialog).toContainText('当前风险档位上限 200×')
  await expect(dialog).toContainText('回读多空两侧')
  await page.locator('#batch-position-cancel').click()
  await expect(dialog).toBeHidden()
  expect(submits).toBe(2)
  expect(checks).toBe(2)
  expect(errors).toEqual([])
})

test('绑定和登录自动核验，手动刷新只检查当前范围，错误独立保留', async ({ page }) => {
  const errors = await register(page)
  const username = await page.locator('#workspace-user-label').innerText()
  const snapshots = new Map<string, unknown>()
  let denied = true
  const calls: string[] = []
  const live = { id: 'autogate', environment: 'live', exchange: 'gate', revision: 1, label: '合约一号' }
  const other = { ...live, id: 'okdemo', environment: 'demo', exchange: 'okx', label: '测试账户' }
  const local = { ...live, id: 'paper', environment: 'paper', label: '纸上策略' }
  let rows = [local]
  const enrich = () => rows.map((a) => ({ ...a, snapshot: snapshots.get(a.id) || null }))
  await page.route('**/api/desk/runners**', async (route) => {
    const response = await route.fetch()
    await route.fulfill({ response, json: { ...(await response.json()), accounts: enrich() } })
  })
  await page.route('**/api/desk/accounts', (route) => route.fulfill({ json: { accounts: enrich() } }))
  await page.route('**/api/desk/accounts/save', (route) => {
    expect(route.request().postDataJSON()).toMatchObject({ environment: 'live', label: live.label })
    rows.push(live)
    return route.fulfill({ json: live })
  })
  await page.route('**/api/desk/accounts/verify', async (route) => {
    const body = route.request().postDataJSON()
    const a = rows.find((x) => x.id === body.id)!
    expect(a.environment).not.toBe('paper')
    expect(body).toEqual({ id: a.id, revision: a.revision })
    calls.push(a.id)
    if (denied && body.id === live.id) {
      snapshots.delete(a.id)
      return route.fulfill({ status: 422, json: { error: 'Gate 403 · IP_FORBIDDEN' } })
    }
    const snapshot = {
      checked_at: Math.floor(Date.now() / 1000),
      mode: 'dual',
      equity: 245.5,
      available: 211,
      unrealized: 2,
      positions: [],
    }
    snapshots.set(a.id, snapshot)
    await route.fulfill({ json: { ...a, snapshot } })
  })
  await page.goto(base + '/#overview')
  await page.locator('#account-open').click()
  await page.locator('#account-add').click()
  await page.locator('#account-mode').selectOption('live')
  await page.locator('#account-alias').fill(live.label)
  await page.locator('#api-key').fill('fixture-key')
  await page.locator('#api-secret').fill('fixture-api-secret')
  await page.locator('#account-submit').click()
  await expect(page.locator('#account-result')).toContainText('已保存，核验失败')
  await expect(page.locator('#account-result')).toContainText('IP_FORBIDDEN')
  await expect(page.locator('#api-secret')).toHaveValue('')
  await expect(page.locator('#api-key')).toHaveValue('')
  expect(calls).toEqual([live.id])
  await page.locator('#account-close').click()
  const card = page.locator('.account-status[data-account=autogate]')
  await expect(card).toContainText('IP_FORBIDDEN')
  denied = false
  await card.locator('.wallet-refresh').click()
  await expect(card).toContainText('245.5')
  expect(calls).toEqual([live.id, live.id])
  await page.reload()
  await expect(card).toContainText('已核验')
  expect(calls).toHaveLength(2)
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-logout').click()
  await expect(page.locator('#workspace-user-form')).toBeVisible()
  rows.push(other)
  denied = true
  await page.locator('#workspace-username').fill(username)
  await page.locator('#workspace-password').fill(password)
  await page.locator('#workspace-user-submit').click()
  await expect(card).toContainText('核验失败')
  await expect(card).not.toContainText('245.5')
  await expect(page.locator('.account-status[data-account=okdemo]')).toContainText('已核验')
  expect(calls.slice(2).sort()).toEqual([live.id, other.id].sort())
  await card.locator('.status-title').click()
  await expect(page.locator('.account-status')).toHaveCount(1)
  denied = false
  await page.locator('#gate-refresh').click()
  await expect(card).toContainText('已核验')
  expect(calls.slice(4)).toEqual([live.id])
  await page.locator('#account-heading-button').click()
  await page.locator('#account-menu button').first().click()
  await page.locator('#gate-refresh').click()
  await expect(page.locator('#gate-refresh')).toBeEnabled()
  expect(calls.slice(5).sort()).toEqual([live.id, other.id].sort())
  await expect(page.locator('.wallet-total-line')).toHaveCount(0)
  // Let the refresh triggered by verification finish before Playwright closes its response.
  await page.unrouteAll({ behavior: 'wait' })
  expect(errors).toEqual([])
})

test('空账户新建模拟可一步启动，暂停后再新建不带入旧账本', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#run')
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#batch-submit')).toHaveText('创建模拟账户并启动')
  const started = page.waitForResponse((r) => r.url().endsWith('/runner/batch'))
  await page.locator('#batch-submit').click()
  const [task] = await (await started).json()
  expect(task.remote).toBe(false)
  expect(task.direct).toBe(true)
  await expect(page.locator('#qx-run-state')).toHaveText('跟随中', { timeout: 20000 })
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#qx-run-state')).toHaveText('已暂停')
  await page.locator('.rail-account .rail-account-add').first().click()
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await expect(page.locator('#batch-submit')).toHaveText('启动模拟')
  await expect(page.locator('#batch-targets input:checked')).toHaveCount(1)
  const state = await (await page.request.get(base + '/api/desk/runners')).json()
  expect(state.reports).toEqual([])
  expect(state.accounts).toHaveLength(1)
  expect(state.tasks).toHaveLength(1)
  expect(errors).toEqual([])
})

test('盘中窗口进度和真实错误分开展示，恢复后显示逐笔评估间隔', async ({ page }) => {
  test.setTimeout(100_000)
  const errors = await register(page)
  const raw = await (await page.request.get(base + '/api/desk/runners')).json()
  const a = {
    id: 'paper-feed',
    exchange: 'bitget',
    environment: 'paper',
    label: '逐笔验证',
    revision: 1,
  }
  const record = {
    account_id: a.id,
    id: 'direct-' + 'a'.repeat(32),
    name: 'A3-1 · ETH 双向',
    profile_id: 'A3-1',
    exchange: 'bitget',
    symbol: 'ETH_USDT',
    source: 'sample',
    sample_seconds: 60,
    evaluation_ms: 200,
    direct: true,
  }
  let activity: Record<string, unknown> | null = null
  let pushes = 0
  let pushOwner = ''
  await page.route('**/api/desk/runner/funding?**', async (route) => {
    pushes++
    pushOwner = new URL(route.request().url()).searchParams.get('task_id') || ''
    await route.fulfill({
      contentType: 'text/event-stream',
      body: ': keepalive\\n\\ndata: refresh\\n\\n',
    })
  })
  let diagnostic: Record<string, unknown> | null = null
  const task = {
    account_id: a.id,
    id: '8'.repeat(32),
    job_id: record.id,
    direct: true,
    follow: true,
    remote: false,
    symbol: record.symbol,
    state: 'starting',
    generation: 1,
    feed_state: 'warming',
    error: '',
    recovery: [] as Record<string, unknown>[],
  }
  await page.route('**/api/desk/job?id=' + record.id, (route) =>
    route.fulfill({
      json: {
        ...record,
        profile: { id: 'A3-1', name: record.name },
        result: { capital: 10, leverage: 150, position_mode: 'dual' },
      },
    }),
  )
  await page.route('**/api/desk/runners**', (route) => {
    const q = new URL(route.request().url()).searchParams
    return route.fulfill({
      json: {
        ...raw,
        accounts: [a],
        tasks: [{ ...task, diagnostic }],
        activity: q.get('task_id') === task.id ? activity : null,
        direct_runs: [record],
        selected_task: q.get('task_id') === task.id ? task.id : null,
      },
    })
  })
  await page.goto(base + '/#run')
  await page.locator('.rail-task-link').click()
  const summary = page.locator('#qx-run-summary [data-feed]')
  for (const [phase, label] of [
    ['warming', '准备行情'],
    ['aligning', '对齐行情'],
    ['checking', '核对设置'],
    ['adjusting', '修改设置'],
    ['verifying', '复核设置'],
    ['verified', '复核通过'],
  ]) {
    task.feed_state = phase
    await expect(page.locator('#qx-run-state')).toHaveText(label)
    await expect(summary).toHaveAttribute('title', /尚未进入运行状态/)
    await expect(page.locator('.rail-task-link')).toContainText(label)
  }
  task.state = 'running'
  for (const [phase, label] of [
    ['connecting', '连接中'],
    ['aligning', '对齐中'],
    ['idle', '待成交'],
    ['streaming', '200 毫秒'],
  ]) {
    task.feed_state = phase
    await expect(summary).toContainText(label)
    await expect(page.locator('#terminal-feedback')).not.toContainText('收盘评估')
    if (phase === 'aligning') await expect(summary).toHaveAttribute('title', /收盘/)
  }
  await shot(page, 'feed-running')
  await page.setViewportSize({ width: 390, height: 820 })
  await fits(page)
  await shot(page, 'feed-running-mobile')
  const log = page.locator('#terminal-recovery')
  await expect(log).toBeHidden()
  const gap = {
    generation: task.generation,
    venue: a.exchange,
    symbol: task.symbol,
    ms: 1798588825110,
    market_ms: 1798588810000,
    lag_ms: 15110,
    elapsed_ms: 801,
    attempts: 2,
    retry_ms: 800,
    skipped: 1,
    phase: 'recovering',
    stage: '逐笔成交',
    cause: '订阅积压',
  }
  task.recovery = [{ ...gap, generation: 0, cause: '旧代次日志' }, gap]
  task.feed_state = 'recovering'
  await expect(page.locator('#qx-run-state')).toHaveText('行情恢复中')
  await expect(summary).toContainText('恢复中')
  await expect(log).toBeHidden()
  await page.locator('#terminal-flow-title').click()
  await page.locator('#run-node-monitor').click()
  await expect(page.locator('#run-stage-monitor #terminal-recovery')).toBeVisible()
  await expect(log.locator('summary')).toContainText('暂停开仓和加仓')
  await log.locator('summary').click()
  await expect(log.locator('li')).toHaveCount(1)
  await expect(log).toContainText('逐笔成交')
  await expect(log).toContainText('15110 ms')
  await expect(log).toContainText('800 ms 后重试')
  await expect(log).toContainText('跳过 1 笔')
  await expect(log).not.toContainText('旧代次日志')
  await fits(page)
  task.feed_state = 'streaming'
  task.recovery.push({
    ...gap,
    ms: gap.ms + 2200,
    retry_ms: 0,
    phase: 'streaming',
    cause: '已补齐并核验，等待新信号',
  })
  await expect(page.locator('#qx-run-state')).toHaveText('跟随中')
  await expect(log.locator('li').first()).toContainText('等待新信号')
  await expect(log.locator('li').last()).toContainText('订阅积压')
  await log.locator('summary').click()
  activity = {
    view: { last_ts: 1798588810, fills: 0, pending: 0 },
    requirements: null,
    stats: { completed: 0, wins: 0, funding: 0 },
    steps: [],
    legs: [],
    point: null,
    funding: { pending: 1, oldest: { at: 1798588800, waiting: 'publication' }, last: null },
  }
  const funding = page.locator('#terminal-financing')
  await expect(page.locator('#activity-note')).toContainText('模拟资金费核对中 1 期')
  await expect(funding).toBeHidden()
  await expect(page.locator('body')).not.toContainText('等待费率发布')
  await expect(summary).toContainText('200 毫秒')
  await expect(page.locator('#qx-run-state')).toHaveText('跟随中')
  await expect(page.locator('#terminal-feedback')).toBeEmpty()
  await fits(page)
  await expect.poll(() => pushes).toBeGreaterThan(0)
  expect(pushOwner).toBe(task.id)
  await shot(page, 'funding-running')
  task.remote = true
  activity.funding = {
    pending: 0,
    oldest: null,
    last: { source: 'account_push', at: 1798588800, amount: -0.00001234 },
  }
  activity.stats = { completed: 0, wins: 0, funding: -0.00001234 }
  await expect(funding).toBeHidden()
  await expect(page.locator('#activity-note')).toContainText('收入 0.00001234 USDT')
  await expect(page.locator('#activity-note')).toContainText('账户推送')
  await expect(page.locator('#activity-note')).not.toContainText('NaN')
  await expect(page.locator('#activity-note')).not.toContainText('%')
  activity.funding = {
    pending: 1,
    oldest: { at: 1798588800, waiting: 'statement' },
    partial: { at: 1798588800, amount: 0.125 },
    last: null,
  }
  await expect(page.locator('#activity-note')).toContainText('已核实部分流水')
  await expect(page.locator('#activity-note')).toContainText('支出 0.12500000 USDT')
  await expect(funding).toBeHidden()
  await expect(page.locator('#qx-run-state')).toHaveText('运行中')
  diagnostic = { summary: '行情未通过核验', check: '核对行情连续性。' }
  activity.funding = {
    pending: 1,
    oldest: { at: 1798588800, waiting: 'unavailable', delayed: true },
    last: null,
  }
  task.state = 'failed'
  task.error = '行情缺口仍未恢复'
  await expect(funding).toContainText('数据源暂不可用')
  await expect(funding).not.toContainText('策略仍在运行')
  await expect(page.locator('#terminal-advice')).toContainText('核对行情连续性')
  await fits(page)
  await expect(page.locator('#terminal-feedback')).toHaveText(task.error)
  await expect(summary).toHaveCount(0)
  expect(errors).toEqual([])
})

test('异常任务可从总览与账户列表移除，切换时保留账户顺序和滚动位置', async ({ page }) => {
  const errors = await register(page)
  const raw = await (await page.request.get(base + '/api/desk/runners')).json()
  const accounts = Array.from({ length: 9 }, (_, i) => ({
    id: 'acct-' + i,
    exchange: 'gate',
    label: '测试户' + i,
    revision: 1,
    environment: 'paper',
  }))
  const records = accounts.map((a, i) => ({
    account_id: a.id,
    id: 'direct-' + String(i + 1).padStart(32, '0'),
    name: 'A3-1 · ETH 双向',
    profile_id: 'A3-1',
    exchange: 'gate',
    symbol: 'ETH_USDT',
    source: 'sample',
    sample_seconds: 60,
    direct: true,
  }))
  let tasks = records.map((r, i) => ({
    account_id: r.account_id,
    id: String(i + 1).padStart(32, '0'),
    state: 'failed',
    error: '合约核验未通过',
    job_id: r.id,
    direct: true,
    generation: 2,
    follow: true,
    remote: false,
    symbol: r.symbol,
  }))
  const removals: string[] = []
  await page.route('**/api/desk/runners**', (route) => {
    const q = new URL(route.request().url()).searchParams
    const selected = tasks.find((t) => t.id === q.get('task_id'))
    return route.fulfill({
      json: {
        ...raw,
        accounts,
        tasks,
        selected_task: selected?.id ?? null,
        direct_runs: records.filter((r) => tasks.some((t) => t.job_id === r.id)),
      },
    })
  })
  await page.route('**/api/desk/job?id=direct-*', (route) => {
    const row = records.find((r) => r.id === new URL(route.request().url()).searchParams.get('id'))
    return route.fulfill({
      json: {
        ...row,
        profile: { id: 'A3-1', name: row?.name },
        result: { capital: 500, leverage: 150, position_mode: 'dual' },
      },
    })
  })
  await page.route('**/api/desk/runner/remove', (route) => {
    const q = route.request().postDataJSON()
    expect(q.generation).toBe(2)
    removals.push(q.task_id)
    tasks = tasks.filter((t) => t.id !== q.task_id)
    return route.fulfill({ json: { removed: true } })
  })
  await page.goto(base + '/#run')
  const rail = page.locator('#terminal-accounts')
  await expect(rail.locator('.rail-task-remove')).toHaveCount(9)
  const target = rail.locator('.rail-task-link').nth(6)
  await target.scrollIntoViewIfNeeded()
  const panel = page.locator('#terminal-list-body')
  const offset = await panel.evaluate((el) => el.scrollTop)
  await target.click()
  await expect(target).toHaveAttribute('aria-pressed', 'true')
  await expect(rail.locator('.rail-account-heading strong')).toHaveText(accounts.map((a) => a.label))
  expect(Math.abs((await panel.evaluate((el) => el.scrollTop)) - offset)).toBeLessThan(3)
  await shot(page, 'failed-visible')
  await rail.locator('.rail-task-remove').nth(6).click()
  await expect(rail.locator('.rail-task-link')).toHaveCount(8)
  await page.goto(base + '/#overview')
  const summary = page.locator('.account-status').filter({ hasText: '测试户2' })
  await summary.locator('.wallet-task-remove').click()
  await expect(summary.locator('.status-task')).toHaveCount(0)
  expect(removals).toEqual(['7', '3'].map((n) => n.padStart(32, '0')))
  await page.unrouteAll({ behavior: 'wait' })
  expect(errors).toEqual([])
})

test('各户超限默认值仅在编辑后按可用余额和合约范围调整，不改原任务', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await expect(page.locator('#p-id')).toHaveValue('A3-1')
  const workSize = page.locator('[aria-controls="strategy-step-4"]').first()
  await workSize.click()
  const margin = page.locator('#contract-margin-mode')
  await expect(margin).toHaveValue('inherit')
  await margin.selectOption('crossed')
  await expect(page.locator('#contract-margin-note')).toContainText('全仓会共享')
  await shot(page, 'bitget-margin')
  await page.locator('#strategy-next').click()
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  await page.reload()
  await expect(page.locator('#p-id')).toHaveValue('A3-1')
  await workSize.click()
  await expect(margin).toHaveValue('crossed')
  const catalog = await (await page.request.get(base + '/api/desk/profiles')).json()
  expect(catalog.factor_profiles.find((p: { id: string }) => p.id === 'A3-1').margin_mode).toBe(
    'crossed',
  )
  const calls: string[] = []
  let prepared = 0
  const accounts = ['bitget', 'gate', 'bitget', 'binance'].map((exchange, i) => ({
    id: 'guard-' + i,
    label: ['交易一户', '交易二户', '交易三户', '交易四户'][i],
    exchange,
    environment: 'live',
    revision: 1,
    snapshot: {
      mode: 'dual',
      checked_at: Math.floor(Date.now() / 1000),
      equity: 995,
      available: i === 2 ? 1.23456789 : i === 3 ? 0 : 920,
      unrealized: 0,
      positions: [],
    },
  }))
  const snapshot = await (await page.request.get(base + '/api/desk/runners')).json()
  const previous = {
    id: 'direct-' + 'a'.repeat(32),
    account_id: accounts[0].id,
    profile_id: 'A3-1',
    name: 'A3-1 · 历史逐仓',
    exchange: 'bitget',
    source: 'public',
    symbol: 'ETH_USDT',
    sample_seconds: 60,
    evaluation_ms: 20,
    direct: true,
  }
  const failed = {
    id: 'd'.repeat(32),
    job_id: previous.id,
    account_id: accounts[0].id,
    symbol: previous.symbol,
    state: 'failed',
    error: '旧的逐仓设置与账户全仓不一致',
    generation: 1,
    direct: true,
    follow: true,
    remote: true,
  }
  await page.route('**/api/desk/job?id=' + previous.id, (route) =>
    route.fulfill({
      json: {
        ...previous,
        profile: { id: 'A3-1', name: previous.name },
        result: { position_mode: 'dual', capital: 100, leverage: 150 },
      },
    }),
  )
  await page.route('**/api/desk/runners**', (route) => {
    const q = new URL(route.request().url()).searchParams
    return route.fulfill({
      json: {
        ...snapshot,
        accounts,
        owner_confirmation: true,
        tasks: [failed],
        direct_runs: [previous],
        selected_task: q.get('task_id') === failed.id ? failed.id : null,
      },
    })
  })
  await page.route('**/api/desk/runner/limits**', async (route) => {
    const query = new URL(route.request().url()).searchParams
    const exchange = query.get('exchange'),
      symbol = query.get('symbol')
    calls.push(String(exchange))
    await route.fulfill({
      json: { exchange, symbol, limits: { min: 1, max: exchange === 'bitget' ? 150 : 200 } },
    })
  })
  await page.route('**/api/desk/runner/{prepare,batch,review}', async (route) => {
    prepared++
    await route.fulfill({ status: 422, json: { error: '测试内禁止启动' } })
  })
  await page.goto(base + '/#overview')
  await page.locator('.account-status').filter({ hasText: '交易一户' }).locator('.wallet-play').click()
  await page.locator('#batch-strategy').selectOption('A3-1')
  const first = page.locator('.batch-target').filter({ hasText: '交易一户' })
  const second = page.locator('.batch-target').filter({ hasText: '交易二户' })
  const input = first.locator('input[type=number]').nth(1)
  await expect(first.locator('.contract-setting')).toHaveText('全仓')
  await expect(second.locator('.contract-setting')).toHaveText('全仓')
  await expect(first.locator('.batch-leverage-range')).toHaveText('合约 1–150×')
  await expect(second.locator('.batch-leverage-range')).toHaveText('合约 1–200×')
  await expect(input).toHaveValue('200')
  await expect(input).toHaveAttribute('aria-invalid', 'true')
  await expect(page.locator('#batch-submit')).toBeDisabled()
  await expect(page.locator('#batch-feedback')).toContainText('请调整')
  await second.locator('input[type=checkbox]').check()
  await expect(second.locator('input[type=number]').nth(1)).toHaveValue('200')
  await shot(page, 'leverage-guard')
  await first.getByRole('button', { name: '增加杠杆' }).click()
  await expect(input).toHaveValue('150')
  await input.press('ArrowDown')
  await expect(input).toHaveValue('149')
  await input.fill('210')
  await expect(input).toHaveValue('150')
  await input.fill('100')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await expect(first.locator('.batch-leverage-range')).not.toHaveClass(/conflict/)
  await expect(second.locator('input[type=number]').nth(1)).toHaveValue('200')
  const amount = first.locator('input[type=number]').first()
  const secondAmount = second.locator('input[type=number]').first()
  const original = await amount.inputValue()
  await expect(first.locator('.batch-funds')).toHaveText('可用 920 USDT')
  await secondAmount.fill('920')
  await amount.fill('920.01')
  await expect(amount).toHaveValue('920')
  await expect(amount).toHaveAttribute('aria-invalid', 'false')
  await expect(secondAmount).toHaveAttribute('aria-invalid', 'false')
  await expect(first.locator('.batch-funds')).not.toHaveClass(/conflict/)
  await first.getByRole('button', { name: '增加资金预算' }).click()
  await expect(amount).toHaveValue('920')
  await amount.fill('32.59')
  await amount.press('ArrowDown')
  await expect(amount).toHaveValue('31.59')
  await expect(secondAmount).toHaveValue('920')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await shot(page, 'balance-guard')
  const third = page.locator('.batch-target').filter({ hasText: '交易三户' })
  const fourth = page.locator('.batch-target').filter({ hasText: '交易四户' })
  await third.locator('input[type=checkbox]').check()
  const small = third.locator('input[type=number]').first()
  await expect(small).toHaveValue(original)
  await expect(small).toHaveAttribute('aria-invalid', 'true')
  await expect(page.locator('#batch-submit')).toBeDisabled()
  await third.getByRole('button', { name: '减少资金预算' }).click()
  await expect(small).toHaveValue('1.23456789')
  await small.fill('10')
  await expect(small).toHaveValue('1.23456789')
  await third.locator('input[type=number]').nth(1).press('ArrowDown')
  await expect(third.locator('input[type=number]').nth(1)).toHaveValue('150')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await expect(amount).toHaveValue('31.59')
  await expect(secondAmount).toHaveValue('920')
  await fourth.locator('input[type=checkbox]').check()
  await fourth.getByRole('button', { name: '增加资金预算' }).click()
  await expect(fourth.locator('.batch-funds')).toContainText('余额不足')
  await expect(page.locator('#batch-feedback')).toContainText('不足最低预算')
  await expect(page.locator('#batch-submit')).toBeDisabled()
  await shot(page, 'budget-arrows')
  await fourth.locator('input[type=checkbox]').uncheck()
  await third.locator('input[type=checkbox]').uncheck()
  await amount.fill('920')
  await expect(amount).toHaveAttribute('aria-invalid', 'false')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await amount.fill('921')
  await input.fill('151')
  await expect(input).toHaveValue('150')
  await expect(amount).toHaveValue('920')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await page.setViewportSize({ width: 390, height: 820 })
  await fits(page)
  await shot(page, 'leverage-guard-mobile')
  await expect(amount).toHaveAttribute('aria-invalid', 'false')
  await first.locator('input[type=checkbox]').uncheck()
  await expect(page.locator('#batch-submit')).toBeEnabled()
  expect(prepared).toBe(0)
  expect(calls).not.toContain('binance')
  expect(calls.filter((v) => v === 'bitget')).toHaveLength(calls.filter((v) => v === 'gate').length)
  await page.locator('#batch-close').click()
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.goto(base + '/#run')
  await page.locator('.rail-task-link').click()
  await expect(page.locator('#terminal-task-control')).toHaveText('重新运行')
  await page.locator('#terminal-task-control').click()
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await expect(page.locator('#batch-evaluation')).toHaveValue('20')
  await expect(amount).toHaveValue(original)
  await expect(first.locator('.contract-setting')).toContainText('全仓')
  await page.locator('#batch-profile').selectOption(previous.id)
  await expect(first.locator('.contract-setting')).toContainText('逐仓')
  await expect(input).toHaveValue('150')
  await expect(input).toHaveAttribute('readonly', '')
  await expect(first.locator('.batch-stepper button')).toHaveCount(0)
  await page.locator('#batch-close').click()
  expect(prepared).toBe(0)
  await page.unrouteAll({ behavior: 'wait' })
  expect(errors).toEqual([])
})

for (const environment of ['live', 'demo'] as const) {
  test('持仓模式不一致只确认受影响的账户，取消不提交 · ' + environment, async ({ page }) => {
    const errors = await register(page)
    const live = environment === 'live'
    const strategy = live ? 'D2-1' : 'ETH-A1'
    const from = live ? 'single' : 'dual',
      to = live ? 'dual' : 'single'
    const accounts = ['bitget', 'gate', 'okx', 'binance'].map((exchange, index) => ({
      id: 'offline-' + exchange,
      label: ['主策略账户', '已匹配的账户', '日内账户', '跟随账户'][index],
      revision: 2,
      environment,
      exchange,
      snapshot: {
        checked_at: Math.floor(Date.now() / 1000),
        mode: index === 1 ? to : from,
        equity: 9000,
        available: 9000,
        unrealized: 0,
        positions: [],
      },
    }))
    const rows = accounts.map((a) => ({
      account_id: a.id,
      revision: 2,
      job_id: 'direct-' + a.id,
      exchange: a.exchange,
    }))
    const submissions: unknown[] = []
    let settingsChanges: unknown[] = []
    let reviewed = 0
    await page.route('**/api/desk/runner/limits**', (route) => {
      const params = new URL(route.request().url()).searchParams
      return route.fulfill({
        json: {
          exchange: params.get('exchange'),
          symbol: params.get('symbol'),
          limits: { min: 1, max: 200 },
        },
      })
    })
    await page.route('**/api/desk/runners**', async (route) => {
      const response = await route.fetch()
      return route.fulfill({
        response,
        json: { ...(await response.json()), accounts, owner_confirmation: live },
      })
    })
    await page.route('**/api/desk/runner/prepare', (route) => {
      const input = route.request().postDataJSON()
      expect(input.review_position_changes).toBe(true)
      expect(input.direct.strategy_id).toBe(strategy)
      expect(input.targets).toHaveLength(4)
      settingsChanges = input.targets
        .filter((_: unknown, i: number) => i !== 1)
        .map((target: { account_id: string; leverage: number }) => ({
          account_id: target.account_id,
          symbol: input.direct.symbol,
          from,
          to,
          leverage: target.leverage,
          margin: 'isolated',
          current: [{ margin: 'crossed', leverage: 5 }],
        }))
      return route.fulfill({ json: rows })
    })
    const reviewedTargets = rows.map(({ account_id, revision, job_id }, i) => ({
      account_id,
      revision,
      job_id,
      follow: true,
      ...(i === 1 ? {} : { position_change: { from, to } }),
    }))
    await page.route('**/api/desk/runner/review', (route) => {
      expect(route.request().postDataJSON()).toEqual({
        targets: reviewedTargets,
        inspect_settings: true,
      })
      return route.fulfill({
        json: { review_id: 'owner-' + ++reviewed, settings_changes: settingsChanges },
      })
    })
    await page.route('**/api/desk/runner/batch', (route) => {
      submissions.push(route.request().postDataJSON())
      return route.fulfill({ status: 422, json: { error: '已截获本次测试提交' } })
    })
    await page.goto(base + '/#overview')
    await page.locator('.account-status .wallet-play').first().click()
    await expect(page.locator('#batch-mode')).toHaveValue(environment)
    await page.locator('#batch-strategy').selectOption(strategy)
    await expect(page.locator('#batch-risk')).toContainText(live ? '双向持仓' : '单向持仓')
    for (const a of accounts)
      await page.locator('#batch-targets input[data-account="' + a.id + '"]').check()
    const submit = page.locator('#batch-submit'),
      ack = page.locator('#batch-ack')
    const budget = page.locator('.batch-target input[type=number]').first()
    await budget.fill('71')
    await submit.click()
    const dialog = page.locator('#batch-position-dialog')
    await expect(ack).toBeVisible()
    await expect(dialog).toBeHidden()
    const prompt = async () => {
      await ack.check()
      await page.locator('#batch-accept').click()
      await expect(dialog).toBeVisible()
      await expect(page.locator('#batch-position-cancel')).toBeFocused()
      await expect(page.locator('.mode-account')).toHaveCount(3)
      await expect(dialog).not.toContainText('已匹配的账户')
      await expect(dialog).toContainText('主策略账户')
      await expect(dialog).toContainText('全仓')
      await expect(dialog).toContainText('逐仓')
      await expect(dialog).toContainText('5×')
      await expect(dialog).toContainText('U 本位和币本位合约')
      await expect(page.locator('.mode-path b').first()).toHaveText(live ? '双向持仓' : '单向持仓')
      await expect(page.locator('#batch-position-accept')).toBeInViewport()
      expect(await dialog.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1)
      await fits(page)
    }
    await prompt()
    await shot(page, 'mode-' + environment)
    await page.keyboard.press('Escape')
    await expect(dialog).toBeHidden()
    await expect(ack).not.toBeChecked()
    await expect(budget).toHaveValue('71')
    expect(submissions).toEqual([])
    await page.setViewportSize({ width: 375, height: 756 })
    await prompt()
    await shot(page, 'mode-mobile-' + environment)
    await page.locator('#batch-position-cancel').click()
    await expect(ack).not.toBeChecked()
    expect(submissions).toEqual([])
    await page.locator('#batch-back').click()
    await budget.fill('72')
    await expect(ack).toBeHidden()
    await submit.click()
    await prompt()
    await page.locator('#batch-position-accept').click()
    await expect(page.locator('#batch-feedback')).toContainText('已截获本次测试提交')
    expect(submissions).toEqual([
      {
        review_id: 'owner-2',
        confirm_position_changes: true,
        confirm_settings: settingsChanges,
        targets: reviewedTargets.map((t) =>
          live ? t : { ...t, confirmation: ['确认模拟盘下单', t.account_id, t.job_id].join(':') },
        ),
      },
    ])
    expect(errors).toEqual([])
  })
}

test('逐仓并行启动按合约核验，扣除其他策略预算且不重复扣保证金', async ({ page }) => {
  const errors = await register(page)
  const api = {
    id: 'split-demo',
    label: '合约测试',
    revision: 1,
    environment: 'demo',
    exchange: 'binance',
    snapshot: {
      checked_at: Math.floor(Date.now() / 1000),
      mode: 'dual',
      equity: 1000,
      available: 700,
      unrealized: 0,
      positions: [{ symbol: 'BTCUSDT', size: 1, entry: 10000, pnl: 0, margin: 'isolated' }],
    },
  }
  const sibling = {
    id: 'mock-btc',
    generation: 1,
    remote: true,
    follow: true,
    direct: true,
    job_id: 'direct-other',
    account_id: api.id,
    symbol: 'BTC_USDT',
    state: 'running',
    isolation: { mode: 'dual', budget: 600 } as { mode: string; budget: number } | null,
  }
  await page.route('**/api/desk/runners**', async (route) => {
    const response = await route.fetch()
    await route.fulfill({
      response,
      json: { ...(await response.json()), accounts: [api], tasks: [sibling], runner_online: true },
    })
  })
  const launch = async () => {
    await page.goto(base + '/#overview')
    await page.locator('.account-status .wallet-play').click()
    await page.locator('#batch-strategy').selectOption('D2-1')
  }
  const check = page.locator('.batch-target input[type=checkbox]')
  const field = page.locator('.batch-target input[type=number]').first()
  const row = page.locator('.batch-target')
  await launch()
  await expect(check).toBeEnabled()
  await expect(row).toContainText('其他逐仓已分配 600 USDT')
  await expect(field).toHaveAttribute('max', '400')
  await field.fill('500')
  await expect(field).toHaveValue('400')
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await shot(page, 'isolated-account-budget')
  await page.locator('#batch-close').click()
  sibling.symbol = 'ETH_USDT'
  await page.reload()
  await launch()
  await expect(row).toContainText('该合约已有运行中的任务')
  await expect(check).toBeDisabled()
  await page.locator('#batch-close').click()
  sibling.symbol = 'BTC_USDT'
  sibling.isolation = null
  await page.reload()
  await launch()
  await expect(row).toContainText('不同合约同时运行须全部使用逐仓')
  await expect(check).toBeDisabled()
  expect(errors).toEqual([])
})

test('实盘核对账户后无需输入文字，编辑预算使旧启动请求失效', async ({ page }) => {
  const errors = await register(page)
  const api = {
    id: 'offline-live',
    label: '模拟回执',
    revision: 3,
    environment: 'live',
    exchange: 'gate',
    snapshot: {
      checked_at: Math.floor(Date.now() / 1000),
      mode: 'dual',
      equity: 995,
      available: 920,
      unrealized: 0,
      positions: [],
    },
  }
  let approvals = 0,
    submitted = 0,
    prepared = 0
  const changes = [
    {
      account_id: api.id,
      symbol: 'ETH_USDT',
      from: 'dual',
      to: 'dual',
      leverage: 200,
      margin: 'isolated',
      current: [
        { margin: 'isolated', leverage: 25 },
        { margin: 'isolated', leverage: 50 },
      ],
    },
  ]
  let locked = true
  await page.route('**/api/desk/runner/limits**', (route) => {
    const query = new URL(route.request().url()).searchParams
    return route.fulfill({
      json: {
        exchange: query.get('exchange'),
        symbol: query.get('symbol'),
        limits: { min: 1, max: 200 },
      },
    })
  })
  await page.route('**/api/desk/runners**', async (route) => {
    const response = await route.fetch()
    await route.fulfill({
      response,
      json: {
        ...(await response.json()),
        accounts: [api],
        owner_confirmation: !locked,
        live_access: locked ? 'web_disabled' : 'owner',
        runner_online: true,
      },
    })
  })
  await page.route('**/api/desk/runner/prepare', (route) => {
    const input = route.request().postDataJSON()
    expect(input.direct).toMatchObject({ source: 'public', strategy_id: 'D2-1', symbol: 'ETH_USDT' })
    expect(input.targets).toHaveLength(1)
    expect(input.targets[0]).toMatchObject({
      account_id: api.id,
      revision: 3,
      initial_usdt: prepared === 0 ? 23 : 24,
    })
    prepared++
    return route.fulfill({
      json: [{ account_id: api.id, revision: 3, job_id: 'direct-offline' + prepared, exchange: 'gate' }],
    })
  })
  await page.route('**/api/desk/runner/review', (route) => {
    const input = route.request().postDataJSON()
    expect(input.targets).toEqual([
      { job_id: 'direct-offline' + prepared, account_id: api.id, revision: 3, follow: true },
    ])
    return route.fulfill({
      json: { review_id: 'review-' + ++approvals, settings_changes: prepared === 1 ? [] : changes },
    })
  })
  await page.route('**/api/desk/runner/batch', (route) => {
    submitted++
    expect(route.request().postDataJSON()).toEqual({
      review_id: 'review-2',
      confirm_settings: changes,
      targets: [
        {
          job_id: 'direct-offline2',
          account_id: api.id,
          revision: 3,
          follow: true,
        },
      ],
    })
    return route.fulfill({ status: 422, json: { error: '仅测试确认请求' } })
  })
  await page.goto(base + '/#overview')
  const open = page.locator('.account-status .wallet-play')
  await open.click()
  await expect(page.locator('#batch-policy')).toContainText('实盘锁定')
  await expect(page.locator('#batch-access')).toContainText('本站已关闭实盘')
  await expect(page.locator('#batch-access')).toContainText('QUANTXZEMO_ENABLE_LIVE')
  await expect(page.locator('#batch-submit')).toBeDisabled()
  await page.locator('#batch-strategy').selectOption('D2-1')
  const edit = page.locator('.batch-target input[type=number]').first()
  await edit.fill('17')
  await edit.press('Enter')
  expect(prepared).toBe(0)
  expect(approvals).toBe(0)
  await shot(page, 'disabled-live-permissions')
  locked = false
  await page.locator('#batch-access-refresh').click()
  await expect(page.locator('#batch-access')).toBeHidden()
  await expect(page.locator('#batch-submit')).toBeEnabled()
  await expect(edit).toHaveValue('17')
  expect(prepared).toBe(0)
  await page.locator('#batch-close').click()
  await page.route('**/api/desk/profiles', async (route) => {
    const response = await route.fetch()
    await new Promise((resolve) => setTimeout(resolve, 700))
    await route.fulfill({ response })
  })
  locked = false
  await page.reload()
  await open.click()
  await expect(page.locator('#batch-mode')).toHaveValue('live')
  await expect(page.locator('#batch-profile')).toHaveValue('direct')
  await expect(page.locator('#batch-policy')).toContainText('所有者确认')
  await page.locator('#batch-strategy').selectOption('D2-1')
  const capital = page.locator('.batch-target input[type=number]').first()
  await capital.fill('23')
  await page.locator('#batch-submit').click()
  await expect(page.locator('#batch-plan')).toContainText('23 USDT')
  expect(submitted).toBe(0)
  await expect(page.locator('#batch-confirm')).toHaveAttribute('open', '')
  await expect(page.locator('#batch-accept')).toBeDisabled()
  await expect(page.locator('#batch-back')).toBeFocused()
  await page.locator('#batch-ack').check()
  await expect(page.locator('#batch-live-phrase')).toHaveCount(0)
  await expect(page.locator('#batch-accept')).toBeEnabled()
  await page.locator('#batch-back').click()
  await capital.fill('24')
  await expect(page.locator('#batch-confirm')).toBeHidden()
  await page.locator('#batch-submit').click()
  await expect(page.locator('#batch-plan')).toContainText('24 USDT')
  await expect(page.locator('#batch-ack')).not.toBeChecked()
  await page.setViewportSize({ width: 375, height: 756 })
  await fits(page)
  await expect(page.locator('#batch-accept')).toBeInViewport()
  await shot(page, 'review-mobile')
  await page.locator('#batch-ack').check()
  await page.locator('#batch-accept').click()
  const dialog = page.locator('#batch-position-dialog')
  await expect(dialog).toContainText('多单杠杆')
  await expect(dialog).toContainText('空单杠杆')
  await expect(dialog).not.toContainText('双向持仓')
  expect(submitted).toBe(0)
  await shot(page, 'leverage-change-mobile')
  await page.locator('#batch-position-accept').click()
  await expect(page.locator('#batch-feedback')).toContainText('仅测试确认请求')
  expect(approvals).toBe(2)
  expect(submitted).toBe(1)
  const data = await (await page.request.get(base + '/api/desk/runners')).json()
  expect(data.accounts).toEqual([])
  expect(data.tasks).toEqual([])
  expect(errors).toEqual([])
})

test('所有网页入口提供可读取的浏览器图标与透明 Logo', async ({ page }) => {
  const errors = await register(page)
  for (const path of ['/', '/research/', '/lab/']) {
    await page.goto(base + path)
    const image = page.locator('link[rel="icon"]')
    const href = await image.getAttribute('href')
    const health = await page.request.get(base + '/health')
    const { version } = await health.json()
    expect(href).toBe('/favicon.ico?v=' + version)
    const scripts = await page
      .locator('script[src^="/desk/"], link[href^="/desk/"]')
      .evaluateAll((nodes) => nodes.map((el) => el.getAttribute('src') || el.getAttribute('href')))
    expect(scripts.length).toBeGreaterThan(0)
    for (const script of scripts) expect(script?.endsWith('?v=' + version)).toBe(true)
    expect((await page.request.get(base + path)).headers()['cache-control']).toBe('no-cache')
    expect((await page.request.get(base + '/api/me')).headers()['cache-control']).toBe('no-store')
    const response = await page.request.get(base + href)
    expect(response.status()).toBe(200)
    expect(response.headers()['content-type']).toContain('image/')
    expect((await response.body()).readUInt16LE(4)).toBeGreaterThanOrEqual(3)
    await expect(page.locator('img[src^="/quantxzemo.png"]').first()).toBeVisible()
    expect(
      await page
        .locator('img[src^="/quantxzemo.png"]')
        .first()
        .evaluate(async (node) => {
          const img = node as HTMLImageElement
          await img.decode()
          return img.naturalWidth
        }),
    ).toBeGreaterThan(0)
  }
  expect(errors).toEqual([])
})

test('升级入口的登录页和收起侧栏的手机导航显示同一枚图标', async ({ page }) => {
  const { version } = await (await page.request.get(base + '/health')).json()
  await page.goto(base + '/?v=' + version)
  const logo = async (selector: string) => {
    const label = page.locator(selector)
    await expect(label).toBeVisible()
    const background = await label.evaluate((el) => getComputedStyle(el, '::before').backgroundImage)
    expect(background).toContain('/quantxzemo.png')
  }
  await logo('#workspace-user-title')
  const errors = await register(page)
  await page.setViewportSize({ width: 390, height: 844 })
  await logo('#nav-open')
  expect(errors).toEqual([])
})

test('最新行情跨视图连续更新，左拖补历史，回放与返回最新互不干扰', async ({ page }) => {
  const errors = await register(page)
  await expect(page.locator('#price-unit')).toContainText('示例价')
  await expect(page.locator('#chart-inspect')).toContainText('形成中')
  const time = await page.locator('#updated-clock').innerText()
  await expect(page.locator('#updated-clock')).not.toHaveText(time)
  await page.goto(base + '/#run')
  await expect(page.locator('#terminal-chart canvas').first()).toHaveAttribute('aria-label', /形成中/)
  const orders: string[] = []
  page.on('request', (r) => {
    if (r.url().endsWith('/desk/backtest') && !r.postDataJSON().lookup_only) orders.push(r.url())
  })
  await page.goto(base + '/research/#replay')
  const live = page.locator('#ir-live'),
    status = page.locator('#ir-state')
  await expect(live).toHaveText('示例')
  await expect(page.locator('#ir-coverage')).toContainText('形成中')
  await expect(page.locator('#ir-quote')).toContainText('现')
  await expect(status).not.toHaveText(await status.innerText())
  const change = page.waitForRequest(
    (r) => r.url().includes('/terminal/live?') && r.url().includes('interval=1m'),
  )
  await page.locator('#ir-frames [value="1m"]').click()
  await change
  await expect(page.locator('#ir-coverage')).toContainText('形成中')
  const size = await page.locator('#ir-chart').boundingBox()
  const b = size!
  const older = page.waitForRequest(
    (r) => r.url().includes('/terminal/candles?') && r.url().includes('before='),
    { timeout: 16000 },
  )
  for (let i = 0; i < 5; i++) {
    await page.mouse.move(b.x + b.width * 0.1, b.y + b.height * 0.54)
    await page.mouse.down()
    await page.mouse.move(b.x + b.width * 0.85, b.y + b.height * 0.54, { steps: 5 })
    await page.mouse.up()
  }
  await older
  await expect(live).toHaveText('回到最新')
  await expect(status).toContainText('自由浏览')
  await live.click()
  await expect(status).toContainText('跟随最新')
  await page.locator('#ir-back').click()
  await expect(live).toHaveText('回到最新')
  await expect(page.locator('#ir-coverage')).not.toContainText('形成中')
  await live.click()
  await expect(page.locator('#ir-coverage')).toContainText('形成中')
  await page.locator('#ir-date').fill('2026-10-02')
  await expect(live).toHaveText('回到最新')
  await expect(page.locator('#ir-coverage')).toContainText('1440 根')
  expect(orders).toEqual([])
  expect(errors).toEqual([])
})

test('补齐账本区分旧聚合成交、已核验逐笔和秒线，分钟线保留原标注', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/research/#profile=A3-1&sample=10')
  await expect(page.locator('#status')).toHaveText('待回测')
  const response = page.waitForResponse(
    (r) => r.url().endsWith('/desk/backtest') && !r.request().postDataJSON().lookup_only,
  )
  await page.locator('#submit').click()
  const job = await (await response).json()
  await expect(page.locator('#status')).toHaveText('已完成', { timeout: 30000 })
  const start = Date.parse(job.start + 'Z') / 1000
  const segment = { symbol: 'ETH_USDT', exchange: 'binance', step: 10, rows: 6 }
  await page.route('**/api/desk/job?id=' + job.id, async (route) => {
    const original = await route.fetch()
    const data = await original.json()
    data.result.replacements = [
      { ...segment, from: start, to: start + 60 },
      { ...segment, from: start + 60, to: start + 120, aggregation: 'trades' },
      { ...segment, exchange: 'okx', from: start + 120, to: start + 180 },
      { ...segment, step: 60, rows: 1, from: start + 180, to: start + 240 },
      { ...segment, exchange: 'okx', from: start + 240, to: start + 300, aggregation: 'active_seconds' },
    ]
    await route.fulfill({ response: original, json: data })
  })
  await page.goto(base + '/#strategies')
  await page.goto(base + '/research/#job=' + job.id)
  const list = page.locator('.market-replacements')
  await expect(list.locator('summary')).toContainText('含旧版合成行情')
  await list.locator('summary').click()
  await expect(list.locator('li')).toHaveCount(5)
  await expect(list.locator('li').nth(0)).toContainText('旧版聚合成交')
  await expect(list.locator('li').nth(1)).toContainText('已核对分钟线')
  await expect(list.locator('li').nth(2)).toContainText('旧版 1 秒线合成')
  await expect(list.locator('li').nth(4)).toContainText('跳过无成交秒')
  await expect(list.locator('li').nth(3).locator('small')).toHaveCount(0)
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  expect(await list.evaluate((e) => e.scrollWidth <= e.clientWidth)).toBe(true)
  expect(errors).toEqual([])
})

test('实时回测只在主图与订单列表推进，缩放和成交定位可暂停跟随，重载续看，取消后清空', async ({
  page,
}) => {
  const errors = await register(page)
  // Follow the rendered buy marker, even when the chart changes density.
  await page.addInitScript(() => {
    const fill = CanvasRenderingContext2D.prototype.fillText
    CanvasRenderingContext2D.prototype.fillText = function (text, x, y, width) {
      if (this.canvas.id === 'ir-chart' && text === 'B') {
        this.canvas.dataset.testBuyMarker = JSON.stringify({ x, y })
      }
      if (width == null) return fill.call(this, text, x, y)
      return fill.call(this, text, x, y, width)
    }
  })
  const start = Date.parse('2025-11-27T00:00:00Z') / 1000
  let stage = 0
  let count = 0
  let stopped = false
  const cursors: number[] = []
  const id = '980fedcabcd012345678901234567890'
  const stream = 'replay-1234567890ABCDEF'
  const head = () => ({
    id: stream,
    start,
    end: start + 60 * count,
    step: 60,
    bars: count,
    bytes: 100 * count,
    fills: [42, 97, 112].filter((i) => i < count).length,
    partial: null,
    truncated: false,
  })
  await page.route('**/api/desk/job?id=' + id, (route) =>
    route.fulfill({
      json: {
        id,
        status: stopped ? 'cancelled' : 'running',
        created_at: Math.floor(Date.now() / 1000) - 45,
        start: '2025-11-27T00:00',
        end: '2025-12-28T00:00',
        symbol: 'ETH_USDT',
        exchange: 'gate',
        source: 'public',
        profile: { id: 'A3-1', name: 'A3-1' },
        sample_seconds: 60,
        total_bars: 44640,
        completed_bars: count,
        progress: count + ' / 44,640 根',
        playback: { estimated: true },
        market: {
          phase: count ? null : 'loading',
          reused: 8640,
          fetched: 51840,
          preview: {
            replay: count && !stopped ? head() : null,
            activity: count
              ? null
              : [
                  null,
                  { label: '准备指标与参照行情', done: 0, total: 0 },
                  { label: '准备历史价格模型', done: 2, total: 5 },
                  { label: '读取 K 线', done: 60480, total: 259200 },
                ][stage],
            transfer:
              count || stage
                ? null
                : { symbol: 'ETH_USDT', month: '202512', received: 115343360, total: 241641442 },
          },
        },
      },
    }),
  )
  await page.route('**/api/desk/job/timeline?**', async (route) => {
    const params = new URL(route.request().url()).searchParams
    expect(params.get('id')).toBe(id)
    expect(params.get('stream')).toBe(stream)
    const after = Number(params.get('after'))
    cursors.push(after)
    const events: unknown[] = []
    const price = (i: number) => 3210 + Math.sin(i * 0.34) * 8 + Math.sin(i * 0.1) * 13 + i * 0.16
    for (let i = after / 100; i < count; i++) {
      const ts = start + i * 60,
        o = price(i),
        c = price(i + 1)
      events.push([
        ts,
        o,
        Math.max(o, c) + 1.5,
        Math.min(o, c) - 1,
        c,
        20 + 28 * Math.abs(Math.cos(i * 0.9)),
      ])
      if ([42, 97, 112].includes(i))
        events.push({
          ts,
          at_close: false,
          trade_id: i === 112 ? 2 : 1,
          order_id: i,
          signal_at: ts - 60,
          visible_at: ts,
          action: i === 97 ? 'close' : 'open',
          side: i === 112 ? 'short' : 'long',
          price: o,
          qty: 0.1,
          unit: 'ETH',
          fee: 0.05,
          leverage: 10,
          notional: o * 0.1,
          margin: o * 0.01,
          reason: 'signal',
          ...(i === 97 ? { pnl: 1.25, pnl_basis: '整笔净盈亏' } : {}),
        })
    }
    await route.fulfill({ json: { after, head: head(), events } })
  })
  await page.goto(base + '/research/#job=' + id)
  const progress = page.locator('.bt-background')
  await expect(progress).toContainText('下载 Gate 月档')
  await expect(progress.locator('progress')).toHaveAttribute('value', '115343360')
  await expect(page.locator('.bt-projection,.bt-recent')).toHaveCount(0)
  await expect(page.locator('#report-tabs')).toBeHidden()
  await expect(page.locator('#report-orders')).toBeHidden()
  stage = 3
  await expect(progress).toContainText('读取 K 线')
  await expect(progress.locator('progress')).toHaveAttribute('max', '259200')
  await expect(progress.locator('progress')).toHaveAttribute('value', '60480')
  stage = 1
  await expect(progress).toContainText('准备指标与参照行情')
  await expect(progress.locator('progress')).not.toHaveAttribute('value', /.+/)
  stage = 2
  await expect(progress).toContainText('准备历史价格模型')
  await expect(progress.locator('progress')).toHaveAttribute('value', '2')
  await expect(progress.locator('progress')).toHaveAttribute('max', '5')
  const replay = page.locator('#view-replay'),
    orders = page.locator('#order-list .order-row'),
    follow = page.locator('#ir-live')
  count = 35
  await expect(replay).toHaveClass(/ir-preview/)
  await expect(page.locator('#ir-coverage')).toContainText('08:35:00')
  await expect(page.locator('#order-message')).toContainText('尚无模拟成交')
  await expect(progress).toHaveCount(0)
  count = 85
  await expect(orders).toHaveCount(1)
  await expect(page.locator('#layer-toggle')).toHaveAttribute('aria-pressed', 'true')
  await expect(page.locator('#order-context')).toContainText('1 笔成交')
  const chart = page.locator('#ir-chart')
  await expect(chart).toHaveAttribute('data-test-buy-marker', /.+/)
  await chart.hover({ position: JSON.parse((await chart.getAttribute('data-test-buy-marker'))!) })
  const card = page.locator('#ir-order-tip')
  await expect(card).toContainText('模拟成交')
  const handle = card.getByRole('button', { name: '拖动回放成交数据窗' })
  await expect(handle).toBeVisible()
  const at = (await handle.boundingBox())!,
    chartBox = (await chart.boundingBox())!
  const x = at.x + at.width / 2,
    y = at.y + at.height / 2
  await page.mouse.move(x, y, { steps: 5 })
  await page.mouse.down()
  await page.mouse.move(x + (x > chartBox.x + chartBox.width / 2 ? -65 : 65), y + 17, { steps: 4 })
  await page.mouse.up()
  await expect(card).toHaveAttribute('data-moved', 'true')
  expect(Math.abs((await handle.boundingBox())!.x - at.x)).toBeGreaterThan(42)
  await shot(page, 'movable-replay')
  await handle.press('Escape')
  await expect(card).toBeHidden()
  await expect(page.locator('#report-orders .order-prints')).toHaveCount(0)
  await expect(follow).toHaveText('暂停跟随')
  await expect(page.locator('#report-tabs')).toBeHidden()
  await expect(page.locator('#result')).toBeEmpty()
  await page.locator('#ir-frames [value="5m"]').click()
  await expect(page.locator('#ir-frames [value="5m"]')).toHaveAttribute('aria-pressed', 'true')
  await page.locator('#ir-frames [value="1m"]').click()
  await page.locator('#ir-in').click()
  await orders.first().click()
  await expect(follow).toHaveText('跟随回测')
  await expect(page.locator('#order-detail')).toContainText('开多')
  count = 125
  await expect(orders).toHaveCount(2)
  await expect(page.locator('#order-context')).toContainText('3 笔成交')
  await expect(follow).toHaveText('跟随回测')
  await expect(page.locator('#order-detail')).toContainText('开多')
  await follow.click()
  await expect(follow).toHaveText('暂停跟随')
  expect(cursors).toContain(8500)
  await fits(page)
  await shot(page, 'replay-active')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'replay-mobile')
  await page.reload()
  await expect(orders).toHaveCount(2)
  expect(cursors.at(-1)).toBe(0)
  stopped = true
  await expect(page.locator('#status')).toHaveText('已取消')
  await expect(replay).not.toHaveClass(/ir-preview/)
  await expect(page.locator('#report-orders')).toBeHidden()
  await expect(orders).toHaveCount(0)
  expect(errors).toEqual([])
})

test('收盘倒推与后台准备，离开页面继续计算，重开报告保持历史时间', async ({ page }) => {
  const errors = await register(page)
  const at = Date.parse('2026-12-20T10:12:43Z')
  await page.clock.setFixedTime(at)
  const requests: Record<string, unknown>[] = []
  page.on('request', (r) => {
    if (r.url().endsWith('/desk/backtest')) requests.push(r.postDataJSON())
  })
  await page.goto(base + '/research/#profile=A3-1')
  await expect(page.locator('#status')).toHaveText('待回测')
  expect(requests[0]).toMatchObject({
    start: '2026-12-13T10:12:30',
    end: '2026-12-20T10:12:30',
    lookup_only: true,
  })
  await page.locator('#bt-more').click()
  const pending = page.waitForResponse(
    (r) => r.url().endsWith('/desk/backtest') && !r.request().postDataJSON().lookup_only,
  )
  await page.locator('#bt-sampling').selectOption('300')
  const job = await (await pending).json()
  expect(job).toMatchObject({ start: '2026-12-13T10:10', end: '2026-12-20T10:10', sample_seconds: 300 })
  expect(['queued', 'running']).toContain(job.status)
  await expect(page.locator('.bt-background')).toContainText('关闭页面后仍会继续')
  await page.goto(base + '/research/#records')
  await expect(page.locator('.job-row').first()).toContainText('笔平仓', { timeout: 30000 })
  expect(requests.filter((r) => !r.lookup_only)).toHaveLength(1)
  await page.locator('.job-row').first().click()
  await expect(page.locator('#status')).toHaveText('已完成')
  await expect(page.locator('#ir-live')).toHaveText('回到最新')
  await expect(page.locator('#end-clock')).toHaveValue('18:10')
  await expect(page.locator('#ir-coverage')).not.toContainText('形成中')
  await page.locator('#ir-live').click()
  await expect(page.locator('#ir-coverage')).toContainText('形成中')
  await expect(page.locator('#end-clock')).toHaveValue('18:10')
  expect(errors).toEqual([])
})

test('后台自动回测固定首次起点，关页增量续算，暂停、恢复和保存报告', async ({ page, context }) => {
  test.setTimeout(105000)
  const errors = await register(page)
  const starts: Record<string, string>[] = []
  const jobs: unknown[] = []
  context.on('request', (r) => {
    if (r.method() !== 'POST') return
    if (r.url().endsWith('/desk/follow')) starts.push(r.postDataJSON())
    if (r.url().endsWith('/desk/backtest') && !r.postDataJSON().lookup_only) jobs.push(r.postDataJSON())
  })
  await page.clock.setFixedTime(Date.parse('2026-12-20T10:12:38Z'))
  await page.goto(base + '/research/#profile=A3-1&sample=60')
  await expect(page.locator('#status')).toHaveText('待回测')
  await expect(page.locator('#end-clock')).toHaveValue('18:12')
  await expect(page.locator('#start')).toHaveValue('2026-12-13')
  await page.clock.setFixedTime(Date.now() - 1000)
  await page.goto(base + '/research/#profile=A3-1&sample=10')
  await expect(page.locator('#status')).toHaveText('待回测')
  await page.locator('#bt-period').click()
  await page.locator('#follow-end').click()
  await expect(page).toHaveURL(/#auto=[a-f0-9]{32}$/)
  await expect(page.locator('#follow-strip [data-action=save]')).toBeVisible({ timeout: 50000 })
  expect(starts).toHaveLength(1)
  const utc = (s: string) => Date.parse((s.length === 10 ? s + 'T00:00' : s) + 'Z') / 1000
  expect(utc(starts[0].end) - utc(starts[0].start)).toBe(7 * 86400)
  const readFollow = async () =>
    (await (await context.request.get(base + '/api/desk/follows')).json()).follows[0]
  const first = await readFollow()
  expect(first).toMatchObject({ enabled: true, ready: true, start: starts[0].start, sample_seconds: 10 })
  await page.close()
  await expect
    .poll(async () => (await readFollow()).cursor, { timeout: 25000 })
    .toBeGreaterThan(first.cursor)
  const current = await readFollow()
  expect(current.cursor - utc(starts[0].end)).toBe(current.added * 10)
  expect(current.last_count).toBeLessThan(5)
  const next = await context.newPage()
  next.on('pageerror', (e) => errors.push(e.message))
  await next.goto(base + '/research/')
  await expect(next.locator('#follow-strip')).toHaveAttribute('data-added', /^[1-9]/)
  await expect(next.locator('#profile')).toHaveValue('A3-1')
  await expect(next.locator('#qx-open-run')).toHaveCount(0)
  await expect(next.locator('#ir-coverage')).toContainText('形成中')
  await next.locator('#profile').selectOption('D2-1')
  await expect(next.locator('#follow-strip')).toBeHidden()
  await expect(next.locator('#status')).toHaveText('待回测')
  expect((await readFollow()).enabled).toBe(true)
  await next.locator('#research-tabs a[href="#records"]').click()
  await next.locator('#follow-list [data-action=open]').click()
  await expect(next.locator('#profile')).toHaveValue('A3-1')
  await next.locator('#follow-strip [data-action=pause]').click()
  await expect(next.locator('#follow-strip')).toContainText('已暂停')
  const paused = await readFollow()
  expect(paused.enabled).toBe(false)
  await next.locator('#follow-strip a').click()
  await expect(next.locator('#follow-history .follow-row')).toHaveCount(1)
  await expect(next.locator('#follow-list')).toContainText('固定起点')
  await fits(next)
  await next.setViewportSize({ width: 390, height: 844 })
  await fits(next)
  await next.locator('#follow-list [data-action=resume]').click()
  await expect(next.locator('#follow-list [data-action=pause]')).toBeEnabled()
  await next.locator('#follow-list [data-action=open]').click()
  await expect(next.locator('#follow-strip')).toContainText('累计')
  await fits(next)
  await next.locator('#follow-strip [data-action=save]').click()
  await expect(next).toHaveURL(/#job=[a-f0-9]{32}$/)
  await expect(next.locator('#status')).toHaveText('已完成', { timeout: 30000 })
  await expect(next.locator('#qx-open-run')).toHaveCount(1)
  await next.goto(base + '/research/#records')
  await next.locator('#follow-list [data-action=pause]').click()
  await expect(next.locator('#follow-history')).toContainText('已暂停')
  await expect(next.locator('.job-row')).toHaveCount(2)
  next.once('dialog', (dialog) => void dialog.accept())
  await next.locator('#follow-list [data-action=remove]').click()
  await expect(next.locator('#follow-history')).toBeHidden()
  await expect(next.locator('.job-row')).toHaveCount(1)
  await next.locator('.job-row').click()
  await expect(next.locator('#status')).toHaveText('已完成')
  expect(starts).toHaveLength(1)
  expect(jobs).toEqual([])
  expect(errors).toEqual([])
})

test('断线补读后继续跟随，切换合约、平台和周期只展示新行情', async ({ page }) => {
  const errors = await register(page)
  let subscriptions = 0
  await page.route('**/desk/terminal/live?*', async (route) => {
    subscriptions++
    if (subscriptions === 1) return route.abort()
    await route.continue()
  })
  await page.goto(base + '/research/#replay')
  const live = page.locator('#ir-live')
  await expect(live).toHaveAttribute('data-mode', 'stale')
  await expect(live).toHaveAttribute('data-mode', 'sample')
  expect(subscriptions).toBeGreaterThanOrEqual(2)
  const subscribed = (exchange: string, symbol: string, interval: string) =>
    page.waitForRequest((req) => {
      const url = new URL(req.url()),
        q = url.searchParams
      return (
        url.pathname.endsWith('/terminal/live') &&
        q.get('exchange') === exchange &&
        q.get('symbol') === symbol &&
        q.get('interval') === interval
      )
    })
  const venue = subscribed('okx', 'ETH_USDT', '5m')
  await page.locator('#ir-venue').selectOption('okx')
  await venue
  const coin = subscribed('okx', 'BTC_USDT', '5m')
  await page.locator('#ir-symbol').fill('BTC_USDT')
  await page.locator('#ir-symbol').press('Tab')
  await coin
  const frame = subscribed('okx', 'BTC_USDT', '10s')
  await page.locator('#ir-frames [value="10s"]').click()
  await frame
  await expect(page.locator('#ir-coverage')).toContainText('形成中')
  await expect(page.locator('#ir-quote')).toContainText(/现 [6-7]\d,\d\d\d/)
  await expect(page.locator('#ir-venue')).toHaveValue('okx')
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(live).toBeVisible()
  await fits(page)
  expect(errors).toEqual([])
})

test('历史接口限流时仍显示推送，恢复后只追加确认过的 K 线', async ({ page }) => {
  const errors = await register(page)
  let limited = true
  const requests: string[] = []
  await page.route('**/desk/terminal/candles?*', async (route) => {
    if (!route.request().frame().url().includes('/research/')) return route.continue()
    requests.push(route.request().url())
    if (limited)
      return route.fulfill({
        status: 429,
        json: { error: '公开行情暂时限流（HTTP 418），约 120 秒后重试' },
      })
    await route.continue()
  })
  await page.goto(base + '/research/#replay')
  const live = page.locator('#ir-live'),
    status = page.locator('#ir-state'),
    quote = page.locator('#ir-quote'),
    coverage = page.locator('#ir-coverage')
  await expect(page.locator('#ir-empty')).toContainText('公开行情暂时限流')
  await expect(quote).toContainText('现 ')
  await expect(status).not.toHaveText(await status.innerText())
  await expect(coverage).not.toContainText('已收盘')
  limited = false
  await live.click()
  await expect(coverage).toContainText('形成中')
  await expect(page.locator('#ir-empty')).toBeHidden()
  const bars = (await coverage.innerText()).split(' 根')[0]
  limited = true
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect(coverage).toContainText(bars + ' 根已收盘 · 历史暂未更新')
  await expect(status).not.toHaveText(await status.innerText())
  await expect(coverage).toContainText('历史暂未更新')
  expect(requests.at(-1)).toContain('after=')
  limited = false
  await live.click()
  await expect(coverage).toContainText('形成中')
  await expect(quote).toContainText('现 ')
  expect(requests.at(-1)).toContain('after=')
  expect(errors).toEqual([])
})

test('外部 AI 仅保留插件绑定与操作记录', async ({ page }) => {
  const errors = await register(page)
  await page.locator('#qx-agent-open').click()
  const panel = page.locator('#qx-agent')
  await expect(panel).toBeVisible()
  await expect(panel.getByRole('button', { name: '本机连接' })).toHaveCount(0)
  await expect(panel.locator('#ai-remote')).toBeVisible()
  await panel.getByRole('button', { name: '最近操作' }).click()
  await expect(panel.locator('#ai-records')).toContainText('暂无记录')
  await page.setViewportSize({ width: 390, height: 844 })
  await panel.getByRole('button', { name: '插件绑定' }).click()
  await fits(page)
  await shot(page, 'plugin-mobile')
  expect(errors).toEqual([])
})

test('校准分仓使用私有归档，参数可编辑，回测不切换到示例行情', async ({ page }) => {
  const errors = await register(page)
  const tape = syntheticTape()
  try {
    await page.goto(base + '/#strategies')
    await page.locator('#import-profile').click()
    await page.locator('#import-file').setInputFiles({
      name: 'example.json',
      mimeType: 'application/json',
      buffer: Buffer.from(JSON.stringify(tape.profile)),
    })
    await expect(page.locator('#import-kind')).toContainText('校准分仓')
    await page.locator('#import-save').click()
    const host = page.locator('#calibration-editor')
    await expect(host).toBeVisible()
    await expect(page.locator('#cal-principal-mode')).toHaveValue('off')
    await page.locator('#cal-principal-mode').selectOption('exact')
    await page.locator('#cal-principal-cap').selectOption('none')
    await expect(page.locator('#cal-context-cap')).toBeHidden()
    await expect(page.locator('#cal-principal-preview')).toContainText('不设策略名义上限')
    await page.locator('#cal-principal-mode').selectOption('off')
    await expect(page.locator('#cal-context-cap')).toBeVisible()
    await expect(page.locator('#strategy-map')).toBeHidden()
    await expect(page.locator('#new-profile')).toBeEnabled()
    await expect(page.locator('#cal-run')).toBeDisabled()
    await expect(page.locator('#cal-allocation-deep_pullback')).toHaveValue('4')
    await page.locator('#cal-allocation-deep_pullback').fill('5')
    await page.locator('#save-profile').click()
    await expect(page.locator('#save-profile')).toBeDisabled()
    await expect(page.locator('#cal-allocation-deep_pullback')).toHaveValue('5')
    await expect(page.locator('#edit-state')).toHaveText('已保存')
    await expect(page.locator('#cal-select')).toBeEnabled()
    await page.locator('#cal-files').setInputFiles(tape.dir)
    await expect(page.locator('#cal-run')).toBeEnabled()
    await page.locator('#profile-list [data-profile-id="ETH-A1"]').click()
    await expect(host).toBeHidden()
    await expect(page.locator('#strategy-map')).toBeVisible()
    await page.locator('#profile-list [data-profile-id="LAB-FLOW"]').click()
    await expect(page.locator('#cal-run')).toBeEnabled()
    await expect(page.locator('#cal-allocation-deep_pullback')).toHaveValue('5')
    await shot(page, 'calibration')
    await page.setViewportSize({ width: 390, height: 844 })
    await fits(page)
    await shot(page, 'calibration-mobile')
    await page.setViewportSize({ width: 1440, height: 960 })
    const started = page.waitForRequest(
      (req) => req.url().endsWith('/desk/backtest') && !req.postDataJSON().lookup_only,
    )
    await page.locator('#cal-run').click()
    await expect(page.locator('#profile')).toHaveValue(tape.profile.id)
    await expect(
      page.locator('#submit:visible,#status:has-text("已完成"),#status:has-text("运行中")').first(),
    ).toBeVisible()
    if ((await page.locator('#submit').isVisible()) && (await page.locator('#submit').isEnabled()))
      await page.locator('#submit').click()
    expect((await started).postDataJSON()).toMatchObject({
      strategy_id: tape.profile.id,
      exchange: 'gate',
      sample_seconds: 60,
    })
    await expect(page.locator('#status')).toHaveText('已完成')
    await expect(page.locator('#qx-source-name')).toHaveText('私有归档')
    await expect(page.locator('#qx-open-run')).toHaveCount(0)
    await expect(page.locator('a[href$="/execution.jsonl"]')).toHaveCount(1)
    await shot(page, 'calibration-report')
    await page.locator('[data-report=evidence]').click()
    await expect(page.locator('.qx-inspector')).toContainText('信号时已知的特征')
    await expect(page.locator('.qx-inspector')).toContainText('positive')
    await page.locator('#profile').selectOption('A3-1')
    await expect(page.locator('#qx-source-name')).toHaveText('示例行情')
    await expect(page.locator('#qx-source-open')).toBeEnabled()
    expect(errors).toEqual([])
  } finally {
    tape.close()
  }
})

test('分仓副本可以启用第二次回踩并独立保存，不改变原模板', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#profile-list [data-profile-id="ETH-A1"]').click()
  await page.locator('#copy-profile').click()
  for (let step = 2; step <= 4; step++) await page.locator('#strategy-next').click()
  await page.locator('[data-risk-tab=allocation]').click()
  const deep = page.locator('#module-field-deep_pullback')
  await expect(deep).toBeVisible()
  await deep.fill('2')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const catalog = await (await page.request.get(base + '/api/desk/profiles')).json()
  const original = catalog.managed_profiles.find((p: { id: string }) => p.id === 'ETH-A1')
  const copy = catalog.managed_profiles.find(
    (p: { name: string }) => p.name.includes('无校准') && p.name.endsWith('副本'),
  )
  expect(original.execution_modules.allocation.deep_pullback).toBeUndefined()
  expect(copy.execution_modules.allocation.deep_pullback).toBe(0.02)
  expect(errors).toEqual([])
})

test('因子策略可以逐阶段添加校准组件，复用原来的复制与回测流程', async ({ page }) => {
  test.setTimeout(95000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#profile-list [data-profile-id="A3-1"]').click()
  await page.locator('#copy-profile').click()
  await page.locator('#p-name').fill('策略组件组合测试')
  await page.locator('#p-id').fill('T-Components')
  await page.locator('[data-strategy-step="2"]').click()
  await page.locator('#cmp-basis .cmp-switch').click()
  await expect(page.locator('#cmp-reference-market')).toContainText('BTC_USDT')
  await page.locator('#cmp-basis [data-component-key=cadence]').selectOption('daily')
  await page.locator('[data-strategy-step="3"]').click()
  await page.locator('#cmp-direction .cmp-switch').click()
  await page.locator('#cmp-direction [data-component-key=cadence]').selectOption('latest')
  await page.locator('#cmp-direction [data-component-key=warmup_months]').fill('0')
  await page.locator('#cmp-routing .cmp-open').click()
  await page.locator('#cmp-routing').getByRole('button', { name: '＋ 添加规则' }).click()
  const first = page.locator('#cmp-routing details').first()
  await first.locator('textarea').fill('(rank < 0.4) * (percentile <= 1)')
  await first.locator('[data-component-key=side]').fill('-raw')
  await page.locator('#cmp-confirmation .cmp-switch').click()
  await page.locator('#cmp-direction').scrollIntoViewIfNeeded()
  await shot(page, 'component-screen')
  await page.setViewportSize({ width: 390, height: 844 })
  await first.scrollIntoViewIfNeeded()
  await fits(page)
  await shot(page, 'component-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('#cmp-price .cmp-switch').click()
  await page.locator('[data-risk-tab="exit"]').click()
  await page.locator('#cmp-recovery .cmp-switch').click()
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const catalog = await (await page.request.get(base + '/api/desk/profiles')).json()
  const find = (id: string) => catalog.factor_profiles.find((p: { id: string }) => p.id === id)
  expect(find('A3-1').components).toBeUndefined()
  expect(find('T-Components').components).toMatchObject({
    screen: {
      reference: 'BTC_USDT',
      basis: { cadence: 'daily' },
      direction: { fit: { window: { cadence: 'latest' } } },
      rules: [{ when: '(rank < 0.4) * (percentile <= 1)', set: { side: '-raw' } }],
    },
    confirmation: { timeout: 300 },
    price: { kind: 'rolling' },
    recovery: { fit: { window: { cadence: 'monthly' } } },
  })
  await expect(page.locator('#cmp-stage-verify')).toContainText('最新已收盘')
  await page.goto(base + '/#run')
  await page.locator('#qx-run-name').selectOption('T-Components')
  await page.locator('#run-node-signal').click()
  await expect(page.locator('#run-stage-signal .flow-route li')).toHaveText([
    '因子初筛',
    '跨合约基差',
    '方向校准',
    '信号调整 · 1 条',
    '波动确认',
  ])
  await page.locator('#qx-run-name').selectOption('A3-1')
  await expect(page.locator('#run-stage-signal .flow-route')).toHaveCount(0)
  await page.goto(base + '/#strategies')
  await replay(page, 'T-Components', '2026-12-15T10:00', '2026-12-19T10:00', 60)
  await page.goto(base + '/#strategies')
  await page.locator('#profile-list [data-profile-id="A3-1"]').click()
  await page.locator('#copy-profile').click()
  await page.locator('#p-name').fill('只复用一个阶段')
  await page.locator('#p-id').fill('T-One-Stage')
  await page.locator('[data-strategy-step="1"]').click()
  const reuse = page.locator('#cmp-reuse')
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-library="saved"]').click()
  await reuse.locator('[data-component-key=stage]').selectOption('direction')
  const copyStage = reuse.getByRole('button', { name: '应用到草稿' })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await copyStage.hover()
  const colors = await copyStage.evaluate((el) => {
    const style = getComputedStyle(el)
    return [style.color, style.backgroundColor]
  })
  expect(colors[0]).not.toBe(colors[1])
  await copyStage.click()
  await expect(reuse).toContainText('已应用到草稿')
  await shot(page, 'component-reuse')
  await reuse.getByRole('button', { name: '查看配置' }).click()
  await expect(page.locator('#cmp-direction .cmp-open')).toBeFocused()
  await expect(page.locator('#cmp-direction [data-component-key=cadence]')).toHaveValue('latest')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const after = await (await page.request.get(base + '/api/desk/profiles')).json()
  const one = after.factor_profiles.find((p: { id: string }) => p.id === 'T-One-Stage')
  expect(one.components.screen.direction).toEqual(find('T-Components').components.screen.direction)
  expect(one.components.screen.rules).toEqual([])
  expect(one.components.screen.basis).toBeUndefined()
  expect(one.components.price).toBeUndefined()
  expect(one.rules.groups).toEqual(find('A3-1').rules.groups)
  expect(one.projection).toBeUndefined()
  await page.locator('[data-strategy-step="1"]').click()
  await page.setViewportSize({ width: 390, height: 844 })
  await reuse.locator('.cmp-open[aria-expanded=false]').click()
  await reuse.locator('[data-library="saved"]').click()
  await reuse.locator('[data-component-key=stage]').selectOption('recovery')
  await copyStage.click()
  await fits(page)
  await reuse.getByRole('button', { name: '查看配置' }).click()
  await expect(page.locator('[data-risk-tab="exit"]')).toHaveAttribute('aria-pressed', 'true')
  await expect(page.locator('#cmp-recovery [data-component-key=cadence]')).toBeVisible()
  await fits(page)
  await page.setViewportSize({ width: 1440, height: 960 })
  await page.locator('#profile-list [data-profile-id="A3-1"]').click()
  await page.locator('#copy-profile').click()
  await page.locator('#p-id').fill('T-With-Dependencies')
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-library="saved"]').click()
  await reuse.locator('[data-component-key=stage]').selectOption('rules')
  await copyStage.click()
  await expect(reuse.locator('.cmp-reused')).toContainText('同时添加')
  await expect(page.locator('#cmp-direction')).toHaveAttribute('data-enabled', 'true')
  await expect(page.locator('#cmp-basis')).toHaveAttribute('data-enabled', 'true')
  await expect(page.locator('#cmp-reference-market')).toContainText('BTC_USDT')
  await expect(page.locator('#cmp-price')).toHaveAttribute('data-enabled', 'false')
  await reuse.getByRole('button', { name: '撤销应用' }).click()
  await expect(page.locator('#cmp-direction')).toHaveAttribute('data-enabled', 'false')
  await expect(page.locator('#cmp-reference-market')).toHaveAttribute('data-enabled', 'false')
  await page.locator('[data-strategy-step="3"]').click()
  await page.locator('#cmp-direction .cmp-switch').click()
  await copyStage.click()
  await expect(reuse.locator('.cmp-reused')).toContainText('与模板不同')
  await expect(page.locator('#cmp-direction [data-component-key=cadence]')).toHaveValue('monthly')
  await expect(page.locator('#cmp-basis')).toHaveAttribute('data-enabled', 'false')
  await page.locator('#cmp-direction .cmp-switch').click()
  await copyStage.click()
  await page.locator('[data-strategy-step="1"]').click()
  await page.locator('#p-name').fill('复制后修改')
  await reuse.getByRole('button', { name: '撤销应用' }).click()
  await expect(reuse.locator('.cmp-reused')).toContainText('保留最新修改')
  await expect(page.locator('#p-name')).toHaveValue('复制后修改')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const final = await (await page.request.get(base + '/api/desk/profiles')).json()
  const result = final.factor_profiles.find((p: { id: string }) => p.id === 'T-With-Dependencies')
  expect(result.components.screen).toEqual(find('T-Components').components.screen)
  expect(result.components.recovery).toBeUndefined()
  expect(result.components.price).toBeUndefined()
  expect(errors).toEqual([])
})

test('服务器缺少精细数据源时可观察训练进度，完成后保留原选择', async ({ page }) => {
  const errors = await register(page)
  await checkSourcePreparation(page, base)
  expect(errors).toEqual([])
})

test('精细撮合在复制前检查采样限制，保留后续输入和撤销记录', async ({ page }) => {
  const errors = await register(page)
  await checkProjectionCopy(page, base)
  expect(errors).toEqual([])
})

test('内置模板跨策略组合可以重复复制并原样通过后端校验', async ({ page }) => {
  test.setTimeout(180000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await checkTemplateCombinations(page)
  expect(errors).toEqual([])
})

test('模板库能组合已存条件和评分，重名指标自动改引用且可撤销', async ({ page }) => {
  test.setTimeout(90000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  const catalog = async () => (await page.request.get(base + '/api/desk/profiles')).json()
  const initial = await catalog()
  const get = (c: typeof initial, id: string) =>
    [...c.factor_profiles, ...c.managed_profiles, ...c.profiles].find((p) => p.id === id)
  const a3 = get(initial, 'A3-1'),
    scored = get(initial, 'ETH-A1')
  expect(scored.rules.scores.direction.components[0].output).toBe('ut_signal')
  await page.locator('#profile-list [data-profile-id="A3-1"]').click()
  await page.locator('#copy-profile').click()
  await page.locator('#p-name').fill('信号混合测试')
  await page.locator('#p-id').fill('T-Recipe')
  const reuse = page.locator('#cmp-reuse')
  await reuse.locator('.cmp-open').click()
  const choose = async (part: string, mode?: string) => {
    await reuse.locator('[data-library="saved"]').click()
    await reuse.locator('[data-component-key=stage]').selectOption('part-' + part)
    await chooseVariant(page, part === 'entry' ? 'direction > 0' : 'trend == 1')
    if (mode) await reuse.locator('[data-component-key=mode]').selectOption(mode)
    await reuse.getByRole('button', { name: '应用到草稿' }).click()
    await expect(reuse.locator('.cmp-reused')).toContainText('已应用到草稿')
    await expect(page.locator('#p-id')).toHaveValue('T-Recipe')
  }
  await choose('entry', 'any')
  await reuse.getByRole('button', { name: '撤销应用' }).click()
  await expect(page.locator('#cmp-direction-scores')).toHaveAttribute('data-enabled', 'false')
  await choose('entry', 'all')
  await choose('entry', 'all')
  await choose('market', 'any')
  await shot(page, 'recipe-combine')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'recipe-combine-mobile')
  await reuse.getByRole('button', { name: '查看配置' }).click()
  await expect(page.locator('#strategy-step-2')).toBeVisible()
  await page.setViewportSize({ width: 1440, height: 960 })
  await reuse.locator('.cmp-open').click()
  await reuse.locator('.cmp-jump').selectOption('part-direction')
  await expect(page.locator('#cmp-direction-scores > .cmp-top .cmp-open')).toHaveAttribute(
    'aria-expanded',
    'true',
  )
  await page.locator('#cmp-direction-scores-0 .cmp-open').click()
  await expect(page.locator('#cmp-direction-scores-0 [data-component-key=output]')).toHaveValue(
    'ut_signal_2',
  )
  await shot(page, 'recipe-signal')
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('[data-risk-tab=allocation]').click()
  await page.getByRole('button', { name: '添加预留回踩追加' }).click()
  await page
    .locator('#cmp-pullback')
    .getByRole('button', { name: /添加第二档/ })
    .click()
  await page.locator('#cmp-pullback [data-component-key=deep_pullback_pct]').fill('3')
  await shot(page, 'recipe-add')
  await page.locator('[data-risk-tab=exit]').click()
  await page.locator('#cmp-reductions .cmp-open').click()
  await page
    .locator('#cmp-reductions')
    .getByRole('button', { name: /添加减仓阶段/ })
    .click()
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const after = await catalog()
  const recipe = get(after, 'T-Recipe')
  expect(get(after, 'ETH-A1')).toEqual(scored)
  expect(get(after, 'A3-1')).toEqual(a3)
  expect(recipe.execution_modules).toBeUndefined()
  expect(recipe.rules.scores.direction.components[0].output).toBe('ut_signal_2')
  expect(recipe.rules.indicator_library).toEqual(
    expect.arrayContaining([
      expect.objectContaining({ id: 'ut_signal', expression: 'UTCROSS(ut_trail, 1)' }),
      expect.objectContaining({ id: 'ut_signal_2', expression: 'UTCROSS(ut_trail_2, 1)' }),
      expect.objectContaining({ id: 'ut_trail_2', expression: 'UTTRAIL(1, 6)' }),
    ]),
  )
  expect(recipe.rules.indicator_library.length).toBe(a3.rules.indicator_library.length + 4)
  expect(recipe.rules.groups.long).toMatchObject({
    mode: 'all',
    rows: [...a3.rules.groups.long.rows, { formula: 'direction > 0', weight: 1 }],
  })
  expect(recipe.rules.groups.market.mode).toBe('any')
  expect(recipe.rules.allocation.deep_pullback_pct).toBe(3)
  expect(recipe.rules.max_adds).toBe(2)
  expect(recipe.rules.reductions).toEqual([{ when: 'gain > 1', pct: 25 }])
  expect(recipe.rules.leverage).toBe(a3.rules.leverage)
  expect(recipe.rules.risk).toEqual(a3.rules.risk)
  await replay(page, recipe.id, '2026-10-01T00:00', '2026-10-04T00:00', 60)
  expect(errors).toEqual([])
})

test('相同配置只显示一项，切换原 ID 编辑后按实际执行条件重新分组', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  const cards = page.locator('#profile-list [data-profile-id]')
  await expect(page.locator('[data-profile-id="A3-1"]')).toBeVisible()
  const n = await cards.count()
  await page.locator('#profile-list [data-profile-id="A3-1"]').click()
  await page.locator('#copy-profile').click()
  await page.locator('#p-id').fill('T-Identical')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  await expect(cards).toHaveCount(n)
  const copies = page.locator('#profile-variants')
  await expect(copies).toHaveValue('T-Identical')
  await copies.selectOption('A3-1')
  await expect(page.locator('#p-id')).toHaveValue('A3-1')
  await copies.selectOption('T-Identical')
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('#contract-margin-mode').selectOption('crossed')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  await expect(cards).toHaveCount(n + 1)
  await expect(copies).toBeHidden()
  const c = await (await page.request.get(base + '/api/desk/profiles')).json()
  expect(c.factor_profiles.find((p: { id: string }) => p.id === 'A3-1').margin_mode).toBeUndefined()
  expect(c.factor_profiles.find((p: { id: string }) => p.id === 'T-Identical').margin_mode).toBe(
    'crossed',
  )
  expect(errors).toEqual([])
})

test('旧版评分导出导入后使用统一配置，在同一 ID 切换执行方式并回测', async ({ page }) => {
  test.setTimeout(95000)
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  const catalog = async (query = '') =>
    (await page.request.get(base + '/api/desk/profiles' + query)).json()
  const get = (c: Awaited<ReturnType<typeof catalog>>, id: string) =>
    [...c.factor_profiles, ...c.managed_profiles, ...c.profiles].find((p) => p.id === id)
  const historical = get(await catalog('?revision=0'), 'ETH-A1')
  expect(historical.score_only).toBe(true)
  const { id, name, decision_rules, ...model } = historical
  const legacy = {
    format: 'gatequant.profile.v1',
    profile: { id, name, rules: { format: 'gatequant.decisions.v1', model, ...decision_rules } },
  }
  const source = get(await catalog(), id)
  await page.locator('#import-profile').click()
  await page.locator('#import-text').fill(JSON.stringify(legacy))
  await page.locator('#import-parse').click()
  await expect(page.locator('#import-kind')).toContainText('联动分仓')
  await page.locator('#import-id').fill('T-Old-Recipe')
  await page.locator('#import-name').fill('旧版导出导入测试')
  await page.locator('#import-save').click()
  await expect(page.locator('#import-dialog')).toBeHidden()
  await expect(page.locator('#p-id')).toHaveValue('T-Old-Recipe')
  const saved = get(await catalog(), 'T-Old-Recipe')
  expect(saved.rules).toEqual(source.rules)
  expect(saved.execution_modules).toEqual(source.execution_modules)
  expect(saved.score_only).toBeUndefined()
  await expect(page.locator('#profile-variants')).toHaveValue('T-Old-Recipe')
  const jump = page.locator('#cmp-reuse .cmp-jump')
  await jump.selectOption('part-warmup')
  await expect(page.locator('details[data-section=warmup]')).toHaveAttribute('open', '')
  await jump.selectOption('part-indicators')
  await expect(page.locator('details[data-section=factors]')).toHaveAttribute('open', '')
  await jump.selectOption('part-short')
  await expect(page.locator('[data-rule-group=short][data-depth="0"]')).toBeVisible()
  await jump.selectOption('part-linked_market')
  await expect(page.locator('#module-market')).toBeVisible()
  await jump.selectOption('part-linked')
  await expect(page.locator('#execution-family')).toHaveValue('stage')
  const reuse = page.locator('#cmp-reuse')
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-library="saved"]').click()
  for (const part of ['part-setup', 'part-retest']) {
    await reuse.locator('[data-component-key=stage]').selectOption(part)
    await reuse.getByRole('button', { name: '应用到草稿' }).click()
    await expect(reuse.locator('.cmp-reused')).toContainText('联动分仓不能叠加')
    await expect(page.locator('details[data-section=setup] > summary')).toContainText('未启用')
    await expect(page.locator('details[data-section=confirmation] > summary')).toContainText('未启用')
  }
  await reuse.getByRole('button', { name: '前往调整' }).click()
  await expect(page.locator('#execution-family')).toBeFocused()
  await page.locator('#execution-family').selectOption('native')
  await expect(page.locator('#execution-family')).toHaveValue('native')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const current = await catalog(),
    updated = get(current, 'T-Old-Recipe')
  expect(updated.execution_modules).toBeUndefined()
  expect(updated.rules.execution).toBeUndefined()
  expect(updated.rules.groups).toEqual(source.rules.groups)
  expect(updated.rules.scores).toEqual(source.rules.scores)
  expect(get(current, id)).toEqual(source)
  expect(get(await catalog('?revision=0'), id)).toEqual(historical)
  await replay(page, updated.id, '2026-10-01T00:00', '2026-10-04T00:00', 60)
  expect(errors).toEqual([])
})

test('持仓已匹配时只确认保证金或杠杆差异，多平台全仓显示实际影响范围', async ({ page }) => {
  const errors = await register(page)
  await page.goto(base + '/#strategies')
  await page.locator('#profile-list [data-profile-id="A3-1"]').click()
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('#contract-margin-mode').selectOption('crossed')
  await page.locator('#save-profile').click()
  await expect(page.locator('#profile-message')).toContainText('已保存')
  const accounts = ['bitget', 'okx', 'gate'].map((exchange, i) => ({
    exchange,
    id: 'qa-' + exchange,
    label: ['双向账户', '标的账户', '无需变更'][i],
    environment: 'demo',
    revision: 7,
    snapshot: {
      checked_at: Math.floor(Date.now() / 1000),
      mode: 'dual',
      equity: 1000,
      available: 980,
      unrealized: 0,
      positions: [],
    },
  }))
  const jobs = accounts.map(({ id, revision, exchange }) => ({
    account_id: id,
    revision,
    job_id: 'direct-' + id,
    exchange,
  }))
  const requests: unknown[] = []
  let changes: unknown[] = []
  await page.route('**/api/desk/runners**', async (route) => {
    const response = await route.fetch()
    return route.fulfill({ response, json: { ...(await response.json()), accounts } })
  })
  await page.route('**/api/desk/runner/prepare', (route) => {
    const input = route.request().postDataJSON()
    expect(input.direct.strategy_id).toBe('A3-1')
    expect(input.review_position_changes).toBeUndefined()
    expect(input.targets).toHaveLength(3)
    changes = input.targets
      .filter((a: { account_id: string }) => a.account_id !== 'qa-gate')
      .map((a: { account_id: string; leverage: number }) => ({
        account_id: a.account_id,
        symbol: input.direct.symbol,
        from: 'dual',
        to: 'dual',
        margin: 'crossed',
        leverage: a.leverage,
        current:
          a.account_id === 'qa-bitget'
            ? [
                { margin: 'isolated', leverage: 12 },
                { margin: 'isolated', leverage: 16 },
              ]
            : [{ margin: 'crossed', leverage: 3 }],
      }))
    return route.fulfill({ json: jobs })
  })
  await page.route('**/api/desk/runner/review', (route) => {
    const input = route.request().postDataJSON()
    expect(input.inspect_settings).toBe(true)
    expect(input.targets.every((t: { position_change?: unknown }) => !t.position_change)).toBe(true)
    return route.fulfill({
      json: {
        review_id: 'owner-settings',
        checked_modes: Object.fromEntries(accounts.map((a) => [a.id, 'dual'])),
        settings_changes: changes,
      },
    })
  })
  await page.route('**/api/desk/runner/batch', (route) => {
    requests.push(route.request().postDataJSON())
    return route.fulfill({ status: 422, json: { error: '已截获授权' } })
  })
  await page.reload()
  await page.goto(base + '/#overview')
  await page.locator('.account-status .wallet-play').first().click()
  await page.locator('#batch-strategy').selectOption('A3-1')
  for (const a of accounts)
    await page.locator('#batch-targets input[data-account="' + a.id + '"]').check()
  const submit = page.locator('#batch-submit'),
    ack = page.locator('#batch-ack'),
    dialog = page.locator('#batch-position-dialog')
  await submit.click()
  await expect(page.locator('#batch-plan')).toContainText('全仓')
  await ack.check()
  await page.locator('#batch-accept').click()
  await expect(dialog).toContainText('启动 3 户，调整 2 户')
  await expect(dialog).not.toContainText('无需变更')
  await expect(dialog).not.toContainText('双向持仓')
  await expect(dialog).toContainText('同一标的')
  await expect(dialog).toContainText('12× / 16×')
  await expect(dialog).toContainText('逐仓')
  await expect(dialog).toContainText('全仓')
  await expect(dialog.getByText('全仓共享账户保证金', { exact: false })).toHaveCount(1)
  await shot(page, 'crossed-review')
  await page.setViewportSize({ width: 375, height: 750 })
  await fits(page)
  await expect(page.locator('#batch-position-accept')).toBeInViewport()
  await shot(page, 'crossed-review-mobile')
  await page.locator('#batch-position-cancel').click()
  await expect(ack).not.toBeChecked()
  expect(requests).toEqual([])
  await ack.check()
  await page.locator('#batch-accept').click()
  await page.locator('#batch-position-accept').click()
  await expect(page.locator('#batch-feedback')).toContainText('已截获授权')
  expect(requests).toHaveLength(1)
  expect(requests[0]).toMatchObject({ review_id: 'owner-settings', confirm_settings: changes })
  expect(requests[0]).not.toHaveProperty('confirm_position_changes')
  expect(errors).toEqual([])
})
