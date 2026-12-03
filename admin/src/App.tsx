import { App as AntApp, ConfigProvider, Empty, Spin, theme } from 'antd'
import ruRU from 'antd/locale/ru_RU'
import { lazy, Suspense, useState } from 'react'
import { Navigate, Outlet, Route, Routes, useLocation } from 'react-router'
import { AuthProvider, useAuth } from './auth'

const AppLayout = lazy(() => import('./layout/AppLayout'))
const LoginView = lazy(() => import('./views/LoginView'))
const Requests = lazy(() => import('./views/RequestsListView'))
const RequestDetails = lazy(() => import('./views/RequestDetailsView'))
const GenerateTest = lazy(() => import('./views/GenerateTestView'))
const Providers = lazy(() => import('./views/ProvidersView'))
const ModelRoutes = lazy(() => import('./views/ModelRoutesView'))
const GatewayClients = lazy(() => import('./views/GatewayClientsView'))
const Tenants = lazy(() => import('./views/TenantsView'))
const Users = lazy(() => import('./views/UsersView'))
const Updates = lazy(() => import('./views/UpdatesView'))

function TenantPages() {
  const { activeTenant } = useAuth()
  if (!activeTenant) return <Empty description="Нет доступных организаций" />
  // Switching organization also discards open forms, one-time tokens and generation output.
  return <Outlet key={activeTenant.id} context={activeTenant} />
}

function ProtectedLayout(props: { dark: boolean; toggleTheme: () => void }) {
  const { user } = useAuth()
  const { pathname, search, hash } = useLocation()
  if (!user) {
    const redirect = encodeURIComponent(pathname + search + hash)
    return <Navigate to={'/login?redirect=' + redirect} replace />
  }
  return <AppLayout {...props} />
}

function OwnerPages() {
  const { user } = useAuth()
  return user?.global_role === 'owner' ? <Outlet /> : <Navigate to="/requests" replace />
}

export default function App() {
  const [dark, setDark] = useState(() => localStorage.getItem('ai-gateway.admin.theme') === 'dark')
  function toggleTheme() {
    localStorage.setItem('ai-gateway.admin.theme', dark ? 'light' : 'dark')
    setDark(!dark)
  }
  return (
    <ConfigProvider
      locale={ruRU}
      theme={{
        algorithm: dark ? theme.darkAlgorithm : theme.defaultAlgorithm,
        token: {
          colorPrimary: dark ? '#53c9a6' : '#007a61',
          borderRadius: 8,
          fontFamily: '"Instrument Sans", -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif',
        },
        components: { Layout: { headerHeight: 60 }, Menu: { activeBarBorderWidth: 0 } },
      }}
    >
      <AntApp>
        <AuthProvider>
          <Suspense
            fallback={
              <div className="loading-screen">
                <Spin aria-label="Загрузка" />
              </div>
            }
          >
            <Routes>
              <Route path="/login" element={<LoginView dark={dark} />} />
              <Route element={<ProtectedLayout dark={dark} toggleTheme={toggleTheme} />}>
                <Route index element={<Navigate to="/requests" replace />} />
                <Route element={<TenantPages />}>
                  <Route path="requests" element={<Requests />} />
                  <Route path="requests/:id" element={<RequestDetails />} />
                  <Route path="generate-test" element={<GenerateTest />} />
                  <Route path="providers" element={<Providers />} />
                  <Route path="model-routes" element={<ModelRoutes />} />
                  <Route path="gateway-clients" element={<GatewayClients />} />
                </Route>
                <Route path="tenants" element={<Tenants />} />
                <Route element={<OwnerPages />}>
                  <Route path="users" element={<Users />} />
                  <Route path="updates" element={<Updates />} />
                </Route>
                <Route path="*" element={<Navigate to="/requests" replace />} />
              </Route>
            </Routes>
          </Suspense>
        </AuthProvider>
      </AntApp>
    </ConfigProvider>
  )
}
