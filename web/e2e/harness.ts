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
  await page.goto(base + '/lab/')
  await page.locator('.login-form,.shell').first().waitFor()
  if (await page.locator('.login-form').isVisible()) {
    await page.getByRole('button', { name: '注册', exact: true }).click()
    await page.getByLabel('用户名', { exact: true }).fill('研究员' + ++serial)
    await page.getByLabel('密码', { exact: true }).fill(password)
    await page.getByRole('button', { name: '注册并登录' }).click()
  }
  await expect(page.getByRole('heading', { name: '交易总览' })).toBeVisible()
  await expect(page.locator('.price-chart polyline').first()).toHaveAttribute('points', /\d+,/)
  expect(page.url()).not.toContain('access=')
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
