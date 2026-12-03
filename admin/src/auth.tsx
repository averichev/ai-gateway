import { useQuery, useQueryClient } from '@tanstack/react-query'
import { Button, Result, Spin } from 'antd'
import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from 'react'
import { useOutletContext } from 'react-router'
import {
  AUTH_TOKEN_KEY,
  fetchMe,
  formatApiError,
  isUnauthorized,
  persistAuthToken,
  readAuthToken,
  type AuthResponse,
  type CurrentUser,
  type TenantItem,
} from './api'
import { tenantList } from './queries'

const TENANT_KEY = 'ai-gateway.admin.tenant'
const sessionKey = ['session']

interface AuthState {
  user: CurrentUser | null
  tenants: TenantItem[]
  activeTenant: TenantItem | null
  setActiveTenant: (id: string) => void
  signIn: (response: AuthResponse) => void
  logout: () => void
}

const AuthContext = createContext<AuthState | null>(null)

export function AuthProvider({ children }: { children: ReactNode }) {
  const client = useQueryClient()
  const [hasToken, setHasToken] = useState(() => Boolean(readAuthToken()))
  const [preferredId, setActiveTenant] = useState(() => localStorage.getItem(TENANT_KEY))
  const session = useQuery({
    queryKey: sessionKey,
    queryFn: ({ signal }) => fetchMe(signal),
    enabled: hasToken,
    staleTime: Infinity,
  })
  const user = hasToken ? (session.data?.user ?? null) : null
  const list = useQuery({
    ...tenantList(user?.id),
    initialData: user ? session.data?.tenants : undefined,
    staleTime: Infinity,
  })
  const tenants = user ? (list.data ?? []) : []
  const activeTenant = tenants.find(({ id }) => id === preferredId) ?? tenants[0] ?? null
  const activeId = activeTenant?.id

  useEffect(() => {
    function syncSession(event: StorageEvent) {
      if (event.storageArea === localStorage && (event.key === AUTH_TOKEN_KEY || event.key === null)) {
        window.location.reload()
      }
    }
    window.addEventListener('storage', syncSession)
    return () => window.removeEventListener('storage', syncSession)
  }, [])

  useEffect(() => {
    if (!user) return
    if (activeId) localStorage.setItem(TENANT_KEY, activeId)
    else localStorage.removeItem(TENANT_KEY)
  }, [user, activeId])

  const logout = useCallback(() => {
    persistAuthToken(null)
    localStorage.removeItem(TENANT_KEY)
    setHasToken(false)
    setActiveTenant(null)
    client.clear()
  }, [client])

  useEffect(() => {
    if (hasToken && isUnauthorized(session.error)) logout()
  }, [hasToken, session.error, logout])

  function signIn(response: AuthResponse) {
    persistAuthToken(response.token)
    client.setQueryData(sessionKey, { ...response, token: '' })
    setHasToken(true)
  }

  if (hasToken && !user) {
    if (session.error && !isUnauthorized(session.error)) {
      return (
        <Result
          status="warning"
          title="Не удалось проверить сессию"
          subTitle={formatApiError(session.error, 'Шлюз недоступен')}
          extra={[
            <Button key="retry" onClick={() => void session.refetch()}>
              Повторить
            </Button>,
            <Button key="logout" onClick={logout}>
              Выйти
            </Button>,
          ]}
        />
      )
    }
    return (
      <div className="loading-screen">
        <Spin aria-label="Проверка сессии" />
      </div>
    )
  }

  return (
    <AuthContext.Provider value={{ user, tenants, activeTenant, setActiveTenant, signIn, logout }}>
      {children}
    </AuthContext.Provider>
  )
}

export function useAuth() {
  const auth = useContext(AuthContext)
  if (!auth) throw new Error('AuthProvider is required')
  return auth
}

export function useTenant() {
  return useOutletContext<TenantItem>()
}

export function canManageTenant(tenant: TenantItem) {
  return tenant.role === 'owner' || tenant.role === 'tenant_admin'
}
