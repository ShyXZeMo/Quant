import { expect, test, type FileChooser, type Page } from '@playwright/test'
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
  await page.goto(base + '/#tools/templates')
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
  await expect(page.locator('qx-utilities .tool-tabs')).toBeVisible()
  expect(page.url()).not.toContain('access=')
}
// The template and batch views each own a hidden JSON input. Follow the
// visible button so a hash transition cannot upload to the outgoing view.
export async function importJobSnapshot(page: Page, file: Parameters<FileChooser['setFiles']>[0]) {
  const button = page.locator('qx-utilities').getByRole('button', { name: '导入任务快照', exact: true })
  const [picker] = await Promise.all([page.waitForEvent('filechooser'), button.click()])
  await picker.setFiles(file)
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
