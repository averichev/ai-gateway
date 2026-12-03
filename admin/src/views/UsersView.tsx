import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Form, Input, Select, Tag } from 'antd'
import { useState } from 'react'
import { createUser, fetchUsers, formatDateTime, type AdminUserItem } from '../api'
import { useAuth } from '../auth'
import { FormDialog } from '../components/FormDialog'
import { emailRules, requiredText } from '../forms'
import { ApiError, EnabledTag, ListActions, Page } from '../components/Page'
import { field, RecordsTable } from '../components/RecordsTable'
import { formatGlobalRole, formatTenantRole } from '../display'

const column = field<AdminUserItem>
type UserForm = Parameters<typeof createUser>[0]

function CreateUserDialog({ onClose }: { onClose: () => void }) {
  const { tenants } = useAuth()
  const client = useQueryClient()
  const [form] = Form.useForm<UserForm>()
  const tenant = Form.useWatch('tenant_id', form)
  const create = useMutation({
    mutationFn: (values: UserForm) =>
      createUser({
        email: values.email.trim(),
        password: values.password,
        tenant_id: values.tenant_id,
        tenant_role: values.tenant_id ? values.tenant_role : undefined,
      }),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: ['users'] })
      onClose()
    },
  })
  return (
    <FormDialog<UserForm>
      title="Пользователь"
      okText="Создать"
      onClose={onClose}
      form={form}
      initialValues={{ tenant_id: tenants[0]?.id, tenant_role: 'viewer' }}
      saving={create.isPending}
      error={create.error}
      onSubmit={(values) => create.mutate(values)}
    >
      <Form.Item name="email" label="Почта" rules={emailRules}>
        <Input type="email" autoFocus autoComplete="off" />
      </Form.Item>
      <Form.Item name="password" label="Начальный пароль" rules={requiredText} extra="Минимум 12 символов.">
        <Input.Password autoComplete="new-password" />
      </Form.Item>
      <Form.Item name="tenant_id" label="Организация">
        <Select
          allowClear
          placeholder="Без доступа к организации"
          options={tenants.map((t) => ({ value: t.id, label: t.name }))}
        />
      </Form.Item>
      <Form.Item name="tenant_role" label="Роль в организации">
        <Select
          disabled={!tenant || create.isPending}
          options={['viewer', 'tenant_admin'].map((role) => ({ value: role, label: formatTenantRole(role) }))}
        />
      </Form.Item>
    </FormDialog>
  )
}

export default function UsersView() {
  const list = useQuery({ queryKey: ['users'], queryFn: fetchUsers })
  const [creating, setCreating] = useState(false)
  return (
    <Page
      title="Пользователи"
      description="Учётные записи и доступ к организациям"
      actions={
        <ListActions
          canCreate
          onCreate={() => setCreating(true)}
          onRefresh={list.refetch}
          refreshing={list.isFetching}
        />
      }
    >
      <ApiError error={list.error} fallback="Не удалось загрузить пользователей" />
      <RecordsTable
        rows={list.data}
        loading={list.isLoading}
        searchKeys={['email', 'global_role']}
        columns={[
          column('email', 'Почта'),
          column('global_role', 'Глобальная роль', (row) => (
            <Tag color={row.global_role === 'owner' ? 'success' : 'default'}>
              {formatGlobalRole(row.global_role)}
            </Tag>
          )),
          column('tenant_count', 'Организации'),
          column('is_enabled', 'Статус', (row) => <EnabledTag enabled={row.is_enabled} />),
          column('created_at', 'Создан', (row) => formatDateTime(row.created_at)),
        ]}
      />
      {creating && <CreateUserDialog onClose={() => setCreating(false)} />}
    </Page>
  )
}
