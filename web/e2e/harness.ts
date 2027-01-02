import { expect, test, type Page } from '@playwright/test'
import { execFile, spawn, type ChildProcess } from 'node:child_process'
import { promisify } from 'node:util'
import { mkdtempSync, rmSync } from 'node:fs'
import { resolve, join } from 'node:path'
import { tmpdir } from 'node:os'
import { once } from 'node:events'

const bin =
  process.env.QX_BINARY ||
  resolve('../target/debug/quantxzemo' + (process.platform === 'win32' ? '.exe' : ''))
let server: ChildProcess, root: string, scratch: string
export let base: string
export function learningRoot(workspace: string) {
  if (typeof workspace !== 'string' || !/^[A-Za-z0-9_-]+$/.test(workspace))
    throw Error('Invalid test workspace')
  return join(root, 'workspaces', workspace, 'learning')
}
async function launch(mcpOrigin: string, restored = false, worker = false) {
  server = spawn(
    bin,
    [
      '--data',
      root,
      'web',
      '--web-dir',
      process.env.QX_WEB_DIR || resolve('dist'),
      '--no-open',
      ...(restored ? ['--no-runner'] : []),
      ...(restored && !worker ? ['--no-worker'] : []),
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
}
async function stopServer() {
  if (server?.exitCode === null) {
    const stopped = once(server, 'exit')
    server.kill()
    await stopped
  }
}
export function startWorkspace(mcpOrigin = '') {
  test.beforeAll(async () => {
    scratch = mkdtempSync(join(tmpdir(), 'qx-e2e-'))
    root = join(scratch, 'source')
    await launch(mcpOrigin)
  })
  test.afterAll(async () => {
    await stopServer()
    if (scratch) rmSync(scratch, { recursive: true, force: true, maxRetries: 3 })
  })
}
export async function restartFromCompactBackup(summaryOnly = false) {
  await stopServer()
  const run = (...args: string[]) => promisify(execFile)(bin, args, { windowsHide: true })
  const snapshot = join(scratch, 'snapshot')
  await run(
    '--data',
    root,
    'backup',
    '--include-accounts',
    ...(summaryOnly ? ['--summary-only'] : []),
    '--output',
    snapshot,
  )
  await run('check-backup', '--from', snapshot)
  root = join(scratch, 'recovered')
  await run('restore', '--from', snapshot, '--output', root)
  await launch('', true, summaryOnly)
}
export const headers = { 'X-QuantXZeMo': '1' }
export const password = 'Example-research-26'
let serial = 0
// The button also locks while a save is in flight. Wait for the server
// and the editor to commit the draft before reopening or reloading it.
export async function saveProfile(page: Page) {
  const save = page.locator('#save-profile')
  const pending = page.waitForResponse(
    (r) => r.request().method() === 'POST' && r.url().endsWith('/profiles/save'),
  )
  await save.click()
  const response = await pending
  expect(response.ok(), (await response.text()).slice(0, 220)).toBeTruthy()
  await expect(page.locator('#profile-message')).toContainText('策略与仓位参数已保存')
  await expect(save).toBeDisabled()
}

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
