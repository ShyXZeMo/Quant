import { expect, test } from '@playwright/test'
import { readFileSync } from 'node:fs'
import { base, connect, fits, shot, startWorkspace } from './harness'

startWorkspace()

test('策略源码 · 参数、编译失败、导出、应用与重新打开', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  page.on('dialog', (d) => void d.accept())
  await connect(page)
  await page.goto(base + '/#strategies')
  const source = page.locator('#script-code'),
    status = page.locator('#script-message')
  await page.locator('#script-profile').click()
  await expect(status).toContainText('编译通过')
  await expect(source).toHaveValue(/use ut_trail/)
  await page.locator('#script-example').click()
  await expect(status).toContainText('编译通过')
  await page.locator('#qx-param-fast').fill('')
  await expect(page.locator('#script-compile')).toBeDisabled()
  await expect(source).toHaveValue(/int fast = 12 range/)
  await page.locator('#qx-param-fast').fill('27')
  await page.locator('#script-compile').click()
  await expect(status).toContainText('参数约束未满足')
  await page.locator('#qx-param-fast').fill('16')
  await expect(source).toHaveValue(/int fast = 16 range/)
  await expect(page.locator('#script-json')).toBeDisabled()
  await source.press('Control+Enter')
  await expect(status).toContainText('编译通过')
  const valid = await source.inputValue()
  await expect(page.locator('#script-paint .qxs-key').first()).toHaveText('qxs')
  await source.press('Control+Home')
  await source.press('Control+/')
  await expect(source).toHaveValue(/^# qxs 1/)
  await source.press('Control+/')
  await expect(source).toHaveValue(valid)
  await source.fill(valid + '\n# <img src=x onerror=invalid()>')
  await expect(page.locator('#script-paint img')).toHaveCount(0)
  await expect(page.locator('#script-paint .qxs-comment').last()).toContainText('<img')
  await source.fill(valid.replace('C,fast', 'C,-1'))
  await page.locator('#script-compile').click()
  await expect(status).toContainText(/第 \d+ 行/)
  await expect(page.locator('#script-copy')).toBeDisabled()
  await source.fill(valid)
  await page.locator('#script-search').fill('st_side10')
  await page.locator('#script-outputs button').first().click()
  await expect(source).toHaveValue(/use st_side10/)
  await page.locator('#script-compile').click()
  await expect(status).toContainText('编译通过')
  const file = page.waitForEvent('download')
  await page.locator('#script-json').click()
  const profile = JSON.parse(readFileSync(await (await file).path(), 'utf8')).profile
  expect(profile.rules.qxs).toContain('input int fast = 16')
  await page.locator('#script-copy').click()
  await expect(page.locator('#import-id')).toHaveValue('CROSS-DEMO')
  await page.locator('#import-save').click()
  await expect(page.locator('#import-dialog')).toBeHidden()
  await page.locator('#script-profile').click()
  await expect(status).toContainText('编译通过')
  await expect(source).toHaveValue(/input int fast = 16/)
  await page.locator('#qx-param-fast').fill('17')
  await page.locator('#script-compile').click()
  await expect(status).toContainText('编译通过')
  await page.locator('#script-apply').click()
  await expect(page.locator('#script-dialog')).toBeHidden()
  await expect(page.locator('#save-profile')).toBeEnabled()
  await page.locator('#save-profile').click()
  await expect(page.locator('#save-profile')).toBeDisabled()
  await page.locator('#script-profile').click()
  await expect(status).toContainText('编译通过')
  await expect(source).toHaveValue(/input int fast = 17 range 2 60/)
  await expect(page.locator('#qx-param-fast')).toHaveValue('17')
  await expect(source).toHaveValue(/require fast < slow/)
  expect(errors).toEqual([])
})

test('导入原生持仓量脚本，仅创建副本，桌面与手机布局可用', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  await page.goto(base + '/#strategies')
  await page.locator('#import-profile').click()
  await page.locator('#import-file').setInputFiles('../config/strategies/HS-OI-BTC-N.qxs')
  await expect(page.locator('#import-id')).toHaveValue('HS-OI-BTC-N-2')
  await expect(page.locator('#import-kind')).toContainText('BTC_USDT')
  await page.locator('#import-save').click()
  await expect(page.locator('#import-dialog')).toBeHidden()
  await page.locator('#script-profile').click()
  await expect(page.locator('#script-message')).toContainText('编译通过')
  await expect(page.locator('#script-summary')).toContainText('3009')
  await expect(page.locator('#script-code')).toHaveValue(/PRIOR_QUANTILE/)
  await expect(page.locator('#qx-param-cutover')).toHaveValue('1794844800')
  await shot(page, 'script-desktop')
  await page.setViewportSize({ width: 390, height: 844 })
  await fits(page)
  expect(
    await page.locator('#script-dialog').evaluate((e) => e.scrollWidth - e.clientWidth),
  ).toBeLessThanOrEqual(1)
  const editor = (await page.locator('#script-code').boundingBox())!
  const inspector = (await page.locator('.script-inspector').boundingBox())!
  expect(editor.y + editor.height).toBeLessThanOrEqual(inspector.y + 1)
  await shot(page, 'script-mobile')
  await page.locator('#script-code').press('Control+End')
  await expect
    .poll(() =>
      page.evaluate(() => {
        const code = document.getElementById('script-code')!
        const paint = document.getElementById('script-paint')!
        return Math.abs(code.scrollTop - paint.scrollTop)
      }),
    )
    .toBeLessThanOrEqual(1)
  const download = page.waitForEvent('download')
  await page.locator('#script-download').click()
  expect((await download).suggestedFilename()).toBe('HS-OI-BTC-N-2.qxs')
  expect(errors).toEqual([])
})

test('本金仓位公式通过源码、MCP 校验参数和图形编辑器往返', async ({ page }) => {
  const errors: string[] = []
  page.on('pageerror', (e) => errors.push(e.message))
  await connect(page)
  await page.goto(base + '/#strategies')
  await page.locator('#script-profile').click()
  const status = page.locator('#script-message'),
    editor = page.locator('#script-code')
  await expect(status).toContainText('编译通过')
  const source = [
    'qxs 1',
    'strategy CASH-FORMULA "初始本金公式"',
    'symbol ETH_USDT',
    'period 5m',
    'input float exposure = 2 range 0.1 15',
    'set leverage = 2',
    'long = price > 0',
    'size_principal = IF(side > 0, exposure, exposure / 2)',
    'stop_long = 2',
  ].join('\n')
  await editor.fill(source)
  await expect(page.locator('#script-mcp')).toBeDisabled()
  await editor.press('Control+Enter')
  await expect(status).toContainText('编译通过')
  await expect(page.locator('#script-summary')).toContainText('本金保证金公式')
  await page.locator('#script-jumps').getByText('仓位', { exact: true }).click()
  expect(
    await editor.evaluate((s: HTMLTextAreaElement) => s.value.slice(s.selectionStart, s.selectionEnd)),
  ).toMatch(/^size_principal =/)
  await page.evaluate(() =>
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        writeText: async (s: string) => {
          document.body.dataset.lastCopy = s
        },
      },
      configurable: true,
    }),
  )
  await page.locator('#script-mcp').click()
  await expect(status).toContainText('已复制 strategy_check')
  const copy = JSON.parse((await page.locator('body').getAttribute('data-last-copy'))!)
  expect(copy).toEqual({ strategy_id: 'CASH-FORMULA', source, revision: expect.any(Number) })
  await page.locator('#script-copy').click()
  await expect(page.locator('#import-fields')).toContainText('本金保证金公式')
  await page.locator('#import-save').click()
  await expect(page.locator('#import-dialog')).toBeHidden()
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('[data-risk-tab=size]').click()
  await expect(page.locator('#sizing-method')).toHaveValue('principal')
  await expect(page.locator('#sizing-expression')).toBeVisible()
  await expect(page.locator('#sizing-expression')).toHaveValue(/IF/i)
  await page.locator('#sizing-method').selectOption('lot_formula')
  await expect(page.locator('#sizing-expression-unit')).toHaveText('张')
  await page.locator('#sizing-expression').fill('FLOOR(principal / 10)')
  await page.locator('#save-profile').click()
  await expect(page.locator('#save-profile')).toBeDisabled()
  await page.reload()
  await page.locator('[data-profile-id="CASH-FORMULA"]').first().click()
  await page.locator('#script-profile').click()
  await expect(status).toContainText('编译通过')
  await expect(page.locator('#script-summary')).toContainText('张数公式')
  await expect(editor).toHaveValue(/FLOOR\(principal \/ 10\)/i)
  expect(errors).toEqual([])
})
