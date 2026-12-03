import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Button, Form, Input, Modal, Spin, Typography } from 'antd'
import { fetchBudgetProject, saveBudgetProject, type TenantItem } from '../api'
import { FormDialog } from './FormDialog'
import { ApiError } from './Page'

interface BudgetFields {
  project: string
  adminKey?: string
}
interface BudgetProps {
  tenant: TenantItem
  onClose: () => void
}

export function OpenAiBudgetDialog({ tenant, onClose }: BudgetProps) {
  const project = useQuery({
    queryKey: ['budget-project', tenant.id],
    queryFn: () => fetchBudgetProject(tenant.id),
    gcTime: 0,
  })
  const title = 'Бюджет OpenAI · ' + tenant.name
  if (!project.isSuccess) {
    return (
      <Modal open title={title} onCancel={onClose} footer={null}>
        {project.isLoading && <Spin aria-label="Загрузка проекта" />}
        <ApiError error={project.error} fallback="Не удалось прочитать привязку проекта" />
        {project.isError && <Button onClick={() => void project.refetch()}>Повторить</Button>}
      </Modal>
    )
  }
  return <BudgetForm title={title} tenant={tenant} saved={project.data} onClose={onClose} />
}

function BudgetForm({
  title,
  tenant,
  saved,
  onClose,
}: BudgetProps & { title: string; saved: string | null }) {
  const client = useQueryClient()
  const [form] = Form.useForm<BudgetFields>()
  const project = (Form.useWatch('project', form) ?? saved ?? '').trim()
  const key = (Form.useWatch('adminKey', form) ?? '').trim()
  const changed = saved ? project !== saved || Boolean(key) : Boolean(project && key)
  const save = useMutation({
    mutationFn: (values: BudgetFields) =>
      saveBudgetProject(tenant.id, values.project.trim() || null, values.adminKey?.trim() || undefined),
    onSuccess: (_, values) => {
      client.setQueryData(['budget-project', tenant.id], values.project.trim() || null)
      onClose()
    },
  })
  return (
    <FormDialog<BudgetFields>
      title={title}
      form={form}
      onClose={onClose}
      initialValues={{ project: saved ?? '' }}
      okText={saved && !project ? 'Отключить' : 'Сохранить'}
      disabled={!changed}
      saving={save.isPending}
      error={save.error}
      onSubmit={(values) => save.mutate(values)}
    >
      <Typography.Paragraph>
        Фактум показывает остаток месячного бюджета этого проекта. Лимит задаётся в панели OpenAI.
      </Typography.Paragraph>
      <Form.Item
        label="ID проекта OpenAI"
        name="project"
        extra={saved && 'Чтобы отключить индикатор, очистите ID проекта и сохраните изменения.'}
      >
        <Input placeholder="proj_…" />
      </Form.Item>
      <Form.Item name="adminKey" label="OpenAI Admin API key">
        <Input.Password
          disabled={!project || save.isPending}
          autoComplete="new-password"
          placeholder={saved ? 'Введите для замены сохранённого ключа' : undefined}
        />
      </Form.Item>
    </FormDialog>
  )
}
