import { expect, test } from '@playwright/test'
import { startWorkspace, base, password, connect, fits, shot } from './harness'

startWorkspace()

test('browser-only onboarding, session, password rotation and logout', async ({ page, context }) => {
  await page.goto(base + '/')
  await expect(page.getByRole('heading', { name: '工作台账号' })).toBeVisible()
  await shot(page, 'login')
  await expect(page.locator('#workspace-user-dialog')).not.toContainText('密钥')
  await expect(page.locator('#view-overview')).toBeHidden()
  const enter = async (user: string, pass: string) => {
    await page.locator('#workspace-username').fill(user)
    await page.locator('#workspace-password').fill(pass)
    await page.locator('#workspace-user-submit').click()
  }
  await page.locator('#user-register-tab').click()
  await enter('Tester甲', password)
  await expect(page.locator('#view-overview')).toBeVisible()
  await expect(page.locator('#workspace-user-dialog')).toBeHidden()
  const cookie = (await context.cookies()).find((c) => c.name === 'qx_session')
  expect(cookie?.httpOnly).toBe(true)
  expect(cookie?.sameSite).toBe('Strict')
  // The editor restores one visual preference once its asynchronous catalog arrives.
  await expect(page.locator('#factor-list button[aria-pressed=true]')).toHaveCount(1)
  const { workspace } = await (await page.request.get(base + '/api/me')).json()
  const { factor_groups } = await (await page.request.get(base + '/api/desk/profiles')).json()
  expect(
    await page.evaluate(() => [
      document.cookie,
      Object.keys(localStorage),
      Object.entries(sessionStorage),
    ]),
  ).toEqual(['', [], [['gatequant.factor-selection.' + JSON.stringify(workspace), factor_groups[0].id]]])
  await page.reload()
  await expect(page.locator('#workspace-user-open')).toContainText('Tester甲')
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-gate').click()
  await page.getByRole('button', { name: '账号安全' }).click()
  await page.getByLabel('当前密码').fill(password)
  await page.getByLabel('新密码', { exact: true }).fill(password + '-new')
  await page.getByLabel('确认新密码').fill(password + '-new')
  await shot(page, 'account')
  await page.getByRole('button', { name: '保存并重新登录' }).click()
  await expect(page.locator('#workspace-user-form')).toBeVisible()
  await enter('tester甲', password)
  await expect(page.locator('#workspace-user-feedback')).toContainText('用户名或密码不正确')
  await enter('tester甲', password + '-new')
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-logout').click()
  await expect(page.locator('#workspace-user-form')).toBeVisible()
  expect((await page.request.get(base + '/api/me')).status()).toBe(401)
})
test('an unavailable event feed does not lose a successful registration', async ({ page }) => {
  await page.route('**/api/desk/events', (route) =>
    route.fulfill({ status: 422, json: { error: '暂时无法读取事件' } }),
  )
  await connect(page)
  await page.locator('.workspace-sidebar [data-view=events]').click()
  await expect(page.locator('#event-notice')).toContainText('暂时无法读取事件')
  await page.unroute('**/api/desk/events')
  await page.reload()
  await expect(page.locator('#event-notice')).toContainText('历史日历')
  await expect(page.locator('#workspace-user-dialog')).toBeHidden()
})

test('retry loads the workspace after a temporary template outage', async ({ page }) => {
  await connect(page)
  await page.route('**/api/templates', (route) =>
    route.fulfill({ status: 503, json: { error: '模板暂不可用' } }),
  )
  await page.reload()
  await expect(page.locator('qx-utilities').getByRole('alert')).toContainText('模板暂不可用')
  await page.unroute('**/api/templates')
  await page.getByRole('button', { name: '重试', exact: true }).click()
  await expect(page.locator('qx-utilities .tool-tabs')).toBeVisible()
})

test('launch a completed job in paper execution and inspect event filters', async ({ page }) => {
  await connect(page)
  await page.locator('qx-utilities a[href="#tools/jobs"]').click()
  await page.locator('qx-utilities').getByLabel('回测模板').selectOption({ index: 2 })
  await page.locator('qx-utilities').getByRole('button', { name: '提交回测' }).click()
  await expect(page.locator('.jobs-table')).toContainText('已完成', { timeout: 20000 })
  await page.locator('qx-utilities a[href="#tools/ledger"]').click()
  await page.getByRole('button', { name: '启动模拟回放' }).click()
  await expect(page.locator('qx-utilities .balance')).toHaveText('1,016.3790')
  await expect(page.locator('qx-utilities .terminal-grid')).toContainText('4 / 0')
  await expect(page.locator('qx-utilities .terminal-grid .instrument h2')).toHaveText('DEMO / USDT')
  await shot(page, 'trading')
  await page.getByRole('link', { name: '事件情报' }).click()
  await page.locator('#event-query').fill('no-events-possible-for-this-filter')
  await expect(page.locator('#full-feed')).toContainText('当前筛选下暂无事件')
  await fits(page)
})

test('two browser accounts can grant, switch and revoke read access', async ({ page, browser }) => {
  const second = await browser.newContext()
  try {
    const guest = await second.newPage()
    await connect(page)
    await connect(guest)
    const ownerName = await page.locator('#workspace-user-open > span').first().innerText()
    const guestName = await guest.locator('#workspace-user-open > span').first().innerText()
    await page.locator('qx-utilities a[href="#tools/jobs"]').click()
    await page.locator('qx-utilities').getByLabel('回测模板').selectOption({ index: 2 })
    await page.locator('qx-utilities').getByRole('button', { name: '提交回测' }).click()
    await expect(page.locator('.jobs-table')).toContainText('已完成', { timeout: 20000 })
    const settings = async (p: typeof page) => {
      await p.locator('#workspace-user-open').click()
      await p.getByRole('button', { name: '账号设置' }).click()
    }
    await settings(page)
    await page.getByLabel('授权用户名').fill(guestName)
    await page.getByRole('button', { name: '添加授权' }).click()
    await expect(page.getByText(guestName, { exact: true })).toBeVisible()
    await settings(guest)
    await guest.getByRole('button', { name: '进入 ↗', exact: true }).click()
    await expect(guest.locator('#access-notice')).toContainText(ownerName)
    await guest.goto(base + '/#tools/jobs')
    await expect(guest.locator('.jobs-table')).toContainText('已完成')
    await expect(guest.locator('qx-utilities').getByRole('button', { name: '提交回测' })).toHaveCount(0)
    page.once('dialog', (d) => d.accept())
    await page.getByRole('button', { name: '撤销', exact: true }).click()
    await expect(page.getByText(guestName, { exact: true })).toHaveCount(0)
    await guest.reload()
    await expect(guest.locator('#workspace-user-form')).toBeVisible()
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
  await expect(duplicate.locator('#copy-profile')).toBeVisible()
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-logout').click()
  await expect(duplicate.locator('#workspace-user-form')).toBeVisible()
  await duplicate.goBack()
  await expect(duplicate.locator('#workspace-user-form')).toBeVisible()
  await expect(duplicate.locator('#view-strategies')).toBeHidden()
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

test('管理员在网站一键升级，服务重启期间只读取状态并回到软件更新', async ({ page }) => {
  await connect(page)
  let installs = 0
  let reads = 0
  let checked = false
  let done = false
  const target = '2.4.1'
  const status = (phase: string) => ({
    version: done ? target : '2.4.0',
    engine: done ? target : '2.4.0',
    platform: 'linux',
    managed: true,
    administrator: true,
    installable: !installs || done,
    available: checked && !done,
    latest: checked
      ? { version: target, restart: true, checked: Date.now() / 1000, notes: '优化历史多空的后台补算。' }
      : undefined,
    progress: { id: installs ? 'site-test' : '', version: installs ? target : '', phase },
  })
  await page.route('**/api/software', async (route) => {
    if (route.request().method() === 'POST') {
      const action = route.request().postDataJSON()
      if (action.action === 'check') {
        checked = true
        return route.fulfill({ json: status('idle') })
      }
      expect(action).toEqual({ action: 'install', version: target })
      installs++
      return route.fulfill({
        json: { version: target, managed: true, restart: true, progress: status('verify').progress },
      })
    }
    if (!installs) return route.fulfill({ json: status('idle') })
    reads++
    if (reads === 1) return route.fulfill({ json: status('download') })
    if (reads === 2) return route.fulfill({ status: 503, body: 'Service Unavailable' })
    done = true
    return route.fulfill({ json: status('healthy') })
  })
  await page.goto(base + '/lab/#settings')
  await page.getByRole('button', { name: '软件更新' }).click()
  const install = page.getByRole('button', { name: '一键升级服务器' })
  await expect(install).toBeEnabled()
  await shot(page, 'server-update')
  await page.setViewportSize({ width: 375, height: 820 })
  await fits(page)
  await shot(page, 'server-update-mobile')
  await install.click()
  await expect(page.getByRole('list', { name: '服务器升级进度' })).toBeVisible()
  await expect(install).toHaveCount(0)
  await fits(page)
  await expect(page.locator('.pref-result')).toContainText('正在等待服务器恢复连接')
  await expect(page.locator('.pref-product')).toContainText('v' + target, { timeout: 18000 })
  await expect(page.locator('.pref-result')).toContainText('已是最新版本')
  expect(installs).toBe(1)
  await expect(install).toHaveCount(0)
})

test('个人区外不可升级，管理员打开未完成进度只跟随，回退时提示原版本', async ({ page }) => {
  await connect(page)
  let admin = false
  let resumed = false
  let writes = 0
  await page.route('**/api/software', async (route) => {
    if (route.request().method() === 'POST') writes++
    const phase = resumed ? 'restored' : 'restart'
    await route.fulfill({
      json: {
        managed: true,
        administrator: admin,
        installable: false,
        platform: 'linux',
        version: '2.4.0',
        engine: '2.4.0',
        available: true,
        latest: { version: '2.4.1', notes: '更新测试', checked: Date.now() / 1000, restart: true },
        progress: admin ? { version: '2.4.1', id: 'record', phase } : undefined,
      },
    })
  })
  await page.goto(base + '/lab/#settings')
  await page.getByRole('button', { name: '软件更新' }).click()
  await expect(page.getByText('只有管理员可以在自己的工作区升级本站。')).toBeVisible()
  await expect(page.getByRole('button', { name: '一键升级服务器' })).toHaveCount(0)
  admin = true
  await page.reload()
  await page.getByRole('button', { name: '软件更新' }).click()
  await expect(page.getByText('正在重启并检查服务')).toBeVisible()
  resumed = true
  await expect(page.getByText(/已恢复上一版程序/)).toBeVisible()
  expect(writes).toBe(0)
  await expect(page.locator('.pref-product')).toContainText('v2.4.0')
})

test('管理员可下载升级备份、展开历史、重试，权限变化后隐藏备份列表', async ({ page }) => {
  await connect(page)
  let admin = true
  let attempts = 0
  const item = { id: '0.3.31-' + 'a'.repeat(32), target: '0.3.31', created: 1798350000, bytes: 6400000 }
  const older = {
    ...item,
    id: '0.3.30-' + 'b'.repeat(32),
    target: '0.3.30',
    created: item.created - 86400,
  }
  await page.route('**/api/software', (route) =>
    route.fulfill({
      json: {
        managed: true,
        administrator: admin,
        backup_download: admin,
        platform: 'linux',
        version: '0.3.31',
        engine: '0.3.31',
        available: false,
        latest: { version: '0.3.31', checked: Date.now() / 1000, notes: '', restart: false },
        progress: admin ? { id: '', version: '', phase: 'idle' } : undefined,
      },
    }),
  )
  await page.route('**/api/software/backups', (route) => {
    expect(admin).toBeTruthy()
    return route.fulfill({ json: [item, older] })
  })
  await page.route('**/api/software/backups/*', (route) => {
    expect(route.request().method()).toBe('POST')
    expect(route.request().headers()['x-quantxzemo']).toBe('1')
    expect(
      route
        .request()
        .url()
        .endsWith('/' + item.id),
    ).toBeTruthy()
    if (++attempts === 1) return route.fulfill({ status: 409, json: { error: '备份校验未通过' } })
    return route.fulfill({
      contentType: 'application/zip',
      body: Buffer.from('504b0506' + '00'.repeat(18), 'hex'),
    })
  })
  await page.goto(base + '/lab/#settings')
  const tab = page.getByRole('button', { name: '软件更新' })
  await tab.click()
  const panel = page.getByRole('region', { name: '升级备份' })
  const button = panel.getByRole('button', { name: '下载到本地' })
  await expect(button).toHaveCount(1)
  await expect(panel).toContainText('升级至 v0.3.31 前')
  await shot(page, 'server-backups')
  await panel.getByText(/查看历史备份/).click()
  await expect(button).toHaveCount(2)
  await expect(panel).toContainText('升级至 v0.3.30 前')
  await page.setViewportSize({ width: 375, height: 812 })
  await fits(page)
  await shot(page, 'server-backups-mobile')
  await panel.getByText('收起历史备份').click()
  await button.click()
  await expect(panel.getByRole('alert')).toContainText('备份校验未通过')
  const [download] = await Promise.all([page.waitForEvent('download'), button.click()])
  expect(download.suggestedFilename()).toBe('QuantXZeMo-before-' + item.id + '.zip')
  expect(await download.failure()).toBeNull()
  expect(attempts).toBe(2)
  admin = false
  await page.reload()
  await tab.click()
  await expect(page.getByText('只有管理员可以在自己的工作区升级本站。')).toBeVisible()
  await expect(panel).toHaveCount(0)
})
