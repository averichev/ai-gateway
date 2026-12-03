import { CheckOutlined, DownloadOutlined, ReloadOutlined } from '@ant-design/icons'
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Alert, Button, Card, Descriptions, Flex, Modal, Progress, Spin, Typography } from 'antd'
import { useState } from 'react'
import {
  cancelUpdate,
  checkUpdate,
  fetchUpdateSummary,
  formatApiError,
  installUpdate,
  prepareUpdate,
  type UpdateStage,
  type UpdateSummary,
} from '../api'
import { ApiError, Page } from '../components/Page'

const labels: Record<UpdateStage, string> = {
  idle: 'Ожидает проверки',
  checking: 'Проверка выпуска',
  available: 'Доступен подписанный выпуск',
  downloading: 'Загрузка',
  verifying: 'Проверка файла',
  prepared: 'Готово к установке',
  stopping: 'Завершение запросов',
  switching: 'Замена файла',
  starting: 'Запуск шлюза',
  health_check: 'Проверка готовности',
  completed: 'Обновление установлено',
  rolling_back: 'Восстановление предыдущей версии',
  rolled_back: 'Предыдущая версия восстановлена',
  failed: 'Операция завершилась ошибкой',
}
function canCheck(status: UpdateSummary['status']) {
  return (
    !status.recovery_required &&
    ['idle', 'available', 'completed', 'rolled_back', 'failed'].includes(status.state)
  )
}

type Action =
  | { kind: 'check' }
  | { kind: 'prepare'; id: string; version: string }
  | { kind: 'install' | 'cancel'; id: string }

function perform(action: Action) {
  switch (action.kind) {
    case 'check':
      return checkUpdate()
    case 'prepare':
      return prepareUpdate(action.id, action.version)
    case 'install':
      return installUpdate(action.id)
    case 'cancel':
      return cancelUpdate(action.id)
  }
}

const queryKey = ['updates']

export default function UpdatesView() {
  const client = useQueryClient()
  const [confirmation, setConfirmation] = useState<{ id: string; version: string } | null>(null)
  const action = useMutation({
    mutationFn: perform,
    onMutate: () => client.cancelQueries({ queryKey }),
    onSettled: () => client.invalidateQueries({ queryKey }),
  })
  const query = useQuery({
    queryKey,
    queryFn: ({ signal }) => fetchUpdateSummary(signal),
    refetchInterval: ({ state }) => {
      if (action.isPending) return false
      if (state.error) return 1500
      if (!state.data || state.data.installation_mode === 'disabled') return false
      return canCheck(state.data.status) ? 10000 : 1500
    },
    refetchIntervalInBackground: true,
  })
  const summary = query.data
  const status = summary?.status
  const available = status?.available
  const id = status?.operation_id
  const disabled = action.isPending || query.isError || status?.recovery_required
  const enabled = summary && summary.installation_mode !== 'disabled'
  const attempted = action.variables?.kind === 'install' && action.variables.id === id
  // The durable operation can confirm an installation even when the restart interrupted the POST.
  const installObserved = attempted && status?.state !== 'prepared'
  const starting = attempted && action.isSuccess && status?.state === 'prepared'
  const confirming =
    confirmation &&
    status?.state === 'prepared' &&
    confirmation.id === id &&
    confirmation.version === available?.version
  const phase =
    status?.check_outcome === 'no_update' && status.state === 'idle'
      ? 'Новых подписанных выпусков нет'
      : status && labels[status.state]

  return (
    <Page
      title="Обновления шлюза"
      actions={
        enabled &&
        status && (
          <Button
            icon={<ReloadOutlined aria-hidden="true" />}
            type="primary"
            disabled={disabled || !canCheck(status)}
            onClick={() => action.mutate({ kind: 'check' })}
          >
            Проверить выпуск
          </Button>
        )
      }
    >
      {query.isError && (
        <Alert
          showIcon
          type="warning"
          title="Шлюз временно недоступен. Повторяем подключение."
          description={formatApiError(query.error, 'Не удалось получить состояние шлюза')}
        />
      )}
      {!installObserved && <ApiError error={action.error} fallback="Не удалось выполнить операцию" />}
      {query.isLoading && <Spin aria-label="Загрузка состояния" />}
      {summary && status && (
        <Card>
          <Flex vertical gap={20}>
            <Descriptions
              column={{ xs: 1, md: 3 }}
              items={[
                { key: 'current', label: 'Установленная версия', children: summary.current_version },
                { key: 'target', label: 'Платформа', children: summary.target },
                ...(available
                  ? [{ key: 'release', label: 'Выбранный выпуск', children: available.version }]
                  : []),
              ]}
            />
            {summary.installation_reason && (
              <Alert type="info" showIcon title={summary.installation_reason} />
            )}
            {enabled && (
              <>
                <Typography.Text strong aria-live="polite">
                  {starting ? 'Запуск установки' : phase}
                </Typography.Text>
                {(status.state === 'failed' || status.recovery_required) && (
                  <Alert
                    type="error"
                    showIcon
                    title={status.message}
                    description={status.recovery_required && 'Требуется восстановление на сервере.'}
                  />
                )}
                {available?.notes && <Typography.Paragraph>{available.notes}</Typography.Paragraph>}
                {status.state === 'downloading' && Boolean(status.total_bytes) && (
                  <Progress
                    aria-label="Загружено"
                    percent={Math.floor((status.downloaded_bytes * 100) / status.total_bytes!)}
                  />
                )}
                {summary.installation_supported && (
                  <Flex wrap gap={8}>
                    {status.state === 'available' && id && available && (
                      <Button
                        type="primary"
                        icon={<DownloadOutlined aria-hidden="true" />}
                        disabled={disabled}
                        onClick={() => action.mutate({ kind: 'prepare', id, version: available.version })}
                      >
                        Подготовить
                      </Button>
                    )}
                    {status.state === 'prepared' && id && !starting && (
                      <>
                        <Button
                          type="primary"
                          icon={<CheckOutlined aria-hidden="true" />}
                          disabled={disabled || !available}
                          onClick={() => available && setConfirmation({ id, version: available.version })}
                        >
                          Установить
                        </Button>
                        <Button disabled={disabled} onClick={() => action.mutate({ kind: 'cancel', id })}>
                          Отменить подготовку
                        </Button>
                      </>
                    )}
                  </Flex>
                )}
                {(status.state === 'completed' || status.state === 'rolled_back') && (
                  <Button onClick={() => window.location.reload()}>Перезагрузить интерфейс</Button>
                )}
              </>
            )}
          </Flex>
        </Card>
      )}
      {confirming && (
        <Modal
          open
          title="Установить обновление?"
          okText="Установить"
          cancelText="Отмена"
          okButtonProps={{ disabled }}
          onCancel={() => setConfirmation(null)}
          onOk={() => {
            setConfirmation(null)
            action.mutate({ kind: 'install', id: confirmation.id })
          }}
        >
          Шлюз завершит текущие запросы и перезапустится с версией {confirmation.version}.
        </Modal>
      )}
    </Page>
  )
}
