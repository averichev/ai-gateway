import { CheckCircleOutlined, EditOutlined, MoreOutlined } from '@ant-design/icons'
import { useQuery } from '@tanstack/react-query'
import { Button, Dropdown, Flex, type MenuProps } from 'antd'
import { useState } from 'react'
import { formatDateTime, type ModelRouteItem } from '../api'
import { canManageTenant, useTenant } from '../auth'
import { RouteHelp } from '../components/ConfigurationHelp'
import { ModelRouteDialog } from '../components/ModelRouteDialog'
import { ApiError, EnabledTag, ListActions, Page } from '../components/Page'
import { field, RecordsTable } from '../components/RecordsTable'
import { RouteReadinessDialog } from '../components/RouteReadinessDialog'
import { modelRoutes, providerList } from '../queries'

const column = field<ModelRouteItem>
type Dialog =
  { kind: 'edit'; route?: ModelRouteItem } | { kind: 'readiness'; route: ModelRouteItem } | { kind: 'help' }

export default function ModelRoutesView() {
  const tenant = useTenant()
  const writable = canManageTenant(tenant)
  const routes = useQuery(modelRoutes(tenant.id))
  const providers = useQuery(providerList(tenant.id))
  const [dialog, setDialog] = useState<Dialog | null>(null)
  const close = () => setDialog(null)

  function actions(route: ModelRouteItem): MenuProps['items'] {
    return [
      {
        key: 'check',
        label: 'Проверить готовность',
        icon: <CheckCircleOutlined aria-hidden="true" />,
        onClick: () => setDialog({ kind: 'readiness', route }),
      },
      {
        key: 'edit',
        label: 'Изменить',
        icon: <EditOutlined aria-hidden="true" />,
        disabled: !writable,
        onClick: () => setDialog({ kind: 'edit', route }),
      },
    ]
  }
  function refresh() {
    void routes.refetch()
    void providers.refetch()
  }
  return (
    <Page
      title="Маршруты моделей"
      description="Связь внутренних алиасов с внешними моделями"
      actions={
        <ListActions
          canCreate={writable && !providers.isLoading}
          onCreate={() => setDialog({ kind: 'edit' })}
          onHelp={() => setDialog({ kind: 'help' })}
          onRefresh={refresh}
          refreshing={routes.isFetching || providers.isFetching}
        />
      }
    >
      <ApiError error={routes.error ?? providers.error} fallback="Не удалось загрузить настройки маршрутов" />
      <RecordsTable
        rows={routes.data}
        loading={routes.isLoading}
        searchKeys={['alias', 'provider_code', 'external_model']}
        rowMenu={actions}
        columns={[
          column('alias', 'Алиас'),
          column('provider_code', 'Провайдер'),
          column('external_model', 'Внешняя модель'),
          column('is_enabled', 'Статус', (row) => <EnabledTag enabled={row.is_enabled} />),
          column('updated_at', 'Обновлено', (row) => formatDateTime(row.updated_at)),
          {
            key: 'actions',
            title: 'Действия',
            render: (_, route) => (
              <Flex gap={4}>
                <Button
                  size="small"
                  icon={<CheckCircleOutlined aria-hidden="true" />}
                  onClick={() => setDialog({ kind: 'readiness', route })}
                >
                  Проверить готовность
                </Button>
                <Button
                  type="text"
                  size="small"
                  aria-label="Изменить"
                  title="Изменить"
                  icon={<EditOutlined aria-hidden="true" />}
                  disabled={!writable}
                  onClick={() => setDialog({ kind: 'edit', route })}
                />
                <Dropdown menu={{ items: actions(route) }} trigger={['click']}>
                  <Button
                    type="text"
                    size="small"
                    aria-label="Действия"
                    title="Действия"
                    icon={<MoreOutlined aria-hidden="true" />}
                  />
                </Dropdown>
              </Flex>
            ),
          },
        ]}
      />
      {dialog?.kind === 'edit' && writable && (
        <ModelRouteDialog route={dialog.route} providers={providers.data ?? []} onClose={close} />
      )}
      {dialog?.kind === 'readiness' && <RouteReadinessDialog route={dialog.route} onClose={close} />}
      {dialog?.kind === 'help' && <RouteHelp onClose={close} />}
    </Page>
  )
}
