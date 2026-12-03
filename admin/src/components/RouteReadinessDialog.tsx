import { useQuery } from '@tanstack/react-query'
import { Alert, Button, Descriptions, Flex, Modal, Table, Tag } from 'antd'
import { fetchRouteReadiness, type ModelRouteItem, type RouteReadiness } from '../api'
import { useTenant } from '../auth'
import { ApiError } from './Page'

const checkNames: Record<string, string> = {
  model_route: 'Маршрут существует',
  model_route_enabled: 'Маршрут включён',
  external_model: 'Внешнее имя модели',
  provider: 'Провайдер найден',
  provider_enabled: 'Провайдер включён',
  provider_adapter: 'Поддержка типа провайдера',
  provider_credentials: 'Авторизация провайдера',
  provider_parameters: 'Параметры подключения',
  provider_timeout: 'Таймаут',
}
const checks = {
  error: { order: 0, label: 'Проблема', color: 'error' },
  skipped: { order: 1, label: 'Пропущено', color: 'default' },
  ok: { order: 2, label: 'Готово', color: 'success' },
}
const status = {
  ready: { label: 'Настроен', color: 'success' },
  incomplete: { label: 'Настройка не завершена', color: 'warning' },
  unavailable: { label: 'Недоступен', color: 'error' },
}

export function RouteReadinessDialog({ route, onClose }: { route: ModelRouteItem; onClose: () => void }) {
  const tenant = useTenant()
  const result = useQuery({
    queryKey: ['readiness', tenant.id, route.alias],
    queryFn: () => fetchRouteReadiness(tenant.id, route.alias),
    gcTime: 0,
  })
  const data = result.data
  const ordered = [...(data?.checks ?? [])].sort((a, b) => checks[a.status].order - checks[b.status].order)
  return (
    <Modal
      open
      width={760}
      title="Готовность маршрута"
      onCancel={onClose}
      footer={<Button onClick={onClose}>Закрыть</Button>}
    >
      <Flex vertical gap={16}>
        <Alert
          type="info"
          showIcon
          title="Проверяются настройки шлюза. Доступность модели и Tool Calling проверяются отдельным реальным вызовом."
        />
        <Descriptions
          size="small"
          column={{ xs: 1, sm: 2 }}
          items={[
            { key: 'alias', label: 'Алиас', children: route.alias },
            { key: 'provider', label: 'Провайдер', children: data?.provider_code ?? route.provider_code },
          ]}
        />
        <ApiError error={result.error} fallback="Не удалось проверить готовность" />
        {data && (
          <div>
            <Tag color={status[data.status].color}>{status[data.status].label}</Tag>
          </div>
        )}
        <Table<RouteReadiness['checks'][number]>
          rowKey="code"
          size="small"
          dataSource={ordered}
          loading={result.isLoading}
          pagination={false}
          scroll={{ x: 460 }}
          columns={[
            { key: 'code', title: 'Проверка', render: (_, row) => checkNames[row.code] ?? row.code },
            {
              key: 'status',
              title: 'Результат',
              render: (_, row) => <Tag color={checks[row.status].color}>{checks[row.status].label}</Tag>,
            },
            { dataIndex: 'recommendation', title: 'Рекомендация' },
          ]}
        />
      </Flex>
    </Modal>
  )
}
