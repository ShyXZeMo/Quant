import { expect, type Page } from '@playwright/test'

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
