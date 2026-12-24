import { expect, test } from '@playwright/test'
import { startWorkspace, base, password, connect, fits, shot } from './harness'

startWorkspace()

test('browser-only onboarding, session, password rotation and logout', async ({ page, context }) => {
  await page.goto(base + '/lab/#jobs')
  await expect(page.getByRole('heading', { name: '工作台账号' })).toBeVisible()
  await shot(page, 'login')
  await expect(page.locator('body')).not.toContainText('密钥')
  await expect(page.locator('.shell')).toHaveCount(0)
  const enter = async (user: string, pass: string, button: string) => {
    await page.getByLabel('用户名', { exact: true }).fill(user)
    await page.getByLabel('密码', { exact: true }).fill(pass)
    await page.getByRole('button', { name: button, exact: true }).click()
  }
  await page.getByRole('button', { name: '注册', exact: true }).click()
  await enter('Tester甲', password, '注册并登录')
  await expect(page.getByRole('heading', { name: '交易总览' })).toBeVisible()
  const cookie = (await context.cookies()).find((c) => c.name === 'qx_session')
  expect(cookie?.httpOnly).toBe(true)
  expect(cookie?.sameSite).toBe('Strict')
  expect(
    await page.evaluate(() => [document.cookie, localStorage.length, sessionStorage.length]),
  ).toEqual(['', 0, 0])
  await page.reload()
  await expect(page.locator('.account-trigger')).toContainText('Tester甲')
  await page.getByLabel('工作台账号', { exact: true }).click()
  await page.getByRole('button', { name: '账号设置' }).click()
  await page.getByRole('button', { name: '账号安全' }).click()
  await page.getByLabel('当前密码').fill(password)
  await page.getByLabel('新密码', { exact: true }).fill(password + '-new')
  await page.getByLabel('确认新密码').fill(password + '-new')
  await shot(page, 'account')
  await page.getByRole('button', { name: '保存并重新登录' }).click()
  await expect(page.locator('.login-form')).toBeVisible()
  await enter('tester甲', password, '登录工作台')
  await expect(page.getByRole('alert')).toContainText('用户名或密码不正确')
  await enter('tester甲', password + '-new', '登录工作台')
  await page.locator('.account-trigger').click()
  await page.getByRole('button', { name: '退出登录' }).click()
  await expect(page.locator('.login-form')).toBeVisible()
  expect((await page.request.get(base + '/api/me')).status()).toBe(401)
})
test('an unavailable event feed does not lose a successful registration', async ({ page }) => {
  await page.route('**/api/events?*', (route) =>
    route.fulfill({
      status: 422,
      json: { error: '暂时无法读取事件' },
    }),
  )
  await connect(page)
  await expect(page.getByRole('alert')).toContainText('暂时无法读取事件')
  await page.unroute('**/api/events?*')
  await page.reload()
  await expect(page.getByRole('heading', { name: '交易总览' })).toBeVisible()
  await expect(page.getByRole('alert')).toHaveCount(0)
})

test('retry loads the workspace after a temporary template outage', async ({ page }) => {
  await connect(page)
  await page.route('**/api/templates', (route) =>
    route.fulfill({ status: 503, json: { error: '模板暂不可用' } }),
  )
  await page.reload()
  await expect(page.getByRole('alert')).toContainText('模板暂不可用')
  await page.unroute('**/api/templates')
  await page.getByRole('button', { name: '重试', exact: true }).click()
  await expect(page.getByRole('heading', { name: '交易总览' })).toBeVisible()
})

test('launch a completed job in paper execution and inspect event filters', async ({ page }) => {
  await connect(page)
  await page.getByRole('button', { name: '运行手算样例' }).click()
  await expect(page.locator('.jobs-table')).toContainText('已完成', { timeout: 20000 })
  await page.getByRole('link', { name: '交易运行' }).click()
  await page.getByRole('button', { name: '启动模拟回放' }).click()
  await expect(page.locator('.balance')).toHaveText('1,016.3790')
  await expect(page.locator('.terminal-grid')).toContainText('4 / 0')
  await expect(page.locator('.terminal-grid .instrument h2')).toHaveText('DEMO / USDT')
  await shot(page, 'trading')
  await page.getByRole('link', { name: '事件情报' }).click()
  await page.getByRole('button', { name: '查询' }).click()
  await expect(page.getByText('当前范围内暂无公开事件')).toBeVisible()
  await fits(page)
})

test('two browser accounts can grant, switch and revoke read access', async ({ page, browser }) => {
  const second = await browser.newContext()
  try {
    const guest = await second.newPage()
    await connect(page)
    await connect(guest)
    const ownerName = await page.locator('.account-trigger > span').first().innerText()
    const guestName = await guest.locator('.account-trigger > span').first().innerText()
    await page.getByRole('button', { name: '运行手算样例' }).click()
    await expect(page.locator('.jobs-table')).toContainText('已完成', { timeout: 20000 })
    const settings = async (p: typeof page) => {
      await p.locator('.account-trigger').click()
      await p.getByRole('button', { name: '账号设置' }).click()
    }
    await settings(page)
    await page.getByLabel('授权用户名').fill(guestName)
    await page.getByRole('button', { name: '添加授权' }).click()
    await expect(page.getByText(guestName, { exact: true })).toBeVisible()
    await settings(guest)
    await guest.getByRole('button', { name: '进入 ↗', exact: true }).click()
    await expect(guest.locator('.shared-note')).toContainText(ownerName)
    await expect(guest.locator('.jobs-table')).toContainText('已完成')
    await guest.getByRole('link', { name: '回测研究' }).click()
    await expect(guest.getByRole('button', { name: '提交回测' })).toHaveCount(0)
    page.once('dialog', (d) => d.accept())
    await page.getByRole('button', { name: '撤销', exact: true }).click()
    await expect(page.getByText(guestName, { exact: true })).toHaveCount(0)
    await guest.reload()
    await expect(guest.locator('.login-form')).toBeVisible()
  } finally {
    await second.close()
  }
})
test('logout clears the other tabs and blocks private content on history navigation', async ({
  page,
  context,
}) => {
  await connect(page)
  const duplicate = await context.newPage()
  await duplicate.goto(base + '/lab/#overview')
  await duplicate.locator('nav a[href="#strategies"]').click()
  await expect(duplicate.getByLabel('策略名称')).toBeVisible()
  await page.locator('.account-trigger').click()
  await page.getByRole('button', { name: '退出登录' }).click()
  await expect(duplicate.locator('.login-form')).toBeVisible()
  await duplicate.goBack()
  await expect(duplicate.locator('.login-form')).toBeVisible()
  await expect(duplicate.locator('.studio')).toHaveCount(0)
})

test('设置页区分工作区、安全和软件版本，非便携服务禁止安装', async ({ page }) => {
  await connect(page)
  await page.goto(base + '/lab/#settings')
  await expect(page.locator('.pref-active')).toHaveText('当前工作区')
  await shot(page, 'preferences')
  const info = await page.request.get(base + '/api/software')
  expect(info.status()).toBe(200)
  const current = await info.json()
  expect(current.installable).toBe(false)
  expect(
    (
      await page.request.post(base + '/api/software', {
        headers: { 'X-QuantXZeMo': '1' },
        data: { action: 'install', version: '50.0.0' },
      })
    ).status(),
  ).toBe(403)
  await page.getByRole('button', { name: '软件更新' }).click()
  await expect(page.locator('.pref-product')).toContainText(current.version)
  await page.route('**/api/software', async (route) => {
    if (route.request().method() !== 'POST') return route.continue()
    expect(route.request().postDataJSON()).toEqual({ action: 'check' })
    await route.fulfill({
      json: {
        ...current,
        available: true,
        installable: false,
        latest: { version: '0.4.2', checked: 1798135015, notes: '优化行情加载速度', restart: false },
      },
    })
  })
  await page.getByRole('button', { name: '检查更新' }).click()
  await expect(page.locator('.pref-release')).toContainText('网页更新')
  await expect(page.getByRole('button', { name: '备份并更新网页' })).toHaveCount(0)
  await page.setViewportSize({ width: 375, height: 820 })
  await fits(page)
  await shot(page, 'settings-mobile')
  await page.getByRole('button', { name: '账号安全' }).click()
  await fits(page)
  await page.getByRole('button', { name: '工作区与共享' }).click()
  await fits(page)
})
