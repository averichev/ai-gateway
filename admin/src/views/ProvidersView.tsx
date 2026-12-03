import { EditOutlined, KeyOutlined } from '@ant-design/icons'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Alert, AutoComplete, Button, Checkbox, Flex, Form, Input, InputNumber, Tag } from 'antd'
import { useState } from 'react'
import { formatDateTime, saveProvider, saveProviderSecret, type ProviderItem } from '../api'
import { canManageTenant, useTenant } from '../auth'
import { ProviderHelp } from '../components/ConfigurationHelp'
import { FormDialog } from '../components/FormDialog'
import { requiredText, searchChoices } from '../forms'
import { ApiError, EnabledTag, ListActions, Page } from '../components/Page'
import { field, RecordsTable } from '../components/RecordsTable'
import { formatSecretConfigured } from '../display'
import {
  findProviderCatalogByCode,
  PROVIDER_CATALOG,
  supportedProviderCatalogItems,
} from '../providerCatalog'
import { providerList } from '../queries'

type ProviderFields = Parameters<typeof saveProvider>[1]
type Editor = { kind: 'provider'; item?: ProviderItem } | { kind: 'secret'; item: ProviderItem }
const column = field<ProviderItem>
const presets = PROVIDER_CATALOG.map((p) => ({
  value: p.code,
  label: p.status === 'supported' ? p.name : p.name + ' · ' + p.statusText,
  disabled: p.status !== 'supported',
}))

function ProviderDialog({ item, onClose }: { item?: ProviderItem; onClose: () => void }) {
  const tenant = useTenant()
  const client = useQueryClient()
  const [form] = Form.useForm<ProviderFields>()
  const preset = supportedProviderCatalogItems()[0]
  const selected = findProviderCatalogByCode(Form.useWatch('code', form) ?? '')
  const save = useMutation({
    mutationFn: (v: ProviderFields) =>
      saveProvider(tenant.id, {
        code: v.code.trim(),
        kind: v.kind.trim(),
        base_url: v.base_url.trim(),
        timeout_ms: v.timeout_ms,
        is_enabled: v.is_enabled,
        api_key: v.api_key?.trim() || undefined,
      }),
    onSuccess: () => {
      void client.invalidateQueries(providerList(tenant.id))
      onClose()
    },
  })
  function applyPreset(code: string) {
    const p = findProviderCatalogByCode(code)
    if (!item && p?.status === 'supported') form.setFieldsValue({ kind: p.kind, base_url: p.baseUrl })
  }
  return (
    <FormDialog<ProviderFields>
      title="Провайдер"
      onClose={onClose}
      form={form}
      initialValues={
        item ?? {
          code: preset.code,
          kind: preset.kind,
          base_url: preset.baseUrl,
          timeout_ms: 60000,
          is_enabled: true,
        }
      }
      saving={save.isPending}
      error={save.error}
      onSubmit={(values) => save.mutate(values)}
    >
      <Form.Item
        name="code"
        label="Провайдер"
        rules={requiredText}
        extra="Выберите готовое подключение или введите собственный код для совместимого прокси."
      >
        <AutoComplete
          options={presets}
          disabled={Boolean(item) || save.isPending}
          onChange={applyPreset}
          showSearch={searchChoices(presets)}
        />
      </Form.Item>
      <Form.Item name="kind" label="Тип" rules={requiredText} extra="Адаптер внешнего API.">
        <AutoComplete options={[{ value: 'openai-compatible' }]} />
      </Form.Item>
      {selected?.status === 'planned' && (
        <Alert
          type="warning"
          showIcon
          title={selected.name + ' требует отдельного адаптера. Он пока в разработке.'}
        />
      )}
      <Form.Item
        name="base_url"
        label="Базовый адрес"
        rules={requiredText}
        extra={
          <>
            Для адаптера <code>openai-compatible</code> укажите адрес API без <code>/chat/completions</code>.
          </>
        }
      >
        <Input placeholder="https://api.openai.com/v1" />
      </Form.Item>
      <Form.Item
        name="timeout_ms"
        label="Таймаут, мс"
        rules={[{ type: 'number', min: 1, required: true, message: 'Укажите положительный таймаут' }]}
      >
        <InputNumber min={1} precision={0} step={1000} />
      </Form.Item>
      <Form.Item name="is_enabled" valuePropName="checked">
        <Checkbox>Включён</Checkbox>
      </Form.Item>
      <Form.Item
        name="api_key"
        label="API-ключ"
        extra={item && 'Оставьте поле пустым, чтобы сохранить действующий ключ.'}
      >
        <Input.Password autoComplete="new-password" />
      </Form.Item>
    </FormDialog>
  )
}

function SecretDialog({ item, onClose }: { item: ProviderItem; onClose: () => void }) {
  const tenant = useTenant()
  const client = useQueryClient()
  const save = useMutation({
    mutationFn: ({ key }: { key: string }) => saveProviderSecret(tenant.id, item.id, key.trim()),
    onSuccess: () => {
      void client.invalidateQueries(providerList(tenant.id))
      onClose()
    },
  })
  return (
    <FormDialog<{ key: string }>
      title={'Ключ провайдера · ' + item.code}
      onClose={onClose}
      saving={save.isPending}
      error={save.error}
      onSubmit={(values) => save.mutate(values)}
    >
      <Form.Item
        name="key"
        label="API-ключ"
        rules={requiredText}
        extra="Новый ключ заменит сохранённый ключ провайдера."
      >
        <Input.Password autoComplete="new-password" autoFocus />
      </Form.Item>
    </FormDialog>
  )
}

export default function ProvidersView() {
  const tenant = useTenant()
  const writable = canManageTenant(tenant)
  const list = useQuery(providerList(tenant.id))
  const [help, setHelp] = useState(false)
  const [editor, setEditor] = useState<Editor | null>(null)
  return (
    <Page
      title="Провайдеры"
      description="Подключения к внешним AI API выбранной организации"
      actions={
        <ListActions
          canCreate={writable}
          onCreate={() => setEditor({ kind: 'provider' })}
          onHelp={() => setHelp(true)}
          onRefresh={list.refetch}
          refreshing={list.isFetching}
        />
      }
    >
      <ApiError error={list.error} fallback="Не удалось загрузить провайдеров" />
      <RecordsTable
        rows={list.data}
        loading={list.isLoading}
        searchKeys={['code', 'kind', 'base_url']}
        columns={[
          column('code', 'Код'),
          column('kind', 'Тип'),
          column('base_url', 'Базовый адрес'),
          column('api_key_configured', 'API-ключ', (row) => (
            <Tag color={row.api_key_configured ? 'success' : 'warning'}>
              {formatSecretConfigured(row.api_key_configured)}
            </Tag>
          )),
          column('timeout_ms', 'Таймаут, мс'),
          column('is_enabled', 'Статус', (row) => <EnabledTag enabled={row.is_enabled} />),
          column('updated_at', 'Обновлено', (row) => formatDateTime(row.updated_at)),
          {
            key: 'actions',
            title: 'Действия',
            render: (_, item) => (
              <Flex gap={4}>
                <Button
                  size="small"
                  type="text"
                  aria-label="Изменить"
                  title="Изменить"
                  icon={<EditOutlined aria-hidden="true" />}
                  disabled={!writable}
                  onClick={() => setEditor({ kind: 'provider', item })}
                />
                <Button
                  size="small"
                  type="text"
                  aria-label="API-ключ"
                  title="API-ключ"
                  icon={<KeyOutlined aria-hidden="true" />}
                  disabled={!writable}
                  onClick={() => setEditor({ kind: 'secret', item })}
                />
              </Flex>
            ),
          },
        ]}
      />
      {editor?.kind === 'provider' && writable && (
        <ProviderDialog item={editor.item} onClose={() => setEditor(null)} />
      )}
      {editor?.kind === 'secret' && writable && (
        <SecretDialog item={editor.item} onClose={() => setEditor(null)} />
      )}
      {help && <ProviderHelp onClose={() => setHelp(false)} />}
    </Page>
  )
}
