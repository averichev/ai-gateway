import { LoginOutlined } from '@ant-design/icons'
import { useMutation, useQuery } from '@tanstack/react-query'
import { Button, Card, Form, Input, Spin, Typography } from 'antd'
import { Navigate, useSearchParams } from 'react-router'
import { bootstrapRegister, fetchBootstrapStatus, login } from '../api'
import { useAuth } from '../auth'
import { AppLogo } from '../components/AppLogo'
import { emailRules, requiredText } from '../forms'
import { ApiError } from '../components/Page'

function destination(value: string | null) {
  if (value?.startsWith('/')) {
    try {
      const url = new URL(value, window.location.origin)
      if (
        url.origin === window.location.origin &&
        !url.pathname.startsWith('//') &&
        url.pathname !== '/login'
      ) {
        return url.pathname + url.search + url.hash
      }
    } catch {
      /* Invalid redirect parameters fall back to the request log. */
    }
  }
  return '/requests'
}

interface Credentials {
  email: string
  password: string
  tenantName?: string
}

export default function LoginView({ dark }: { dark: boolean }) {
  const { user, signIn } = useAuth()
  const [params] = useSearchParams()
  const bootstrap = useQuery({ queryKey: ['bootstrap'], queryFn: fetchBootstrapStatus, enabled: !user })
  const setup = bootstrap.data?.has_users === false
  const auth = useMutation({
    mutationFn: ({ email, password, tenantName }: Credentials) =>
      setup
        ? bootstrapRegister({ email: email.trim(), password, tenant_name: tenantName?.trim() })
        : login({ email: email.trim(), password }),
    onSuccess: signIn,
  })

  if (user) return <Navigate to={destination(params.get('redirect'))} replace />
  return (
    <main className="login-page">
      <Card className="login-card">
        <AppLogo dark={dark} />
        {bootstrap.isPending ? (
          <div className="loading-screen">
            <Spin aria-label="Загрузка" />
          </div>
        ) : bootstrap.isError ? (
          <>
            <ApiError error={bootstrap.error} fallback="Не удалось проверить состояние шлюза" />
            <Button onClick={() => void bootstrap.refetch()}>Повторить</Button>
          </>
        ) : (
          <>
            <Typography.Title level={1}>{setup ? 'Первичная регистрация' : 'Вход'}</Typography.Title>
            <Typography.Paragraph type="secondary">
              {setup ? 'Первый пользователь станет владельцем шлюза.' : 'Войдите с учётной записью шлюза.'}
            </Typography.Paragraph>
            <Form<Credentials>
              layout="vertical"
              initialValues={{ tenantName: 'Основная организация' }}
              disabled={auth.isPending}
              onFinish={(values) => auth.mutate(values)}
            >
              <ApiError error={auth.error} fallback="Авторизация не удалась" />
              <Form.Item name="email" label="Почта" rules={emailRules}>
                <Input type="email" autoComplete="username" autoFocus />
              </Form.Item>
              <Form.Item
                name="password"
                label="Пароль"
                rules={requiredText}
                extra={setup && 'Минимум 12 символов.'}
              >
                <Input.Password autoComplete={setup ? 'new-password' : 'current-password'} />
              </Form.Item>
              {setup && (
                <Form.Item name="tenantName" label="Первая организация">
                  <Input />
                </Form.Item>
              )}
              <Button
                type="primary"
                htmlType="submit"
                block
                icon={<LoginOutlined aria-hidden="true" />}
                loading={auth.isPending}
              >
                {setup ? 'Создать владельца' : 'Войти'}
              </Button>
            </Form>
          </>
        )}
      </Card>
    </main>
  )
}
