# AI Gateway

`ai-gateway` - внутренний HTTP gateway для LLM-вызовов. Его задача - дать приложениям один стабильный URL и один внутренний контракт, а детали внешних AI-провайдеров оставить внутри gateway.

Клиентское приложение отправляет запрос в gateway по alias модели, например `smart-default`, и передаёт `Authorization: Bearer <gateway-client-token>`. Gateway определяет tenant по hash machine token, находит tenant-local route/provider, расшифровывает provider secret и возвращает нормализованный ответ.

Помимо общего контракта генерации шлюз предоставляет потоковый HTTP Responses для маршрутов с нативной поддержкой Responses API.

### Потоковый Responses API

- `GET /v1/responses/routes/{alias}` возвращает внешний идентификатор модели, признак бесплатного маршрута и возможности модели. Все запросы требуют машинный токен клиента.
- `POST /v1/responses/quote` принимает тот же JSON, что и исполнение. Используйте `stream: true`, полную текстовую историю и определения локальных инструментов. Расчёт связывает маршрут, тело запроса, тариф и клиента. Для совместимого сервера с собственным URL задайте в тарифе `input_counting: responses` и настройте поддержку `/responses/input_tokens`.
- `POST /v1/responses` с заголовками `X-Gateway-Operation` (UUID) и `X-Gateway-Quote` (binding) передаёт события SSE по мере поступления, включая исходные идентификаторы инструментов и результаты. Повтор UUID возвращает HTTP 409. Существующие клиенты могут по-прежнему отправлять запрос без обоих заголовков.
- `GET /api/v1/generate/operations/{uuid}` возвращает статус и `charged_micro`. После разрыва клиентского соединения шлюз продолжает читать поток до завершения. Состояние `indeterminate` означает, что фактическая стоимость требует сверки.

### Публичное резюме модели

Клиенту нужны адрес шлюза, машинный токен и алиас. После переназначения алиаса следующий запрос увидит текущую модель организации. GET проверяет маршрут и ключ локально, не вызывает провайдера и не создаёт операцию. Ответ имеет заголовок `Cache-Control: private, no-store`.

```sh
curl -sS -H 'Authorization: Bearer <gateway-client-token>' \
  https://gateway.example/v1/responses/routes/smart-default
```

Для подтверждённого маршрута ответ выглядит так.

```json
{"model":"gpt-5.5","free":false,"capabilities":{"reasoning_summary":true}}
```

У стороннего прокси с таким же именем модели поддержка может быть неизвестна.

```json
{"model":"gpt-5.5","free":false,"capabilities":{"reasoning_summary":false}}
```

1. Добавляйте `reasoning.summary` со значением `"auto"` только при явном `true` и разрешении для текущего ответа. Например, для сравнения открытых цен пояснение может быть полезно, а для внутренних документов его можно отключить. При `false`, отсутствии объекта или поля в старом шлюзе оставьте автоматический запрос выключенным. Ошибка GET требует отдельной обработки.
2. Для оценки отправьте в `POST /v1/responses/quote` тело будущей генерации. В поле `model` оставьте алиас. Шлюз сам не добавляет резюме и не меняет `effort`.

```json
{
  "model": "smart-default",
  "stream": true,
  "input": [{"role":"user","content":"Партия А стоит 100 тысяч, доставка 20. Партия Б стоит 115 тысяч, доставка 3. Что дешевле?"}],
  "max_output_tokens": 4096,
  "reasoning": {"summary":"auto"}
}
```

3. Только при точном отказе в резюме на этапе оценки клиент может **до резерва** один раз убрать только `summary` и получить новую оценку с прежними `effort`, лимитами и остальными полями. Проверяйте HTTP 400 и оба машинных поля ошибки. Текст сообщения не используется для принятия решения.

```json
{"request_id":"req_example","error":{"code":"unsupported_parameter","param":"reasoning.summary","message":"Маршрут не поддерживает публичное резюме модели."}}
```

4. После успешной оценки и резерва отправьте то же тело в `POST /v1/responses` с UUID и полученным `binding`. При `409 quote_changed` и `X-Gateway-Dispatch: not-started` генерация не началась. Освободите прежний резерв и перечитайте маршрут перед новой оценкой. При `operation_exists`, обрыве или неясном результате сверьте квитанцию по UUID. Повторять генерацию автоматически нельзя.
5. Показывайте ответ по мере поступления дельт. Для резюме читайте только `response.output` события `response.completed`. В порядке следования элементов `type: "reasoning"` берите из массива `summary` только `text` частей `type: "summary_text"`. Пустое или отсутствующее резюме допустимо. Отдельные дельты резюме, скрытые поля, теги `<think>`, аргументы и результаты инструментов для этого не подходят.

Нативный SSE предназначен для доверенного клиента и может содержать служебные данные. Шлюз передаёт байты без фильтрации. В квитанцию, историю, preview и диагностику содержимое потока не записывается. Стоимость определяется по итоговому `usage`.

#### Как определяется поддержка

Адаптер сверяет фактический URL с `https://api.openai.com/v1` и проверяет точный внешний ID. `true` означает поддержку при стандартном режиме рассуждения. Доступ конкретного аккаунта и [верификацию организации OpenAI](https://developers.openai.com/api/docs/guides/reasoning#reasoning-summaries) локальная проверка не подтверждает. Для неизвестных прокси явные параметры клиента передаются как прежде.

`free` описывает тариф шлюза. Для стороннего адреса доступность нативного маршрута по-прежнему требует `input_counting: "responses"`. Сам счётчик поддержку резюме не подтверждает. Тариф с подсчётом входа вызывает счётчик при оценке и повторно перед исполнением. У модели без встроенных ставок, в том числе у фиксированной версии, автоматическая цена может быть неизвестна (`ceiling_micro: null`). Для расчёта задайте [собственный тариф](docs/rest-api.md#генерация-с-резервом-бюджета).

Чтобы подтвердить новую модель, сверьте документацию по `auto`, стандартному режиму, потоковой передаче и финальному снимку. Добавьте точный ID и документированные версии в `reasoning_summary` в [адаптере](src/providers/openai_compatible.rs), обновите [тесты](tests/tool_calling/summary/metadata.rs) и [список источников](docs/reasoning-summary-report.md). Изменять клиентов и заводить флажки для маршрутов не требуется. Обычный список моделей не содержит универсального признака поддержки.

## Зачем нужен

- не размазывать API keys и provider-specific настройки по приложениям;
- изолировать tenants: provider keys, model routes, machine tokens и request history;
- переключать реальные модели через alias без изменений в клиентах;
- хранить историю LLM-вызовов в одном месте;
- иметь базовый admin UI для наблюдения, проверки маршрутов и диагностики;
- постепенно добавлять новых providers через адаптеры, не ломая клиентский контракт.

## Как работает

Базовый поток:

1. Клиент вызывает `POST /api/v1/generate`.
2. В запросе указывает внутренний `model` alias.
3. Gateway ищет alias в `model_routes`.
4. Gateway определяет tenant по hash machine token.
5. Через tenant-local `provider_code` получает provider-конфиг из `providers`.
6. По `provider.kind` выбирает adapter.
7. Gateway расшифровывает provider secret из `provider_secrets`.
8. Adapter вызывает внешний AI API.
9. Gateway сохраняет tenant/client-scoped запись в `requests`.
10. Клиент получает нормализованный response.

Сейчас реализован один provider adapter:

- `openai-compatible` - вызывает `POST {base_url}/chat/completions`.

Это покрывает OpenAI и сервисы, которые совместимы с OpenAI Chat Completions API. Anthropic Claude напрямую этим адаптером не покрывается, если только он не доступен через совместимый proxy.

## Что есть в MVP

- Rust backend на `axum`;
- SQLite по умолчанию и поддержка PostgreSQL для providers, model routes и истории запросов;
- users/tenants/tenant_members и session-based admin auth;
- gateway clients с machine tokens для Factum backend;
- шифрование ключей провайдеров с помощью AES-256-GCM;
- `POST /api/v1/generate` для текста и структурированного Tool Calling;
- admin API;
- Swagger UI;
- админка на React и Ant Design;
- smoke-test генерации из админки;
- Docker image с постоянным томом данных;
- `agctl` для управления деплоем на VPS.

Владелец обновляет шлюз и админку на странице **Конфигурация → Обновления**. Нажмите **Проверить выпуск**, затем **Подготовить** и **Установить**. Отдельная Linux-служба и Docker используют один подписанный выпуск. В Docker установленная версия хранится в постоянном томе приложения. [Настройка и переход со старой версии](docs/standalone-updates.md)

## API

Основной endpoint:

```http
POST /api/v1/generate
Authorization: Bearer <gateway-client-token>
```

Пример запроса:

```json
{
  "model": "smart-default",
  "messages": [
    { "role": "system", "content": "Ты помогаешь CMS." },
    { "role": "user", "content": "Коротко опиши структуру меню." }
  ],
  "options": {
    "temperature": 0.2,
    "max_tokens": 1000
  }
}
```

Пример ответа:

```json
{
  "id": "req_4d4d6f4df77f4c1e8260f60f052f63cc",
  "model": "smart-default",
  "provider": "openai",
  "output_text": "Структура меню такая: ...",
  "finish_reason": "stop",
  "usage": {
    "input_tokens": 120,
    "output_tokens": 80
  }
}
```

Полное описание API:

- [REST API](docs/rest-api.md)
- Swagger UI: `GET /swagger-ui/`
- OpenAPI JSON: `GET /api-docs/openapi.json`

## Tool Calling

Gateway передаёт definitions и результаты инструментов модели, возвращает один или несколько структурированных вызовов. Factum исполняет их и отправляет следующий запрос. Gateway не подключает MCP, не запускает инструменты и не ведёт agent loop.

Пример полного цикла (каждый запрос — `POST /api/v1/generate` с machine token):

1. Объявить инструмент:

```json
{
  "model": "smart-default",
  "messages": [{"role": "user", "content": "Погода в Москве?"}],
  "tools": [{"name": "weather", "description": "Текущая погода", "parameters": {
    "type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]
  }}],
  "tool_choice": "auto"
}
```

2. Получить вызов:

```json
{
  "id": "req_first", "model": "smart-default", "provider": "openai",
  "output_text": "", "finish_reason": "tool_calls",
  "tool_calls": [{"id": "call_1", "name": "weather", "arguments": {"city": "Москва"}}],
  "usage": {"input_tokens": 80, "output_tokens": 20}
}
```

3. После исполнения в приложении передать результат:

```json
{
  "model": "smart-default",
  "messages": [
    {"role": "user", "content": "Погода в Москве?"},
    {"role": "assistant", "tool_calls": [{"id": "call_1", "name": "weather", "arguments": {"city": "Москва"}}]},
    {"role": "tool", "tool_call_id": "call_1", "content": "+12 °C, солнечно"}
  ],
  "tool_choice": "none"
}
```

4. Получить финальный ответ:

```json
{
  "id": "req_second", "model": "smart-default", "provider": "openai",
  "output_text": "В Москве солнечно, +12 °C.", "finish_reason": "stop",
  "usage": {"input_tokens": 120, "output_tokens": 15}
}
```

Старые текстовые запросы и строковый `output_text` сохранены. `tool_choice` поддерживает `auto`, `none`, `required`, `{"name":"weather"}`. Поддержка конкретной модели определяется ответом upstream; явный отказ возвращается как `400 tool_calling_not_supported`.

Лимиты: 2 MiB на запрос, 256 сообщений, 128 инструментов / вызовов за completion, 64 KiB на схему / объект аргументов. Аргументы проверяются по JSON Schema без сетевого и файлового доступа. Preview запросов с инструментами не сохраняется. Подробности и ошибки: [REST API](docs/rest-api.md#полный-цикл-tool-calling).

## Проверки backend

Интеграционные тесты запускают Axum gateway и тестовый HTTP upstream. Для каждого теста SQLx создаёт изолированную базу SQLite.

```bash
cargo fmt --all -- --check
cargo test
cargo clippy --all-targets -- -D warnings
```

Для проверки PostgreSQL запустите `cargo test --features postgres-tests` с `DATABASE_URL` отдельного тестового экземпляра и правом `CREATE DATABASE`. Тот же набор тестов проверяет реальные HTTP payloads, полный цикл с одним/несколькими вызовами, `tool_choice`, сохранность аргументов, ошибки и лимиты, usage, machine auth, tenant-local routing и историю.

## Admin UI

Для разработки используйте Node.js 22.12+ и работающий локальный шлюз. Команда `npm ci --prefix admin` устанавливает зависимости, а `npm run dev --prefix admin` запускает Vite на порту 5173. Запросы к `/api` проксируются на порт шлюза из `PORT` или `APP_PORT` (по умолчанию 8080).

Проверки изоляции организаций и доступа по ролям запускаются из `admin/` командой `npm run test:e2e`. Перед первым запуском установите Chromium командой `npx playwright install chromium`.

Admin UI доступен на корне сервиса, если собран `admin/dist`:

```text
http://localhost:8080/
```

В текущей версии UI умеет:

- показывать setup registration при пустой таблице пользователей;
- выполнять login;
- создавать users через owner-only admin UI;
- создавать tenants;
- создавать gateway client tokens;
- показывать последние запросы;
- открывать детали запроса;
- создавать и обновлять providers, включая encrypted API key;
- создавать и обновлять model routes;
- выполнять ручной smoke-test генерации.

## Конфигурация

Основные env-переменные:

- `APP_HOST` необязателен. По умолчанию шлюз слушает все IPv4-интерфейсы (`0.0.0.0`). Чтобы принимать только локальные подключения, задайте `APP_HOST=127.0.0.1`.
- `PORT` — HTTP-порт шлюза. При отсутствии `PORT` используется `APP_PORT`, затем значение по умолчанию `8080`.
- `DATABASE_URL` необязателен. Без него шлюз создаёт или открывает `ai-gateway.sqlite3` в рабочей папке. Задайте `sqlite:///абсолютный/путь/файл.sqlite3` для другого расположения или `postgresql://…` для PostgreSQL.
- `GATEWAY_MASTER_KEY` необязателен. Явно заданный ключ из 32 байт в Base64 имеет приоритет над файлом `ai-gateway.key`.
- `DEFAULT_PROVIDER_CODE`
- `DEFAULT_PROVIDER_KIND`
- `DEFAULT_PROVIDER_BASE_URL`
- `DEFAULT_PROVIDER_TIMEOUT_MS`
- `DEFAULT_MODEL_ALIAS`
- `DEFAULT_EXTERNAL_MODEL`
- `STORE_CONTENT_PREVIEWS` — `false` по умолчанию; только явное `true` включает previews обычного текста
- `REQUEST_PREVIEW_CHARS`, `RESPONSE_PREVIEW_CHARS` — лимиты previews (1500/2000)

Пример значений находится в [.env.example](.env.example).

При старте приложение применяет migrations и делает upsert default provider/model route в tenant `default`. Provider API key задаётся через admin UI и хранится только encrypted-at-rest.

## Запуск

При первом запуске без `GATEWAY_MASTER_KEY` шлюз создаёт случайный мастер-ключ в файле `ai-gateway.key` в рабочей папке (права `0600` в Unix). При следующих запусках он читает этот файл. Для восстановления сохранённых секретов нужна резервная копия базы и соответствующего ключа.

Если установка уже использует `GATEWAY_MASTER_KEY`, сохраните прежнее значение. Для перехода на файл запишите тот же ключ в `ai-gateway.key` с доступом только для пользователя службы, затем удалите переменную из окружения. Несколько экземпляров шлюза с одной базой должны использовать один мастер-ключ.

В «Мой хост» для запуска на порту `3002` укажите `3002` в поле порта и передайте `PORT=3002` в окружение службы. Файлы `ai-gateway.sqlite3` и `ai-gateway.key` будут в `/var/lib/host-util/apps/ai-gateway/`. Готовность проверяется на сервере командой `curl -fsS http://127.0.0.1:3002/ready`.

Для запуска из исходников на порту `9090` задайте `PORT` в окружении процесса или в корневом `.env`.

```bash
PORT=9090 cargo run --bin ai-gateway
```

Для запуска в Docker укажите `PORT=9090` в `.env` и выполните команду ниже. Makefile опубликует тот же порт на хосте. Если нужен другой внешний порт, задайте его при запуске командой `make run PORT=3000`.

```bash
make run
```

Для ручного запуска Docker задайте порт сервера и пробросьте его на хост.

```bash
release_tag=$(git describe --tags --match 'v[0-9]*' --abbrev=0)
docker build --build-arg "AI_GATEWAY_RELEASE_VERSION=${release_tag#v}" -t ai-gateway .
docker run --rm --env-file .env -e PORT=9090 -p 9090:9090 -v ai-gateway-data:/var/lib/ai-gateway ai-gateway
```

При внешнем порте `9090` API и админка доступны на `http://localhost:9090/`, а Swagger UI — на `http://localhost:9090/swagger-ui/`.

## Хранилище и маршрутизация

В базе есть три основные таблицы маршрутизации и истории.

- `users`, `tenants`, `tenant_members` - admin auth и tenant access;
- `gateway_clients` - machine clients, в БД только token hash;
- `providers` - tenant-local provider-конфиги без plaintext secrets;
- `provider_secrets` - encrypted-at-rest provider API keys;
- `model_routes` - tenant-local mapping внутреннего alias на provider и external model;
- `requests` - tenant/client-scoped история вызовов и ошибок.

Подробнее:

- [Storage and Model Routing](docs/storage-and-routing.md)
- [Provider Strategy](docs/provider-strategy.md)
- [Architecture](architecture.md)

## Граница текущей версии

Сознательно не реализовано:

- streaming для внутреннего `POST /api/v1/generate`;
- embeddings;
- выполнение инструментов и agent orchestration;
- image generation;
- Anthropic-native adapter;
- retries и fallback orchestration;
- quotas и billing;
- полноценный audit trail изменения маршрутов;
- редактирование конфигурации через UI;
- vendor-compatible endpoints для прямого подключения OpenAI/Claude SDK.

Эти ограничения важны. Если обещать пользователю "укажи URL gateway вместо OpenAI/Claude и все заработает", текущая реализация этого не выдержит. Ближайший архитектурно честный следующий шаг - решить, gateway должен оставаться с собственным стабильным контрактом или дополнительно поддерживать совместимые внешние контракты провайдеров.

## Документы

- [AI Gateway MVP](docs/ai-gateway-mvp.md)
- [REST API](docs/rest-api.md)
- [Storage and Model Routing](docs/storage-and-routing.md)
- [Provider Strategy](docs/provider-strategy.md)
- [Deploy on VPS](docs/vps-deploy.md)
- [Server CTL](docs/server-ctl.md)
- [Architecture](architecture.md)

## Безопасная история и диагностика маршрутов (G02)

`STORE_CONTENT_PREVIEWS=false` — безопасное значение по умолчанию, в том числе при отсутствии переменной. В `requests` остаются request/tenant/client IDs, alias, provider, external model, status, latency, usage, техническая ошибка и время. `prompt_preview` и `response_preview` равны `null`; контракт истории и схема таблицы сохранены.

Явное `STORE_CONTENT_PREVIEWS=true` разрешает временную диагностику обычного текста с лимитами `REQUEST_PREVIEW_CHARS=1500` и `RESPONSE_PREVIEW_CHARS=2000`. Эти записи могут содержать конфиденциальные данные. Запросы с `tools`, `tool_choice`, assistant tool calls или tool results исключены всегда. Настройка применяется после перезапуска и не очищает старые записи.

Очистка старых previews — отдельная операция администратора. Сначала сделайте резервную копию БД. Без `--apply` команда только показывает число записей, не выводя содержимое:

```bash
cargo run --bin purge_previews --
cargo run --bin purge_previews -- --tenant-id <tenant-uuid>
# После проверки количества и резервного копирования:
cargo run --bin purge_previews -- --tenant-id <tenant-uuid> --apply
```

Без `--tenant-id` выбираются все tenants. Меняются только два preview-поля, история и metadata остаются. Восстановление возможно из backup; прежние backups и WAL эта команда не очищает. В Docker образ включён `/app/purge_previews`. Порядок backup и очистки: [деплой](docs/vps-deploy.md#безопасная-история-и-очистка-previews).

`GET /api/admin/tenants/{tenant_id}/model-routes/{alias}/readiness` требует admin session и доступ к tenant. Проверяет включённость route/provider, adapter, внешнее имя модели, параметры URL, timeout и возможность прочитать credentials. Возвращает `ready`, `incomplete` или `unavailable` с машинными проверками и рекомендациями; не выполняет сетевых запросов. В Admin UI: **Маршруты моделей → Проверить готовность**. `/health` по-прежнему проверяет только HTTP-сервис.

Для реальной проверки текстовой генерации и полного Tool Calling round-trip используйте Python 3.10+ и действующий machine token выбранного tenant:

```bash
# В bash: ввод скрыт и не попадает в историю команд.
read -r -s GATEWAY_MACHINE_TOKEN
export GATEWAY_MACHINE_TOKEN
python3 scripts/smoke_llm.py --url http://127.0.0.1:8080 --model smart-default --timeout 90
unset GATEWAY_MACHINE_TOKEN
```

Все параметры можно передать через `GATEWAY_URL`, `GATEWAY_MACHINE_TOKEN`, `GATEWAY_MODEL_ALIAS`, `GATEWAY_TIMEOUT`; есть также `--token` (предпочтительнее env, чтобы не раскрыть token в process list). Скрипт делает реальные `POST /api/v1/generate`: текст, вызов `demo_add_numbers(12500, 7500)`, затем ответ с локально вычисленной суммой. Gateway инструмент не выполняет. Печатаются только JSON-строки с success, HTTP status, request ID, alias, latency, usage и категорией ошибки. Код завершения: `0` — всё успешно, `1` — сценарий не прошёл, `2` — неверная конфигурация скрипта. Неподдерживаемый или проигнорированный Tool Calling — ошибка, а не успех.

Эти вызовы могут тарифицироваться провайдером и запускаются только явно. Readiness не подтверждает доступность модели, действительность ключа у провайдера или поддержку Tool Calling. Ручная «Проверка генерации» в Admin UI по умолчанию отправляет только алиас и сообщения. Температуру и лимит токенов можно задать отдельно. Автоматические повторы, fallback и переходы по upstream redirects отключены.

`cargo test` использует SQLite и локальный тестовый upstream. Интеграционные тесты дополнительно запускают сам Python-скрипт через Gateway с mock upstream, проверяют admin smoke-test, CLI-очистку и отсутствие секретов в диагностике. Сборка Admin UI: `cd admin && npm ci && npm run build` (Node.js 22.12+).

Подробные статусы readiness и диагностика ошибок: [REST API](docs/rest-api.md#диагностика-маршрута-модели).

### Диагностика генерации

Владелец включает экспорт журналов и трасс в окружении службы или в её приватном `.env`. В `OTEL_EXPORTER_OTLP_ENDPOINT` укажите базовый адрес OTLP/HTTP (protobuf), например `https://collector.example.org:4318`. Шлюз добавляет пути `/v1/logs` и `/v1/traces`. В `OTEL_EXPORTER_OTLP_HEADERS` задаются заголовки приёмника, например `Authorization=Bearer%20TOKEN`. Перезапустите службу после изменения параметров. Пустой адрес выключает экспорт. Состояние доступно владельцу в разделе «Запросы» и через `GET /api/admin/diagnostics`.

На `POST /api/v1/generate` можно передать W3C `traceparent`. Шлюз продолжает переданную трассу и создаёт собственную при отсутствии или ошибке заголовка. В журнале и трассе `request_id` соответствует полю `id` успешного ответа или `request_id` ошибки. Этапы `gateway.route` и `provider.generate` измеряют выбор маршрута и работу адаптера. Экспорт использует фоновые очереди OpenTelemetry и таймаут HTTP в три секунды. Содержимое генерации, инструменты и секреты в экспорт не попадают.
