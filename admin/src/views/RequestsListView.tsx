import { EyeOutlined } from '@ant-design/icons'
import { useQuery } from '@tanstack/react-query'
import { Tag } from 'antd'
import { Link } from 'react-router'
import { fetchDiagnostics, fetchRequests, formatDateTime, type RequestListItem } from '../api'
import { useAuth, useTenant } from '../auth'
import { ApiError, ListActions, Page, RequestStatus } from '../components/Page'
import { field, RecordsTable } from '../components/RecordsTable'

const column = field<RequestListItem>

export default function RequestsListView() {
  const tenant = useTenant()
  const { user } = useAuth()
  const owner = user?.global_role === 'owner'
  const diagnostics = useQuery({ queryKey: ['diagnostics'], queryFn: ({signal}) => fetchDiagnostics(signal), enabled: owner })
  const exportLabel = {ok: 'Работает', pending: 'Ожидается отправка', error: 'Ошибка экспорта', disabled: 'Выключен'}
  const list = useQuery({ queryKey: ['requests', tenant.id], queryFn: () => fetchRequests(tenant.id) })
  return (
    <Page
      title="Запросы"
      description="Последние вызовы выбранной организации"
      actions={<ListActions onRefresh={() => { void list.refetch(); if (owner) void diagnostics.refetch() }} refreshing={list.isFetching} />}
    >
      {owner && diagnostics.data && <p>Экспорт OTLP <Tag color={diagnostics.data.status === 'error' ? 'red' : undefined}>{exportLabel[diagnostics.data.status]}</Tag></p>}
      {owner && <ApiError error={diagnostics.error} fallback="Не удалось проверить экспорт OTLP" />}
      <ApiError error={list.error} fallback="Не удалось загрузить журнал" />
      <RecordsTable
        rows={list.data}
        loading={list.isLoading}
        pageSizes={[15, 30, 50]}
        searchKeys={[
          'id',
          'model_alias',
          'gateway_client_name',
          'provider_code',
          'external_model',
          'status',
          'error_message',
        ]}
        columns={[
          column('created_at', 'Время', (row) => formatDateTime(row.created_at)),
          column('model_alias', 'Алиас'),
          column('gateway_client_name', 'Клиент', (row) => row.gateway_client_name ?? 'админ-панель'),
          column('provider_code', 'Провайдер'),
          column('external_model', 'Модель'),
          column('status', 'Статус', (row) => <RequestStatus status={row.status} />),
          column('latency_ms', 'Задержка, мс'),
          {
            key: 'tokens',
            title: 'Токены',
            render: (_, row) => (row.input_tokens ?? '—') + ' / ' + (row.output_tokens ?? '—'),
          },
          {
            key: 'details',
            title: '',
            render: (_, row) => (
              <Link to={'/requests/' + row.id} aria-label="Детали">
                <EyeOutlined aria-hidden="true" />
              </Link>
            ),
          },
        ]}
      />
    </Page>
  )
}
