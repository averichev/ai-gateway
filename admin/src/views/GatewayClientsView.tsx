import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Alert, Button, Flex, Form, Input, Modal, Typography } from 'antd'
import { useState } from 'react'
import { createGatewayClient, fetchGatewayClients, formatDateTime, type GatewayClientItem } from '../api'
import { canManageTenant, useTenant } from '../auth'
import { FormDialog } from '../components/FormDialog'
import { requiredText } from '../forms'
import { ApiError, EnabledTag, ListActions, Page } from '../components/Page'
import { field, RecordsTable } from '../components/RecordsTable'

const column = field<GatewayClientItem>

export default function GatewayClientsView() {
  const tenant = useTenant()
  const client = useQueryClient()
  const key = ['gateway-clients', tenant.id]
  const list = useQuery({ queryKey: key, queryFn: () => fetchGatewayClients(tenant.id) })
  const [creating, setCreating] = useState(false)
  const [token, setToken] = useState('')
  const create = useMutation({
    mutationFn: ({ name }: { name: string }) => createGatewayClient(tenant.id, { name: name.trim() }),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: key })
    },
  })
  function closeToken() {
    setToken('')
    create.reset()
  }
  return (
    <Page
      title="Клиенты шлюза"
      description="Машинные токены выбранной организации"
      actions={
        <ListActions
          canCreate={canManageTenant(tenant)}
          onCreate={() => {
            create.reset()
            setCreating(true)
          }}
          onRefresh={list.refetch}
          refreshing={list.isFetching}
        />
      }
    >
      <ApiError error={list.error} fallback="Не удалось загрузить клиентов шлюза" />
      <RecordsTable
        rows={list.data}
        loading={list.isLoading}
        searchKeys={['name', 'token_prefix']}
        columns={[
          column('name', 'Название'),
          column('token_prefix', 'Префикс токена', (row) => <code>{row.token_prefix}…</code>),
          column('is_enabled', 'Статус', (row) => <EnabledTag enabled={row.is_enabled} />),
          column('last_used_at', 'Последнее использование', (row) => formatDateTime(row.last_used_at)),
          column('created_at', 'Создан', (row) => formatDateTime(row.created_at)),
        ]}
      />
      {creating && (
        <FormDialog<{ name: string }>
          title="Клиент шлюза"
          okText="Создать"
          onClose={() => setCreating(false)}
          saving={create.isPending}
          error={create.error}
          onSubmit={(values) =>
            create.mutate(values, {
              onSuccess: (created) => {
                setToken(created.token)
                setCreating(false)
              },
            })
          }
        >
          <Form.Item name="name" label="Название" rules={requiredText}>
            <Input autoFocus />
          </Form.Item>
        </FormDialog>
      )}
      {token && (
        <Modal
          open
          title="Токен клиента"
          onCancel={closeToken}
          footer={
            <Button type="primary" onClick={closeToken}>
              Закрыть
            </Button>
          }
        >
          <Flex vertical gap={16}>
            <Alert
              type="warning"
              showIcon
              title="Скопируйте токен. Он показывается один раз, в базе хранится только хэш."
            />
            <Typography.Paragraph copyable={{ text: token }} className="preview">
              {token}
            </Typography.Paragraph>
          </Flex>
        </Modal>
      )}
    </Page>
  )
}
