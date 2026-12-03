import { expect, test } from '@playwright/test'
import type { AuthResponse, GenerateResponse, ModelRouteItem } from '../src/api'

const timestamp = '2026-01-01T00:00:00Z'
const session: AuthResponse = {
  token: '',
  user: { id: 'user', email: 'admin@example.test', global_role: 'user' },
  tenants: [
    {
      id: 'alpha',
      name: 'Alpha',
      slug: 'alpha',
      role: 'tenant_admin',
      created_at: timestamp,
      updated_at: timestamp,
    },
    { id: 'beta', name: 'Beta', slug: 'beta', role: 'viewer', created_at: timestamp, updated_at: timestamp },
  ],
}

test.beforeEach(async ({ page }) => {
  await page.route('**/api/**', (route) => route.fulfill({ status: 404, json: {} }))
  await page.addInitScript(() => {
    localStorage.setItem('ai-gateway.admin.token', 'test-session')
    localStorage.setItem('ai-gateway.admin.tenant', 'alpha')
  })
  await page.route('**/api/auth/me', (route) => route.fulfill({ json: session }))
  await page.route('**/api/admin/tenants/*/model-routes', (route) => {
    const tenant = new URL(route.request().url()).pathname.split('/')[4]
    const model: ModelRouteItem = {
      id: tenant,
      tenant_id: tenant,
      alias: tenant + '-model',
      provider_code: 'test',
      external_model: 'local',
      is_enabled: true,
      updated_at: timestamp,
    }
    return route.fulfill({ json: [model] })
  })
})

test('смена организации во время генерации изолирует ответ и права', async ({ page }) => {
  let release!: () => void
  const pending = new Promise<void>((resolve) => {
    release = resolve
  })
  const endpoint = '**/api/admin/tenants/alpha/generate'
  const result: GenerateResponse = {
    id: 'request-alpha',
    model: 'alpha-model',
    provider: 'test',
    output_text: 'Ответ для Alpha',
    finish_reason: 'stop',
  }
  await page.route(endpoint, async (route) => {
    await pending
    await route.fulfill({ json: result })
  })
  await page.goto('/generate-test')
  await expect(page.getByLabel('Алиас модели')).toHaveValue('alpha-model')
  const started = page.waitForRequest(endpoint)
  await page.getByRole('button', { name: 'Отправить' }).click()
  await started
  try {
    await page.getByRole('combobox', { name: 'Активная организация' }).click()
    await page.locator('.ant-select-item-option').filter({ hasText: 'Beta' }).click()
    await expect(page.getByLabel('Алиас модели')).toHaveValue('beta-model')
    await expect(page.getByRole('button', { name: 'Отправить' })).toBeDisabled()
  } finally {
    const completed = page.waitForResponse(endpoint)
    release()
    await completed
  }
  await expect(page.getByText('Нет ответа', { exact: true })).toBeVisible()
  await expect(page.getByText(result.output_text)).toHaveCount(0)
})

test('прямые ссылки на разделы владельца учитывают роль из сохранённой сессии', async ({ page }) => {
  const ownerRequests: string[] = []
  await page.route('**/api/admin/tenants/*/requests?*', (route) => route.fulfill({ json: [] }))
  await page.route(/\/api\/admin\/(users|updates)$/, (route) => {
    ownerRequests.push(route.request().url())
    return route.fulfill({ status: 403, json: {} })
  })
  for (const path of ['/users', '/updates']) {
    await page.goto(path)
    await expect(page).toHaveURL(/\/requests$/)
    await expect(page.getByRole('heading', { name: 'Запросы' })).toBeVisible()
    await expect(page.getByRole('link', { name: 'Обновления' })).toHaveCount(0)
  }
  expect(ownerRequests).toEqual([])
})
