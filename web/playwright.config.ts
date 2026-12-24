import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: './e2e',
  workers: 1,
  timeout: 60_000,
  expect: { timeout: 10_000 },
  use: {
    headless: true,
    channel: process.env.QX_BROWSER || (process.platform === 'win32' ? 'msedge' : undefined),
    viewport: { width: 1440, height: 960 },
    screenshot: 'only-on-failure',
  },
})
