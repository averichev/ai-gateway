use super::*;
use serde_json::json;

/// The counter and generation share exactly the same model, conversation and tool definitions.
/// Server-side tools and previous_response_id would introduce inputs or charges outside this quote.
fn counted_input(model: &str, request: &GenerateRequestDto) -> Value {
    let mut input = Vec::new();
    for message in &request.messages {
        match message {
            GenerateMessageDto::System { .. } | GenerateMessageDto::User { .. } => {
                input.push(json!(message))
            }
            GenerateMessageDto::Assistant {
                content,
                tool_calls,
            } => {
                if let Some(text) = content {
                    input.push(json!({"role":"assistant","content":text}));
                }
                for call in tool_calls {
                    input.push(
                        json!({"type":"function_call","call_id":call.id,"name":call.name,
                    "arguments":Value::Object(call.arguments.clone()).to_string()}),
                    );
                }
            }
            GenerateMessageDto::Tool {
                tool_call_id,
                content,
            } => input.push(
                json!({"type":"function_call_output","call_id":tool_call_id,"output":content}),
            ),
        }
    }
    let mut data = json!({"model":model,"input":input});
    if !request.tools.is_empty() {
        data["tools"]=Value::Array(request.tools.iter().map(|t|json!({"type":"function","name":t.name,"description":t.description,"parameters":t.parameters,"strict":false})).collect());
    }
    if let Some(choice) = &request.tool_choice {
        data["tool_choice"] = match choice {
            ToolChoiceDto::Policy(p) => json!(p),
            ToolChoiceDto::Named(n) => json!({"type":"function","name":n.name}),
        };
    }
    data
}

impl OpenAiCompatibleProvider {
    async fn responses_post(
        &self,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        key: &str,
        path: &str,
        data: &Value,
    ) -> Result<Value, ProviderError> {
        let url = parse_base_url(&route.provider_base_url)
            .map_err(|_| ProviderError::InvalidConfiguration)?;
        let upstream = self.request(Method::POST, &url, path, route.provider_timeout_ms, key)?;
        let (status, body) = send_request(upstream.json(data)).await?;
        if !status.is_success() {
            return Err(generation_error(status, &body, request));
        }
        serde_json::from_str(&body)
            .map_err(|_| invalid_response("malformed Responses payload", None))
    }
    pub(super) async fn response_input(
        &self,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        key: &str,
    ) -> Result<i32, ProviderError> {
        let data = counted_input(&route.external_model, request);
        let doc = self
            .responses_post(route, request, key, "responses/input_tokens", &data)
            .await?;
        doc["input_tokens"]
            .as_i64()
            .filter(|n| *n > 0 && doc["object"] == "response.input_tokens")
            .and_then(|n| n.try_into().ok())
            .ok_or_else(|| invalid_response("missing input token count", None))
    }
    pub(super) async fn response_generation(
        &self,
        route: &ResolvedRouteRecord,
        request: &GenerateRequestDto,
        key: &str,
    ) -> Result<ProviderGenerateResult, ProviderError> {
        let mut data = counted_input(&route.external_model, request);
        data["max_output_tokens"] = json!(request.options.max_tokens);
        data["service_tier"] = json!("default");
        data["store"] = json!(false);
        if let Some(t) = request.options.temperature {
            data["temperature"] = json!(t);
        }
        let doc = self
            .responses_post(route, request, key, "responses", &data)
            .await?;
        normalize(doc, request)
    }
}

pub(crate) fn response_usage(doc: &Value) -> Option<TokenUsageDto> {
    let mut usage = TokenUsageDto::from(
        serde_json::from_value::<OpenAiUsagePayload>(doc["usage"].clone()).ok()?,
    );
    usage.provider_created_at = doc["created_at"].as_i64();
    usage.incomplete_breakdown |= doc["service_tier"].as_str().is_some_and(|s| s != "default");
    Some(usage)
}

fn normalize(
    doc: Value,
    request: &GenerateRequestDto,
) -> Result<ProviderGenerateResult, ProviderError> {
    let mut calls = Vec::new();
    let mut texts = Vec::new();
    let mut refused = false;
    let usage = response_usage(&doc);
    let error = || invalid_response("invalid Responses output", usage.clone());
    for item in doc["output"].as_array().ok_or_else(error)? {
        match item["type"].as_str(){
            Some("function_call")=>calls.push(serde_json::from_value(json!({"id":item["call_id"],"type":"function","function":{"name":item["name"],"arguments":item["arguments"]}})).map_err(|_|error())?),
            Some("message")=>for part in item["content"].as_array().ok_or_else(error)?{
                match part["type"].as_str(){
                    Some("output_text")=>texts.push(part["text"].as_str().ok_or_else(error)?),
                    Some("refusal")=>{refused=true;texts.push(part["refusal"].as_str().ok_or_else(error)?);}
                    _=>return Err(error()),
                }
            },
            Some("reasoning")=>{},
            _=>return Err(error()),
        }
    }
    let reason = match doc["status"].as_str() {
        Some("incomplete")
            if doc
                .pointer("/incomplete_details/reason")
                .and_then(Value::as_str)
                == Some("max_output_tokens") =>
        {
            "length"
        }
        Some("incomplete") | Some("completed") if refused => "content_filter",
        Some("completed") if !calls.is_empty() => "tool_calls",
        Some("completed") => "stop",
        _ => return Err(error()),
    };
    let choice = OpenAiChoicePayload {
        finish_reason: Some(reason.into()),
        message: OpenAiChoiceMessagePayload {
            content: (!texts.is_empty()).then(|| Value::String(texts.join(""))),
            tool_calls: Some(calls),
        },
    };
    // Share function name, argument-schema, size and tool-choice validation with Chat Completions.
    let parsed = OpenAiResponsePayload {
        created: doc["created_at"].as_i64(),
        service_tier: doc["service_tier"].as_str().map(str::to_owned),
        usage: None,
        choices: vec![choice],
    };
    let mut result = normalize_response(parsed, request).map_err(|_| error())?;
    result.usage = usage;
    Ok(result)
}
