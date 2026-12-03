import { SendOutlined } from '@ant-design/icons'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import {
  Alert,
  AutoComplete,
  Button,
  Card,
  Col,
  Descriptions,
  Empty,
  Flex,
  Form,
  Input,
  InputNumber,
  Row,
  Spin,
  Tag,
} from 'antd'
import { useEffect } from 'react'
import { Link } from 'react-router'
import { generateText, type GenerateMessage, type GenerateRequest } from '../api'
import { canManageTenant, useTenant } from '../auth'
import { requiredText, searchChoices } from '../forms'
import { ApiError, Page } from '../components/Page'
import { finishReasonColor, formatFinishReason } from '../display'
import { modelRoutes } from '../queries'

interface TestForm {
  model: string
  system?: string
  prompt: string
  temperature?: number | null
  maxTokens?: number | null
}

export default function GenerateTestView() {
  const tenant = useTenant()
  const client = useQueryClient()
  const [form] = Form.useForm<TestForm>()
  const routes = useQuery(modelRoutes(tenant.id))
  const options = (routes.data ?? [])
    .filter((route) => route.is_enabled)
    .map((route) => ({
      value: route.alias,
      label: route.alias + ' · ' + route.provider_code + ' / ' + route.external_model,
    }))
  const defaultAlias = options[0]?.value
  useEffect(() => {
    if (defaultAlias && !form.isFieldTouched('model')) form.setFieldValue('model', defaultAlias)
  }, [defaultAlias, form])

  const generation = useMutation({
    mutationFn: async (values: TestForm) => {
      const messages: GenerateMessage[] = []
      if (values.system?.trim()) messages.push({ role: 'system', content: values.system.trim() })
      messages.push({ role: 'user', content: values.prompt.trim() })
      const options: GenerateRequest['options'] = {}
      if (values.temperature != null) options.temperature = values.temperature
      if (values.maxTokens != null) options.max_tokens = values.maxTokens
      const start = performance.now()
      const response = await generateText(tenant.id, {
        model: values.model.trim(),
        messages,
        options: Object.keys(options).length ? options : undefined,
      })
      return { response, latency: Math.round(performance.now() - start), limit: values.maxTokens }
    },
    onSettled: () => {
      void client.invalidateQueries({ queryKey: ['requests', tenant.id] })
    },
  })
  const result = generation.data
  const allowed = canManageTenant(tenant)
  return (
    <Page title="Проверка генерации">
      <Row gutter={[20, 20]}>
        <Col xs={24} xl={11}>
          <Card title="Запрос">
            <Flex vertical gap={16}>
              <Alert
                type="info"
                showIcon
                title="Отправка вызывает внешнюю модель и может расходовать платные токены."
                description={
                  <>
                    В разделе <Link to="/model-routes">«Маршруты моделей»</Link> можно проверить настройки
                    шлюза. Полный цикл Tool Calling проверяет скрипт <code>scripts/smoke_llm.py</code>.
                  </>
                }
              />
              <ApiError error={routes.error} fallback="Не удалось загрузить маршруты моделей" />
              {!allowed && (
                <Alert
                  type="info"
                  showIcon
                  title="Отправлять запросы могут администраторы организации и владелец."
                />
              )}
              <Form<TestForm>
                form={form}
                layout="vertical"
                disabled={generation.isPending || !allowed}
                initialValues={{ prompt: 'Скажи коротко: шлюз работает?' }}
                onFinish={(values) => generation.mutate(values)}
              >
                <Form.Item name="model" label="Алиас модели" rules={requiredText}>
                  <AutoComplete
                    options={options}
                    placeholder="Выберите или введите алиас"
                    showSearch={searchChoices(options)}
                  />
                </Form.Item>
                <Form.Item name="system" label="Системная инструкция">
                  <Input.TextArea autoSize={{ minRows: 2, maxRows: 10 }} />
                </Form.Item>
                <Form.Item name="prompt" label="Пользовательский запрос" rules={requiredText}>
                  <Input.TextArea autoSize={{ minRows: 4, maxRows: 16 }} />
                </Form.Item>
                <Row gutter={12}>
                  <Col xs={24} sm={12}>
                    <Form.Item name="temperature" label="Температура">
                      <InputNumber min={0} max={2} step={0.1} placeholder="По умолчанию" />
                    </Form.Item>
                  </Col>
                  <Col xs={24} sm={12}>
                    <Form.Item
                      name="maxTokens"
                      label="Максимум токенов ответа"
                      extra="Лимит может включать токены рассуждения."
                    >
                      <InputNumber min={1} precision={0} placeholder="Лимит провайдера" />
                    </Form.Item>
                  </Col>
                </Row>
                <Flex justify="end" gap={8}>
                  <Button onClick={() => generation.reset()}>Очистить</Button>
                  <Button
                    type="primary"
                    icon={<SendOutlined aria-hidden="true" />}
                    htmlType="submit"
                    loading={generation.isPending}
                  >
                    Отправить
                  </Button>
                </Flex>
              </Form>
            </Flex>
          </Card>
        </Col>
        <Col xs={24} xl={13}>
          <Card
            title="Ответ"
            extra={
              result && (
                <Tag color={finishReasonColor(result.response.finish_reason)}>
                  {formatFinishReason(result.response.finish_reason)}
                </Tag>
              )
            }
          >
            <ApiError error={generation.error} fallback="Запрос к шлюзу не удался" />
            {generation.isPending && (
              <div className="loading-screen">
                <Spin aria-label="Ожидание ответа" />
              </div>
            )}
            {generation.isIdle && <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="Нет ответа" />}
            {result && (
              <Flex vertical gap={16}>
                {result.response.finish_reason === 'length' && (
                  <Alert
                    showIcon
                    type="warning"
                    title="Ответ остановлен по лимиту токенов. Увеличьте «Максимум токенов ответа», если нужен полный текст."
                  />
                )}
                <pre className="preview">{result.response.output_text}</pre>
                <Descriptions
                  size="small"
                  column={{ xs: 1, lg: 2 }}
                  items={[
                    {
                      key: 'id',
                      label: 'ID запроса',
                      children: <Link to={'/requests/' + result.response.id}>{result.response.id}</Link>,
                      span: 'filled',
                    },
                    { key: 'provider', label: 'Провайдер', children: result.response.provider },
                    { key: 'model', label: 'Модель', children: result.response.model },
                    { key: 'latency', label: 'Задержка, мс', children: result.latency },
                    { key: 'limit', label: 'Лимит ответа', children: result.limit ?? '—' },
                    {
                      key: 'in',
                      label: 'Токены входа',
                      children: result.response.usage?.input_tokens ?? '—',
                    },
                    {
                      key: 'out',
                      label: 'Токены ответа',
                      children: result.response.usage?.output_tokens ?? '—',
                    },
                  ]}
                />
              </Flex>
            )}
          </Card>
        </Col>
      </Row>
    </Page>
  )
}
