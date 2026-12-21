use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{Modify, OpenApi};

use crate::{
    domain::{
        ErrorBodyDto, ErrorResponseDto, FinishReason, GenerateMessageDto, GenerateOptionsDto,
        GenerateRequestDto, GenerateResponseDto, HealthResponseDto, NamedToolChoiceDto,
        TokenUsageDto, ToolCallDto, ToolChoiceDto, ToolChoicePolicy, ToolDefinitionDto,
    },
    domain::{ReadinessCheckDto, ReadinessCheckStatus, ReadinessStatus, RouteReadinessDto},
    http::generate,
};

const API_DESCRIPTION: &str = r#"AI Gateway - внутренний HTTP gateway для LLM-вызовов.

Цель проекта - дать клиентским приложениям один стабильный URL и один внутренний provider-agnostic контракт, а различия внешних AI API скрыть внутри gateway.

Основной поток:

1. Клиент вызывает `POST /api/v1/generate`.
2. В запросе указывает внутренний alias модели, например `smart-default`.
3. Gateway находит alias в `model_routes`.
4. Через `provider_code` получает provider-конфиг из `providers`.
5. По `providers.kind` выбирает `ProviderAdapter`.
6. Adapter вызывает внешний AI API.
7. Gateway определяет tenant по machine token и сохраняет запись в истории `requests`.
8. Клиент получает нормализованный response.

Что решает gateway:

- не размазывает API keys и provider-specific настройки по приложениям;
- позволяет переключать реальные модели через alias без изменений в клиентах;
- хранит историю LLM-вызовов и ошибок в одном месте;
- дает admin API и admin UI для диагностики providers, model routes и запросов;
- позволяет добавлять новых providers через отдельные adapters без изменения core API.

Граница текущего MVP:

- клиентские методы требуют `Authorization: Bearer <gateway-client-token>`;
- текущий реализованный provider kind - `openai-compatible`;
- сервис не является прозрачной заменой OpenAI, Anthropic или Claude SDK;
- Tool Calling передаёт определения, вызовы и результаты инструментов; gateway их не выполняет;
- `GET /v1/responses/routes/{alias}` возвращает модель, признак бесплатного маршрута и возможности для текущей организации;
- `POST /v1/responses` передаёт поток нативного маршрута, `POST /v1/responses/quote` связывает полный запрос с тарифом;
- provider secrets хранятся encrypted-at-rest в `provider_secrets`, мастер-ключ берётся из `GATEWAY_MASTER_KEY` или файла `ai-gateway.key`.
"#;

#[derive(OpenApi)]
#[openapi(
    modifiers(&AdminSecurity),
    paths(
        crate::http::budget::summary,
        crate::http::budget::settings,
        crate::http::budget::save,
        crate::http::budget::remove,
        generate::handle_generate,
        crate::http::responses::quote, crate::http::responses::stream, crate::http::responses::route,
        crate::http::metered::quote, crate::http::metered::execute, crate::http::metered::lookup,
        crate::app::healthcheck,
        crate::http::admin::list_provider_models,
        crate::http::admin::model_route_readiness,
    ),
    components(
        schemas(
            crate::http::budget::BudgetSummary,
            crate::http::budget::BudgetSettings,
            crate::http::budget::SetBudgetBinding,
            crate::http::responses::RouteMetadata,
            crate::http::responses::RouteCapabilities,
            ErrorBodyDto,
            ErrorResponseDto,
            GenerateMessageDto,
            GenerateOptionsDto,
            GenerateRequestDto,
            GenerateResponseDto,
            HealthResponseDto,
            ToolDefinitionDto,
            ToolCallDto,
            ToolChoiceDto,
            ToolChoicePolicy,
            NamedToolChoiceDto,
            FinishReason,
            TokenUsageDto,
            RouteReadinessDto,
            ReadinessCheckDto,
            ReadinessStatus,
            ReadinessCheckStatus,
        )
    ),
    tags(
        (name = "budget", description = "Остаток бюджета проекта организации."),
        (name = "admin", description = "Административная диагностика конфигурации маршрутов."),
        (name = "health", description = "Проверка доступности HTTP-сервиса."),
        (name = "generation", description = "Основной provider-agnostic API для клиентских приложений."),
    ),
    info(
        title = "AI Gateway API",
        version = "0.1.0",
        description = API_DESCRIPTION
    )
)]
pub struct ApiDoc;

struct AdminSecurity;
impl Modify for AdminSecurity {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        if let Some(components) = openapi.components.as_mut() {
            components.add_security_scheme(
                "gateway_client",
                SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
            );
            components.add_security_scheme(
                "admin_session",
                SecurityScheme::Http(HttpBuilder::new().scheme(HttpAuthScheme::Bearer).build()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use utoipa::OpenApi;

    use super::ApiDoc;

    #[test]
    fn exposes_expected_paths() {
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("openapi should serialize");
        let paths = doc
            .get("paths")
            .and_then(Value::as_object)
            .expect("openapi should contain paths");

        for path in [
            "/health",
            "/api/v1/generate",
            "/api/v1/budget/openai",
            "/api/admin/tenants/{tenant_id}/budget/openai",
            "/api/admin/tenants/{tenant_id}/providers/{provider_id}/models",
            "/api/admin/tenants/{tenant_id}/model-routes/{alias}/readiness",
        ] {
            assert!(paths.contains_key(path), "missing OpenAPI path: {path}");
        }
    }

    #[test]
    fn documents_project_and_operations() {
        let doc = serde_json::to_value(ApiDoc::openapi()).expect("openapi should serialize");

        let info_description = doc
            .pointer("/info/description")
            .and_then(Value::as_str)
            .expect("OpenAPI info should contain project description");
        assert!(
            info_description.contains("provider-agnostic"),
            "project description should explain gateway boundaries"
        );

        let paths = doc
            .get("paths")
            .and_then(Value::as_object)
            .expect("openapi should contain paths");

        for (path, method) in [("/health", "get"), ("/api/v1/generate", "post")] {
            let operation = paths
                .get(path)
                .and_then(|path_item| path_item.get(method))
                .unwrap_or_else(|| panic!("missing operation {method} {path}"));

            for field in ["operationId", "summary", "description"] {
                let value = operation
                    .get(field)
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("missing `{field}` for {method} {path}"));
                assert!(
                    !value.trim().is_empty(),
                    "`{field}` should not be empty for {method} {path}"
                );
            }
        }
    }

    #[test]
    fn documents_valid_tool_cycle_and_string_output_text() {
        let doc = serde_json::to_value(ApiDoc::openapi()).unwrap();
        let examples = doc
            .pointer(
                "/paths/~1api~1v1~1generate/post/requestBody/content/application~1json/examples",
            )
            .and_then(Value::as_object)
            .unwrap();
        for name in ["Text", "ToolDefinition", "ToolResult"] {
            let request: crate::domain::GenerateRequestDto =
                serde_json::from_value(examples[name]["value"].clone()).unwrap();
            request.validate().unwrap();
        }
        let examples = doc
            .pointer(
                "/paths/~1api~1v1~1generate/post/responses/200/content/application~1json/examples",
            )
            .and_then(Value::as_object)
            .unwrap();
        assert_eq!(examples["ToolCall"]["value"]["output_text"], "");
        assert!(examples["FinalAnswer"]["value"]["output_text"].is_string());
        let call: crate::domain::ToolCallDto =
            serde_json::from_value(examples["ToolCall"]["value"]["tool_calls"][0].clone()).unwrap();
        assert_eq!(call.id, "call_weather_1");
        let response = &doc["components"]["schemas"]["GenerateResponseDto"];
        assert_eq!(response["properties"]["output_text"]["type"], "string");
        assert!(
            response["required"]
                .as_array()
                .unwrap()
                .contains(&Value::String("output_text".into()))
        );
    }
}
