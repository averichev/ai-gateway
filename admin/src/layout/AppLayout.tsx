import {
  ApartmentOutlined,
  ApiOutlined,
  BankOutlined,
  DownloadOutlined,
  KeyOutlined,
  LogoutOutlined,
  MenuOutlined,
  MoonOutlined,
  ProfileOutlined,
  SendOutlined,
  SunOutlined,
  TeamOutlined,
  UserOutlined,
} from '@ant-design/icons'
import { Button, Drawer, Grid, Layout, Menu, Select, Spin, Tooltip, Typography, type MenuProps } from 'antd'
import { Suspense, useState, type ReactNode } from 'react'
import { Link, Outlet, useLocation, useNavigate } from 'react-router'
import { useAuth } from '../auth'
import { AppLogo } from '../components/AppLogo'

function navItem(path: string, label: string, icon: ReactNode) {
  return { key: path, icon, label: <Link to={path}>{label}</Link> }
}

export default function AppLayout({ dark, toggleTheme }: { dark: boolean; toggleTheme: () => void }) {
  const { user, tenants, activeTenant, setActiveTenant, logout } = useAuth()
  const [collapsed, setCollapsed] = useState(false)
  const [mobileOpen, setMobileOpen] = useState(false)
  const desktop = Grid.useBreakpoint().lg
  const { pathname } = useLocation()
  const navigate = useNavigate()
  const owner = user?.global_role === 'owner'
  const items: MenuProps['items'] = [
    {
      type: 'group',
      key: 'gateway',
      label: 'Шлюз',
      children: [
        navItem('/requests', 'Запросы', <ProfileOutlined aria-hidden="true" />),
        navItem('/generate-test', 'Проверка', <SendOutlined aria-hidden="true" />),
      ],
    },
    {
      type: 'group',
      key: 'config',
      label: 'Конфигурация',
      children: [
        navItem('/providers', 'Провайдеры', <ApiOutlined aria-hidden="true" />),
        navItem('/model-routes', 'Маршруты моделей', <ApartmentOutlined aria-hidden="true" />),
        navItem('/gateway-clients', 'Клиенты шлюза', <KeyOutlined aria-hidden="true" />),
        navItem('/tenants', 'Организации', <BankOutlined aria-hidden="true" />),
        ...(owner
          ? [
              navItem('/users', 'Пользователи', <TeamOutlined aria-hidden="true" />),
              navItem('/updates', 'Обновления', <DownloadOutlined aria-hidden="true" />),
            ]
          : []),
      ],
    },
  ]
  const menu = (
    <nav aria-label="Основная навигация">
      <Menu
        mode="inline"
        selectedKeys={['/' + pathname.split('/')[1]]}
        items={items}
        onClick={() => setMobileOpen(false)}
      />
    </nav>
  )

  function switchTenant(id: string) {
    setActiveTenant(id)
    if (pathname.startsWith('/requests/')) void navigate('/requests')
  }

  return (
    <Layout className="gateway-layout">
      <Layout.Header className="gateway-header">
        <Button
          type="text"
          icon={<MenuOutlined aria-hidden="true" />}
          aria-label="Меню"
          aria-expanded={desktop ? !collapsed : mobileOpen}
          onClick={() => (desktop ? setCollapsed(!collapsed) : setMobileOpen(!mobileOpen))}
        />
        <Link to="/" className="brand-link">
          <AppLogo dark={dark} compact />
        </Link>
        <div className="header-account">
          {tenants.length > 0 && (
            <Select
              className="tenant-select"
              aria-label="Активная организация"
              value={activeTenant?.id}
              onChange={switchTenant}
              options={tenants.map(({ id, name }) => ({ value: id, label: name }))}
            />
          )}
          <Typography.Text type="secondary" className="user-email" ellipsis title={user?.email}>
            <UserOutlined aria-hidden="true" /> {user?.email}
          </Typography.Text>
          <Tooltip title="Переключить тему">
            <Button
              type="text"
              icon={dark ? <MoonOutlined aria-hidden="true" /> : <SunOutlined aria-hidden="true" />}
              aria-label="Переключить тему"
              aria-pressed={dark}
              onClick={toggleTheme}
            />
          </Tooltip>
          <Tooltip title="Выйти">
            <Button
              type="text"
              icon={<LogoutOutlined aria-hidden="true" />}
              aria-label="Выйти"
              onClick={() => {
                logout()
                void navigate('/login', { replace: true })
              }}
            />
          </Tooltip>
        </div>
      </Layout.Header>
      <Layout>
        {desktop ? (
          <Layout.Sider
            theme="light"
            width={232}
            collapsedWidth={0}
            collapsed={collapsed}
            trigger={null}
            className="gateway-sidebar"
          >
            {menu}
          </Layout.Sider>
        ) : (
          <Drawer
            title="Меню"
            placement="left"
            size={264}
            open={mobileOpen}
            styles={{ body: { padding: 8 } }}
            onClose={() => setMobileOpen(false)}
          >
            {menu}
          </Drawer>
        )}
        <Layout.Content className="gateway-content">
          <Suspense
            fallback={
              <div className="loading-screen">
                <Spin aria-label="Загрузка страницы" />
              </div>
            }
          >
            <Outlet />
          </Suspense>
        </Layout.Content>
      </Layout>
    </Layout>
  )
}
