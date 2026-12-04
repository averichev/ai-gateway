//! Only explicitly structured technical fields can reach the journal or OTLP.
use opentelemetry::{
    Context,
    logs::{AnyValue, LogRecord, Logger, Severity},
    trace::TraceContextExt,
};
use opentelemetry_sdk::logs::SdkLogger;
use std::fmt;
use tracing::{
    Event, Level, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, layer::Context as LayerContext};

pub(super) struct TechnicalLogs(pub SdkLogger);

#[derive(Default)]
struct Fields {
    values: Vec<(&'static str, AnyValue)>,
}

impl Visit for Fields {
    fn record_debug(&mut self, _: &Field, _: &dyn fmt::Debug) {}
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "error_code" | "request_id" | "status" | "address" | "model_alias" => {
                self.values.push((field.name(), value.to_owned().into()));
            }
            _ => {}
        }
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        if matches!(
            field.name(),
            "attempt"
                | "chunk_count"
                | "input_tokens"
                | "output_tokens"
                | "http_status"
                | "latency_ms"
        ) {
            self.values.push((field.name(), value.into()));
        }
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        if let Ok(value) = i64::try_from(value) {
            self.record_i64(field, value);
        }
    }
}

impl<S: Subscriber> Layer<S> for TechnicalLogs {
    fn on_event(&self, event: &Event<'_>, _: LayerContext<'_, S>) {
        let meta = event.metadata();
        if !meta.target().starts_with("ai_gateway") {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        let body = if meta.name().starts_with("event ") {
            meta.target()
        } else {
            meta.name()
        };
        let level = *meta.level();
        let severity = match level {
            Level::ERROR => Severity::Error,
            Level::WARN => Severity::Warn,
            Level::INFO => Severity::Info,
            Level::DEBUG => Severity::Debug,
            Level::TRACE => Severity::Trace,
        };
        let cx = Context::current();
        let span = cx.span();
        let sc = span.span_context();
        let mut line = format!(
            "{} {level} {} {body}",
            chrono::Utc::now().to_rfc3339(),
            meta.target()
        );
        if sc.is_valid() {
            use fmt::Write;
            let _ = write!(line, " trace_id={} span_id={}", sc.trace_id(), sc.span_id());
        }
        let mut record = self.0.create_log_record();
        record.set_timestamp(std::time::SystemTime::now());
        record.set_severity_number(severity);
        record.set_severity_text(level.as_str());
        record.set_body(body.to_owned().into());
        for (key, value) in fields.values {
            use fmt::Write;
            match &value {
                AnyValue::String(s) => {
                    let _ = write!(line, " {key}={s}");
                }
                AnyValue::Int(n) => {
                    let _ = write!(line, " {key}={n}");
                }
                _ => {}
            }
            record.add_attribute(key, value);
        }
        eprintln!("{line}");
        self.0.emit(record);
    }
}
