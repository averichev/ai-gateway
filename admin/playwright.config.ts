import { defineConfig } from '@playwright/test'

const baseURL = 'http://127.0.0.1:4179'

export default defineConfig({
  testDir: './tests',
  outputDir: './node_modules/.cache/playwright',
  use: { baseURL, locale: 'ru-RU' },
  webServer: {
    command: 'vite preview --host 127.0.0.1 --port 4179 --strictPort',
    url: baseURL,
  },
})
