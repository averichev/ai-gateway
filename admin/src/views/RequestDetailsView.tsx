import { ArrowLeftOutlined } from '@ant-design/icons'
import { useQuery } from '@tanstack/react-query'
import { Card, Col, Descriptions, Row, Spin, Alert } from 'antd'
import { Link, useParams } from 'react-router'
import { fetchRequestDetails, formatDateTime } from '../api'
import { useTenant } from '../auth'
import { ApiError, ListActions, Page, RequestStatus } from '../components/Page'

export default function RequestDetailsView() {
  const { id = '' } = useParams()
  const tenant = useTenant()
  const query = useQuery({
    queryKey: ['request', tenant.id, id],
    queryFn: () => fetchRequestDetails(tenant.id, id),
  })
  const item = query.data
  return (
    <Page
      title="Детали запроса"
      description={id}
      actions={<ListActions onRefresh={query.refetch} refreshing={query.isFetching} />}
    >
      <Link to="/requests">
        <ArrowLeftOutlined aria-hidden="true" /> К списку
      </Link>
      <ApiError error={query.error} fallback="Не удалось загрузить детали запроса" />
      {query.isLoading && <Spin aria-label="Загрузка запроса" />}
      {item && (
        <>
          <Card>
            <Descriptions
              title={<RequestStatus status={item.status} />}
              column={{ xs: 1, md: 2, xl: 3 }}
              items={[
                { key: 'time', label: 'Время', children: formatDateTime(item.created_at) },
                { key: 'alias', label: 'Алиас', children: item.model_alias },
                { key: 'provider', label: 'Провайдер', children: item.provider_code ?? '—' },
                { key: 'client', label: 'Клиент', children: item.gateway_client_name ?? 'админ-панель' },
                { key: 'model', label: 'Модель', children: item.external_model ?? '—' },
                { key: 'latency', label: 'Задержка, мс', children: item.latency_ms ?? '—' },
                { key: 'input', label: 'Входные токены', children: item.input_tokens ?? '—' },
                { key: 'output', label: 'Выходные токены', children: item.output_tokens ?? '—' },
              ]}
            />
          </Card>
          {item.error_message && <Alert showIcon type="error" title={item.error_message} />}
          <Row gutter={[16, 16]}>
            <Col xs={24} lg={12}>
              <Card title="Текст запроса">
                <pre className="preview">{item.prompt_preview ?? 'Нет данных'}</pre>
              </Card>
            </Col>
            <Col xs={24} lg={12}>
              <Card title="Текст ответа">
                <pre className="preview">{item.response_preview ?? 'Нет данных'}</pre>
              </Card>
            </Col>
          </Row>
        </>
      )}
    </Page>
  )
}
