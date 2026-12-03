import { PlusOutlined, QuestionCircleOutlined, ReloadOutlined } from '@ant-design/icons'
import { Alert, Button, Flex, Tag, Typography } from 'antd'
import type { ReactNode } from 'react'
import { formatApiError } from '../api'
import { colorForStatus, formatEnabled, formatRequestStatus } from '../display'

export function Page({
  title,
  description,
  actions,
  children,
}: {
  title: string
  description?: string
  actions?: ReactNode
  children: ReactNode
}) {
  return (
    <section className="page">
      <header className="page-heading">
        <div>
          <Typography.Title level={1}>{title}</Typography.Title>
          {description && <Typography.Text type="secondary">{description}</Typography.Text>}
        </div>
        {actions && (
          <Flex wrap gap={8}>
            {actions}
          </Flex>
        )}
      </header>
      {children}
    </section>
  )
}

export function ListActions({
  onCreate,
  canCreate,
  onRefresh,
  refreshing,
  onHelp,
}: {
  onCreate?: () => void
  canCreate?: boolean
  onRefresh: () => void
  refreshing: boolean
  onHelp?: () => void
}) {
  return (
    <>
      {onHelp && (
        <Button icon={<QuestionCircleOutlined aria-hidden="true" />} onClick={onHelp}>
          Справка
        </Button>
      )}
      <Button icon={<ReloadOutlined aria-hidden="true" />} loading={refreshing} onClick={() => onRefresh()}>
        Обновить
      </Button>
      {onCreate && (
        <Button
          type="primary"
          icon={<PlusOutlined aria-hidden="true" />}
          disabled={!canCreate}
          onClick={onCreate}
        >
          Создать
        </Button>
      )}
    </>
  )
}

export function ApiError({ error, fallback }: { error: unknown; fallback: string }) {
  return error ? <Alert showIcon type="error" title={formatApiError(error, fallback)} /> : null
}

export function EnabledTag({ enabled }: { enabled: boolean }) {
  return <Tag color={enabled ? 'success' : 'error'}>{formatEnabled(enabled)}</Tag>
}

export function RequestStatus({ status }: { status: string }) {
  return <Tag color={colorForStatus(status)}>{formatRequestStatus(status)}</Tag>
}
