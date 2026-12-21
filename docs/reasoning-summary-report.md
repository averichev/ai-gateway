# Проверка публичного резюме Responses

22 декабря 2026 года · База [6a959b7](https://github.com/averichev/ai-gateway/commit/6a959b708dfd1d1433455395cccaa7f7f99fb64f) · [Контракт и примеры](../README.md#публичное-резюме-модели)

`GET /v1/responses/routes/{alias}` возвращает `capabilities.reasoning_summary` по текущему маршруту организации. Параметр запрашивает клиент. Шлюз не делает пробных генераций и не повторяет запрос без резюме.

## Как проверены модели

Для официального `https://api.openai.com/v1` взяты точные API ID. В [каталоге OpenAI для Codex](https://github.com/openai/codex/blob/9568d2fec9b1453ab99366ab4a36a87ef70f558c/codex-rs/models-manager/models.json) у базовых моделей включены `supported_in_api`, `supports_reasoning_summary_parameter` и `supports_reasoning_summaries`. Режимы и фиксированные версии сверены с карточками API.

| Подтверждённые ID | Что проверено |
| --- | --- |
| `gpt-5.5`, `gpt-5.5-2026-04-23` | [GPT-5.5](https://developers.openai.com/api/docs/models/gpt-5.5) поддерживает поток, штатный режим `medium` и указанный снимок. |
| `gpt-5.6-sol`, `gpt-5.6-terra`, `gpt-5.6-luna` | [Sol](https://developers.openai.com/api/docs/models/gpt-5.6-sol), [Terra](https://developers.openai.com/api/docs/models/gpt-5.6-terra) и [Luna](https://developers.openai.com/api/docs/models/gpt-5.6-luna) поддерживают поток и по умолчанию используют `medium`. |
| `gpt-6.2-astra`, `gpt-6.2-sol`, `gpt-6.3-astra` | [6.2 Astra](https://developers.openai.com/api/docs/models/gpt-6.2-astra) и [6.2 Sol](https://developers.openai.com/api/docs/models/gpt-6.2-sol) работают с включённым рассуждением. Для [6.3 Astra](https://developers.openai.com/api/docs/models/gpt-6.3-astra) документированы `medium` по умолчанию и [пример с auto](https://developers.openai.com/api/docs/guides/reasoning#reasoning-summaries). |

[Справочник моделей](https://developers.openai.com/api/reference/resources/models/methods/retrieve/) не даёт универсального признака. [Счётчик](https://developers.openai.com/api/reference/resources/responses/subresources/input_tokens/methods/count/) принимает `reasoning.summary`, а [финальное событие](https://developers.openai.com/api/reference/resources/responses/streaming-events/) содержит снимок ответа. [GPT-5.4](https://developers.openai.com/api/docs/models/gpt-5.4) с режимом `none` по умолчанию, [отключённые модели](https://developers.openai.com/api/docs/deprecations), прокси и неизвестные версии получают `false`. Для [GPT-4.1](https://developers.openai.com/api/docs/models/gpt-4.1) и её версии `2025-04-14` на официальном адресе известно отсутствие рассуждения. На неизвестном прокси явная опция остаётся доступной.

## Локальный HTTP-стенд

Axum и отдельный HTTP-провайдер работали на TCP. Тестовый адаптер заменял адрес только при отправке. Числа приведены для одного выполнения каждого сценария.

| Сценарий | Подсчёты входа | Генерации | Операции | `charged_micro` |
| --- | ---: | ---: | ---: | ---: |
| GET, включая смену организации, адреса, модели и тарифа | 0 | 0 | 0 | — |
| Платный поток, оценка и исполнение | 2 | 1 | 1 | 220 |
| Бесплатный маршрут, оценка и исполнение | 0 | 1 | 1 | 0 |
| Отказ счётчика, новая оценка клиентом и исполнение | 3 | 1 | 1 | 220 |
| Конкурентный повтор, устаревшее тело и обрыв клиента | 4 | 1 | 1 | 220 |
| Оценка и девять попыток изменить привязку | 9 | 0 | 0 | — |
| Прокси, одна оценка и два разных UUID. Первый поток завершён, второй оборвался | 3 | 2 | 2 | 220 и `null` |

Тестовая цена в микро-USD равна `80 × 2 + 20 × 1 + 10 × 4 = 220`. Семь токенов рассуждения уже входят в десять выходных. Первая дельта прочитана до разблокировки финала. Байты SSE совпали, включая CRLF, разрезы UTF-8 и идентификаторы инструментов.

На macOS arm64 с Rust 1.91.1 прошли `cargo fmt --all -- --check`, `cargo test` (70 тестов), `cargo clippy --all-targets -- -D warnings`, `cargo test --features postgres-tests` (70 тестов) и Clippy с тем же флагом PostgreSQL. SQLx использовал отдельные БД SQLite и временный PostgreSQL 17.11 с правом `CREATE DATABASE`. В 14 новых тестах проверены в том числе схема `GET /api-docs/openapi.json`, авторизация и выбор опции клиентом.

Дополнительно запущен сервер с preview и локальным приёмником OTLP. В stderr, экспорте журналов и трасс, диагностике, истории, квитанции и файлах SQLite контрольных строк не обнаружено.

## Границы проверки

Платных проб и вызовов реального OpenAI не было. Доступ конкретного аккаунта, внешние прокси и развёртывание в production не проверялись. Поведение будущего клиента воспроизведено по HTTP. Переход Фактума на новое поле остаётся отдельной задачей.

## Изменённые файлы

- Адаптер и контракт — `src/providers/mod.rs`, `src/providers/openai_compatible.rs`, `src/http/responses.rs`, `src/openapi.rs`.
- Ошибки и тариф — `src/app.rs`, `src/domain/mod.rs`, `src/usecases/generate.rs`, `src/domain/pricing.rs`. Хранение необязательного тарифа длинного контекста в `Box` устранило предупреждение Clippy без изменения JSON и формул.
- Стенд — `tests/tool_calling.rs` и `tests/tool_calling/summary/{mod,metadata,quote,stream}.rs`.
- Документация — `README.md`, `docs/rest-api.md`, `docs/reasoning-summary-report.md`.
