mod events;
use opentelemetry::{
    Context, KeyValue,
    propagation::TextMapPropagator,
    trace::{SpanKind, Status, TraceContextExt, Tracer, TracerProvider},
};
type Error = Box<dyn std::error::Error + Send + Sync>;
use async_trait::async_trait;

use opentelemetry::logs::LoggerProvider;
use opentelemetry_http::{Bytes, HttpClient, HttpError, Request, Response};
use opentelemetry_otlp::{WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::{Resource, logs::SdkLoggerProvider, trace::SdkTracerProvider};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tracing_subscriber::prelude::*;

pub const TIMEOUT: Duration = Duration::from_secs(3);
static LOGS: AtomicU8 = AtomicU8::new(0);
static TRACES: AtomicU8 = AtomicU8::new(0);
static TRACER: OnceLock<SdkTracerProvider> = OnceLock::new();
static LOGGER: OnceLock<SdkLoggerProvider> = OnceLock::new();

pub fn status() -> &'static str {
    if endpoint().is_none() {
        return "disabled";
    }
    match (LOGS.load(Ordering::Relaxed), TRACES.load(Ordering::Relaxed)) {
        (2, _) | (_, 2) => "error",
        (1, 1) => "ok",
        _ => "pending",
    }
}

#[derive(Clone, Debug)]
struct Transport {
    client: reqwest::blocking::Client,
}

#[async_trait]
impl HttpClient for Transport {
    async fn send_bytes(&self, request: Request<Bytes>) -> Result<Response<Bytes>, HttpError> {
        let health = if request.uri().path().ends_with("/logs") {
            &LOGS
        } else {
            &TRACES
        };
        let result = self.client.send_bytes(request).await;
        health.store(
            if result.as_ref().is_ok_and(|r| r.status().is_success()) {
                1
            } else {
                2
            },
            Ordering::Relaxed,
        );
        result
    }
}

fn endpoint() -> Option<String> {
    std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

fn providers() -> Result<(SdkTracerProvider, SdkLoggerProvider), Error> {
    let Some(base) = endpoint() else {
        return Ok((
            SdkTracerProvider::default(),
            SdkLoggerProvider::builder().build(),
        ));
    };
    let base = base.trim_end_matches('/');
    let transport = Transport {
        client: reqwest::blocking::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?,
    };
    let resource = Resource::builder_empty()
        .with_service_name("ai-gateway")
        .build();
    let spans = opentelemetry_otlp::SpanExporter::builder()
        .with_http()
        .with_http_client(transport.clone())
        .with_timeout(TIMEOUT)
        .with_endpoint(format!("{base}/v1/traces"))
        .build()?;
    let logs = opentelemetry_otlp::LogExporter::builder()
        .with_http()
        .with_http_client(transport)
        .with_timeout(TIMEOUT)
        .with_endpoint(format!("{base}/v1/logs"))
        .build()?;
    Ok((
        SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_batch_exporter(spans)
            .build(),
        SdkLoggerProvider::builder()
            .with_resource(resource)
            .with_batch_exporter(logs)
            .build(),
    ))
}

pub async fn init() {
    // The blocking transport belongs to the SDK's bounded batch worker threads.
    let providers = tokio::task::spawn_blocking(providers).await;
    let (tracer, logger) = match providers {
        Ok(Ok(pair)) => pair,
        _ => {
            LOGS.store(2, Ordering::Relaxed);
            eprintln!("Не удалось настроить экспорт OTLP.");
            (
                SdkTracerProvider::default(),
                SdkLoggerProvider::builder().build(),
            )
        }
    };
    let _ = TRACER.set(tracer);
    let layer = events::TechnicalLogs(logger.logger("ai-gateway"));
    let _ = LOGGER.set(logger);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "ai_gateway=info".into()),
        )
        .with(layer)
        .init();
}

pub async fn shutdown() {
    let _ = tokio::task::spawn_blocking(|| {
        if let Some(provider) = TRACER.get() {
            let _ = provider.shutdown();
        }
        if let Some(provider) = LOGGER.get() {
            let _ = provider.shutdown();
        }
    })
    .await;
}

pub fn incoming(headers: &axum::http::HeaderMap) -> Context {
    let traceparent = headers
        .get("traceparent")
        .and_then(|v| v.to_str().ok())
        .map(|v| ("traceparent".to_owned(), v.to_owned()))
        .into_iter()
        .collect::<std::collections::HashMap<_, _>>();
    let parent = opentelemetry_sdk::propagation::TraceContextPropagator::new()
        .extract_with_context(&Context::new(), &traceparent);
    span("gateway.generate", SpanKind::Server, &parent)
}

fn span(name: &'static str, kind: SpanKind, parent: &Context) -> Context {
    let tracer = TRACER
        .get_or_init(SdkTracerProvider::default)
        .tracer("ai-gateway");
    parent.with_span(
        tracer
            .span_builder(name)
            .with_kind(kind)
            .start_with_context(&tracer, parent),
    )
}

pub async fn stage<T, E>(
    name: &'static str,
    kind: SpanKind,
    f: impl std::future::Future<Output = Result<T, E>>,
) -> Result<T, E> {
    use opentelemetry::context::FutureExt;
    let cx = span(name, kind, &Context::current());
    let result = f.with_context(cx.clone()).await;
    if result.is_err() {
        cx.span().set_status(Status::error("operation_failed"));
    }
    result
}

pub fn request_result(id: &str, code: Option<&str>) {
    let cx = Context::current();
    cx.span()
        .set_attribute(KeyValue::new("request_id", id.to_owned()));
    if let Some(code) = code {
        cx.span()
            .set_attribute(KeyValue::new("error_code", code.to_owned()));
        cx.span().set_status(Status::error("generation_failed"));
        crate::technical_log!(
            warn,
            "generation failed",
            request_id = id,
            error_code = code
        );
    }
}

pub async fn overview(
    axum::extract::State(state): axum::extract::State<crate::app::AppState>,
    headers: axum::http::HeaderMap,
) -> Result<axum::Json<serde_json::Value>, crate::app::AppHttpError> {
    let principal = crate::http::auth::require_admin(&state, &headers).await?;
    if principal.global_role != "owner" {
        return Err(crate::app::AppHttpError::forbidden(
            "Диагностика доступна владельцу шлюза",
        ));
    }
    let status = status();
    if matches!(status, "pending" | "error") {
        let _guard = span("diagnostics.check", SpanKind::Internal, &Context::new()).attach();
        crate::technical_log!(info, "administrator checked diagnostic export");
    }
    Ok(axum::Json(serde_json::json!({"status":status})))
}

// Only a literal can name a journal event. The duplicate message field preserves
// normal tracing formatter output for embedders using their own subscriber.
#[macro_export]
macro_rules! technical_log {
    ($level:ident, $message:literal $(, $($fields:tt)+)?) => {
        tracing::$level!(name: $message, $($($fields)+,)? message = $message)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_valid_traceparent_can_continue_a_client_trace() {
        let mut h = axum::http::HeaderMap::new();
        h.insert(
            "traceparent",
            "00-0123456789abcdef0123456789abcdef-1234567890abcdef-01"
                .parse()
                .unwrap(),
        );
        h.insert("tracestate", "untrusted=private-content".parse().unwrap());
        let cx = incoming(&h);
        assert_eq!(
            cx.span().span_context().trace_id().to_string(),
            "0123456789abcdef0123456789abcdef"
        );
        assert_ne!(
            cx.span().span_context().span_id().to_string(),
            "1234567890abcdef"
        );
        assert!(cx.span().span_context().trace_state().header().is_empty());
        h.insert("traceparent", "bad".parse().unwrap());
        let separate = incoming(&h);
        assert!(separate.span().span_context().is_valid());
        assert_ne!(
            separate.span().span_context().trace_id(),
            cx.span().span_context().trace_id()
        );
    }
}
