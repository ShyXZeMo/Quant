import { expect, test, type Page } from '@playwright/test'
import { createHash, randomBytes } from 'node:crypto'
import { request } from 'node:http'
import { base, fits, headers, password, shot, startWorkspace } from './harness'

const site = 'https://team.example.test'
const callback = 'https://chatgpt.com/connector_platform_oauth_redirect'
startWorkspace(site)

// Emulate a TLS-terminating proxy. All requests including the OAuth redirect
// are satisfied inside the test. No request goes to ChatGPT or an exchange.
async function proxy(page: Page) {
  await page.route('**/*', async (route) => {
    const req = route.request()
    const url = new URL(req.url())
    if (url.origin + url.pathname === callback) {
      return route.fulfill({ contentType: 'text/html', body: '<title>Connected</title>' })
    }
    if (url.origin !== site) return route.abort()
    // A long-lived market stream is outside this authorization test.
    if (url.pathname === '/api/desk/terminal/live') return route.fulfill({ status: 204 })
    const incoming = await req.allHeaders()
    const result = await new Promise<{ status: number; headers: Record<string, string>; body: Buffer }>(
      (resolve, reject) => {
        const conn = request(
          base + url.pathname + url.search,
          { method: req.method(), headers: { ...incoming, host: url.host } },
          (response) => {
            const chunks: Buffer[] = []
            response.on('data', (b) => chunks.push(b))
            response.on('end', () => {
              const outbound: Record<string, string> = {}
              for (const [k, v] of Object.entries(response.headers)) {
                if (v && !['connection', 'content-length', 'transfer-encoding'].includes(k))
                  outbound[k] = Array.isArray(v) ? v[0] : v
              }
              resolve({ status: response.statusCode!, headers: outbound, body: Buffer.concat(chunks) })
            })
          },
        )
        conn.on('error', (error) => reject(new Error(url.pathname + ' ' + error.message)))
        conn.end(req.postDataBuffer() ?? undefined)
      },
    )
    await route.fulfill(result)
  })
  await page.addInitScript(() => {
    const get = Storage.prototype.getItem
    Storage.prototype.getItem = function (key: string) {
      return get.call(this, key) ?? (key.startsWith('qx.tape.') ? 'sample' : null)
    }
  })
}

test('安装时授权，绑定持久生效，切换到共享工作区后强制只读，手机上可撤销', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await proxy(page)
  const user = '云端研究员'
  const owner = '团队策略库'
  await page.goto(site + '/health')
  const setup = await page.evaluate(
    async ({ headers, password, user, owner, callback }) => {
      async function api(path: string, body: object) {
        const res = await fetch(path, {
          method: 'POST',
          headers: { ...headers, 'Content-Type': 'application/json' },
          body: JSON.stringify(body),
        })
        if (!res.ok) throw new Error(path + ' ' + res.status)
        if (res.status !== 204) return res.json()
      }
      const first = await api('/api/auth/register', { username: user, password })
      const next = await api('/api/auth/register', { username: owner, password })
      await api('/api/auth/shares', { username: user })
      await api('/api/auth/logout', {})
      const client = await api('/oauth/register', {
        redirect_uris: [callback],
        token_endpoint_auth_method: 'none',
      })
      return { client: client.client_id, home: first.home, shared: next.home }
    },
    { headers, password, user, owner, callback },
  )
  const verifier = randomBytes(32).toString('base64url')
  const params = new URLSearchParams({
    response_type: 'code',
    client_id: setup.client,
    redirect_uri: callback,
    resource: site + '/mcp',
    scope: 'quant',
    state: 'browser-test',
    code_challenge_method: 'S256',
    code_challenge: createHash('sha256').update(verifier).digest('base64url'),
  })
  const authorize = site + '/oauth/authorize?' + params
  await page.goto(authorize)
  await expect(page.locator('#login')).toBeVisible()
  await page.locator('#username').fill(user)
  await page.locator('#password').fill(password)
  await page.getByRole('button', { name: '登录并继续' }).click()
  await expect(page.locator('#actor')).toHaveText(user)
  await page.locator('#workspace').selectOption(setup.shared)
  await expect(page.locator('#research')).toBeHidden()
  await expect(page.locator('input[value="read"]')).toBeChecked()
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  await shot(page, 'remote-shared')
  await page.locator('#workspace').selectOption(setup.home)
  await page.locator('#research').click()
  await page.setViewportSize({ width: 1280, height: 895 })
  await shot(page, 'remote-authorize')
  await page.getByRole('button', { name: '授权并绑定' }).click()
  await page.waitForURL(callback + '?**')
  const approved = new URL(page.url()).searchParams
  expect(approved.get('iss')).toBe(site)
  expect(approved.get('state')).toBe('browser-test')
  const token = await page.request.post(base + '/oauth/token', {
    headers: { Host: new URL(site).host },
    form: {
      client_id: setup.client,
      redirect_uri: callback,
      code_verifier: verifier,
      code: approved.get('code')!,
      resource: site + '/mcp',
      grant_type: 'authorization_code',
    },
  })
  expect(token.status()).toBe(200)
  const bearer = (await token.json()).access_token
  async function tools(access = bearer) {
    return page.request.post(base + '/mcp', {
      headers: {
        Host: new URL(site).host,
        Authorization: 'Bearer ' + access,
        Accept: 'application/json, text/event-stream',
        'MCP-Protocol-Version': '2025-11-25',
      },
      data: { id: 1, method: 'tools/list', params: {}, jsonrpc: '2.0' },
    })
  }
  expect((await (await tools()).json()).result.tools.map((t: { name: string }) => t.name)).toContain(
    'strategy_save',
  )
  await page.goto(authorize)
  await expect(page.locator('#login')).toBeHidden()
  await expect(page.locator('#actor')).toHaveText(user)
  await page.locator('#cancel').click()
  await page.waitForURL(callback + '?**')
  expect(new URL(page.url()).searchParams.get('error')).toBe('access_denied')
  await page.goto(site + '/research/?connect=mcp')
  const panel = page.locator('#qx-agent')
  await expect(panel.locator('#ai-site')).toHaveText(new URL(site).host)
  await expect(panel.locator('.qx-link')).toContainText(user)
  await expect(panel.locator('.qx-rights')).toHaveText('策略研究')
  await fits(page)
  await panel.locator('#ai-space').selectOption(setup.shared)
  await expect(panel.locator('#ai-research')).toBeDisabled()
  await expect(panel.locator('#ai-live')).toBeHidden()
  await expect(panel.locator('#ai-live-note')).toBeHidden()
  await expect(panel.locator('#ai-read')).toHaveAttribute('aria-pressed', 'true')
  await shot(page, 'binding-team')
  await page.setViewportSize({ width: 375, height: 740 })
  await fits(page)
  await shot(page, 'binding-team-mobile')
  await panel.locator('.qx-edit').click()
  await panel.getByLabel('绑定工作区').selectOption(setup.shared)
  await expect(panel.getByLabel('插件权限')).toBeDisabled()
  await panel.getByRole('button', { name: '保存切换' }).click()
  await expect(panel.locator('.qx-rights')).toHaveText('只读查询')
  await expect(panel.locator('.qx-link')).toContainText(owner)
  const shared = (await (await tools()).json()).result.tools.map((t: { name: string }) => t.name)
  expect(shared).toContain('strategy_list')
  expect(shared).not.toContain('strategy_save')
  expect(shared).not.toContain('execution_status')
  await page.keyboard.press('Escape')
  await page.goto(site + '/?connect=mcp')
  await expect(panel.locator('.qx-rights')).toHaveText('只读查询')
  await panel.locator('.qx-remove').click()
  await panel.getByRole('button', { name: '确认移除' }).click()
  await expect(panel.locator('#ai-link-count')).toHaveText('0')
  expect((await tools()).status()).toBe(401)
  // Paste in a client browser without a site session. Clearing the browser
  // cookies leaves the issuing session valid on the server.
  await page.evaluate(() => {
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
  })
  await panel.locator('#ai-space').selectOption(setup.shared)
  await panel.locator('#ai-copy-binding').click()
  await expect(panel.locator('#ai-feedback')).toContainText('已复制')
  const copied = await page.evaluate(() => navigator.clipboard.readText())
  expect(copied.startsWith('QX1.')).toBe(true)
  await page.context().clearCookies()
  await page.goto(authorize)
  await expect(page.locator('#login')).toBeVisible()
  await page.locator('#use-binding').click()
  await expect(page.locator('#bind')).toBeDisabled()
  const foreign = JSON.parse(Buffer.from(copied.slice(4), 'base64url').toString('utf8'))
  foreign.endpoint = 'https://another.example.test/mcp'
  await page
    .locator('#binding')
    .fill('QX1.' + Buffer.from(JSON.stringify(foreign)).toString('base64url'))
  await expect(page.locator('#bind')).toBeDisabled()
  await expect(page.locator('#preview')).toContainText('来自本站')
  await page.locator('#go-back').click()
  await expect(page.locator('#login')).toBeVisible()
  await page.evaluate((value) => {
    const clipboardData = new DataTransfer()
    clipboardData.setData('text/plain', value)
    document.dispatchEvent(new ClipboardEvent('paste', { clipboardData, cancelable: true }))
  }, copied)
  await expect(page.locator('#login')).toBeHidden()
  await expect(page.locator('#binding')).toBeVisible()
  await expect(page.locator('#preview')).toContainText(owner)
  await expect(page.locator('#preview')).toContainText('只读')
  await fits(page)
  await shot(page, 'binding-chat')
  await page.locator('#bind').click()
  await page.waitForURL(callback + '?**')
  const pasted = new URL(page.url()).searchParams
  expect(pasted.get('state')).toBe('browser-test')
  expect(pasted.get('iss')).toBe(site)
  expect(page.url().includes('QX1.')).toBe(false)
  const renewed = await page.request.post(base + '/oauth/token', {
    headers: { Host: new URL(site).host },
    form: {
      client_id: setup.client,
      redirect_uri: callback,
      code_verifier: verifier,
      code: pasted.get('code')!,
      resource: site + '/mcp',
      grant_type: 'authorization_code',
    },
  })
  expect(renewed.status()).toBe(200)
  const sharedToken = (await renewed.json()).access_token
  expect(
    (await (await tools(sharedToken)).json()).result.tools.map((t: { name: string }) => t.name),
  ).toEqual(shared)
  await page.goto('about:blank')
  await page.unrouteAll({ behavior: 'wait' })
  expect(errors).toEqual([])
})
