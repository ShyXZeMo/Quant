import { expect, test, type Page } from '@playwright/test'
import {
  base,
  connect,
  headers,
  password,
  restartFromCompactBackup,
  shot,
  fits,
  startWorkspace,
} from './harness'

startWorkspace()
async function panel(page: Page) {
  const nav = page.getByRole('button', { name: '打开导航' })
  if (await nav.isVisible()) await nav.click()
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-menu').getByText('账号设置').click()
  await page.getByRole('button', { name: '行情接口', exact: true }).click()
  await expect(page.getByRole('heading', { name: '行情接口', exact: true })).toBeVisible()
}
test('管理员可按交易所管理、验证、排序和恢复公开接口', async ({ page, browser }) => {
  test.setTimeout(120000)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('dialog', (d) => void d.accept())
  await connect(page)
  await panel(page)
  const api = base + '/api/market-sources'
  const saved = async () => await (await page.request.get(api)).json()
  const state = await saved()
  expect(state).toMatchObject({ revision: 0, config: { providers: [], connected: false } })
  const button = (name: string) => page.getByRole('button', { name, exact: true })
  const dialog = page.getByRole('dialog', { name: /新增接口|编辑接口/ })
  const list = page.locator('[data-source]')
  const choose = async (name: string, idx: number) => {
    await button('新增合约持仓量接口').click()
    await dialog.getByLabel('接口名称').fill(name)
    await dialog.getByLabel('使用方式').selectOption('fallback')
    await dialog
      .getByLabel('公开 HTTPS 地址')
      .fill(
        'https://data' +
          idx +
          '.example.com/oi?symbol={contract}&startTime={start_ms}&endTime={after_ms}',
      )
    await button('保存接口').click()
    await expect(dialog).toHaveCount(0)
  }
  await button('新增接口').click()
  await dialog.getByLabel('接口名称').fill('输入校验')
  const url = dialog.getByLabel('公开 HTTPS 地址')
  await url.fill('https://127.0.0.1/private?symbol={symbol}&interval={step}&from={start_s}&to={end_s}')
  await button('从服务器测试').click()
  await expect(dialog.getByRole('alert')).toContainText('公网域名')
  await url.fill(
    'https://market.example.com/klines?apiKey=do-not-save&symbol={contract}&interval={step}&from={start_s}&to={end_s}',
  )
  await button('保存接口').click()
  await expect(dialog.getByRole('alert')).toContainText('敏感参数')
  expect((await saved()).revision).toBe(0)
  await page.keyboard.press('Escape')
  await choose('来源甲', 1)
  await choose('来源乙', 2)
  await expect(list.first()).toContainText('来源甲')
  await list.last().getByRole('button', { name: '上移' }).click()
  await expect(list.first()).toContainText('来源乙')
  await list.first().getByRole('button', { name: '编辑' }).click()
  await dialog.getByLabel('使用方式').selectOption('preferred')
  await dialog.getByLabel('响应格式').selectOption('mapped')
  await dialog.getByLabel('单边持仓量').fill('/quantity')
  await dialog.getByLabel('适用合约').fill('ETH，BTC')
  await button('保存接口').click()
  await expect(list.first()).toContainText('优先')
  expect((await saved()).config.providers[0]).toMatchObject({
    symbols: ['ETH_USDT', 'BTC_USDT'],
    columns: { value: '/quantity' },
  })
  const old = await page.request.put(api, { headers, data: { revision: 1, config: state.config } })
  expect(old.status()).toBe(409)
  await button('Gate').click()
  await expect(list).toHaveCount(0)
  await button('币安').click()
  await button('LiquidVision 持仓快照').click()
  await expect(dialog.getByLabel('使用方式')).toHaveValue('disabled')
  await expect(dialog.getByLabel('使用方式').locator('option[value=preferred]')).toHaveCount(0)
  await expect(dialog.getByLabel('时间戳')).toHaveValue('/ts')
  await button('保存接口').click()
  await expect(list).toHaveCount(3)
  const connected = page.getByRole('checkbox', { name: /允许新交易所任务/ })
  await expect(connected).not.toBeChecked()
  await connected.click()
  await expect(connected).toBeChecked()
  expect((await saved()).config.connected).toBe(true)
  await connected.click()
  await expect(connected).not.toBeChecked()
  expect((await saved()).config.connected).toBe(false)
  const revision = (await saved()).revision
  const group = { revision, symbol: 'ETH_USDT', venues: ['gate', 'binance'] }
  const invalid = await page.request.post(api + '/group', {
    headers,
    data: { ...group, revision: revision - 1 },
  })
  expect(invalid.ok()).toBe(false)
  expect(await invalid.text()).toContain('接口已更新')
  const duplicate = await page.request.post(api + '/group', {
    headers,
    data: { ...group, venues: ['gate', 'gate'] },
  })
  expect(duplicate.ok()).toBe(false)
  const check = button('验证组合')
  const gate = page.getByRole('checkbox', { name: 'Gate', exact: true })
  const binance = page.getByRole('checkbox', { name: '币安', exact: true })
  await expect(check).toBeDisabled()
  await binance.check()
  await expect(check).toBeEnabled()
  await expect(gate).not.toBeChecked()
  await gate.check()
  await expect(check).toBeEnabled()
  let complete = true
  await page.route('**/api/market-sources/group', async (route) => {
    const payload = route.request().postDataJSON()
    expect(payload.revision).toBe(revision)
    expect(payload.symbol).toBe('ETH_USDT')
    expect(payload.venues.sort()).toEqual(['binance', 'gate'])
    const sources = [
      {
        venue: 'gate',
        source: '原生',
        value: 25,
        samples: [{ name: '对照样本', used: false, age_ms: 31200, value: 24.5, difference_pct: -2 }],
      },
      complete
        ? { venue: 'binance', source: '来源甲（收盘前采样）', value: 100 }
        : { venue: 'binance', error: '原生 HTTP 451' },
    ]
    await route.fulfill({
      json: { ts: 1798546800, symbol: payload.symbol, total: complete ? 125 : null, sources },
    })
  })
  const combined = page.locator('.feed-group-result')
  await check.click()
  await expect(combined).toContainText('合计 125 ETH')
  await expect(combined).toContainText('收盘前采样')
  await expect(combined).toContainText('收盘前 31.2 秒')
  await expect(combined).toContainText('相对历史值 -2.00000%')
  await expect(combined).toContainText('仅对照')
  await combined.scrollIntoViewIfNeeded()
  await shot(page, 'feeds-group-test')
  complete = false
  await check.click()
  await expect(combined).toContainText('原生 HTTP 451')
  await expect(combined).toContainText('本次不计算合计')
  await expect(combined).not.toContainText('125 ETH')
  await page.getByLabel('组合测试合约').fill('BTC')
  await expect(combined).toHaveCount(0)
  await page.unroute('**/api/market-sources/group')
  await fits(page)
  await shot(page, 'feeds-management')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'feeds-management-mobile')
  await button('币安收盘推送').click()
  await expect(dialog.getByLabel('订阅地址')).toHaveAttribute('readonly', '')
  await fits(page)
  await shot(page, 'feeds-stream-mobile')
  await page.keyboard.press('Escape')
  await list.first().getByRole('button', { name: '移除' }).click()
  await expect(list).toHaveCount(2)
  const final = await saved()
  expect(final.config.providers.map((r: { name: string }) => r.name)).toEqual([
    '来源甲',
    'LiquidVision 币安快照',
  ])
  const member = await browser.newContext()
  try {
    expect((await member.request.get(api)).status()).toBe(401)
    const reg = await member.request.post(base + '/api/auth/register', {
      headers,
      data: { username: '只看接口', password },
    })
    expect(reg.ok(), await reg.text()).toBeTruthy()
    expect((await member.request.get(api)).status()).toBe(403)
    expect((await member.request.post(api + '/group', { headers, data: group })).status()).toBe(403)
    expect(
      (
        await member.request.put(api, {
          headers,
          data: { revision: final.revision, config: state.config },
        })
      ).status(),
    ).toBe(403)
    expect(
      (
        await member.request.post(api + '/test', {
          headers,
          data: { venue: 'binance', kind: 'interest', symbol: 'ETH_USDT' },
        })
      ).status(),
    ).toBe(403)
  } finally {
    await member.close()
  }
  expect(errors).toEqual([])
  const username = (await (await page.request.get(base + '/api/me')).json()).username
  await page.goto('about:blank')
  await restartFromCompactBackup()
  const login = await page.request.post(base + '/api/auth/login', {
    headers,
    data: { username, password },
  })
  expect(login.ok(), await login.text()).toBeTruthy()
  const restored = await (await page.request.get(base + '/api/market-sources')).json()
  expect(restored.config).toEqual(final.config)
  expect(restored.revision).toBe(final.revision)
  expect(restored.health[0].last).toBeNull()
})
