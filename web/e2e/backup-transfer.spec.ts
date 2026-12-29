import { createHash } from 'node:crypto'
import { expect, test, type Page } from '@playwright/test'
import { base, connect, fits, shot, startWorkspace } from './harness'

startWorkspace()
const target = '0.4.8'
const item = {
  id: target + '-' + 'e'.repeat(32),
  target,
  created: Math.floor(Date.now() / 1000),
  bytes: 1500000000,
  compact: true,
  stored_bytes: 2300000000,
  groups: { jobs: 900000000, signals: 600000000 },
}
const previous = {
  ...item,
  id: '0.4.6-' + 'd'.repeat(32),
  target: '0.4.6',
  compact: false,
  stored_bytes: item.bytes,
  created: item.created - 3600,
}
const zip = Buffer.from('504b0506' + '00'.repeat(18), 'hex')
const proof = { sha256: createHash('sha256').update(zip).digest('hex'), bytes: zip.length }
const region = (page: Page) => page.getByRole('region', { name: '升级备份' })

async function site(page: Page, already = false) {
  await connect(page)
  const files = already ? [item, previous] : [previous]
  const actions = {
    installs: 0,
    downloads: [] as string[],
    confirmed: [] as string[],
    bad: 0,
    broken: false,
  }
  const status = (done: boolean) => ({
    version: done ? target : '0.4.6',
    engine: done ? target : '0.4.6',
    platform: 'linux',
    managed: true,
    administrator: true,
    backup_download: true,
    backup_transfer: true,
    installable: !done,
    available: !done,
    latest: {
      version: target,
      restart: true,
      checked: Math.floor(Date.now() / 1000),
      notes: '自动迁移备份',
    },
    progress: done
      ? { id: 'install-one', version: target, phase: 'healthy' }
      : { id: '', version: '', phase: 'idle' },
  })
  await page.route('**/api/software', (route) => {
    if (route.request().method() === 'POST' && route.request().postDataJSON().action === 'install') {
      actions.installs++
      files.unshift(item)
      return route.fulfill({
        json: {
          version: target,
          restart: true,
          progress: { id: 'install-one', version: target, phase: 'verify' },
        },
      })
    }
    return route.fulfill({ json: status(already || actions.installs > 0) })
  })
  await page.route('**/api/software/backups', (route) => route.fulfill({ json: files }))
  await page.route('**/api/software/backups/*', (route) => {
    const req = route.request()
    expect(req.method()).toBe('POST')
    actions.downloads.push(req.url().split('/').at(-1)!)
    if (actions.broken) return route.fulfill({ status: 409, json: { error: '传输异常，未能读取备份' } })
    return route.fulfill({ contentType: 'application/zip', body: zip })
  })
  await page.route('**/api/software/backups/*/confirm', (route) => {
    const req = route.request()
    expect(req.method()).toBe('POST')
    const id = req.url().split('/').at(-2)!
    const body = req.postDataJSON()
    expect(Object.keys(body).sort()).toEqual(['bytes', 'sha256'])
    if (body.bytes !== proof.bytes || body.sha256 !== proof.sha256) {
      actions.bad++
      return route.fulfill({ status: 409, json: { error: '本机文件与服务器备份不一致' } })
    }
    const idx = files.findIndex((b) => b.id === id)
    expect(idx).toBeGreaterThanOrEqual(0)
    files.splice(idx, 1)
    actions.confirmed.push(id)
    return route.fulfill({ status: 204 })
  })
  return actions
}

async function settings(page: Page) {
  await page.goto(base + '/#settings')
  await page.getByRole('button', { name: '软件更新' }).click()
  await expect(region(page)).toBeVisible()
}

async function directory(page: Page) {
  // A sandboxed real browser file handle exercises stream/close/reopen.
  await page.addInitScript(() => {
    Object.defineProperty(window, 'showDirectoryPicker', {
      configurable: true,
      value: () => navigator.storage.getDirectory(),
    })
  })
  await page.reload()
}

test('旧版升级只自动下载匹配版本，错误 ZIP 和中断均保留服务器备份', async ({ page }) => {
  const actions = await site(page, true)
  await page.evaluate((version) => sessionStorage.setItem('qx:updated', version), target)
  const downloaded = page.waitForEvent('download')
  await page.goto(base + '/lab/#settings')
  const file = await downloaded
  expect(file.suggestedFilename()).toBe('QuantXZeMo-before-' + item.id + '.zip')
  expect(await file.failure()).toBeNull()
  expect(actions.downloads).toEqual([item.id])
  expect(actions.confirmed).toEqual([])
  const panel = region(page)
  await expect(panel).toContainText('待迁移 2 份')
  await expect(panel).toContainText('精简备份')
  await expect(panel).toContainText('下载前已精简')
  await expect(panel).toContainText('逐根回放需补回原始行情')
  await panel.getByText('查看空间占用').click()
  await expect(panel).toContainText('回测输入快照')
  await expect(panel).toContainText('60%')
  await page.setViewportSize({ width: 375, height: 812 })
  await fits(page)
  await shot(page, 'transfer-legacy')
  const select = async (body: Buffer) => {
    const picker = page.waitForEvent('filechooser')
    await panel.getByRole('button', { name: '核验本机 ZIP' }).click()
    await (await picker).setFiles({ name: 'local.zip', mimeType: 'application/zip', buffer: body })
  }
  await select(Buffer.alloc(zip.length, 1))
  await expect(panel).toContainText('不一致')
  expect(actions.bad).toBe(1)
  expect(actions.confirmed).toEqual([])
  await select(zip)
  await expect(panel).toContainText('待迁移 1 份')
  expect(actions.confirmed).toEqual([item.id])
  await page.reload()
  await page.getByRole('button', { name: '软件更新' }).click()
  await expect(panel).toContainText('升级至 v0.4.6 前')
  expect(actions.downloads).toHaveLength(1)
})

test('更新者选好目录后自动下载并回读，刷新不重复安装或迁移', async ({ page }) => {
  const actions = await site(page)
  await directory(page)
  await settings(page)
  await page.getByRole('button', { name: '一键升级服务器' }).click()
  await expect(region(page)).toContainText('备份已保存并校验', { timeout: 20000 })
  expect(actions.installs).toBe(1)
  expect(actions.downloads).toEqual([item.id])
  expect(actions.confirmed).toEqual([item.id])
  const actual = await page.evaluate(
    async (name) => {
      const dir = await navigator.storage.getDirectory()
      const file = await (await dir.getFileHandle(name)).getFile()
      return [...new Uint8Array(await file.arrayBuffer())]
    },
    'QuantXZeMo-before-' + item.id + '.zip',
  )
  expect(actual).toEqual([...zip])
  await expect(region(page)).toContainText('待迁移 1 份')
  await shot(page, 'transfer-ok')
})

test('批量迁移按单份确认，断流可重试，同名文件不会被覆盖', async ({ page }) => {
  const actions = await site(page, true)
  await directory(page)
  await settings(page)
  const panel = region(page)
  const all = panel.getByRole('button', { name: '迁移全部到本机' })
  actions.broken = true
  await all.click()
  await expect(panel).toContainText('传输异常')
  expect(actions.confirmed).toEqual([])
  actions.broken = false
  const name = 'QuantXZeMo-before-' + previous.id + '.zip'
  await page.evaluate(async (name) => {
    const file = await (await navigator.storage.getDirectory()).getFileHandle(name, { create: true })
    const out = await file.createWritable()
    await out.write('unrelated')
    await out.close()
  }, name)
  await all.click()
  await expect(panel).toContainText('不一致')
  expect(actions.confirmed).toEqual([item.id])
  expect(actions.downloads).toEqual([item.id, item.id])
  expect(
    await page.evaluate(async (name) => {
      const file = await (await navigator.storage.getDirectory()).getFileHandle(name)
      return (await file.getFile()).text()
    }, name),
  ).toBe('unrelated')
  await expect(panel).toContainText('升级至 v0.4.6 前')
})

test('取消目录授权不会提交站点升级或删除备份', async ({ page }) => {
  const actions = await site(page)
  await settings(page)
  await page.evaluate(() => {
    Object.defineProperty(window, 'showDirectoryPicker', {
      value: async () => {
        throw new DOMException('cancel', 'AbortError')
      },
    })
  })
  await page.getByRole('button', { name: '一键升级服务器' }).click()
  await expect(page.locator('.pref-result')).toContainText('未开始升级')
  expect(actions.installs).toBe(0)
  expect(actions.downloads).toEqual([])
  expect(actions.confirmed).toEqual([])
})

test('首次下载后迁移历史，已有完整 ZIP 只读回核验，不重复传输', async ({ page }) => {
  const actions = await site(page, true)
  await directory(page)
  await settings(page)
  const panel = region(page)
  await page.evaluate(
    async ({ name, data }) => {
      const folder = await navigator.storage.getDirectory()
      const handle = await folder.getFileHandle(name, { create: true })
      const stream = await handle.createWritable()
      await stream.write(new Uint8Array(data))
      await stream.close()
    },
    { name: 'QuantXZeMo-before-' + item.id + '.zip', data: [...zip] },
  )
  await panel.getByRole('button', { name: '迁移全部到本机' }).click()
  await expect(panel).toContainText('已在本机核验 2 份备份')
  await expect(panel).toContainText('服务器当前没有待迁移')
  expect(actions.downloads).toEqual([previous.id])
  expect(actions.confirmed).toEqual([item.id, previous.id])
  expect(actions.installs).toBe(0)
})

test('浏览器不能选文件夹时仅发起普通下载，待保存后核验', async ({ page }) => {
  const actions = await site(page)
  await page.addInitScript(() => {
    Object.defineProperty(window, 'showDirectoryPicker', { configurable: true, value: undefined })
  })
  await page.reload()
  await settings(page)
  const downloaded = page.waitForEvent('download')
  await page.getByRole('button', { name: '一键升级服务器' }).click()
  const file = await downloaded
  expect(file.suggestedFilename()).toBe('QuantXZeMo-before-' + item.id + '.zip')
  expect(await file.failure()).toBeNull()
  await expect(region(page)).toContainText('已请求下载')
  await expect(region(page)).toContainText('待迁移 2 份')
  expect(actions.installs).toBe(1)
  expect(actions.downloads).toEqual([item.id])
  expect(actions.confirmed).toEqual([])
})

test('服务升级成功但下载失败时保留可重试的快照，不二次安装', async ({ page }) => {
  const actions = await site(page)
  await directory(page)
  await settings(page)
  actions.broken = true
  await page.getByRole('button', { name: '一键升级服务器' }).click()
  await expect(page.locator('.pref-result')).toContainText('升级已完成，备份迁移未确认')
  await expect(region(page)).toContainText('待迁移 2 份')
  expect(actions.confirmed).toEqual([])
  actions.broken = false
  await region(page).getByRole('button', { name: '迁移到本机', exact: true }).click()
  await expect(region(page)).toContainText('已在本机核验 1 份备份')
  expect(actions.installs).toBe(1)
  expect(actions.confirmed).toEqual([item.id])
})
