import { ReloadOutlined } from '@ant-design/icons'
import { skipToken, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Alert, AutoComplete, Button, Checkbox, Form, Input } from 'antd'
import {
  fetchProviderModels,
  formatApiError,
  saveModelRoute,
  type ModelRouteItem,
  type ProviderItem,
} from '../api'
import { useTenant } from '../auth'
import { formatModelOptionLabel, matchProviderCatalog, recommendedModelId } from '../providerCatalog'
import { modelRoutes } from '../queries'
import { FormDialog } from './FormDialog'
import { requiredText, searchChoices } from '../forms'

type RouteFields = Parameters<typeof saveModelRoute>[1]

function defaultModel(provider?: ProviderItem) {
  const catalog = matchProviderCatalog(provider)
  return catalog?.status === 'supported' ? recommendedModelId(catalog) : ''
}

export function ModelRouteDialog({
  route,
  providers,
  onClose,
}: {
  route?: ModelRouteItem
  providers: ProviderItem[]
  onClose: () => void
}) {
  const tenant = useTenant()
  const client = useQueryClient()
  const [form] = Form.useForm<RouteFields>()
  const code = Form.useWatch('provider_code', form)
  const selected = providers.find((p) => p.code === code)
  const catalog = matchProviderCatalog(selected)
  const remote = selected?.kind === 'openai-compatible' && !catalog?.models ? selected : undefined
  const models = useQuery({
    queryKey: ['provider-models', tenant.id, remote?.id],
    queryFn: remote ? ({ signal }) => fetchProviderModels(tenant.id, remote.id, signal) : skipToken,
    gcTime: 0,
  })
  const options = remote
    ? (models.data ?? []).map((id) => ({ value: id, label: id }))
    : (catalog?.models ?? []).map((model) => ({
        value: model.id,
        label: formatModelOptionLabel(model) + (model.deprecated ? ' · устаревает' : ''),
      }))
  const providerOptions = providers.map((p) => ({
    value: p.code,
    label: p.code + ' · ' + (matchProviderCatalog(p)?.name ?? p.kind),
  }))

  const save = useMutation({
    mutationFn: (v: RouteFields) =>
      saveModelRoute(tenant.id, {
        alias: v.alias.trim(),
        provider_code: v.provider_code.trim(),
        external_model: v.external_model.trim(),
        is_enabled: v.is_enabled,
      }),
    onSuccess: () => {
      void client.invalidateQueries(modelRoutes(tenant.id))
      onClose()
    },
  })
  return (
    <FormDialog<RouteFields>
      title="Маршрут модели"
      form={form}
      onClose={onClose}
      initialValues={
        route ?? {
          alias: 'smart-default',
          provider_code: providers[0]?.code ?? '',
          external_model: defaultModel(providers[0]),
          is_enabled: true,
        }
      }
      saving={save.isPending}
      error={save.error}
      onSubmit={(values) => save.mutate(values)}
    >
      <Form.Item
        name="alias"
        label="Алиас"
        rules={requiredText}
        extra="Клиент передаёт это имя в поле model при обращении к шлюзу."
      >
        <Input placeholder="smart-default" autoFocus />
      </Form.Item>
      <Form.Item
        name="provider_code"
        label="Провайдер"
        rules={requiredText}
        extra="Код подключения из раздела «Провайдеры»."
      >
        <AutoComplete
          options={providerOptions}
          placeholder="Код провайдера"
          showSearch={searchChoices(providerOptions)}
          onChange={(next) =>
            form.setFieldValue('external_model', defaultModel(providers.find((p) => p.code === next)))
          }
        />
      </Form.Item>
      <Form.Item
        name="external_model"
        label="Внешняя модель"
        rules={requiredText}
        extra={
          remote
            ? 'Список загружается с ключом подключения. Выберите модель с поддержкой Chat Completions или введите ID вручную.'
            : 'Выберите модель из списка или введите её точное имя у провайдера.'
        }
      >
        <AutoComplete
          options={options}
          placeholder={models.isFetching ? 'Загрузка моделей…' : 'Выберите или введите ID модели'}
          showSearch={searchChoices(options)}
        />
      </Form.Item>
      {remote && (
        <Button
          size="small"
          icon={<ReloadOutlined aria-hidden="true" />}
          loading={models.isFetching}
          onClick={() => void models.refetch()}
        >
          Обновить список
        </Button>
      )}
      {remote && models.isError && (
        <Alert
          type="warning"
          showIcon
          title={formatApiError(models.error, 'Не удалось загрузить список моделей')}
        />
      )}
      {remote && models.isSuccess && !options.length && (
        <Alert type="warning" showIcon title="Провайдер вернул пустой список моделей." />
      )}
      {catalog?.status === 'planned' && (
        <Alert type="warning" showIcon title={catalog.name + ' требует отдельного адаптера.'} />
      )}
      <Form.Item name="is_enabled" valuePropName="checked">
        <Checkbox>Включён</Checkbox>
      </Form.Item>
    </FormDialog>
  )
}
