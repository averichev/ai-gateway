# AGENTS.md

## Общие правила

- Не поддакивай.
- Критикуй решения, если они ухудшают изменяемость, поддержку или общую логику приложения.
- Выбирай решения по приоритетам: лёгкость внесения изменений, дешевизна поддержки, согласованность с архитектурой проекта.
- Учитывай общую логику приложения, а не только локальную задачу.
- Задавай уточняющие вопросы, если без них решение будет рискованным или двусмысленным.

## Архитектура AI Gateway

- Проект должен оставаться provider-agnostic gateway: клиенты используют внутренний контракт `POST /api/v1/generate`, а различия внешних AI API скрываются за `ProviderAdapter`.
- Ближайший фокус — довести `openai-compatible`, но нельзя превращать core проекта в OpenAI wrapper.
- OpenAI-specific request/response, путь `/chat/completions`, parsing `choices`, `message.content`, `usage` и mapping upstream errors должны жить в `src/providers/openai_compatible.rs`.
- Не протаскивай OpenAI DTO и OpenAI naming в `src/domain/mod.rs`, `src/usecases/generate.rs`, repositories, schema и admin UI как основной контракт.
- Новые providers добавляются через новый adapter в `src/providers/`, регистрацию в provider registry и новый `providers.kind`.
- DeepSeek, локальные модели и внешние proxy сначала подключай через `openai-compatible`, если они реально совместимы с OpenAI Chat Completions. Новый kind добавляй только когда поведения существующего adapter недостаточно.
- Anthropic/Claude не надо встраивать хаками в `openai_compatible.rs`; для него нужен отдельный adapter, когда дойдём до реализации.
- Если появятся входящие OpenAI-compatible endpoints вроде `/v1/chat/completions`, они должны быть тонким compatibility layer: vendor request -> `GenerateRequestDto` -> `GenerateService` -> vendor response. Они не должны заменять внутренний core API.
- API keys не хранятся в PostgreSQL. В БД хранится только имя env-переменной `api_key_env`.
- Подробная стратегия расширения providers описана в `docs/provider-strategy.md`.

## UI

- Админка в `admin/` использует React, TypeScript и Ant Design (`antd`). Для навигации используй React Router.
- Собирай страницы из компонентов Ant Design. Используй общие таблицы и формы из `admin/src/components/`, токены темы и русскую локаль из `ConfigProvider`.
- Запросы к серверу проходят через `admin/src/api.ts`. Включай ID организации в ключи TanStack Query для данных, которые принадлежат организации.
- `.references/` не является частью продукта и не должна попадать в git; это локальный справочник для LLM и разработчика.
