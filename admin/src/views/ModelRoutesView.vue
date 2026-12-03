<script setup lang="ts">
import { FilterMatchMode } from '@primevue/core/api'
import { computed, onMounted, ref, watch } from 'vue'
import Button from 'primevue/button'
import Checkbox from 'primevue/checkbox'
import Column from 'primevue/column'
import ContextMenu from 'primevue/contextmenu'
import DataTable from 'primevue/datatable'
import Dialog from 'primevue/dialog'
import IconField from 'primevue/iconfield'
import InputIcon from 'primevue/inputicon'
import InputText from 'primevue/inputtext'
import Message from 'primevue/message'
import Select from 'primevue/select'
import Tag from 'primevue/tag'
import Toolbar from 'primevue/toolbar'
import type { ContextMenuMethods } from 'primevue/contextmenu'
import type { DataTableRowContextMenuEvent } from 'primevue/datatable'
import type { MenuItem } from 'primevue/menuitem'

import { useAuth } from '../auth'
import HelpDrawer from '../components/HelpDrawer.vue'
import {
  fetchModelRoutes,
  fetchProviderModels,
  fetchProviders,
  fetchRouteReadiness,
  formatApiError,
  formatDateTime,
  saveModelRoute,
  type ModelRouteItem,
  type ProviderItem,
  type RouteReadiness,
} from '../api'
import { enabledSeverity, formatEnabled } from '../display'
import {
  formatModelOptionLabel,
  matchProviderCatalog,
  recommendedModelId,
  type ProviderCatalogItem,
} from '../providerCatalog'

const { activeTenantId, canWriteActiveTenant } = useAuth()
const loading = ref(true)
const saving = ref(false)
const errorMessage = ref('')
const items = ref<ModelRouteItem[]>([])
const providers = ref<ProviderItem[]>([])
const filters = ref({
  global: { value: null as string | null, matchMode: FilterMatchMode.CONTAINS },
})
const dialogVisible = ref(false)
const helpVisible = ref(false)
const readinessVisible = ref(false)
const readinessLoading = ref(false)
const readinessError = ref('')
const readiness = ref<RouteReadiness | null>(null)
const readinessRoute = ref<ModelRouteItem | null>(null)
const readinessChecks = computed(() => {
  const order = { error: 0, skipped: 1, ok: 2 }
  return [...(readiness.value?.checks ?? [])].sort((a, b) => order[a.status] - order[b.status])
})
let readinessRun = 0
const readinessLabels = { ready: 'Настроен', incomplete: 'Настройка не завершена', unavailable: 'Недоступен' }
const checkLabels: Record<string, string> = {
  model_route: 'Маршрут существует', model_route_enabled: 'Маршрут включён',
  external_model: 'Внешнее имя модели', provider: 'Провайдер найден',
  provider_enabled: 'Провайдер включён', provider_adapter: 'Поддержка типа провайдера',
  provider_credentials: 'Авторизация провайдера', provider_parameters: 'Параметры подключения',
  provider_timeout: 'Timeout',
}
const selectedRoute = ref<ModelRouteItem | null>(null)
const contextMenu = ref<ContextMenuMethods | null>(null)
const contextMenuSelection = ref<ModelRouteItem | null>(null)
const form = ref({
  alias: 'smart-default',
  provider_code: '',
  external_model: '',
  is_enabled: true,
})
const providerOptions = computed(() =>
  providers.value.map((provider) => {
    const catalogProvider = matchProviderCatalog(provider)

    return {
      label: catalogProvider
        ? `${catalogProvider.name} · ${provider.code}`
        : `${provider.code} · ${provider.kind}`,
      value: provider.code,
    }
  }),
)
const selectedProvider = computed(
  () => providers.value.find((provider) => provider.code === form.value.provider_code) ?? null,
)
const selectedProviderCatalog = computed(() => matchProviderCatalog(selectedProvider.value))
const modelListProvider = computed(() => {
  const provider = selectedProvider.value
  if (!dialogVisible.value || !provider || provider.tenant_id !== activeTenantId.value) return null
  if (provider.kind === 'openai-compatible' && !selectedProviderCatalog.value?.models) return provider
  return null
})
const providerModelIds = ref<string[]>([])
const modelsLoading = ref(false)
const modelsError = ref('')
const modelRefresh = ref(0)
const modelOptions = computed(() => {
  if (modelListProvider.value) {
    return providerModelIds.value.map((id) => ({ label: id, value: id }))
  }
  const models = selectedProviderCatalog.value?.models ?? []
  return models.map((model) => ({
    label: formatModelOptionLabel(model),
    value: model.id,
    note: model.note,
    deprecated: Boolean(model.deprecated),
  }))
})
const hasModelCatalog = computed(() => modelOptions.value.length > 0)
const modelCatalogWarning = computed(() => {
  const catalogProvider = selectedProviderCatalog.value

  if (modelListProvider.value) {
    if (modelsError.value) return modelsError.value
    return !modelsLoading.value && !providerModelIds.value.length
      ? 'Провайдер вернул пустой список моделей.'
      : ''
  }

  if (!selectedProvider.value) {
    return ''
  }

  if (catalogProvider?.status === 'planned') {
    return `${catalogProvider.name} пока показан справочно: для него нужен отдельный backend adapter.`
  }

  return hasModelCatalog.value ? '' : 'Введите внешнее имя модели вручную.'
})
const canSubmit = computed(() => Boolean(form.value.alias.trim() && form.value.provider_code.trim() && form.value.external_model.trim()))
const routeContextMenuItems = computed<MenuItem[]>(() => [
  {
    label: 'Проверить готовность',
    icon: 'pi pi-check-circle',
    disabled: readinessLoading.value || !contextMenuSelection.value,
    command: () => {
      if (contextMenuSelection.value) void checkReadiness(contextMenuSelection.value)
    },
  },
  {
    label: 'Изменить',
    icon: 'pi pi-pencil',
    disabled: !canWriteActiveTenant.value || !contextMenuSelection.value,
    command: () => {
      if (!canWriteActiveTenant.value || !contextMenuSelection.value) {
        return
      }

      openEditDialog(contextMenuSelection.value)
    },
  },
])

async function checkReadiness(route: ModelRouteItem) {
  const tenantId = activeTenantId.value
  if (!tenantId) return
  const run = ++readinessRun
  readinessRoute.value = route
  readiness.value = null
  readinessError.value = ''
  readinessVisible.value = true
  readinessLoading.value = true
  try {
    const result = await fetchRouteReadiness(tenantId, route.alias)
    if (run === readinessRun && tenantId === activeTenantId.value) readiness.value = result
  } catch (error) {
    if (run === readinessRun) readinessError.value = formatApiError(error, 'Не удалось проверить готовность')
  } finally {
    if (run === readinessRun) readinessLoading.value = false
  }
}

async function loadModelRoutes() {
  const tenantId = activeTenantId.value
  loading.value = true
  errorMessage.value = ''

  if (!tenantId) {
    items.value = []
    providers.value = []
    loading.value = false
    return
  }

  try {
    const [routesResult, providersResult] = await Promise.all([
      fetchModelRoutes(tenantId),
      fetchProviders(tenantId),
    ])
    if (tenantId !== activeTenantId.value) return
    items.value = routesResult
    providers.value = providersResult
  } catch (error) {
    if (tenantId === activeTenantId.value) {
      errorMessage.value = formatApiError(error, 'Не удалось загрузить маршруты моделей')
    }
  } finally {
    if (tenantId === activeTenantId.value) loading.value = false
  }
}

function openCreateDialog() {
  const providerCode = providers.value[0]?.code ?? ''
  selectedRoute.value = null
  form.value = {
    alias: 'smart-default',
    provider_code: providerCode,
    external_model: defaultModelForProviderCode(providerCode),
    is_enabled: true,
  }
  dialogVisible.value = true
}

function openEditDialog(route: ModelRouteItem) {
  selectedRoute.value = route
  form.value = {
    alias: route.alias,
    provider_code: route.provider_code,
    external_model: route.external_model,
    is_enabled: route.is_enabled,
  }
  dialogVisible.value = true
}

function openContextMenu(event: Event, route: ModelRouteItem) {
  contextMenuSelection.value = route
  contextMenu.value?.show(event)
}

function onRowContextMenu(event: DataTableRowContextMenuEvent) {
  openContextMenu(event.originalEvent, event.data as ModelRouteItem)
}

function defaultModelForProviderCode(providerCode: string): string {
  const catalogProvider = catalogForProviderCode(providerCode)

  if (!catalogProvider || catalogProvider.status !== 'supported') {
    return ''
  }

  return recommendedModelId(catalogProvider)
}

function catalogForProviderCode(providerCode: string): ProviderCatalogItem | undefined {
  const provider = providers.value.find((item) => item.code === providerCode)

  return matchProviderCatalog(provider)
}

function syncModelAfterProviderChange() {
  const nextModel = defaultModelForProviderCode(form.value.provider_code)
  form.value.external_model = nextModel
}

async function submitRoute() {
  if (!activeTenantId.value || !canSubmit.value) {
    return
  }

  saving.value = true
  errorMessage.value = ''

  try {
    await saveModelRoute(activeTenantId.value, {
      alias: form.value.alias.trim(),
      provider_code: form.value.provider_code.trim(),
      external_model: form.value.external_model.trim(),
      is_enabled: form.value.is_enabled,
    })
    dialogVisible.value = false
    await loadModelRoutes()
  } catch (error) {
    errorMessage.value = formatApiError(error, 'Не удалось сохранить маршрут модели')
  } finally {
    saving.value = false
  }
}

onMounted(loadModelRoutes)
watch(activeTenantId, () => {
  dialogVisible.value = false
  contextMenuSelection.value = null
  providers.value = []
  items.value = []
  void loadModelRoutes()
  readinessRun++
  readinessVisible.value = false
  readinessLoading.value = false
  readiness.value = null
  readinessRoute.value = null
})

watch([modelListProvider, modelRefresh], async ([provider], _, onCleanup) => {
  providerModelIds.value = []
  modelsError.value = ''
  modelsLoading.value = Boolean(provider)
  if (!provider) return

  const controller = new AbortController()
  onCleanup(() => controller.abort())
  try {
    const ids = await fetchProviderModels(provider.tenant_id, provider.id, controller.signal)
    if (!controller.signal.aborted) providerModelIds.value = ids
  } catch (error) {
    if (!controller.signal.aborted) {
      modelsError.value = formatApiError(error, 'Не удалось загрузить список моделей')
    }
  } finally {
    if (!controller.signal.aborted) modelsLoading.value = false
  }
})
</script>

<template>
  <div class="grid grid-cols-12 gap-8">
    <div class="col-span-12">
      <div class="card">
        <Toolbar class="mb-6">
          <template #start>
            <div>
              <h4 class="m-0">Маршруты моделей</h4>
              <div class="text-muted mt-4">Связь внутренних алиасов с внешними моделями</div>
            </div>
          </template>

          <template #end>
            <div class="flex flex-wrap gap-3">
              <Button label="Справка" icon="pi pi-question-circle" severity="secondary" outlined @click="helpVisible = true" />
              <Button label="Создать" icon="pi pi-plus" :disabled="loading || !canWriteActiveTenant" @click="openCreateDialog" />
              <Button label="Обновить" icon="pi pi-refresh" severity="secondary" @click="loadModelRoutes" />
            </div>
          </template>
        </Toolbar>

        <Message v-if="errorMessage" severity="error" :closable="false" class="mb-4">
          {{ errorMessage }}
        </Message>

        <DataTable
          v-model:filters="filters"
          v-model:contextMenuSelection="contextMenuSelection"
          :value="items"
          :loading="loading"
          data-key="id"
          context-menu
          paginator
          :rows="10"
          :rows-per-page-options="[10, 25, 50]"
          paginator-template="FirstPageLink PrevPageLink PageLinks NextPageLink LastPageLink CurrentPageReport RowsPerPageDropdown"
          current-page-report-template="{first}-{last} из {totalRecords}"
          :global-filter-fields="['alias', 'provider_code', 'external_model']"
          responsive-layout="scroll"
          row-hover
          striped-rows
          @row-contextmenu="onRowContextMenu"
        >
          <template #header>
            <div class="table-header">
              <h4 class="m-0">Маршруты</h4>
              <IconField>
                <InputIcon>
                  <i class="pi pi-search" />
                </InputIcon>
                <InputText v-model="filters.global.value" placeholder="Поиск..." />
              </IconField>
            </div>
          </template>

          <Column field="alias" header="Алиас" sortable style="min-width: 12rem" />
          <Column field="provider_code" header="Провайдер" sortable style="min-width: 12rem" />
          <Column field="external_model" header="Внешняя модель" sortable style="min-width: 16rem" />
          <Column field="is_enabled" header="Статус" sortable style="min-width: 10rem">
            <template #body="{ data }">
              <Tag :value="formatEnabled(data.is_enabled)" :severity="enabledSeverity(data.is_enabled)" />
            </template>
          </Column>
          <Column field="updated_at" header="Обновлено" sortable style="min-width: 12rem">
            <template #body="{ data }">
              {{ formatDateTime(data.updated_at) }}
            </template>
          </Column>
          <Column :exportable="false" style="min-width: 21rem">
            <template #body="{ data }">
              <div class="flex gap-2">
                <Button label="Проверить готовность" icon="pi pi-check-circle" outlined severity="secondary" :loading="readinessLoading && readinessRoute?.id === data.id" :disabled="readinessLoading" @click="checkReadiness(data)" />
                <Button icon="pi pi-pencil" rounded outlined severity="secondary" aria-label="Изменить" :disabled="!canWriteActiveTenant" @click="openEditDialog(data)" />
                <Button icon="pi pi-ellipsis-v" rounded outlined severity="secondary" aria-label="Действия" @click="openContextMenu($event, data)" />
              </div>
            </template>
          </Column>
        </DataTable>
        <ContextMenu ref="contextMenu" :model="routeContextMenuItems" />
      </div>
    </div>
  </div>

  <Dialog v-model:visible="readinessVisible" modal header="Готовность маршрута" class="admin-dialog" :style="{ width: '56rem', maxWidth: 'calc(100vw - 2rem)' }">
    <Message severity="info" :closable="false" class="mb-4">
      Проверяются только настройки. Доступность внешней модели и Tool Calling проверяются отдельным реальным вызовом.
    </Message>
    <dl class="summary-grid mb-4">
      <div class="summary-item"><dt>Алиас</dt><dd>{{ readinessRoute?.alias }}</dd></div>
      <div class="summary-item"><dt>Провайдер</dt><dd>{{ readiness?.provider_code ?? readinessRoute?.provider_code ?? '—' }}</dd></div>
    </dl>
    <Message v-if="readinessError" severity="error" :closable="false">{{ readinessError }}</Message>
    <Tag v-if="readiness" class="mb-4" :value="readinessLabels[readiness.status]" :severity="readiness.status === 'ready' ? 'success' : readiness.status === 'incomplete' ? 'warn' : 'danger'" />
    <DataTable :value="readinessChecks" :loading="readinessLoading" data-key="code">
      <Column header="Проверка"><template #body="{ data }">{{ checkLabels[data.code] ?? data.code }}</template></Column>
      <Column header="Результат">
        <template #body="{ data }">
          <Tag :value="data.status === 'ok' ? 'Готово' : data.status === 'error' ? 'Проблема' : 'Пропущено'" :severity="data.status === 'ok' ? 'success' : data.status === 'error' ? 'danger' : 'secondary'" />
        </template>
      </Column>
      <Column field="recommendation" header="Рекомендация" />
    </DataTable>
    <template #footer>
      <Button label="Закрыть" severity="secondary" text @click="readinessVisible = false" />
    </template>
  </Dialog>

  <Dialog v-model:visible="dialogVisible" modal header="Маршрут модели" class="admin-dialog">
    <form class="admin-form" @submit.prevent="submitRoute">
      <div class="field">
        <label for="routeAlias">Алиас</label>
        <InputText
          id="routeAlias"
          v-model="form.alias"
          aria-describedby="routeAliasHelp"
          placeholder="smart-default"
        />
        <p id="routeAliasHelp" class="field-help">
          Имя, которое используют клиенты в запросе к шлюзу. Его можно оставить стабильным,
          даже если внешняя модель потом поменяется.
        </p>
      </div>
      <div class="field">
        <label for="routeProvider">Провайдер</label>
        <Select
          input-id="routeProvider"
          v-model="form.provider_code"
          :options="providerOptions"
          option-label="label"
          option-value="value"
          editable
          filter
          aria-describedby="routeProviderHelp"
          placeholder="Код провайдера"
          @change="syncModelAfterProviderChange"
        />
        <p id="routeProviderHelp" class="field-help">
          Подключение из раздела «Провайдеры», через которое шлюз отправит запрос во внешний AI API.
        </p>
      </div>
      <div class="field">
        <div class="flex items-center justify-between">
          <label for="routeExternalModel">Внешняя модель</label>
          <Button
            v-if="modelListProvider"
            type="button"
            label="Обновить список"
            icon="pi pi-refresh"
            size="small"
            severity="secondary"
            text
            :disabled="modelsLoading"
            @click="modelRefresh++"
          />
        </div>
        <Select
          input-id="routeExternalModel"
          v-model="form.external_model"
          :options="modelOptions"
          option-label="label"
          option-value="value"
          editable
          filter
          reset-filter-on-hide
          :loading="modelsLoading"
          aria-describedby="routeExternalModelHelp"
          :placeholder="modelsLoading ? 'Загрузка моделей…' : hasModelCatalog ? 'Выберите модель' : 'Введите модель вручную'"
        >
          <template #option="{ option }">
            <div class="catalog-option">
              <div class="catalog-option-main">
                <span class="code-value">{{ option.value }}</span>
                <Tag v-if="option.deprecated" value="устаревает" severity="warn" />
              </div>
              <small v-if="option.note" class="catalog-option-note">{{ option.note }}</small>
            </div>
          </template>
        </Select>
        <p v-if="modelListProvider" id="routeExternalModelHelp" class="field-help">
          Список запрашивается с API-ключом этого подключения. Для генерации выберите модель
          с поддержкой Chat Completions. ID модели можно ввести вручную.
        </p>
        <p v-else id="routeExternalModelHelp" class="field-help">
          Выберите модель из списка или введите её точное имя у провайдера.
        </p>
      </div>
      <Message
        v-if="modelCatalogWarning"
        severity="warn"
        :closable="false"
      >
        {{ modelCatalogWarning }}
      </Message>
      <div class="field checkbox-field">
        <Checkbox v-model="form.is_enabled" input-id="routeEnabled" binary />
        <label for="routeEnabled">Включён</label>
      </div>
      <div class="flex justify-end gap-3">
        <Button type="button" label="Отмена" severity="secondary" text @click="dialogVisible = false" />
        <Button type="submit" label="Сохранить" icon="pi pi-save" :loading="saving" :disabled="!canSubmit" />
      </div>
    </form>
  </Dialog>

  <HelpDrawer v-model:visible="helpVisible" header="Справка: маршруты моделей">
    <section>
      <h5>Что это</h5>
      <p>
        Маршрут модели связывает короткое внутреннее имя с реальной моделью у провайдера.
        Это даёт возможность менять внешнюю модель без изменений в клиентских приложениях.
      </p>
    </section>

    <section>
      <h5>Как используется</h5>
      <p>
        Клиент отправляет в <span class="code-value">POST /api/v1/generate</span> поле
        <span class="code-value">model</span> с алиасом. Шлюз находит маршрут, выбирает
        провайдера и отправляет ему запрос с внешним именем модели.
      </p>
    </section>

    <section>
      <h5>Проверка готовности</h5>
      <p>Действие «Проверить готовность» проверяет маршрут, провайдера, авторизацию и timeout без вызова LLM. Для реального запроса откройте «Проверка генерации». Полный цикл Tool Calling проверяется скриптом scripts/smoke_llm.py.</p>
    </section>

    <section>
      <h5>Поля</h5>
      <dl class="help-list">
        <div>
          <dt>Алиас</dt>
          <dd>Имя для ваших клиентов, например <span class="code-value">smart-default</span>. Не привязывайте его к названию конкретной внешней модели.</dd>
        </div>
        <div>
          <dt>Провайдер</dt>
          <dd>Код уже созданного провайдера, например <span class="code-value">openai</span>.</dd>
        </div>
        <div>
          <dt>Внешняя модель</dt>
          <dd>Для OpenAI шлюз запрашивает список с ключом выбранного подключения. Совместимость модели с Chat Completions можно проверить в разделе «Проверка генерации».</dd>
        </div>
        <div>
          <dt>Включён</dt>
          <dd>Выключенный маршрут не используется при генерации.</dd>
        </div>
      </dl>
    </section>

    <section>
      <h5>Пример заполнения</h5>
      <pre class="preview-surface help-example">Алиас: smart-default
Провайдер: openai
Внешняя модель: ID из списка OpenAI
Включён: да</pre>
    </section>

    <section>
      <h5>Пример запроса клиента</h5>
      <pre class="preview-surface help-example">POST /api/v1/generate
{
  "model": "smart-default",
  "messages": [
    { "role": "user", "content": "Коротко объясни, что делает AI Gateway." }
  ],
  "options": {
    "temperature": 0.2,
    "max_tokens": 200
  }
}</pre>
    </section>
  </HelpDrawer>
</template>
