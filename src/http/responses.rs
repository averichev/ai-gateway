//! Native Responses compatibility surface. A quote binds the complete request to one tenant
//! route. The existing receipt endpoint also serves streaming operations after disconnects.
use crate::{
    app::{AppHttpError, AppState},
    domain::{
        GatewayClientAuthRecord, ResolvedRouteRecord,
        pricing::{CostQuote, fingerprint, route_pricing},
    },
    http::auth::require_gateway_client,
    providers::{ProviderAdapter, openai_compatible::response_usage},
};
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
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

struct Prepared {
    client: Uuid,
    route: ResolvedRouteRecord,
    adapter: Arc<dyn ProviderAdapter>,
    key: String,
    body: Value,
    quote: CostQuote,
}

async fn resolve(
    state: &AppState,
    tenant: Uuid,
    alias: &str,
) -> Result<ResolvedRouteRecord, AppHttpError> {
    state
        .routes_repo
        .resolve_route(tenant, alias)
        .await?
        .filter(|r| {
            r.provider_kind == "openai-compatible"
                && (r.provider_base_url.trim_end_matches('/') == "https://api.openai.com/v1"
                    || route_pricing(r).counts_input())
        })
        .ok_or_else(|| {
            error(
                StatusCode::NOT_FOUND,
                "route_not_found",
                "Требуется активный маршрут с нативным Responses API.",
            )
        })
}

#[utoipa::path(get,path="/v1/responses/routes/{alias}",tag="generation",params(("alias"=String,Path)),responses((status=200),(status=404)),security(("gateway_client"=[])))]
pub async fn route(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(alias): Path<String>,
) -> Result<Json<Value>, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    let route = resolve(&state, client.tenant_id, &alias).await?;
    if state
        .routes_repo
        .get_provider_secret(client.tenant_id, route.provider_id)
        .await?
        .is_none()
    {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "gateway_misconfigured",
            "Ключ маршрута не настроен.",
        ));
    }
    let pricing = route_pricing(&route);
    Ok(Json(
        json!({"model":route.external_model,"free":matches!(pricing,crate::domain::pricing::RoutePricing::Free)}),
    ))
}

async fn prepare(
    state: &AppState,
    client: GatewayClientAuthRecord,
    mut body: Value,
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
    let route = resolve(state, client.tenant_id, alias).await?;
    let adapter = state
        .provider_registry
        .get(&route.provider_kind)
        .ok_or_else(invalid)?;
    let secret = state
        .routes_repo
        .get_provider_secret(client.tenant_id, route.provider_id)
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
    let max = match body.get("max_output_tokens") {
        None => 4096,
        Some(n) => n
            .as_i64()
            .filter(|n| (1..=32768).contains(n))
            .ok_or_else(invalid)? as i32,
    };
    body["model"] = json!(route.external_model);
    body["max_output_tokens"] = max.into();
    body["service_tier"] = "default".into();
    body["store"] = false.into();
    // Client metadata describes the desktop, not the provider's formatted input.
    body.as_object_mut().unwrap().remove("client_metadata");
    let pricing = route_pricing(&route);
    let unbounded = || {
        error(
            StatusCode::CONFLICT,
            "price_unbounded",
            "Не удалось подтвердить стоимость запроса Responses.",
        )
    };
    let input = if pricing.counts_input() {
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
        let mut response = adapter
            .native_responses(&route, &key, &counted, true)
            .await?;
        if !response.status().is_success() {
            return Err(upstream_error(response.status()));
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unbounded())? {
            if data.len() + chunk.len() > 16384 {
                return Err(unbounded());
            }
            data.extend_from_slice(&chunk);
        }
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
    let quote = pricing
        .quote_payload(client.id, &route, ("responses-v1", &body), max, input)
        .ok_or_else(unbounded)?;
    Ok(Prepared {
        client: client.id,
        route,
        adapter,
        key,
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

#[utoipa::path(post,path="/v1/responses/quote",tag="generation",request_body=Value,responses((status=200,body=CostQuote)),security(("gateway_client"=[])))]
pub async fn quote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<CostQuote>, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    Ok(Json(prepare(&state, client, body).await?.quote))
}

#[utoipa::path(post,path="/v1/responses",tag="generation",request_body=Value,params(("X-Gateway-Operation"=Option<Uuid>,Header),("X-Gateway-Quote"=Option<String>,Header)),responses((status=200,description="Native Responses SSE",content_type="text/event-stream"),(status=409)),security(("gateway_client"=[])))]
pub async fn stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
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
        (Some(id), Some(binding)) => {
            let id = id
                .to_str()
                .ok()
                .and_then(|v| v.parse().ok())
                .ok_or_else(invalid)?;
            if state
                .requests_repo
                .operation(client.id, id)
                .await?
                .is_some()
            {
                return Err(exists());
            }
            (id, Some(binding.as_bytes()))
        }
        _ => return Err(invalid()),
    };
    let p = match prepare(&state, client, body).await {
        Ok(prepared) => prepared,
        Err(e) => {
            let mut response = e.into_response();
            response
                .headers_mut()
                .insert("x-gateway-dispatch", "not-started".parse().unwrap());
            return Ok(response);
        }
    };
    if binding.is_some_and(|b| b != p.quote.binding.as_bytes()) {
        return Err(error(
            StatusCode::CONFLICT,
            "quote_changed",
            "Маршрут, тариф или запрос изменились.",
        ));
    }
    let hash = fingerprint(&p.body).ok_or_else(invalid)?;
    let deadline =
        chrono::Utc::now().timestamp_millis() + i64::from(p.route.provider_timeout_ms) + 30000;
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
            .adapter
            .native_responses(&p.route, &p.key, &p.body, false)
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
                    if let Some(tx) = downstream.as_ref() {
                        if !matches!(
                            tokio::time::timeout(
                                std::time::Duration::from_secs(10),
                                tx.send(Ok(chunk))
                            )
                            .await,
                            Ok(Ok(()))
                        ) {
                            downstream = None;
                        }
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
            .terminal
            .as_ref()
            .and_then(response_usage)
            .filter(|u| u.input_tokens.is_some() && u.output_tokens.is_some())
            .and_then(|u| route_pricing(&p.route).cost(Some(&u)));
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
    terminal: Option<Value>,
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
            self.terminal = event.get("response").cloned();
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
        assert_eq!(events.terminal.unwrap()["usage"]["input_tokens"], 31);
        assert!(UsageEvents::default().terminal.is_none());
        assert!(!local_tool(&json!({"type":"web_search"})));
        assert!(!local_item(
            &json!({"type":"item_reference","id":"previous"})
        ));
    }
}
