import { expect, test, type Page } from '@playwright/test'
import { spawn, type ChildProcess } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { resolve, join } from 'node:path'
import { tmpdir } from 'node:os'
import { once } from 'node:events'

const bin =
  process.env.QX_BINARY ||
  resolve('../target/debug/quantxzemo' + (process.platform === 'win32' ? '.exe' : ''))
let server: ChildProcess, root: string
export let base: string
export function learningRoot(workspace: string) {
  if (typeof workspace !== 'string' || !/^[A-Za-z0-9_-]+$/.test(workspace))
    throw Error('Invalid test workspace')
  return join(root, 'workspaces', workspace, 'learning')
}
export function startWorkspace(mcpOrigin = '') {
  test.beforeAll(async () => {
    root = mkdtempSync(join(tmpdir(), 'qx-e2e-'))
    server = spawn(
      bin,
      [
        '--data',
        root,
        'web',
        '--web-dir',
        process.env.QX_WEB_DIR || resolve('dist'),
        '--no-open',
        '--listen',
        '127.0.0.1:0',
      ],
      { windowsHide: true, env: { ...process.env, QUANTXZEMO_MCP_ORIGIN: mcpOrigin } },
    )
    server.stderr?.on('data', (b) => console.error(b.toString()))
    await new Promise<void>((ok, reject) => {
      server.once('error', reject)
      server.once('exit', (code) => reject(new Error('server stopped ' + code)))
      server.stdout!.on('data', (b) => {
        const match = b.toString().match(/http:\/\/127\.0\.0\.1:\d+/)
        if (match) {
          base = match[0]
          ok()
        }
      })
    })
  })
  test.afterAll(async () => {
    if (server?.exitCode === null) {
      const stopped = once(server, 'exit')
      server.kill()
      await stopped
    }
    if (root) rmSync(root, { recursive: true, force: true, maxRetries: 3 })
  })
}
export const headers = { 'X-QuantXZeMo': '1' }
export const password = 'Example-research-26'
let serial = 0
export async function connect(page: Page) {
  await page.addInitScript(() => {
    const get = Storage.prototype.getItem
    Storage.prototype.getItem = function (key: string) {
      return get.call(this, key) ?? (key.startsWith('qx.tape.') ? 'sample' : null)
    }
  })
  await page.goto(base + '/#strategies')
  const form = page.locator('#workspace-user-form')
  await page
    .locator('#workspace-user-form:visible,#workspace-user-open:visible')
    .first()
    .waitFor({ state: 'visible' })
  if (await form.isVisible()) {
    await page.locator('#user-register-tab').click()
    await page.locator('#workspace-username').fill('研究员' + ++serial)
    await page.locator('#workspace-password').fill(password)
    await page.locator('#workspace-user-submit').click()
  }
  await expect(page.locator('#workspace-user-dialog')).toBeHidden()
  await expect(page.locator('#profile-list [data-profile-id]').first()).toBeAttached()
  expect(page.url()).not.toContain('access=')
}
export async function sampleReport(page: Page) {
  const catalog = await (await page.request.get(base + '/api/desk/profiles')).json()
  const body = {
    revision: catalog.revision,
    strategy_id: 'A3-1',
    exchange: 'gate',
    symbol: 'ETH_USDT',
    start: '2026-12-15T14:58',
    end: '2026-12-22T14:58',
    sample_seconds: 10,
  }
  const r = await page.request.post(base + '/api/desk/backtest', {
    headers: { ...headers, 'X-Quant-Tape': 'sample' },
    data: body,
  })
  expect(r.ok(), await r.text()).toBeTruthy()
  const { id } = await r.json()
  await expect
    .poll(
      async () => (await (await page.request.get(base + '/api/desk/job/status?id=' + id)).json()).status,
      { timeout: 30000 },
    )
    .toBe('done')
  return id as string
}
export async function submitJob(page: Page, job: unknown) {
  const result = await page.request.post(base + '/api/jobs', { headers, data: { job } })
  expect(result.ok(), await result.text()).toBeTruthy()
  const { id } = await result.json()
  await expect
    .poll(async () => (await (await page.request.get(base + '/api/jobs/' + id)).json()).status, {
      timeout: 30000,
    })
    .toBe('completed')
  return id as string
}
export function marketCache(workspace: string) {
  if (!/^[A-Za-z0-9_-]+$/.test(workspace)) throw Error('Invalid workspace')
  return join(root, 'workspaces', workspace, 'cache', 'market-v1.sqlite3')
}
export async function shot(page: Page, name: string) {
  if (process.env.QX_SHOTS) {
    await expect(page.locator('.toast')).toHaveCount(0, { timeout: 6000 })
    await page.screenshot({
      path: join(process.env.QX_SHOTS, name + '.png'),
      fullPage: true,
      animations: 'disabled',
    })
  }
}
export async function fits(page: Page) {
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)
  expect(overflow).toBeLessThanOrEqual(1)
}
