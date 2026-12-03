import { fileURLToPath } from 'node:url'
import { defineConfig, loadEnv } from 'vite'
import react from '@vitejs/plugin-react'

export default defineConfig(({ mode }) => {
  const gatewayDir = fileURLToPath(new URL('..', import.meta.url))
  const { PORT, APP_PORT } = loadEnv(mode, gatewayDir, ['PORT', 'APP_PORT'])
  return {
    plugins: [react()],
    publicDir: '../assets',
    build: {
      rolldownOptions: {
        output: {
          codeSplitting: {
            groups: [
              {
                name: 'react-runtime',
                test: /[/\\]node_modules[/\\](react|react-dom|react-router|scheduler)[/\\]/,
              },
            ],
          },
        },
      },
    },
    server: {
      host: '0.0.0.0',
      port: 5173,
      proxy: {
        '/api': `http://127.0.0.1:${PORT ?? APP_PORT ?? 8080}`,
      },
    },
  }
})
