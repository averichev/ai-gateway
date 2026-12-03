import { Drawer } from 'antd'
import { Link } from 'react-router'
import { PROVIDER_CATALOG, PROVIDER_CATALOG_LAST_REVIEWED } from '../providerCatalog'

export function ProviderHelp({ onClose }: { onClose: () => void }) {
  return (
    <Drawer open title="Справка по провайдерам" size={480} onClose={onClose}>
      <article className="help-content">
        <h3>Подключение к внешнему API</h3>
        <p>
          Провайдер хранит настройки подключения. Маршрут модели ссылается на него по коду. Клиенту шлюза
          достаточно передать алиас модели и свой токен.
        </p>
        <h3>Поля подключения</h3>
        <dl>
          <dt>Код</dt>
          <dd>
            Внутреннее имя подключения, например <code>openai</code>. Для своего прокси введите новый код.
          </dd>
          <dt>Тип</dt>
          <dd>
            Для OpenAI, DeepSeek и совместимых сервисов выберите <code>openai-compatible</code>.
          </dd>
          <dt>Базовый адрес</dt>
          <dd>
            Адаптер добавит путь <code>/chat/completions</code> к адресу API.
          </dd>
          <dt>API-ключ</dt>
          <dd>Укажите ключ внешнего сервиса. При редактировании пустое поле сохраняет действующий ключ.</dd>
        </dl>
        <h3>Справочник провайдеров</h3>
        <p>
          Дата сверки с документацией — {PROVIDER_CATALOG_LAST_REVIEWED}. Список моделей OpenAI шлюз
          запрашивает при настройке маршрута с ключом выбранного подключения.
        </p>
        <dl>
          {PROVIDER_CATALOG.map((p) => (
            <div key={p.code}>
              <dt>{p.name}</dt>
              <dd>
                <code>{p.code}</code> · {p.kind}. {p.statusText}.
              </dd>
            </div>
          ))}
        </dl>
        <h3>Пример подключения</h3>
        <pre className="preview">
          {['openai', 'openai-compatible', 'https://api.openai.com/v1', '60 000 мс'].join('\n')}
        </pre>
      </article>
    </Drawer>
  )
}

export function RouteHelp({ onClose }: { onClose: () => void }) {
  return (
    <Drawer open title="Справка по маршрутам моделей" size={480} onClose={onClose}>
      <article className="help-content">
        <h3>Как шлюз выбирает модель</h3>
        <p>
          Клиент передаёт алиас в поле <code>model</code>. Шлюз находит включённый маршрут, выбирает
          провайдера и подставляет внешнее имя модели. Алиас может оставаться прежним при замене модели.
        </p>
        <h3>Поля маршрута</h3>
        <dl>
          <dt>Алиас</dt>
          <dd>
            Имя модели в клиентских приложениях, например <code>smart-default</code>.
          </dd>
          <dt>Провайдер</dt>
          <dd>Код подключения из раздела «Провайдеры».</dd>
          <dt>Внешняя модель</dt>
          <dd>
            Выберите ID из списка или введите точное имя модели. Для OpenAI список зависит от ключа
            подключения.
          </dd>
          <dt>Включён</dt>
          <dd>Шлюз использует для генерации только включённые маршруты.</dd>
        </dl>
        <h3>Проверка готовности</h3>
        <p>
          Проверка сверяет настройки маршрута, адаптер, авторизацию и таймаут. Для реального вызова модели
          откройте <Link to="/generate-test">«Проверка генерации»</Link>. Полный цикл Tool Calling проверяет{' '}
          <code>scripts/smoke_llm.py</code>.
        </p>
        <h3>Пример запроса клиента</h3>
        <pre className="preview">
          {'POST /api/v1/generate\n' +
            JSON.stringify(
              {
                model: 'smart-default',
                messages: [{ role: 'user', content: 'Коротко объясни, что делает AI Gateway.' }],
                options: { temperature: 0.2, max_tokens: 200 },
              },
              null,
              2,
            )}
        </pre>
      </article>
    </Drawer>
  )
}
