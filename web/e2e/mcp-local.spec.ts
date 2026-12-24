import { expect, test } from '@playwright/test'
import { base, fits, headers, password, shot, startWorkspace } from './harness'

startWorkspace('local')

test('复制绑定信息、作废、重发和剪贴板权限拒绝', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await page.addInitScript(() => {
    let copied = ''
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        async writeText(text: string) {
          copied = text
        },
        async readText() {
          return copied
        },
      },
    })
    const get = Storage.prototype.getItem
    Storage.prototype.getItem = function (key: string) {
      return get.call(this, key) ?? (key.startsWith('qx.tape.') ? 'sample' : null)
    }
  })
  const response = await page.request.post(base + '/api/auth/register', {
    headers,
    data: { username: '本机安装', password },
  })
  expect(response.status()).toBe(200)
  await page.goto(base + '/research/?connect=mcp')
  const dialog = page.locator('#qx-agent')
  await expect(dialog.locator('#ai-site')).toHaveText(new URL(base).host)
  await expect(dialog.locator('#ai-actor')).toHaveText('本机安装')
  await expect(dialog.locator('#ai-transport-kind')).toHaveText('仅本机')
  await expect(dialog.locator('#ai-read')).toHaveAttribute('aria-pressed', 'true')
  await expect(dialog.getByText('Codex CLI')).toHaveCount(0)
  await fits(page)
  await shot(page, 'binding-copy')
  await dialog.locator('#ai-copy-site').click()
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(base + '/mcp')
  await dialog.locator('#ai-live').click()
  await expect(dialog.locator('#ai-copy-binding')).toBeDisabled()
  await dialog.locator('#ai-live-ack').check()
  await expect(dialog.locator('#ai-copy-binding')).toBeEnabled()
  await shot(page, 'binding-confirm')
  await dialog.locator('#ai-copy-binding').click()
  await expect(dialog.locator('#ai-feedback')).toContainText('已复制')
  const live = await page.evaluate(() => navigator.clipboard.readText())
  expect(JSON.parse(Buffer.from(live.slice(4), 'base64url').toString('utf8')).scope).toBe('confirm')
  await expect(dialog.locator('#ai-pending')).toContainText('直接启停实盘')
  await expect(dialog.locator('#ai-copy-binding')).toBeDisabled()
  await dialog.locator('#ai-cancel-binding').click()
  await expect(dialog.locator('#ai-pending')).toBeHidden()
  await expect(dialog.locator('#ai-live-ack')).not.toBeChecked()
  await dialog.locator('#ai-live-ack').check()
  await page.keyboard.press('Escape')
  await expect(dialog).toBeHidden()
  await page.locator('#qx-agent-open').click()
  await expect(dialog.locator('#ai-read')).toHaveAttribute('aria-pressed', 'true')
  await expect(dialog.locator('#ai-live-ack')).not.toBeChecked()
  await expect(dialog.locator('#ai-live-note')).toBeHidden()
  await dialog.locator('#ai-research').click()
  await dialog.getByRole('button', { name: '复制绑定信息' }).click()
  await expect(dialog.locator('#ai-feedback')).toContainText('已复制')
  const first = await page.evaluate(() => navigator.clipboard.readText())
  expect(first.startsWith('QX1.')).toBe(true)
  const payload = JSON.parse(Buffer.from(first.slice(4), 'base64url').toString('utf8'))
  expect(payload.account).toBe('本机安装')
  expect(payload.scope).toBe('research')
  expect(payload.endpoint).toBe(base + '/mcp')
  expect(await page.evaluate(() => document.documentElement.outerHTML.includes('QX1.'))).toBe(false)
  await expect(dialog.locator('#ai-pending')).toContainText('策略研究')
  await expect(dialog.locator('#ai-countdown')).toHaveText(/^剩余 [45]:[0-9]{2}$/)
  await shot(page, 'binding-ready')
  await dialog.locator('#ai-copy-binding').click()
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()).then((x) => x !== first))
    .toBe(true)
  await dialog.locator('#ai-cancel-binding').click()
  await expect(dialog.locator('#ai-pending')).toBeHidden()
  await page.setViewportSize({ width: 375, height: 735 })
  await fits(page)
  await shot(page, 'binding-mobile')
  await page.evaluate(() => {
    navigator.clipboard.writeText = async () => {
      throw new Error('denied')
    }
  })
  await dialog.locator('#ai-copy-binding').click()
  await expect(dialog.locator('#ai-feedback')).toContainText('剪贴板不可用')
  const check = await page.request.get(base + '/api/desk/remote', { headers })
  expect((await check.json()).pending).toBe(null)
  // Chromium and Safari can take a promised Blob before the HTTP response.
  // Refuse clipboard access immediately, then reject the HTTP request as well.
  await page.evaluate(() => {
    navigator.clipboard.write = async () => {
      throw new Error('denied')
    }
  })
  await page.route(
    '**/api/desk/binding',
    (route) => route.fulfill({ status: 403, json: { error: '未能签发' } }),
    { times: 1 },
  )
  await dialog.locator('#ai-copy-binding').click()
  await expect(dialog.locator('#ai-feedback')).toContainText('未能签发')
  await page.evaluate(() => {
    let received = ''
    navigator.clipboard.write = async (items) => {
      received = await (await items[0].getType('text/plain')).text()
    }
    navigator.clipboard.readText = async () => received
  })
  await dialog.locator('#ai-copy-binding').click()
  await expect(dialog.locator('#ai-feedback')).toContainText('已复制')
  expect(
    await page.evaluate(async () => (await navigator.clipboard.readText()).startsWith('QX1.')),
  ).toBe(true)
  await dialog.locator('#ai-cancel-binding').click()
  await expect(dialog.locator('#ai-pending')).toBeHidden()
  await expect(dialog.getByRole('button', { name: '本机连接' })).toHaveCount(0)
  await expect(dialog.locator('#ai-config')).toHaveCount(0)
  expect(errors).toEqual([])
})
