import { expect, test, type Page } from '@playwright/test'
import { base, fits, password, shot, startWorkspace } from './harness'

startWorkspace()

async function entry(page: Page) {
  await page.addInitScript(() => {
    const get = Storage.prototype.getItem
    Storage.prototype.getItem = function (key: string) {
      return get.call(this, key) ?? (key.startsWith('qx.tape.') ? 'sample' : null)
    }
  })
  await page.goto(base + '/invite')
  await expect(page.locator('#workspace-user-form')).toBeVisible()
  await expect(page.locator('#user-invite-row')).toBeVisible()
  await expect(page.locator('#workspace-user-form')).toContainText('邀请码')
}

async function signUp(page: Page, name: string, code: string) {
  await page.locator('#workspace-username').fill(name)
  await page.locator('#workspace-password').fill(password)
  await page.locator('input[name=invite_code]').fill(code)
  await page.locator('#workspace-user-submit').click()
  // Registration reloads the page. The old dialog disappears before the
  // new sidebar has been placed in the mobile drawer. Wait for the user.
  await expect(page.locator('#workspace-user-label')).toHaveText(name)
  await expect(page.locator('#workspace-user-dialog')).toBeHidden()
}

async function settings(page: Page) {
  const nav = page.getByRole('button', { name: '打开导航' })
  if (await nav.isVisible()) await nav.click()
  await page.locator('#workspace-user-open').click()
  await page.locator('#workspace-user-menu').getByText('账号设置').click()
  await expect(page.locator('.pref-active').first()).toBeVisible()
  return page.getByRole('button', { name: '邀请码', exact: true })
}

test('统一注册页、可撤销的两种邀请权限及默认策略移除', async ({ page, browser }) => {
  test.setTimeout(90_000)
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('dialog', (d) => void d.accept())
  await entry(page)
  await signUp(page, '初始管理', '')
  const ownerTab = await settings(page)
  await ownerTab.click()
  await page.getByRole('button', { name: '仅限邀请', exact: true }).click()
  await expect(page.getByRole('button', { name: '开放注册', exact: true })).toBeVisible()
  const create = async (code: string) => {
    await page.locator('.invite-fields input').first().fill(code)
    await page.getByRole('button', { name: '创建邀请码' }).click()
    await expect(page.locator('.invite-created')).toContainText(code)
  }
  await create('visitor_one')
  await page.locator('.invite-roles button').last().click()
  await create('admin_invite_test')
  await shot(page, 'invitation-settings')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'invitation-settings-mobile')
  await page.setViewportSize({ width: 1440, height: 960 })
  const member = await browser.newPage({ viewport: { width: 390, height: 844 } })
  await entry(member)
  await expect(member.locator('input[name=invite_code]')).toHaveAttribute('required', '')
  await shot(member, 'register-mobile')
  await signUp(member, '普通成员', 'visitor_one')
  const memberTab = await settings(member)
  await expect(memberTab).toHaveCount(0)
  await member.close()
  const admin = await browser.newPage()
  await entry(admin)
  await signUp(admin, '邀请管理', 'admin_invite_test')
  await (await settings(admin)).click()
  await expect(admin.locator('.invites')).toContainText('管理员')
  await admin.close()
  await page.locator('.invite-roles button').first().click()
  await create('stop_invite')
  await page
    .locator('.invite-row')
    .filter({ hasText: 'vite' })
    .getByRole('button', { name: '撤销' })
    .first()
    .click()
  await expect(page.locator('.invite-row').filter({ hasText: '已撤销' })).toHaveCount(1)
  await page.locator('.workspace-sidebar nav a').nth(2).click()
  const strategy = page.locator('#profile-list [data-profile-id="A3-1"]')
  await strategy.click()
  await expect(page.locator('#delete-profile')).toBeEnabled()
  await page.locator('#delete-profile').click()
  await expect(page.locator('#remove-strategy-detail')).toContainText('ID A3-1')
  await expect(page.locator('#remove-strategy-cancel')).toBeFocused()
  await page.keyboard.press('Escape')
  await expect(page.locator('#remove-strategy')).toBeHidden()
  await expect(strategy).toHaveCount(1)
  await page.locator('#delete-profile').click()
  await expect(page.locator('#remove-strategy-detail')).toContainText('ID A3-1')
  const deletion = page.waitForResponse((r) => r.url().endsWith('/profiles/delete'))
  await page.locator('#remove-strategy-accept').click()
  expect((await deletion).ok()).toBeTruthy()
  await expect(strategy).toHaveCount(0)
  await page.reload()
  await expect(page.locator('#profile-list')).toBeVisible()
  await expect(strategy).toHaveCount(0)
  expect(errors).toEqual([])
})
