import { CheckOutlined } from '@ant-design/icons'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Button, Flex, Form, Input, Tag } from 'antd'
import { useState } from 'react'
import { createTenant, formatDateTime, type TenantItem } from '../api'
import { canManageTenant, useAuth } from '../auth'
import { FormDialog } from '../components/FormDialog'
import { requiredText } from '../forms'
import { OpenAiBudgetDialog } from '../components/OpenAiBudgetDialog'
import { ApiError, ListActions, Page } from '../components/Page'
import { field, RecordsTable } from '../components/RecordsTable'
import { formatTenantRole } from '../display'
import { tenantList } from '../queries'

const column = field<TenantItem>
const roleColors = { owner: 'success', tenant_admin: 'processing', viewer: 'default' }
type TenantForm = Parameters<typeof createTenant>[0]

export default function TenantsView() {
  const { user, activeTenant, setActiveTenant } = useAuth()
  const client = useQueryClient()
  const options = tenantList(user?.id)
  const list = useQuery(options)
  const [creating, setCreating] = useState(false)
  const [budget, setBudget] = useState<TenantItem | null>(null)
  const create = useMutation({
    mutationFn: ({ name, slug }: TenantForm) =>
      createTenant({ name: name.trim(), slug: slug?.trim() || undefined }),
  })

  function selectCreated(tenant: TenantItem) {
    client.setQueryData(options.queryKey, (rows) => [
      ...(rows ?? []).filter((row) => row.id !== tenant.id),
      tenant,
    ])
    setActiveTenant(tenant.id)
    setCreating(false)
    void client.invalidateQueries({ queryKey: options.queryKey })
  }
  return (
    <Page
      title="Организации"
      description="Изолированные контуры шлюза и доступ к ним"
      actions={
        <ListActions
          canCreate={user?.global_role === 'owner'}
          onCreate={() => {
            create.reset()
            setCreating(true)
          }}
          onRefresh={list.refetch}
          refreshing={list.isFetching}
        />
      }
    >
      <ApiError error={list.error} fallback="Не удалось загрузить организации" />
      <RecordsTable
        rows={list.data}
        loading={list.isLoading}
        searchKeys={['name', 'slug', 'role']}
        columns={[
          column('name', 'Название'),
          column('slug', 'Короткое имя'),
          column('role', 'Роль', (row) => (
            <Tag color={roleColors[row.role]}>{formatTenantRole(row.role)}</Tag>
          )),
          column('updated_at', 'Обновлено', (row) => formatDateTime(row.updated_at)),
          {
            key: 'actions',
            title: 'Действия',
            render: (_, row) => (
              <Flex gap={8}>
                <Button
                  size="small"
                  disabled={row.id === activeTenant?.id}
                  onClick={() => setActiveTenant(row.id)}
                  icon={row.id === activeTenant?.id && <CheckOutlined aria-hidden="true" />}
                >
                  {row.id === activeTenant?.id ? 'Активна' : 'Выбрать'}
                </Button>
                {canManageTenant(row) && (
                  <Button size="small" onClick={() => setBudget(row)}>
                    Бюджет OpenAI
                  </Button>
                )}
              </Flex>
            ),
          },
        ]}
      />
      {creating && (
        <FormDialog<TenantForm>
          title="Организация"
          okText="Создать"
          onClose={() => setCreating(false)}
          saving={create.isPending}
          error={create.error}
          onSubmit={(values) => create.mutate(values, { onSuccess: selectCreated })}
        >
          <Form.Item name="name" label="Название" rules={requiredText}>
            <Input autoFocus />
          </Form.Item>
          <Form.Item name="slug" label="Короткое имя">
            <Input placeholder="Необязательно" />
          </Form.Item>
        </FormDialog>
      )}
      {budget && <OpenAiBudgetDialog key={budget.id} tenant={budget} onClose={() => setBudget(null)} />}
    </Page>
  )
}
