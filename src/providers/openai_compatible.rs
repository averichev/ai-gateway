use std::{collections::HashSet, time::Duration};

use async_trait::async_trait;
use reqwest::{Client, Method, RequestBuilder, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    domain::{
        FinishReason, GenerateMessageDto, GenerateRequestDto, ProviderGenerateResult,
        ResolvedRouteRecord, TokenUsageDto, ToolCallDto, ToolChoiceDto, ToolChoicePolicy,
        ToolDefinitionDto,
        pricing::RoutePricing,
        validation::{MAX_TOOLS, valid_tool_call},
    },
    providers::{ProviderAdapter, ProviderError, ResponsesCapabilities, Support},
};

#[path = "openai_responses.rs"]
mod responses;
pub(crate) use responses::response_usage;

const MAX_UPSTREAM_BODY_BYTES: usize = 4 * 1024 * 1024;

pub struct OpenAiCompatibleProvider {
    client: Client,
}

impl OpenAiCompatibleProvider {
    pub fn new() -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .user_agent("ai-gateway-mvp/0.1")
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()?;
        Ok(Self { client })
    }

    fn request(
        &self,
        method: Method,
        base_url: &Url,
        path: &str,
        timeout_ms: i32,
        api_key: &str,
    ) -> Result<RequestBuilder, ProviderError> {
        if timeout_ms <= 0 {
            return Err(ProviderError::InvalidConfiguration);
        }
        let url = format!("{}/{path}", base_url.as_str().trim_end_matches('/'));
        Ok(self
            .client
            .request(method, url)
            .bearer_auth(api_key)
            .timeout(Duration::from_millis(timeout_ms as u64)))
    }
}

fn parse_base_url(base_url: &str) -> Result<Url, &'static str> {
    let url = Url::parse(base_url).map_err(|_| "Укажите корректный HTTP(S) base URL провайдера")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Base URL должен использовать HTTP(S), без credentials, query и fragment");
    }
    Ok(url)
}

// Exact API IDs only. See docs/reasoning-summary-report.md for snapshots, defaults and
// OpenAI's supports_reasoning_summary_parameter / supports_reasoning_summaries flags.
fn reasoning_summary(model: &str) -> Support {
    match model {
        "gpt-5.5" | "gpt-5.5-2026-04-23" | "gpt-5.6-sol" | "gpt-5.6-terra" | "gpt-5.6-luna"
        | "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.3-astra" => Support::Supported,
        // Documented non-reasoning model. Do not infer this from effort=none by default.
        "gpt-4.1" | "gpt-4.1-2025-04-14" => Support::Unsupported,
        _ => Support::Unknown,
    }
}

pub(crate) fn summary_rejected(data: &[u8]) -> bool {
    serde_json::from_slice::<OpenAiErrorPayload>(data).is_ok_and(|payload| {
        payload.error.code.as_deref() == Some("unsupported_parameter")
            && payload.error.param.as_deref() == Some("reasoning.summary")
    })
}

async fn send_request(request: RequestBuilder) -> Result<(StatusCode, String), ProviderError> {
    let mut response = request.send().await.map_err(map_transport_error)?;
    let status = response.status();
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(map_transport_error)? {
        if body.len() + chunk.len() > MAX_UPSTREAM_BODY_BYTES {
            return Err(invalid_response("response exceeds 4 MiB", None));
        }
        body.extend_from_slice(&chunk);
    }
    let body =
        String::from_utf8(body).map_err(|_| invalid_response("response is not UTF-8", None))?;
    Ok((status, body))
}

#[async_trait]
impl ProviderAdapter for OpenAiCompatibleProvider {
    fn kind(&self) -> &'static str {
        "openai-compatible"
    }

    fn validate_config(&self, route: &ResolvedRouteRecord) -> Result<(), &'static str> {
        parse_base_url(&route.provider_base_url).map(|_| ())
    }

    fn responses_capabilities(
        &self,
        route: &ResolvedRouteRecord,
        pricing: &RoutePricing,
    ) -> Option<ResponsesCapabilities> {
        let official = parse_base_url(&route.provider_base_url)
            .is_ok_and(|url| url.as_str().trim_end_matches('/') == "https://api.openai.com/v1");
        if official {
            Some(ResponsesCapabilities {
                reasoning_summary: reasoning_summary(&route.external_model),
            })
        } else {
            pricing.counts_input().then(ResponsesCapabilities::default)
        }
    }

    async fn list_models(
        &self,
        base_url: &str,
        timeout_ms: i32,
        api_key: &str,
    ) -> Result<Vec<String>, ProviderError> {
        let base_url = parse_base_url(base_url).map_err(|_| ProviderError::InvalidConfiguration)?;
        let request = self.request(Method::GET, &base_url, "models", timeout_ms, api_key)?;
        let (status, body) = send_request(request).await?;
        if !status.is_success() {
            return Err(ProviderError::Upstream {
                status: status.as_u16(),
                hint: None,
            });
        }
        let list: OpenAiModelList = serde_json::from_str(&body)
            .map_err(|_| invalid_response("malformed model list", None))?;
        let mut ids: Vec<_> = list
            .data
            .iter()
            .map(|model| model.id.trim())
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Ok(ids)
    }

    async fn native_responses(
        &self,
        route: &ResolvedRouteRecord,
        key: &str,
        body: &Value,
        count: bool,
    ) -> Result<reqwest::Response, ProviderError> {
        let base = parse_base_url(&route.provider_base_url)
            .map_err(|_| ProviderError::InvalidConfiguration)?;
        let path = if count {
            "responses/input_tokens"
        } else {
            "responses"
        };
        self.request(Method::POST, &base, path, route.provider_timeout_ms, key)?
            .json(body)
            .send()
            .await
            .map_err(map_transport_error)
    }

    async fn count_response_input(
        &self,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        key: &str,
    ) -> Result<i32, ProviderError> {
        self.response_input(route, request, key).await
    }

    async fn generate_response(
        &self,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        key: &str,
    ) -> Result<ProviderGenerateResult, ProviderError> {
        self.response_generation(route, request, key).await
    }

    async fn generate(
        &self,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        api_key: &str,
    ) -> Result<ProviderGenerateResult, ProviderError> {
        if route.external_model.trim().is_empty() {
            return Err(ProviderError::InvalidConfiguration);
        }
        let base_url = parse_base_url(&route.provider_base_url)
            .map_err(|_| ProviderError::InvalidConfiguration)?;
        let upstream = self.request(
            Method::POST,
            &base_url,
            "chat/completions",
            route.provider_timeout_ms,
            api_key,
        )?;
        let payload =
            OpenAiRequestPayload::from_generate_request(&route.external_model, &base_url, request);
        let (status, body) = send_request(upstream.json(&payload)).await?;
        if !status.is_success() {
            return Err(generation_error(status, &body, request));
        }
        let parsed: OpenAiResponsePayload = serde_json::from_str(&body).map_err(|_| {
            // Keep reported usage even when a malformed choice cannot decode.
            let usage = serde_json::from_str::<OpenAiUsageEnvelope>(&body)
                .ok()
                .and_then(|envelope| envelope.usage)
                .map(TokenUsageDto::from);
            invalid_response("malformed completion payload", usage)
        })?;
        normalize_response(parsed, request)
    }
}

#[derive(Deserialize)]
struct OpenAiModelList {
    data: Vec<OpenAiModel>,
}

#[derive(Deserialize)]
struct OpenAiModel {
    id: String,
}

fn invalid_response(message: &str, usage: Option<TokenUsageDto>) -> ProviderError {
    ProviderError::InvalidResponse {
        message: message.to_owned(),
        usage,
    }
}

fn normalize_response(
    parsed: OpenAiResponsePayload,
    request: &GenerateRequestDto,
) -> Result<ProviderGenerateResult, ProviderError> {
    let usage = parsed.usage.map(|raw| {
        let mut usage = TokenUsageDto::from(raw);
        usage.provider_created_at = parsed.created;
        if let (Some(expected), Some(reported)) =
            (&request.options.service_tier, &parsed.service_tier)
        {
            usage.incomplete_breakdown |= expected != reported;
        }
        usage
    });
    let invalid = |message: &str| invalid_response(message, usage.clone());
    let choice = parsed
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| invalid("missing choices[0]"))?;
    let content = choice.message.content;
    let output_text = match content {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text),
        Some(Value::Array(parts)) => {
            let text = parts
                .iter()
                .map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| invalid("invalid text content parts"))?
                .join("");
            Some(text)
        }
        _ => return Err(invalid("invalid message.content")),
    };
    let upstream_calls = choice.message.tool_calls.unwrap_or_default();
    if upstream_calls.len() > MAX_TOOLS {
        return Err(invalid("too many tool calls"));
    }
    let mut ids = HashSet::new();
    let mut tool_calls = Vec::with_capacity(upstream_calls.len());
    for call in upstream_calls {
        if call.kind != "function" || call.function.arguments.len() > 64 * 1024 {
            return Err(invalid("invalid tool call type or arguments size"));
        }
        let arguments = serde_json::from_str(&call.function.arguments)
            .map_err(|_| invalid("tool arguments must be a JSON object"))?;
        let call = ToolCallDto {
            id: call.id,
            name: call.function.name,
            arguments,
        };
        if !valid_tool_call(&call) || !ids.insert(call.id.clone()) {
            return Err(invalid("invalid tool call or duplicate id"));
        }
        let definition = request
            .tools
            .iter()
            .find(|tool| tool.name == call.name)
            .ok_or_else(|| invalid("provider selected an undeclared tool"))?;
        let validator = definition
            .validator()
            .map_err(|_| invalid("invalid tool schema"))?;
        if !validator.is_valid(&Value::Object(call.arguments.clone())) {
            return Err(invalid("tool arguments do not match the declared schema"));
        }
        match &request.tool_choice {
            Some(ToolChoiceDto::Policy(ToolChoicePolicy::None)) => {
                return Err(invalid("provider ignored tool_choice none"));
            }
            Some(ToolChoiceDto::Named(named)) if named.name != call.name => {
                return Err(invalid("provider ignored named tool_choice"));
            }
            _ => {}
        }
        tool_calls.push(call);
    }
    let finish_reason = match choice.finish_reason.as_deref() {
        Some("length") => FinishReason::Length,
        Some("content_filter") => FinishReason::ContentFilter,
        Some("tool_calls") => FinishReason::ToolCalls,
        Some("stop") | None => {
            if tool_calls.is_empty() {
                FinishReason::Stop
            } else {
                FinishReason::ToolCalls
            }
        }
        _ => FinishReason::Unknown,
    };
    if finish_reason == FinishReason::ToolCalls && tool_calls.is_empty() {
        return Err(invalid("tool_calls finish reason without tool calls"));
    }
    if !tool_calls.is_empty() && finish_reason != FinishReason::ToolCalls {
        return Err(invalid("incomplete or inconsistent tool completion"));
    }
    if tool_calls.is_empty() && output_text.is_none() {
        return Err(invalid("missing message.content and tool_calls"));
    }
    if tool_calls.is_empty()
        && finish_reason == FinishReason::Stop
        && matches!(
            request.tool_choice,
            Some(ToolChoiceDto::Policy(ToolChoicePolicy::Required)) | Some(ToolChoiceDto::Named(_))
        )
    {
        return Err(invalid("provider did not return the required tool call"));
    }
    Ok(ProviderGenerateResult {
        output_text: output_text.unwrap_or_default(),
        tool_calls,
        finish_reason,
        usage,
    })
}

fn map_transport_error(error: reqwest::Error) -> ProviderError {
    // reqwest errors may contain URLs with secret query parameters.
    if error.is_connect() {
        ProviderError::Connect
    } else if error.is_timeout() {
        ProviderError::Timeout("request timed out".to_owned())
    } else {
        ProviderError::Transport("upstream request failed".to_owned())
    }
}

fn generation_error(status: StatusCode, body: &str, request: &GenerateRequestDto) -> ProviderError {
    let mut hint = None;
    if matches!(
        status,
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY | StatusCode::NOT_IMPLEMENTED
    ) && let Ok(payload) = serde_json::from_str::<OpenAiErrorPayload>(body)
    {
        let error = payload.error;
        hint = match error.rejected_parameter() {
            Some("temperature") if request.options.temperature.is_some() => Some(
                "Отклонён параметр «Температура» (options.temperature). Повторите запрос без него.",
            ),
            Some("max_tokens" | "max_completion_tokens")
                if request.options.max_tokens.is_some() =>
            {
                Some(
                    "Отклонён параметр «Максимум токенов ответа» (options.max_tokens). Измените лимит или уберите его.",
                )
            }
            _ if request.uses_tools() && is_tool_calling_unsupported(&error) => {
                return ProviderError::ToolCallingNotSupported;
            }
            _ => None,
        };
    }
    ProviderError::Upstream {
        status: status.as_u16(),
        hint,
    }
}

fn is_tool_calling_unsupported(error: &OpenAiErrorDetails) -> bool {
    let message = error.message.to_ascii_lowercase();
    let mentions_tools = [
        "tools",
        "tool_choice",
        "tool_calls",
        "tool calling",
        "function calling",
    ]
    .iter()
    .any(|word| message.contains(word))
        || error.param.as_deref().is_some_and(|param| {
            param.starts_with("tools")
                || param.starts_with("tool_choice")
                || param.contains("tool_calls")
        });
    mentions_tools
        && (error.code.as_deref().is_some_and(|code| {
            matches!(
                code,
                "unsupported_parameter" | "unsupported_value" | "not_supported"
            )
        }) || [
            "not support",
            "unsupported",
            "not available",
            "does not allow",
        ]
        .iter()
        .any(|word| message.contains(word)))
}

#[derive(Debug, Serialize)]
struct OpenAiRequestPayload<'a> {
    model: &'a str,
    messages: Vec<OpenAiMessagePayload<'a>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<OpenAiToolDefinitionPayload<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<OpenAiToolChoicePayload<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<&'a str>,
    #[serde(flatten)]
    token_limit: Option<OpenAiTokenLimit>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
enum OpenAiTokenLimit {
    MaxCompletionTokens(i32),
    MaxTokens(i32),
}

impl<'a> OpenAiRequestPayload<'a> {
    fn from_generate_request(
        model: &'a str,
        base_url: &Url,
        request: &'a GenerateRequestDto,
    ) -> Self {
        Self {
            model,
            messages: request
                .messages
                .iter()
                .map(OpenAiMessagePayload::from)
                .collect(),
            tools: request
                .tools
                .iter()
                .map(|tool| OpenAiToolDefinitionPayload {
                    kind: "function",
                    function: tool,
                })
                .collect(),
            tool_choice: request.tool_choice.as_ref().map(|choice| match choice {
                ToolChoiceDto::Policy(policy) => OpenAiToolChoicePayload::Policy(policy),
                ToolChoiceDto::Named(named) => OpenAiToolChoicePayload::Named {
                    kind: "function",
                    function: OpenAiNamedFunction { name: &named.name },
                },
            }),
            temperature: request.options.temperature,
            service_tier: request.options.service_tier.as_deref(),
            token_limit: request.options.max_tokens.map(|limit| {
                if base_url.origin().ascii_serialization() == "https://api.openai.com" {
                    OpenAiTokenLimit::MaxCompletionTokens(limit)
                } else {
                    OpenAiTokenLimit::MaxTokens(limit)
                }
            }),
        }
    }
}

#[derive(Debug, Serialize)]
struct OpenAiMessagePayload<'a> {
    role: &'static str,
    content: Option<&'a str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tool_calls: Vec<OpenAiToolCallPayload>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
}

impl<'a> From<&'a GenerateMessageDto> for OpenAiMessagePayload<'a> {
    fn from(message: &'a GenerateMessageDto) -> Self {
        let (role, content, calls, tool_call_id) = match message {
            GenerateMessageDto::System { content } => {
                ("system", Some(content.as_str()), &[][..], None)
            }
            GenerateMessageDto::User { content } => ("user", Some(content.as_str()), &[][..], None),
            GenerateMessageDto::Assistant {
                content,
                tool_calls,
            } => ("assistant", content.as_deref(), tool_calls.as_slice(), None),
            GenerateMessageDto::Tool {
                content,
                tool_call_id,
            } => (
                "tool",
                Some(content.as_str()),
                &[][..],
                Some(tool_call_id.as_str()),
            ),
        };
        Self {
            role,
            content,
            tool_call_id,
            tool_calls: calls
                .iter()
                .map(|call| OpenAiToolCallPayload {
                    id: call.id.clone(),
                    kind: "function".to_owned(),
                    function: OpenAiFunctionCallPayload {
                        name: call.name.clone(),
                        arguments: Value::Object(call.arguments.clone()).to_string(),
                    },
                })
                .collect(),
        }
    }
}

#[derive(Debug, Serialize)]
struct OpenAiToolDefinitionPayload<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    function: &'a ToolDefinitionDto,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum OpenAiToolChoicePayload<'a> {
    Policy(&'a ToolChoicePolicy),
    Named {
        #[serde(rename = "type")]
        kind: &'static str,
        function: OpenAiNamedFunction<'a>,
    },
}

#[derive(Debug, Serialize)]
struct OpenAiNamedFunction<'a> {
    name: &'a str,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiToolCallPayload {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    function: OpenAiFunctionCallPayload,
}

#[derive(Debug, Serialize, Deserialize)]
struct OpenAiFunctionCallPayload {
    name: String,
    arguments: String,
}

#[derive(Debug, Deserialize)]
struct OpenAiResponsePayload {
    created: Option<i64>,
    service_tier: Option<String>,
    choices: Vec<OpenAiChoicePayload>,
    #[serde(default)]
    usage: Option<OpenAiUsagePayload>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChoicePayload {
    message: OpenAiChoiceMessagePayload,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChoiceMessagePayload {
    #[serde(default)]
    content: Option<Value>,
    #[serde(default)]
    tool_calls: Option<Vec<OpenAiToolCallPayload>>,
}

#[derive(Debug, Deserialize)]
struct OpenAiUsagePayload {
    prompt_cache_hit_tokens: Option<i32>,
    prompt_cache_miss_tokens: Option<i32>,
    #[serde(default)]
    #[serde(alias = "input_tokens")]
    prompt_tokens: Option<i32>,
    #[serde(default, alias = "input_tokens_details")]
    prompt_tokens_details: Option<CacheUsage>,

    #[serde(default)]
    #[serde(alias = "output_tokens")]
    completion_tokens: Option<i32>,
}

#[derive(Debug, Deserialize, Default)]
struct CacheUsage {
    cached_tokens: Option<i32>,
    cache_write_tokens: Option<i32>,
    cache_write_tokens_details: Option<WriteUsage>,
}
#[derive(Debug, Deserialize)]
struct WriteUsage {
    ttl_30m_tokens: Option<i32>,
    ttl_12h_tokens: Option<i32>,
}

impl From<OpenAiUsagePayload> for TokenUsageDto {
    fn from(usage: OpenAiUsagePayload) -> Self {
        let cache = usage.prompt_tokens_details.unwrap_or_default();
        let (short, long, incomplete) = match cache.cache_write_tokens_details {
            Some(parts) => {
                let short = parts.ttl_30m_tokens.unwrap_or(0);
                let long = parts.ttl_12h_tokens.unwrap_or(0);
                (
                    Some(short),
                    Some(long),
                    cache
                        .cache_write_tokens
                        .is_some_and(|total| short.checked_add(long) != Some(total)),
                )
            }
            // Chat Completions uses the default short write lifetime.
            None => (cache.cache_write_tokens, None, false),
        };
        Self {
            provider_created_at: None,
            cached_input_tokens: cache.cached_tokens.or(usage.prompt_cache_hit_tokens),
            cache_write_short_tokens: short,
            cache_write_long_tokens: long,
            incomplete_breakdown: incomplete
                || cache
                    .cached_tokens
                    .zip(usage.prompt_cache_hit_tokens)
                    .is_some_and(|(a, b)| a != b)
                || usage
                    .prompt_cache_hit_tokens
                    .zip(usage.prompt_cache_miss_tokens)
                    .is_some_and(|(hits, misses)| hits.checked_add(misses) != usage.prompt_tokens),
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
        }
    }
}

#[derive(Deserialize)]
struct OpenAiUsageEnvelope {
    usage: Option<OpenAiUsagePayload>,
}

#[derive(Deserialize)]
struct OpenAiErrorPayload {
    error: OpenAiErrorDetails,
}

#[derive(Deserialize)]
struct OpenAiErrorDetails {
    #[serde(default)]
    message: String,
    param: Option<String>,
    code: Option<String>,
}

impl OpenAiErrorDetails {
    fn rejected_parameter(&self) -> Option<&str> {
        self.param.as_deref().or_else(|| {
            let quoted = self
                .message
                .strip_prefix("Unsupported parameter: '")
                .or_else(|| self.message.strip_prefix("Unsupported value: '"))?;
            quoted.split_once('\'').map(|(name, _)| name)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use axum::{
        Json, Router,
        extract::State,
        http::{HeaderMap, StatusCode, header},
        routing::post,
    };
    use serde_json::{Value, json};
    use tokio::net::TcpListener;

    use super::*;
    use crate::domain::{GenerateMessageDto, GenerateOptionsDto};

    #[derive(Clone)]
    struct MockApiState {
        request_count: Arc<AtomicUsize>,
    }

    #[test]
    fn optional_generation_controls_follow_the_configured_endpoint() {
        let messages = json!([{"role": "user", "content": "Кто ты?"}]);
        let defaults: GenerateRequestDto = serde_json::from_value(json!({
            "model": "smart-default", "messages": messages
        }))
        .unwrap();
        let mut custom = defaults.clone();
        custom.options.temperature = Some(0.0);
        custom.options.max_tokens = Some(256);

        for (endpoint, limit_field) in [
            ("https://API.openai.com:443/v1/", "max_completion_tokens"),
            ("https://api.openai.com.proxy.example/v1", "max_tokens"),
        ] {
            let url = Url::parse(endpoint).unwrap();
            let payload = |request: &GenerateRequestDto| {
                serde_json::to_value(OpenAiRequestPayload::from_generate_request(
                    "gpt-6.2-sol",
                    &url,
                    request,
                ))
                .unwrap()
            };
            let mut expected = json!({"model": "gpt-6.2-sol", "messages": messages});
            assert_eq!(payload(&defaults), expected);
            expected[limit_field] = json!(256);
            expected["temperature"] = json!(0.0);
            assert_eq!(payload(&custom), expected);
        }
    }

    #[test]
    fn rejection_hints_only_name_known_options_present_in_the_request() {
        let request: GenerateRequestDto = serde_json::from_value(json!({
            "model": "test", "messages": [{"role":"user", "content":"test"}],
            "options": {"temperature": 0.2, "max_tokens": 128}
        }))
        .unwrap();
        for (param, option) in [
            ("temperature", Some("options.temperature")),
            ("max_completion_tokens", Some("options.max_tokens")),
            ("private-parameter", None),
        ] {
            let body = json!({"error": {"param": param, "code": "unsupported_value", "message": "private-prompt"}}).to_string();
            let error = generation_error(StatusCode::BAD_REQUEST, &body, &request);
            let message = error.client_message();
            assert_eq!(error.client_code(), "provider_error");
            assert!(message.contains("400"));
            if let Some(option) = option {
                assert!(message.contains(option));
            } else {
                assert!(!message.contains("options."));
            }
            assert!(!message.contains("private"));
            assert!(!error.safe_diagnostic().contains("private"));
        }
        let mut defaults = request;
        defaults.options = GenerateOptionsDto::default();
        let body = r#"{"error":{"param":"temperature"}}"#;
        let error = generation_error(StatusCode::BAD_REQUEST, body, &defaults);
        assert!(!error.client_message().contains("options.temperature"));
    }

    #[tokio::test]
    async fn generate_sends_request_to_api_and_returns_response() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route("/chat/completions", post(handle_chat_completions))
            .with_state(MockApiState {
                request_count: request_count.clone(),
            });
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let provider = OpenAiCompatibleProvider::new().unwrap();
        let route = ResolvedRouteRecord {
            tariff_json: None,
            provider_id: uuid::Uuid::new_v4(),
            external_model: "external-test-model".to_owned(),
            provider_code: "mock-provider".to_owned(),
            provider_kind: "openai-compatible".to_owned(),
            provider_base_url: format!("http://{address}"),
            provider_timeout_ms: 1_000,
        };
        let request = GenerateRequestDto {
            model: "test-model".to_owned(),
            messages: vec![GenerateMessageDto::User {
                content: "ping".to_owned(),
            }],
            tools: vec![],
            tool_choice: None,
            options: GenerateOptionsDto {
                service_tier: None,
                temperature: Some(0.2),
                max_tokens: Some(32),
            },
        };

        let response = provider
            .generate(&route, &request, "test-token")
            .await
            .unwrap();

        server.abort();
        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .expect("mock API server did not stop")
            .expect_err("mock API server stopped without abort");

        assert_eq!(request_count.load(Ordering::SeqCst), 1);
        assert_eq!(response.output_text, "pong");
        assert_eq!(response.finish_reason, FinishReason::Stop);
        assert_eq!(
            response.usage.as_ref().and_then(|usage| usage.input_tokens),
            Some(7)
        );
        assert_eq!(
            response
                .usage
                .as_ref()
                .and_then(|usage| usage.output_tokens),
            Some(3)
        );
    }

    #[tokio::test]
    async fn generate_does_not_retry_when_model_rejects_max_tokens() {
        let request_count = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/chat/completions",
                post(handle_chat_completions_requiring_max_completion_tokens),
            )
            .with_state(MockApiState {
                request_count: request_count.clone(),
            });
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let provider = OpenAiCompatibleProvider::new().unwrap();
        let route = ResolvedRouteRecord {
            tariff_json: None,
            provider_id: uuid::Uuid::new_v4(),
            external_model: "external-test-model".to_owned(),
            provider_code: "mock-provider".to_owned(),
            provider_kind: "openai-compatible".to_owned(),
            provider_base_url: format!("http://{address}"),
            provider_timeout_ms: 1_000,
        };
        let request = GenerateRequestDto {
            model: "test-model".to_owned(),
            messages: vec![GenerateMessageDto::User {
                content: "ping".to_owned(),
            }],
            tools: vec![],
            tool_choice: None,
            options: GenerateOptionsDto {
                service_tier: None,
                temperature: Some(0.2),
                max_tokens: Some(32),
            },
        };

        let error = provider
            .generate(&route, &request, "test-token")
            .await
            .unwrap_err();
        assert_eq!(error.client_code(), "provider_error");
        assert_eq!(error.upstream_status(), Some(400));
        assert!(error.client_message().contains("options.max_tokens"));

        server.abort();
        tokio::time::timeout(Duration::from_secs(1), server)
            .await
            .expect("mock API server did not stop")
            .expect_err("mock API server stopped without abort");

        assert_eq!(request_count.load(Ordering::SeqCst), 1);
    }

    async fn handle_chat_completions(
        State(state): State<MockApiState>,
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        state.request_count.fetch_add(1, Ordering::SeqCst);

        assert_eq!(
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer test-token")
        );
        assert_eq!(payload["model"], json!("external-test-model"));
        assert_eq!(payload["messages"][0]["role"], json!("user"));
        assert_eq!(payload["messages"][0]["content"], json!("ping"));
        assert_eq!(payload["max_tokens"], json!(32));
        assert_eq!(payload["temperature"].as_f64(), Some(0.2));

        (
            StatusCode::OK,
            Json(json!({
                "choices": [
                    {
                        "message": {
                            "content": "pong"
                        },
                        "finish_reason": "stop"
                    }
                ],
                "usage": {
                    "prompt_tokens": 7,
                    "completion_tokens": 3
                }
            })),
        )
    }

    async fn handle_chat_completions_requiring_max_completion_tokens(
        State(state): State<MockApiState>,
        headers: HeaderMap,
        Json(payload): Json<Value>,
    ) -> (StatusCode, Json<Value>) {
        assert_eq!(
            headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer test-token")
        );
        assert_eq!(payload["model"], json!("external-test-model"));
        assert_eq!(payload["messages"][0]["role"], json!("user"));
        assert_eq!(payload["messages"][0]["content"], json!("ping"));
        assert_eq!(payload["temperature"].as_f64(), Some(0.2));

        match state.request_count.fetch_add(1, Ordering::SeqCst) {
            0 => {
                assert_eq!(payload["max_tokens"], json!(32));
                assert!(payload.get("max_completion_tokens").is_none());

                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead."
                        }
                    })),
                )
            }
            1 => {
                assert!(payload.get("max_tokens").is_none());
                assert_eq!(payload["max_completion_tokens"], json!(32));

                (
                    StatusCode::OK,
                    Json(json!({
                        "choices": [
                            {
                                "message": {
                                    "content": "pong"
                                },
                                "finish_reason": "stop"
                            }
                        ]
                    })),
                )
            }
            count => panic!("unexpected request count {count}"),
        }
    }
}
