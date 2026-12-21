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

use crate::domain::pricing::{CostQuote, route_pricing};

pub(crate) struct Binding {
    pub client: Uuid,
    pub id: Uuid,
    pub token: String,
    pub request_hash: String,
}

#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct MeteredResult {
    pub operation_id: Uuid,
    pub binding: String,
    pub state: String,
    pub charged_micro: Option<i64>,
    pub response: Option<GenerateResponseDto>,
}

fn invalid(code: &str, message: &str) -> ServiceError {
    ServiceError::new(new_request_id(), StatusCode::CONFLICT, code, message)
}
fn bind_tier(
    request: &mut GenerateRequestDto,
    route: &ResolvedRouteRecord,
) -> Result<(), ServiceError> {
    if request.options.max_tokens.is_none_or(|v| v <= 0)
        || request
            .options
            .service_tier
            .as_deref()
            .is_some_and(|v| v != "default")
    {
        return Err(invalid(
            "price_unbounded",
            "Для оценки нужны стандартный режим и положительный максимум выхода.",
        ));
    }
    if route.provider_base_url.trim_end_matches('/') == "https://api.openai.com/v1" {
        request.options.service_tier = Some("default".into());
    }
    Ok(())
}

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

    pub async fn quote(
        &self,
        mut request: GenerateRequestDto,
        tenant: Uuid,
        client: Uuid,
    ) -> Result<CostQuote, ServiceError> {
        request
            .validate()
            .map_err(|e| invalid("invalid_request", e))?;
        let route = self
            .routes_repo
            .resolve_route(tenant, &request.model)
            .await?
            .ok_or_else(|| invalid("route_not_found", "Маршрут недоступен."))?;
        bind_tier(&mut request, &route)?;
        let pricing = route_pricing(&route);
        let count = if pricing.counts_input() {
            let adapter = self
                .providers
                .get(&route.provider_kind)
                .ok_or_else(|| invalid("price_unbounded", "Подсчёт входа недоступен."))?;
            let secret = self
                .routes_repo
                .get_provider_secret(tenant, route.provider_id)
                .await?
                .ok_or_else(|| invalid("gateway_misconfigured", "Ключ провайдера не настроен."))?;
            let key = self
                .secret_crypto
                .provider_api_key(&secret)
                .map_err(|_| invalid("gateway_misconfigured", "Ключ провайдера недоступен."))?;
            Some(
                adapter
                    .count_response_input(&route, &request, &key)
                    .await
                    .map_err(|_| {
                        invalid(
                            "price_unbounded",
                            "Провайдер не подтвердил число входных токенов.",
                        )
                    })?,
            )
        } else {
            None
        };
        pricing
            .quote(client, &route, &request, count)
            .ok_or_else(|| {
                invalid(
                    "price_unbounded",
                    "Тариф не позволяет ограничить стоимость.",
                )
            })
    }

    pub(crate) async fn receipt(
        &self,
        client: Uuid,
        id: Uuid,
    ) -> Result<MeteredResult, ServiceError> {
        let row = self
            .requests_repo
            .operation(client, id)
            .await?
            .ok_or_else(|| {
                ServiceError::new(
                    new_request_id(),
                    StatusCode::NOT_FOUND,
                    "operation_not_found",
                    "Операция не найдена.",
                )
            })?;
        let response = match row.ciphertext.zip(row.nonce) {
            Some((data, nonce)) => {
                let text = self
                    .secret_crypto
                    .decrypt(&data, &nonce)
                    .map_err(|_| invalid("storage_error", "Ответ недоступен."))?;
                Some(
                    serde_json::from_str(&text)
                        .map_err(|_| invalid("storage_error", "Ответ недоступен."))?,
                )
            }
            None => None,
        };
        let state = if row.state == "pending"
            && chrono::Utc::now().timestamp_millis() > row.pending_until_ms
        {
            "indeterminate".to_owned()
        } else {
            row.state
        };
        Ok(MeteredResult {
            operation_id: id,
            binding: row.binding,
            state,
            charged_micro: row.charged_micro,
            response,
        })
    }

    pub(crate) async fn generate_bound(
        &self,
        request: GenerateRequestDto,
        tenant: Uuid,
        binding: Binding,
    ) -> Result<MeteredResult, ServiceError> {
        let client = binding.client;
        let id = binding.id;
        if let Some(row) = self.requests_repo.operation(client, id).await? {
            if row.binding != binding.token || row.request_hash != binding.request_hash {
                return Err(invalid(
                    "operation_conflict",
                    "ID уже занят другим запросом.",
                ));
            }
            return self.receipt(client, id).await;
        }
        if let Err(e) = self
            .generate_inner(request, tenant, Some(client), Some(&binding))
            .await
        {
            if e.code != "operation_exists" {
                return Err(e);
            }
            // Another worker claimed this ID after our first lookup.
            let row = self
                .requests_repo
                .operation(client, id)
                .await?
                .ok_or(e.clone())?;
            if row.binding != binding.token || row.request_hash != binding.request_hash {
                return Err(invalid(
                    "operation_conflict",
                    "ID уже занят другим запросом.",
                ));
            }
        }
        self.receipt(client, id).await
    }

    pub async fn generate_for_client(
        &self,
        request: GenerateRequestDto,
        tenant_id: Uuid,
        gateway_client_id: Uuid,
    ) -> Result<GenerateResponseDto, ServiceError> {
        self.generate_inner(request, tenant_id, Some(gateway_client_id), None)
            .await
    }

    pub async fn generate_for_admin(
        &self,
        request: GenerateRequestDto,
        tenant_id: Uuid,
    ) -> Result<GenerateResponseDto, ServiceError> {
        self.generate_inner(request, tenant_id, None, None).await
    }

    async fn generate_inner(
        &self,
        mut request: GenerateRequestDto,
        tenant_id: Uuid,
        gateway_client_id: Option<Uuid>,
        binding: Option<&Binding>,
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

        if binding.is_some() {
            bind_tier(&mut request, &route)?;
        }
        let context = GenerationContext {
            request: &request,
            request_id: &request_id,
            tenant_id,
            gateway_client_id,
            prompt_preview: prompt_preview.clone(),
            started_at,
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
        let pricing = route_pricing(&route);
        if let Some(b) = binding {
            let count = if pricing.counts_input() {
                Some(
                    adapter
                        .count_response_input(&route, &request, &api_key)
                        .await
                        .map_err(|_| {
                            invalid(
                                "price_unbounded",
                                "Провайдер не подтвердил число входных токенов.",
                            )
                        })?,
                )
            } else {
                None
            };
            let quote = pricing
                .quote(b.client, &route, &request, count)
                .ok_or_else(|| invalid("price_unbounded", "Невозможно ограничить цену."))?;
            if quote.binding != b.token {
                return Err(invalid(
                    "quote_changed",
                    "Маршрут, тариф или запрос изменились.",
                ));
            }
            let pending_until = chrono::Utc::now().timestamp_millis()
                + i64::from(route.provider_timeout_ms.max(0))
                + 30_000;
            if !self
                .requests_repo
                .claim(b.client, b.id, &b.token, &b.request_hash, pending_until)
                .await?
            {
                return Err(invalid(
                    "operation_exists",
                    "Операция уже зарегистрирована.",
                ));
            }
        }
        let result = match crate::diagnostics::stage("provider.generate", SpanKind::Client, async {
            if binding.is_some() && pricing.counts_input() {
                adapter.generate_response(&route, &request, &api_key).await
            } else {
                adapter.generate(&route, &request, &api_key).await
            }
        })
        .await
        {
            Ok(result) => result,
            Err(error) => {
                if let Some(b) = binding {
                    let rejected = matches!(
                        error,
                        ProviderError::ToolCallingNotSupported
                            | ProviderError::Connect
                            | ProviderError::InvalidConfiguration
                            | ProviderError::Upstream {
                                status: 400 | 401 | 403 | 404 | 422 | 429,
                                ..
                            }
                    );
                    let cost = if rejected {
                        Some(0)
                    } else {
                        pricing.cost(error.usage())
                    };
                    let state = if rejected {
                        "rejected"
                    } else if cost.is_some() {
                        "completed"
                    } else {
                        "indeterminate"
                    };
                    self.requests_repo
                        .finish_operation(b.client, b.id, state, cost, None)
                        .await?;
                }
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

        let response = build_response(request_id, &request.model, &route.provider_code, result);
        if let Some(b) = binding {
            let cost = pricing.cost(response.usage.as_ref());
            let data = serde_json::to_string(&response)
                .map_err(|_| invalid("storage_error", "Ответ недоступен."))?;
            let saved = self
                .secret_crypto
                .encrypt(&data)
                .map_err(|_| invalid("storage_error", "Ответ недоступен."))?;
            self.requests_repo
                .finish_operation(b.client, b.id, "completed", cost, Some(saved))
                .await?;
        }
        Ok(response)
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
                param: None,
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
