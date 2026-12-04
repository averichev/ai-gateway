use std::{sync::Arc, time::Instant};

use axum::http::StatusCode;
use opentelemetry::{
    Context, KeyValue,
    trace::{SpanKind, TraceContextExt},
};
use uuid::Uuid;

use crate::{
    domain::{
        ErrorBodyDto, ErrorResponseDto, GenerateMessageDto, GenerateRequestDto,
        GenerateResponseDto, ProviderGenerateResult, RequestLogInsert, ResolvedRouteRecord,
    },
    providers::{ProviderError, ProviderRegistry},
    repositories::{RepositoryError, RequestsRepository, RoutesRepository},
    security::SecretCrypto,
};

#[derive(Clone)]
pub struct GenerateService {
    routes_repo: Arc<RoutesRepository>,
    requests_repo: Arc<RequestsRepository>,
    providers: ProviderRegistry,
    secret_crypto: SecretCrypto,
    previews: ContentPreviewPolicy,
}

#[derive(Clone, Copy)]
pub struct ContentPreviewPolicy {
    pub enabled: bool,
    pub request_chars: usize,
    pub response_chars: usize,
}

impl Default for ContentPreviewPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            request_chars: 1500,
            response_chars: 2000,
        }
    }
}

impl GenerateService {
    pub fn new(
        routes_repo: Arc<RoutesRepository>,
        requests_repo: Arc<RequestsRepository>,
        providers: ProviderRegistry,
        secret_crypto: SecretCrypto,
        previews: ContentPreviewPolicy,
    ) -> Self {
        Self {
            routes_repo,
            requests_repo,
            providers,
            secret_crypto,
            previews,
        }
    }

    pub async fn generate_for_client(
        &self,
        request: GenerateRequestDto,
        tenant_id: Uuid,
        gateway_client_id: Uuid,
    ) -> Result<GenerateResponseDto, ServiceError> {
        self.generate_inner(request, tenant_id, Some(gateway_client_id))
            .await
    }

    pub async fn generate_for_admin(
        &self,
        request: GenerateRequestDto,
        tenant_id: Uuid,
    ) -> Result<GenerateResponseDto, ServiceError> {
        self.generate_inner(request, tenant_id, None).await
    }

    async fn generate_inner(
        &self,
        request: GenerateRequestDto,
        tenant_id: Uuid,
        gateway_client_id: Option<Uuid>,
    ) -> Result<GenerateResponseDto, ServiceError> {
        let request_id = new_request_id();
        Context::current()
            .span()
            .set_attribute(KeyValue::new("request_id", request_id.clone()));
        let started_at = Instant::now();
        // Tools, arguments and results may contain secrets. Do not persist
        // previews for any request participating in a tool conversation.
        let prompt_preview = if !self.previews.enabled || request.uses_tools() {
            None
        } else {
            preview_messages(&request.messages, self.previews.request_chars)
        };

        if let Err(message) = request.validate() {
            let message = message.to_owned();
            self.store_request_log(RequestLogInsert {
                id: request_id.clone(),
                tenant_id,
                gateway_client_id,
                model_alias: request.model.clone(),
                provider_code: None,
                external_model: None,
                status: "invalid_request".to_owned(),
                latency_ms: Some(started_at.elapsed().as_millis() as i64),
                error_message: Some(message.clone()),
                input_tokens: None,
                output_tokens: None,
                prompt_preview: prompt_preview.clone(),
                response_preview: None,
            })
            .await;

            return Err(ServiceError::new(
                request_id,
                StatusCode::BAD_REQUEST,
                "invalid_request",
                message,
            ));
        }

        let context = GenerationContext {
            request_id: &request_id,
            request: &request,
            tenant_id,
            gateway_client_id,
            prompt_preview: prompt_preview.clone(),
            started_at,
        };
        let route = match crate::diagnostics::stage(
            "gateway.route",
            SpanKind::Internal,
            self.routes_repo.resolve_route(tenant_id, &request.model),
        )
        .await
        {
            Ok(route) => route,
            Err(error) => return Err(self.storage_error(&context, None, error).await),
        };

        let route = match route {
            Some(route) => route,
            None => {
                let message = format!("Alias `{}` не найден или выключен", request.model);
                self.store_request_log(RequestLogInsert {
                    id: request_id.clone(),
                    tenant_id,
                    gateway_client_id,
                    model_alias: request.model.clone(),
                    provider_code: None,
                    external_model: None,
                    status: "route_not_found".to_owned(),
                    latency_ms: Some(started_at.elapsed().as_millis() as i64),
                    error_message: Some(message.clone()),
                    input_tokens: None,
                    output_tokens: None,
                    prompt_preview: prompt_preview.clone(),
                    response_preview: None,
                })
                .await;

                return Err(ServiceError::new(
                    request_id,
                    StatusCode::NOT_FOUND,
                    "route_not_found",
                    message,
                ));
            }
        };

        let Some(adapter) = self.providers.get(&route.provider_kind) else {
            return Err(self
                .provider_error_to_service_error(
                    &context,
                    &route,
                    ProviderError::UnsupportedKind(route.provider_kind.clone()),
                )
                .await);
        };
        let provider_secret = match self
            .routes_repo
            .get_provider_secret(tenant_id, route.provider_id)
            .await
        {
            Ok(secret) => secret,
            Err(error) => return Err(self.storage_error(&context, Some(&route), error).await),
        };
        let Some(provider_secret) = provider_secret else {
            return Err(self
                .provider_error_to_service_error(
                    &context,
                    &route,
                    ProviderError::MissingProviderSecret(route.provider_code.clone()),
                )
                .await);
        };
        let api_key = match self.secret_crypto.provider_api_key(&provider_secret) {
            Ok(key) => key,
            Err(_) => {
                return Err(self
                    .provider_error_to_service_error(
                        &context,
                        &route,
                        ProviderError::ProviderSecretUnavailable(route.provider_code.clone()),
                    )
                    .await);
            }
        };
        let result = match crate::diagnostics::stage(
            "provider.generate",
            SpanKind::Client,
            adapter.generate(&route, &request, &api_key),
        )
        .await
        {
            Ok(result) => result,
            Err(error) => {
                return Err(self
                    .provider_error_to_service_error(&context, &route, error)
                    .await);
            }
        };

        let latency_ms = started_at.elapsed().as_millis() as i64;
        let cx = Context::current();
        if let Some(n) = result.usage.as_ref().and_then(|u| u.input_tokens) {
            cx.span()
                .set_attribute(KeyValue::new("input_tokens", i64::from(n)));
        }
        if let Some(n) = result.usage.as_ref().and_then(|u| u.output_tokens) {
            cx.span()
                .set_attribute(KeyValue::new("output_tokens", i64::from(n)));
        }
        let response_preview =
            if !self.previews.enabled || request.uses_tools() || !result.tool_calls.is_empty() {
                None
            } else {
                truncate_preview(&result.output_text, self.previews.response_chars)
            };
        let prompt_preview = if result.tool_calls.is_empty() {
            prompt_preview
        } else {
            None
        };

        self.store_request_log(RequestLogInsert {
            id: request_id.clone(),
            tenant_id,
            gateway_client_id,
            model_alias: request.model.clone(),
            provider_code: Some(route.provider_code.clone()),
            external_model: Some(route.external_model.clone()),
            status: "success".to_owned(),
            latency_ms: Some(latency_ms),
            error_message: None,
            input_tokens: result.usage.as_ref().and_then(|usage| usage.input_tokens),
            output_tokens: result.usage.as_ref().and_then(|usage| usage.output_tokens),
            prompt_preview,
            response_preview,
        })
        .await;

        Ok(build_response(
            request_id,
            &request.model,
            &route.provider_code,
            result,
        ))
    }

    async fn storage_error(
        &self,
        context: &GenerationContext<'_>,
        route: Option<&ResolvedRouteRecord>,
        error: RepositoryError,
    ) -> ServiceError {
        crate::technical_log!(
            error,
            "failed to read generation configuration",
            error_code = error.category(),
            request_id = context.request_id
        );
        self.store_request_log(RequestLogInsert {
            id: context.request_id.to_owned(),
            tenant_id: context.tenant_id,
            gateway_client_id: context.gateway_client_id,
            model_alias: context.request.model.clone(),
            provider_code: route.map(|route| route.provider_code.clone()),
            external_model: route.map(|route| route.external_model.clone()),
            status: "storage_error".to_owned(),
            latency_ms: Some(context.started_at.elapsed().as_millis() as i64),
            error_message: Some(format!("storage_error: {}", error.category())),
            input_tokens: None,
            output_tokens: None,
            prompt_preview: context.prompt_preview.clone(),
            response_preview: None,
        })
        .await;
        ServiceError::new(
            context.request_id.to_owned(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Не удалось прочитать конфигурацию генерации",
        )
    }

    async fn store_request_log(&self, request: RequestLogInsert) {
        crate::technical_log!(
            info,
            "generation completed",
            request_id = request.id.as_str(),
            status = request.status.as_str(),
            latency_ms = request.latency_ms
        );
        if let Err(error) = self.requests_repo.insert_request(&request).await {
            crate::technical_log!(
                warn,
                "failed to persist request log",
                error_code = error.category(),
                request_id = request.id.as_str()
            );
        }
    }

    async fn provider_error_to_service_error(
        &self,
        context: &GenerationContext<'_>,
        route: &ResolvedRouteRecord,
        error: ProviderError,
    ) -> ServiceError {
        let request_id = context.request_id.to_owned();
        let model_alias = &context.request.model;
        let provider_code = &route.provider_code;
        let external_model = &route.external_model;
        let tenant_id = context.tenant_id;
        let gateway_client_id = context.gateway_client_id;
        let prompt_preview = context.prompt_preview.clone();
        let latency_ms = context.started_at.elapsed().as_millis() as i64;
        let status_code = error.http_status();

        let client_code = error.client_code().to_owned();
        let client_message = error.client_message();
        let storage_status = error.storage_status();
        let storage_message = error.safe_diagnostic();
        crate::technical_log!(warn, "provider generation failed", request_id = request_id.as_str(), error_code = client_code.as_str(), http_status = status_code.as_u16(),
            model_alias = model_alias.as_str(), upstream_status = ?error.upstream_status());
        let input_tokens = error.usage().and_then(|usage| usage.input_tokens);
        let output_tokens = error.usage().and_then(|usage| usage.output_tokens);

        self.store_request_log(RequestLogInsert {
            id: request_id.clone(),
            tenant_id,
            gateway_client_id,
            model_alias: model_alias.to_owned(),
            provider_code: Some(provider_code.to_owned()),
            external_model: Some(external_model.to_owned()),
            status: storage_status,
            latency_ms: Some(latency_ms),
            error_message: Some(storage_message),
            input_tokens,
            output_tokens,
            prompt_preview,
            response_preview: None,
        })
        .await;

        ServiceError::new(request_id, status_code, client_code, client_message)
    }
}

struct GenerationContext<'a> {
    request_id: &'a str,
    request: &'a GenerateRequestDto,
    tenant_id: Uuid,
    gateway_client_id: Option<Uuid>,
    prompt_preview: Option<String>,
    started_at: Instant,
}

fn build_response(
    request_id: String,
    model_alias: &str,
    provider_code: &str,
    result: ProviderGenerateResult,
) -> GenerateResponseDto {
    GenerateResponseDto {
        id: request_id,
        model: model_alias.to_owned(),
        provider: provider_code.to_owned(),
        output_text: result.output_text,
        tool_calls: result.tool_calls,
        finish_reason: result.finish_reason,
        usage: result.usage,
    }
}

fn new_request_id() -> String {
    format!("req_{}", Uuid::new_v4().simple())
}

fn preview_messages(messages: &[GenerateMessageDto], max_chars: usize) -> Option<String> {
    let combined = messages
        .iter()
        .filter_map(|message| match message {
            GenerateMessageDto::System { content } => Some(format!("system: {content}")),
            GenerateMessageDto::User { content } => Some(format!("user: {content}")),
            GenerateMessageDto::Assistant {
                content,
                tool_calls,
            } if tool_calls.is_empty() => content.as_ref().map(|text| format!("assistant: {text}")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    truncate_preview(&combined, max_chars)
}

fn truncate_preview(value: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 || value.trim().is_empty() {
        return None;
    }

    let mut preview = value.chars().take(max_chars).collect::<String>();

    if value.chars().count() > max_chars {
        preview.push_str("...");
    }

    Some(preview)
}

#[derive(Debug, Clone)]
pub struct ServiceError {
    pub request_id: String,
    pub status_code: StatusCode,
    pub code: String,
    pub message: String,
}

impl ServiceError {
    pub fn new(
        request_id: String,
        status_code: StatusCode,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            request_id,
            status_code,
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn to_error_response(&self) -> ErrorResponseDto {
        ErrorResponseDto {
            request_id: self.request_id.clone(),
            error: ErrorBodyDto {
                code: self.code.clone(),
                message: self.message.clone(),
            },
        }
    }
}

impl From<RepositoryError> for ServiceError {
    fn from(error: RepositoryError) -> Self {
        let request_id = new_request_id();
        crate::technical_log!(
            error,
            "repository failure",
            error_code = error.category(),
            request_id = request_id.as_str()
        );
        Self::new(
            request_id,
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "Не удалось прочитать данные из хранилища".to_owned(),
        )
    }
}
