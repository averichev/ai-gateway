//! Native Responses compatibility surface. A quote binds the complete request to one tenant
//! route. The existing receipt endpoint also serves streaming operations after disconnects.
use crate::{
    app::{AppHttpError, AppState},
    domain::{
        ErrorResponseDto, GatewayClientAuthRecord, ResolvedRouteRecord, TokenUsageDto,
        pricing::{CostQuote, RoutePricing, fingerprint, route_pricing},
    },
    http::{auth::require_gateway_client, generate::generation_json_error},
    providers::{
        ProviderAdapter, ResponsesCapabilities, Support,
        openai_compatible::{response_usage, summary_rejected},
    },
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use utoipa::ToSchema;
use uuid::Uuid;

fn error(status: StatusCode, code: &str, message: &str) -> AppHttpError {
    AppHttpError::new(status, AppHttpError::body(code, message))
}

fn invalid() -> AppHttpError {
    AppHttpError::bad_request(
        "invalid_request",
        "Нужен потоковый текстовый запрос с полной историей и локальными инструментами.",
    )
}

fn local_tool(tool: &Value) -> bool {
    match tool["type"].as_str() {
        Some("function" | "custom") => true,
        Some("namespace") => tool["tools"].as_array().is_some_and(|tools| {
            tools
                .iter()
                .all(|t| matches!(t["type"].as_str(), Some("function" | "custom")))
        }),
        _ => false,
    }
}

fn local_item(item: &Value) -> bool {
    match item["type"].as_str() {
        None | Some("message") => {
            item["content"].is_string()
                || item["content"].as_array().is_some_and(|parts| {
                    parts
                        .iter()
                        .all(|p| matches!(p["type"].as_str(), Some("input_text" | "output_text")))
                })
        }
        Some("function_call" | "custom_tool_call" | "reasoning") => true,
        Some("function_call_output" | "custom_tool_call_output") => {
            item["output"].is_string()
                || item["output"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().all(|p| p["type"] == "input_text"))
        }
        _ => false,
    }
}

struct NativeRoute {
    route: ResolvedRouteRecord,
    adapter: Arc<dyn ProviderAdapter>,
    key: String,
    pricing: RoutePricing,
    capabilities: ResponsesCapabilities,
}

struct Prepared {
    client: Uuid,
    target: NativeRoute,
    body: Value,
    quote: CostQuote,
}

async fn resolve(state: &AppState, tenant: Uuid, alias: &str) -> Result<NativeRoute, AppHttpError> {
    let unavailable = || {
        error(
            StatusCode::NOT_FOUND,
            "route_not_found",
            "Требуется активный маршрут с нативным Responses API.",
        )
    };
    let route = state
        .routes_repo
        .resolve_route(tenant, alias)
        .await?
        .ok_or_else(unavailable)?;
    let pricing = route_pricing(&route);
    let adapter = state
        .provider_registry
        .get(&route.provider_kind)
        .ok_or_else(unavailable)?;
    let capabilities = adapter
        .responses_capabilities(&route, &pricing)
        .ok_or_else(unavailable)?;
    let secret = state
        .routes_repo
        .get_provider_secret(tenant, route.provider_id)
        .await?
        .ok_or_else(|| {
            error(
                StatusCode::SERVICE_UNAVAILABLE,
                "gateway_misconfigured",
                "Ключ маршрута не настроен.",
            )
        })?;
    let key = state.secret_crypto.provider_api_key(&secret).map_err(|_| {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "gateway_misconfigured",
            "Ключ маршрута недоступен.",
        )
    })?;
    Ok(NativeRoute {
        route,
        adapter,
        key,
        pricing,
        capabilities,
    })
}

#[derive(Serialize, ToSchema)]
pub struct RouteMetadata {
    /// Внешний идентификатор модели. В запросах продолжайте использовать алиас.
    model: String,
    free: bool,
    capabilities: RouteCapabilities,
}

#[derive(Serialize, ToSchema)]
pub struct RouteCapabilities {
    /// Подтверждена поддержка reasoning.summary = "auto" при stream = true без изменения effort.
    reasoning_summary: bool,
}

#[utoipa::path(
    get, path = "/v1/responses/routes/{alias}", tag = "generation",
    summary = "Узнать возможности маршрута Responses",
    description = "Используйте машинный Bearer-токен организации. Проверка локальная, без вызова провайдера и резерва. При true клиент может запросить публичное резюме для конкретного ответа. Резюме может быть пустым. При false или отсутствии поля в старом шлюзе оставьте автоматический запрос выключенным.",
    params(("alias" = String, Path, example = "smart-default")),
    responses(
        (status = 200, body = RouteMetadata,
            headers(("Cache-Control" = String, description = "private, no-store")),
            examples(
                ("Supported" = (value = json!({"model":"gpt-5.5","free":false,"capabilities":{"reasoning_summary":true}}))),
                ("Unconfirmed" = (value = json!({"model":"external-model","free":false,"capabilities":{"reasoning_summary":false}})))
            )
        ),
        (status = 401, body = ErrorResponseDto),
        (status = 403, body = ErrorResponseDto),
        (status = 404, body = ErrorResponseDto),
        (status = 503, body = ErrorResponseDto)
    ),
    security(("gateway_client" = []))
)]
pub async fn route(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(alias): Path<String>,
) -> impl IntoResponse {
    let result = async {
        let client = require_gateway_client(&state, &headers).await?;
        let target = resolve(&state, client.tenant_id, &alias).await?;
        Ok::<_, AppHttpError>(Json(RouteMetadata {
            model: target.route.external_model,
            free: matches!(target.pricing, RoutePricing::Free),
            capabilities: RouteCapabilities {
                reasoning_summary: target.capabilities.reasoning_summary == Support::Supported,
            },
        }))
    }
    .await;
    ([(header::CACHE_CONTROL, "private, no-store")], result)
}

fn unsupported_summary() -> AppHttpError {
    let mut err = AppHttpError::bad_request(
        "unsupported_parameter",
        "Маршрут не поддерживает публичное резюме модели.",
    );
    err.body.error.param = Some("reasoning.summary".into());
    err
}

async fn counter_body(mut response: reqwest::Response) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if data.len() + chunk.len() > 16 * 1024 {
            return None;
        }
        data.extend_from_slice(&chunk);
    }
    Some(data)
}

fn quote_changed() -> AppHttpError {
    error(
        StatusCode::CONFLICT,
        "quote_changed",
        "Маршрут, тариф или запрос изменились.",
    )
}

async fn prepare(
    state: &AppState,
    client: GatewayClientAuthRecord,
    mut body: Value,
    binding: Option<&[u8]>,
) -> Result<Prepared, AppHttpError> {
    let object = body.as_object_mut().ok_or_else(invalid)?;
    if object.keys().any(|k| {
        !matches!(
            k.as_str(),
            "model"
                | "input"
                | "instructions"
                | "tools"
                | "tool_choice"
                | "parallel_tool_calls"
                | "stream"
                | "store"
                | "include"
                | "reasoning"
                | "text"
                | "service_tier"
                | "max_output_tokens"
                | "prompt_cache_key"
                | "metadata"
                | "client_metadata"
        )
    }) {
        return Err(invalid());
    }
    if body["stream"] != true
        || body["store"] == true
        || body["service_tier"]
            .as_str()
            .is_some_and(|v| !matches!(v, "auto" | "default"))
        || !body["input"]
            .as_array()
            .is_some_and(|items| items.iter().all(local_item))
        || body.get("tools").is_some_and(|tools| {
            !tools
                .as_array()
                .is_some_and(|tools| tools.iter().all(local_tool))
        })
    {
        return Err(invalid());
    }
    let alias = body["model"].as_str().ok_or_else(invalid)?;
    let target = resolve(state, client.tenant_id, alias).await?;
    let max = match body.get("max_output_tokens") {
        None => 4096,
        Some(n) => n
            .as_i64()
            .filter(|n| (1..=32768).contains(n))
            .ok_or_else(invalid)? as i32,
    };
    let summary = body["reasoning"]["summary"].is_string();
    if summary && target.capabilities.reasoning_summary == Support::Unsupported {
        // This route could never have issued a quote for this body.
        return Err(if binding.is_some() {
            quote_changed()
        } else {
            unsupported_summary()
        });
    }
    body["model"] = json!(target.route.external_model);
    body["max_output_tokens"] = max.into();
    body["service_tier"] = "default".into();
    body["store"] = false.into();
    // Client metadata describes the desktop, not the provider's formatted input.
    body.as_object_mut().unwrap().remove("client_metadata");
    let unbounded = || {
        error(
            StatusCode::CONFLICT,
            "price_unbounded",
            "Не удалось подтвердить стоимость запроса Responses.",
        )
    };
    let input = if target.pricing.counts_input() {
        let mut counted = body.clone();
        counted.as_object_mut().unwrap().retain(|k, _| {
            matches!(
                k.as_str(),
                "model"
                    | "input"
                    | "instructions"
                    | "tools"
                    | "tool_choice"
                    | "parallel_tool_calls"
                    | "reasoning"
                    | "text"
            )
        });
        let response = target
            .adapter
            .native_responses(&target.route, &target.key, &counted, true)
            .await?;
        let status = response.status();
        if !status.is_success() {
            if summary
                && matches!(status.as_u16(), 400 | 422)
                && counter_body(response)
                    .await
                    .is_some_and(|data| summary_rejected(&data))
            {
                return Err(unsupported_summary());
            }
            return Err(upstream_error(status));
        }
        let data = counter_body(response).await.ok_or_else(unbounded)?;
        let count: Value = serde_json::from_slice(&data).map_err(|_| unbounded())?;
        if count["object"] != "response.input_tokens" {
            return Err(unbounded());
        }
        Some(
            count["input_tokens"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(unbounded)?,
        )
    } else {
        None
    };
    let quote = target
        .pricing
        .quote_payload(
            client.id,
            &target.route,
            ("responses-v1", &body),
            max,
            input,
        )
        .ok_or_else(unbounded)?;
    if binding.is_some_and(|b| b != quote.binding.as_bytes()) {
        return Err(quote_changed());
    }
    Ok(Prepared {
        client: client.id,
        target,
        body,
        quote,
    })
}

fn upstream_error(status: StatusCode) -> AppHttpError {
    let (code, message) = match status.as_u16() {
        401 | 403 => ("provider_auth", "Провайдер отклонил ключ маршрута."),
        404 => (
            "route_not_found",
            "Провайдер не поддерживает Responses на этом маршруте.",
        ),
        429 => (
            "provider_limit",
            "Провайдер исчерпал лимит запросов или средств.",
        ),
        _ => ("provider_error", "Провайдер не выполнил запрос Responses."),
    };
    error(StatusCode::BAD_GATEWAY, code, message)
}

#[utoipa::path(
    post, path = "/v1/responses/quote", tag = "generation",
    summary = "Оценить потоковый запрос до резерва",
    description = "Отправьте то же тело, что и при исполнении. Только при unsupported_parameter с param = reasoning.summary клиент может один раз удалить summary, сохранить effort и лимиты и получить новую оценку до резерва. Шлюз сам запрос не меняет и генерацию не запускает.",
    request_body(content = Value, content_type = "application/json", example = json!({
        "model":"smart-default","stream":true,"max_output_tokens":4096,
        "input":[{"role":"user","content":"Что дешевле с доставкой, 100 + 20 или 115 + 3?"}],
        "reasoning":{"summary":"auto"}
    })),
    responses(
        (status = 200, body = CostQuote),
        (status = 400, description = "invalid_request либо точный отказ в параметре", body = ErrorResponseDto,
            example = json!({"request_id":"req_example","error":{"code":"unsupported_parameter",
                "param":"reasoning.summary","message":"Маршрут не поддерживает публичное резюме модели."}})),
        (status = 401, body = ErrorResponseDto),
        (status = 403, body = ErrorResponseDto),
        (status = 404, body = ErrorResponseDto),
        (status = 409, description = "price_unbounded", body = ErrorResponseDto),
        (status = 502, body = ErrorResponseDto),
        (status = 503, body = ErrorResponseDto),
        (status = 504, body = ErrorResponseDto)
    ),
    security(("gateway_client" = []))
)]
pub async fn quote(
    State(state): State<AppState>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Json<CostQuote>, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    let Json(body) = payload.map_err(generation_json_error)?;
    Ok(Json(prepare(&state, client, body, None).await?.quote))
}

fn not_started(err: AppHttpError) -> Response {
    ([("x-gateway-dispatch", "not-started")], err).into_response()
}

#[utoipa::path(
    post, path = "/v1/responses", tag = "generation",
    summary = "Передать нативный поток Responses",
    description = "Для исполнения по оценке передайте UUID и binding вместе с тем же телом. Без обоих заголовков доступен обычный поток. Публичное резюме берите только из response.output события response.completed, по порядку из summary[].text частей summary_text у элементов reasoning. Нативный поток содержит также служебные поля. После отправки сверяйте квитанцию по UUID, не повторяйте генерацию.",
    request_body = Value,
    params(("X-Gateway-Operation" = Option<Uuid>, Header), ("X-Gateway-Quote" = Option<String>, Header)),
    responses(
        (status = 200, description = "Нативные события Responses", content_type = "text/event-stream"),
        (status = 409, description = "quote_changed, price_unbounded или operation_exists", body = ErrorResponseDto,
            headers(("X-Gateway-Dispatch" = String, description = "not-started только при подтверждённом отказе до отправки. Отсутствует при operation_exists.")))
    ),
    security(("gateway_client" = []))
)]
pub async fn stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    payload: Result<Json<Value>, JsonRejection>,
) -> Result<Response, AppHttpError> {
    let client = match require_gateway_client(&state, &headers).await {
        Ok(client) => client,
        Err(e) => return Ok(not_started(e)),
    };
    let exists = || {
        error(
            StatusCode::CONFLICT,
            "operation_exists",
            "Операция уже зарегистрирована. Результат расчёта доступен в квитанции.",
        )
    };
    let (id, binding) = match (
        headers.get("x-gateway-operation"),
        headers.get("x-gateway-quote"),
    ) {
        (None, None) => (Uuid::new_v4(), None),
        (Some(id), binding) => {
            let Some(id) = id.to_str().ok().and_then(|v| v.parse().ok()) else {
                return Ok(not_started(invalid()));
            };
            if state
                .requests_repo
                .operation(client.id, id)
                .await?
                .is_some()
            {
                return Err(exists());
            }
            let Some(binding) = binding else {
                return Ok(not_started(invalid()));
            };
            (id, Some(binding.as_bytes()))
        }
        _ => return Ok(not_started(invalid())),
    };
    let Json(body) = match payload {
        Ok(payload) => payload,
        Err(e) => return Ok(not_started(generation_json_error(e))),
    };
    let client_id = client.id;
    let p = match prepare(&state, client, body, binding).await {
        Ok(prepared) => prepared,
        Err(e) => {
            // A concurrent request could have claimed the UUID while the counter was running.
            if binding.is_some()
                && state
                    .requests_repo
                    .operation(client_id, id)
                    .await?
                    .is_some()
            {
                return Err(exists());
            }
            return Ok(not_started(e));
        }
    };
    let Some(hash) = fingerprint(&p.body) else {
        return Ok(not_started(invalid()));
    };
    let deadline = chrono::Utc::now().timestamp_millis()
        + i64::from(p.target.route.provider_timeout_ms)
        + 30000;
    let repo = state.requests_repo;
    if !repo
        .claim(p.client, id, &p.quote.binding, &hash, deadline)
        .await?
    {
        return Err(exists());
    }
    let (opened, ready) = tokio::sync::oneshot::channel();
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    tokio::spawn(async move {
        let response = p
            .target
            .adapter
            .native_responses(&p.target.route, &p.target.key, &p.body, false)
            .await;
        let mut upstream = match response {
            Ok(r)
                if r.status().is_success()
                    && r.headers()
                        .get("content-type")
                        .and_then(|h| h.to_str().ok())
                        .is_some_and(|s| s.split(';').next() == Some("text/event-stream")) =>
            {
                r
            }
            result => {
                let (err, rejected) = match result {
                    Ok(r) => (
                        upstream_error(r.status()),
                        matches!(r.status().as_u16(), 400 | 401 | 403 | 404 | 422 | 429),
                    ),
                    Err(e) => {
                        let rejected = matches!(
                            e,
                            crate::providers::ProviderError::Connect
                                | crate::providers::ProviderError::InvalidConfiguration
                        );
                        (AppHttpError::from(e), rejected)
                    }
                };
                let _ = repo
                    .finish_operation(
                        p.client,
                        id,
                        if rejected {
                            "rejected"
                        } else {
                            "indeterminate"
                        },
                        rejected.then_some(0),
                        None,
                    )
                    .await;
                let _ = opened.send(Err(err));
                return;
            }
        };
        let _ = opened.send(Ok(()));
        let mut events = UsageEvents::default();
        let mut downstream = Some(tx);
        loop {
            match upstream.chunk().await {
                Ok(Some(chunk)) => {
                    events.feed(&chunk);
                    if let Some(tx) = downstream.as_ref()
                        && !matches!(
                            tokio::time::timeout(
                                std::time::Duration::from_secs(10),
                                tx.send(Ok(chunk))
                            )
                            .await,
                            Ok(Ok(()))
                        )
                    {
                        downstream = None;
                    }
                }
                Ok(None) => break,
                Err(_) => {
                    if let Some(tx) = downstream.take() {
                        let _ =
                            tx.try_send(Err(std::io::Error::other("Responses stream interrupted")));
                    }
                    break;
                }
            }
        }
        let cost = events
            .usage
            .as_ref()
            .filter(|u| u.input_tokens.is_some() && u.output_tokens.is_some())
            .and_then(|u| p.target.pricing.cost(Some(u)));
        let _ = repo
            .finish_operation(
                p.client,
                id,
                if cost.is_some() {
                    "completed"
                } else {
                    "indeterminate"
                },
                cost,
                None,
            )
            .await;
    });
    ready.await.map_err(|_| {
        error(
            StatusCode::BAD_GATEWAY,
            "provider_error",
            "Поток остановлен.",
        )
    })??;
    Ok(Response::builder()
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-store")
        .header("x-gateway-operation", id.to_string())
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap())
}

// Inspect a bounded copy of SSE data; forward the original chunks unchanged.
#[derive(Default)]
struct UsageEvents {
    line: Vec<u8>,
    data: Vec<u8>,
    oversized_line: bool,
    oversized_event: bool,
    usage: Option<TokenUsageDto>,
}

impl UsageEvents {
    const LIMIT: usize = 2 * 1024 * 1024;

    fn feed(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&b| b == b'\n') {
            let line = part.strip_suffix(b"\n").unwrap_or(part);
            self.oversized_line |= self.line.len() + line.len() > Self::LIMIT;
            if !self.oversized_line {
                self.line.extend_from_slice(line);
            }
            if !part.ends_with(b"\n") {
                continue;
            }
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if self.oversized_line {
                self.oversized_event = true;
            } else if self.line.is_empty() {
                if !self.oversized_event {
                    self.finish_event();
                }
                self.data.clear();
                self.oversized_event = false;
            } else if let Some(data) = self.line.strip_prefix(b"data:") {
                self.oversized_event |= self.data.len() + data.len() + 1 > Self::LIMIT;
                if !self.oversized_event {
                    self.data.extend_from_slice(data);
                    self.data.push(b'\n');
                }
            }
            self.line.clear();
            self.oversized_line = false;
        }
    }

    fn finish_event(&mut self) {
        let Ok(event) = serde_json::from_slice::<Value>(&self.data) else {
            return;
        };
        if matches!(
            event["type"].as_str(),
            Some("response.completed" | "response.incomplete" | "response.failed")
        ) {
            self.usage = event.get("response").and_then(response_usage);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_crlf_usage_and_eof() {
        let mut events = UsageEvents::default();
        let bytes=b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\r\ndata: \"response\":{\"usage\":{\"input_tokens\":31,\"output_tokens\":7}}}\r\n\r\n";
        events.feed(&vec![b'x'; UsageEvents::LIMIT + 1]);
        events.feed(b"\r\n\r\n");
        for byte in bytes {
            events.feed(&[*byte]);
        }
        assert_eq!(events.usage.unwrap().input_tokens, Some(31));
        assert!(UsageEvents::default().usage.is_none());
        assert!(!local_tool(&json!({"type":"web_search"})));
        assert!(!local_item(
            &json!({"type":"item_reference","id":"previous"})
        ));
    }
}
