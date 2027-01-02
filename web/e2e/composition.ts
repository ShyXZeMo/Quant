import { expect, type Page } from '@playwright/test'
import { shot } from './harness'

interface Profile {
  id: string
  name: string
  rules: { contract: string; leverage: number }
  margin_mode?: string
  bitget_margin_mode?: string
}

declare const QuantDesk: {
  read(path: 'profiles/templates'): Promise<Profile[]>
  read(path: 'profiles/normalize', draft: Profile): Promise<Profile>
}
declare const RecipeLibrary: {
  entries(p: Profile): [string, string][]
  group(key: string): boolean
  mix(p: Profile, donor: Profile, key: string, mode: string): { out: Profile }
  same(a: unknown, b: unknown): boolean
}

// Exercise the production combinator and compiler on the isolated workspace.
// Identical drafts reached through different paths need only one server check.
export async function checkTemplateCombinations(page: Page) {
  await expect(page.locator('#profile-list [data-profile-id]').first()).toBeVisible()
  const stats = await page.evaluate(async () => {
    const rows = await QuantDesk.read('profiles/templates')
    const library = RecipeLibrary
    const original = JSON.stringify(rows)
    const unique = new Map<string, { out: Profile; label: string }>()
    const identity = (p: Profile) => [
      p.id,
      p.name,
      p.rules.contract,
      p.rules.leverage,
      p.margin_mode,
      p.bitget_margin_mode,
    ]
    let mixed = 0,
      blocked = 0
    for (const src of rows) {
      for (const dst of rows) {
        if (dst.id === src.id) continue
        for (const [id] of library.entries(src)) {
          const key = id.slice('part-'.length)
          for (const mode of library.group(key) ? ['replace', 'all', 'any'] : ['replace']) {
            const label = [src.id, dst.id, key, mode].join('/')
            let out: Profile
            try {
              out = library.mix(dst, src, key, mode).out
            } catch (error) {
              // A deliberate refusal must point back to a component the user can edit.
              if (!(error instanceof Error && 'part' in error && error.part))
                throw new Error(label + ' ' + error)
              blocked++
              continue
            }
            if (!library.same(identity(out), identity(dst))) throw new Error('Target changed ' + label)
            const repeated = library.mix(out, src, key, mode).out
            if (!library.same(out, repeated)) throw new Error('Duplicate copy ' + label)
            mixed++
            unique.set(JSON.stringify(out), { out, label })
          }
        }
      }
    }
    if (original !== JSON.stringify(rows)) throw new Error('Template modified')
    const queue = [...unique.values()]
    async function validate() {
      for (let entry = queue.pop(); entry; entry = queue.pop()) {
        const { out, label } = entry
        try {
          const normalized = await QuantDesk.read('profiles/normalize', out)
          if (!library.same(out, normalized)) throw new Error('Unexpected rewrite')
        } catch (error) {
          throw new Error(label + ' ' + error)
        }
      }
    }
    await Promise.all([validate(), validate(), validate()])
    return { mixed, blocked, distinct: unique.size }
  })
  expect(stats.mixed).toBeGreaterThan(3500)
  expect(stats.distinct).toBeGreaterThan(1200)
  expect(stats.blocked).toBeLessThan(stats.mixed / 10)
}

// The source and draft exist only in the isolated browser. The server still
// compiles real rules, without requiring a model file or a live data feed.
declare function readDraft(): Profile
export async function chooseVariant(page: Page, text: string) {
  const list = page.locator('#cmp-reuse [data-component-key=variant]')
  const label = (await list.locator('option').allTextContents()).find((x) => x.includes(text))
  if (!label)
    throw Error(
      '找不到参数模板 ' + text + ' ' + (await list.locator('option').allTextContents()).join(' | '),
    )
  await list.selectOption({ label })
}

async function installDraft(page: Page, base: string) {
  await page.route('**/api/desk/profiles', async (route) => {
    const response = await route.fetch()
    const data = await response.json()
    const draft = structuredClone(data.factor_profiles.find((p: Profile) => p.id === 'A3-1'))
    draft.id = 'Test-Precision'
    draft.name = '测试撮合'
    Object.assign(draft.rules, {
      hedge: false,
      first: true,
      minutes: 15,
      clean_warmup: 0,
      max_adds: 0,
      contract: 'ETH_USDT',
      timing: 'intrabar',
      risk: {
        size: '100',
        stop_long: '2',
        stop_short: '2',
        trailing: false,
        activation: '2',
        giveback: '50',
        wick: '0',
        tighten: [],
      },
    })
    data.factor_profiles.push(draft)
    data.component_sources = [
      {
        id: 'TestInput',
        venue: 'gate',
        symbol: 'ETH_USDT',
        interval: 60,
        start: 1751328000,
        until: 1756684800,
        tick_size: 0.01,
        lot_size: 0.01,
      },
    ]
    await route.fulfill({ response, json: data })
  })
  await page.goto(base + '/#strategies')
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Test-Precision"]').click()
  await page.locator('[data-strategy-step="1"]').click()
  await page.locator('#cmp-binding .cmp-switch').click()
}

export async function checkPrincipal(page: Page, base: string) {
  await installDraft(page, base)
  await page.locator('[data-strategy-step="4"]').click()
  await page.locator('[data-risk-tab=size]').click()
  const card = page.locator('#cmp-principal')
  const field = (name: string) => card.locator('[data-component-key=' + name + ']')
  const snapshot = () => page.evaluate(() => readDraft())
  const original = await snapshot()
  await card.locator('.cmp-switch').click()
  await expect(card).toHaveAttribute('data-enabled', 'true')
  if (!(await field('base_usdt').isVisible())) await card.locator('.cmp-open').click()
  await field('base_usdt').fill('10')
  await field('rounding').selectOption('down')
  await field('notional').selectOption('none')
  await field('scale_targets').uncheck()
  await expect(card).toContainText('不设策略名义上限')
  expect(await snapshot()).toMatchObject({
    projection: {
      context: { cap: 0 },
      allocation: {
        principal: {
          base_usdt: 10,
          rounding: 'down',
          notional: 'none',
          scale_budget: true,
          scale_targets: false,
        },
      },
    },
  })
  await card.scrollIntoViewIfNeeded()
  await shot(page, 'principal-component')
  await field('notional').selectOption('scaled')
  await field('rounding').selectOption('exact')
  expect(await snapshot()).toMatchObject({
    projection: { allocation: { principal: { rounding: 'exact', notional: 'scaled' } } },
  })
  await card.locator('.cmp-switch').click()
  expect(await snapshot()).toEqual(original)
}

export async function checkSourcePreparation(page: Page, base: string) {
  await installDraft(page, base)
  const draft = await page.evaluate(() => readDraft())
  const data = {
    id: 'local-independent',
    symbol: 'ETH_USDT',
    reference: 'BTC_USDT',
    venue: 'gate',
    interval: 60,
    start: 1751328000,
    until: 1751673600,
    training: {
      version: 'public-price-v1',
      samples: 1824,
      calibration: 384,
      cut: 1751328000,
      from: 1749081600,
      model: 'a123456789ab',
    },
    tick_size: 0.01,
    lot_size: 0.01,
    prices: true,
    refresh: true,
    realtime: true,
  }
  let job: Record<string, unknown> | null = null
  await page.unroute('**/api/desk/profiles')
  await page.route('**/api/desk/profiles', async (route) => {
    const response = await route.fetch()
    const body = await response.json()
    body.factor_profiles.push(draft)
    body.component_sources = []
    body.source_training = job
    await route.fulfill({ response, json: body })
  })
  await page.route('**/api/desk/profiles/sources', async (route) => {
    if (route.request().method() === 'POST') {
      const request = route.request().postDataJSON()
      expect(request).toEqual({ venue: 'gate', symbol: 'ETH_USDT', reference: 'BTC_USDT', interval: 60 })
      job = { request, id: data.id, phase: 'training' }
      return route.fulfill({ json: job })
    }
    job = { ...job, phase: 'ready' }
    return route.fulfill({ json: { sources: [data], training: job } })
  })
  await page.reload()
  await page.locator('#profile-list [data-profile-id="Test-Precision"]').click()
  await page.locator('[data-strategy-step="1"]').click()
  const input = page.locator('#cmp-binding')
  await expect(input).toContainText('TestInput')
  await input.locator('#cmp-source-generate').click()
  await expect(input).toContainText('训练并校准价格模型')
  const picker = input.locator('[data-component-key=dataset]')
  await expect(picker).toBeVisible({ timeout: 12000 })
  await expect(picker).toHaveValue('TestInput')
  await expect(input).toContainText('模型已生成')
  await input.scrollIntoViewIfNeeded()
  await shot(page, 'trained-source-choice')
  await picker.selectOption(data.id)
  await expect(input).toContainText('public-price-v1')
  await expect(input).toContainText('a123456789ab')
  expect(await page.evaluate(() => readDraft())).toMatchObject({ projection: { dataset: data.id } })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(input).toBeVisible()
  expect(await input.evaluate((b) => b.scrollWidth - b.clientWidth)).toBeLessThanOrEqual(2)
  await input.scrollIntoViewIfNeeded()
  if (process.env.QX_SHOTS)
    await input.screenshot({ path: process.env.QX_SHOTS + '/trained-source-mobile.png' })
}

export async function checkProjectionCopy(page: Page, base: string) {
  await installDraft(page, base)
  const snapshot = () => page.evaluate(() => readDraft())
  const original = await snapshot()
  const reuse = page.locator('#cmp-reuse')
  await reuse.locator('.cmp-open').click()
  await reuse.locator('[data-library="saved"]').click()
  const part = reuse.locator('[data-component-key=stage]')
  const copy = reuse.getByRole('button', { name: '应用到草稿' })
  const status = reuse.locator('.cmp-reused')
  await part.selectOption('part-warmup')
  await copy.click()
  await expect(status).toContainText('未应用')
  await expect(status).toContainText('影线')
  expect(await snapshot()).toEqual(original)

  // A slow reply must not replace edits made after clicking Copy.
  await part.selectOption('part-indicators')
  await chooseVariant(page, '7 个指标')
  let release!: () => void
  const hold = new Promise<void>((resolve) => {
    release = resolve
  })
  await page.route(
    '**/api/desk/profiles/normalize',
    async (route) => {
      await hold
      await route.continue()
    },
    { times: 1 },
  )
  try {
    await copy.click()
    await expect(reuse.getByRole('button', { name: '核对中…' })).toBeDisabled()
    if (!(await page.locator('#p-name').isVisible()))
      await page.locator('#strategy-identity > summary').click()
    await page.locator('#p-name').fill('核对期间的修改')
  } finally {
    release()
  }
  await expect(status).toContainText('草稿已修改')
  const modified = { ...original, name: '核对期间的修改' }
  expect(await snapshot()).toEqual(modified)
  await copy.click()
  await expect(status).toContainText('已应用到草稿')
  expect(await snapshot()).not.toEqual(modified)
  await reuse.getByRole('button', { name: '撤销应用' }).click()
  expect(await snapshot()).toEqual(modified)
}
