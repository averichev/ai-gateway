//! Native Responses over TCP. Only the test adapter substitutes the destination.
use super::*;
use ai_gateway::{
    domain::{
        GenerateRequestDto, ProviderGenerateResult, ResolvedRouteRecord, pricing::RoutePricing,
    },
    providers::{ProviderAdapter, ProviderError, ResponsesCapabilities},
};
use axum::{
    body::{Body, Bytes},
    response::{IntoResponse, Response},
};
use std::time::Duration;
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_stream::wrappers::ReceiverStream;

mod metadata;
mod quote;
mod stream;

const OFFICIAL: &str = "https://api.openai.com/v1";
const WAIT: Duration = Duration::from_secs(5);

// Keep the resolved route (including its URL) intact until the actual HTTP send.
// Even an unexpected call in these tests can only reach the local server.
struct LocalTransport {
    provider: OpenAiCompatibleProvider,
    url: String,
}

#[async_trait::async_trait]
impl ProviderAdapter for LocalTransport {
    fn kind(&self) -> &'static str {
        self.provider.kind()
    }

    fn validate_config(&self, route: &ResolvedRouteRecord) -> Result<(), &'static str> {
        self.provider.validate_config(route)
    }

    fn responses_capabilities(
        &self,
        route: &ResolvedRouteRecord,
        pricing: &RoutePricing,
    ) -> Option<ResponsesCapabilities> {
        self.provider.responses_capabilities(route, pricing)
    }

    async fn native_responses(
        &self,
        route: &ResolvedRouteRecord,
        key: &str,
        body: &Value,
        count: bool,
    ) -> Result<reqwest::Response, ProviderError> {
        let mut local = route.clone();
        local.provider_base_url.clone_from(&self.url);
        self.provider
            .native_responses(&local, key, body, count)
            .await
    }

    async fn list_models(&self, _: &str, _: i32, _: &str) -> Result<Vec<String>, ProviderError> {
        panic!("unexpected model lookup")
    }

    async fn generate(
        &self,
        _: &ResolvedRouteRecord,
        _: &GenerateRequestDto,
        _: &str,
    ) -> Result<ProviderGenerateResult, ProviderError> {
        panic!("unexpected chat completion")
    }
}

fn tariff() -> Value {
    json!({"mode":"tariff","source":"fixture","version":"fixture-1",
        "max_input_tokens":5000,"input_counting":"responses",
        "rates":{"input":"2","cached_input":"1","output":"4","write_30m":"2","write_12h":"2"}})
}

fn question() -> Value {
    json!({"model":"smart-default","stream":true,"max_output_tokens":4096,
        "input":[{"role":"user","content":"Партия А стоит 100 тысяч, доставка 20. Партия Б стоит 115 тысяч, доставка 3. Что дешевле?"}]})
}

fn terminal(event: &str, output: Value) -> String {
    let payload = json!({"type": event, "response":{"output":output,
        "usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":20},
            "output_tokens":10,"output_tokens_details":{"reasoning_tokens":7}}}});
    format!("event: {event}\r\ndata: {payload}\r\n\r\n")
}

fn sse(body: impl Into<Body>) -> Response {
    Response::builder()
        .header("content-type", "text/event-stream")
        .body(body.into())
        .unwrap()
}

#[derive(Default)]
struct Calls {
    counts: Vec<Value>,
    generations: Vec<Value>,
    count_replies: VecDeque<Response>,
    streams: VecDeque<Response>,
    pause_count: Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>,
}

type Recorded = Arc<Mutex<Calls>>;

async fn count(State(calls): State<Recorded>, Json(body): Json<Value>) -> Response {
    let (pause, reply) = {
        let mut calls = calls.lock().unwrap();
        calls.counts.push(body);
        (calls.pause_count.take(), calls.count_replies.pop_front())
    };
    if let Some((entered, release)) = pause {
        entered.send(()).unwrap();
        let _ = timeout(WAIT, release).await.unwrap();
    }
    reply.unwrap_or_else(|| {
        Json(json!({"object":"response.input_tokens","input_tokens":100})).into_response()
    })
}

async fn generate(State(calls): State<Recorded>, Json(body): Json<Value>) -> Response {
    let mut calls = calls.lock().unwrap();
    calls.generations.push(body);
    calls.streams.pop_front().unwrap_or_else(|| {
        let output = json!([{"type":"message","content":[{"type":"output_text","text":"Б"}]}]);
        sse(terminal("response.completed", output))
    })
}

struct Fixture {
    h: Harness,
    upstream: Server,
    calls: Recorded,
    http: Client,
}

impl Fixture {
    async fn new(pool: TestPool) -> Self {
        let calls = Arc::new(Mutex::new(Calls::default()));
        let provider = serve(
            Router::new()
                .route("/responses/input_tokens", post(count))
                .route("/responses", post(generate))
                .with_state(calls.clone()),
        )
        .await;
        let registry = ProviderRegistry::new(vec![Arc::new(LocalTransport {
            provider: OpenAiCompatibleProvider::new().unwrap(),
            url: provider.url.clone(),
        })]);
        let h = Harness::with_registry(
            pool,
            ContentPreviewPolicy {
                enabled: true,
                ..Default::default()
            },
            registry,
        )
        .await;
        let f = Self {
            h,
            upstream: provider,
            calls,
            http: Client::builder().timeout(WAIT).build().unwrap(),
        };
        f.provider("mock", OFFICIAL).await;
        f.assign(0, "mock", "gpt-5.5", tariff()).await;
        f
    }

    fn hold_stream(&self) -> mpsc::Sender<Result<Bytes, std::io::Error>> {
        let (tx, rx) = mpsc::channel(8);
        self.calls
            .lock()
            .unwrap()
            .streams
            .push_back(sse(Body::from_stream(ReceiverStream::new(rx))));
        tx
    }

    fn hold_count(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, locked) = oneshot::channel();
        self.calls.lock().unwrap().pause_count = Some((entered, locked));
        (waiting, release)
    }

    async fn admin(&self, tenant: usize, path: &str, payload: Value) -> Value {
        self.http
            .post(format!(
                "{}/api/admin/tenants/{}/{path}",
                self.h.gateway.url, self.h.tenants[tenant]
            ))
            .bearer_auth("admin-session")
            .json(&payload)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn provider(&self, code: &str, base: &str) {
        self.admin(
            0,
            "providers",
            json!({"code":code,"kind":"openai-compatible",
            "base_url":base,"timeout_ms":10000,"api_key":"secret-a"}),
        )
        .await;
    }

    async fn assign(&self, tenant: usize, code: &str, model: &str, pricing: Value) {
        self.admin(
            tenant,
            "model-routes",
            json!({"alias":"smart-default","provider_code":code,
            "external_model":model,"pricing":pricing}),
        )
        .await;
    }

    fn post(&self, path: &str, body: &Value) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}/v1/responses{path}", self.h.gateway.url))
            .bearer_auth("client-a")
            .json(body)
    }

    async fn quote(&self, body: &Value) -> Value {
        self.post("/quote", body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    fn execute(&self, id: Uuid, quote: &Value, body: &Value) -> reqwest::RequestBuilder {
        self.post("", body)
            .header("x-gateway-operation", id.to_string())
            .header("x-gateway-quote", quote["binding"].as_str().unwrap())
    }

    async fn run_stream(&self, id: Uuid, quote: &Value, body: &Value) -> Bytes {
        self.execute(id, quote, body)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap()
    }

    async fn receipt(&self, id: Uuid) -> Value {
        self.http
            .get(format!(
                "{}/api/v1/generate/operations/{id}",
                self.h.gateway.url
            ))
            .bearer_auth("client-a")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    async fn metadata(&self, token: &str) -> reqwest::Response {
        let response = self
            .http
            .get(format!(
                "{}/v1/responses/routes/smart-default",
                self.h.gateway.url
            ))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["cache-control"], "private, no-store");
        response
    }

    async fn assert_route(&self, token: &str, model: &str, free: bool, supported: bool) {
        let value: Value = self
            .metadata(token)
            .await
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            value,
            json!({"model":model, "free":free, "capabilities":{"reasoning_summary":supported}})
        );
        #[derive(serde::Deserialize)]
        struct Legacy {
            model: String,
            free: bool,
        }
        let old: Legacy = serde_json::from_value(value).unwrap();
        assert_eq!(old.model, model);
        assert_eq!(old.free, free);
    }

    async fn assert_totals(&self, counts: usize, generations: usize, operations: i64) {
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM generation_operations")
            .fetch_one(&self.h.pool)
            .await
            .unwrap();
        let calls = self.calls.lock().unwrap();
        assert_eq!(calls.counts.len(), counts);
        assert_eq!(calls.generations.len(), generations);
        assert_eq!(rows, operations);
        assert_eq!(self.h.upstream_hits.load(Ordering::SeqCst), 0);
    }
}

async fn check_error(response: reqwest::Response, status: StatusCode, code: &str) -> Value {
    assert_eq!(response.status(), status);
    let value: Value = response.json().await.unwrap();
    assert!(value["request_id"].as_str().unwrap().starts_with("req_"));
    assert_eq!(value["error"]["code"], code);
    assert!(value["error"]["message"].is_string());
    if code != "unsupported_parameter" {
        assert!(value["error"].get("param").is_none());
    }
    assert!(value.get("model").is_none() && value.get("capabilities").is_none());
    assert!(!value.to_string().contains("upstream-marker"));
    value
}

// Future client policy, deliberately outside the gateway.
fn wants_summary(metadata: &Value, allowed: bool) -> bool {
    allowed && metadata["capabilities"]["reasoning_summary"] == true
}

async fn client_request(gateway: &str, token: &str, mut body: Value, allowed: bool) -> Value {
    let alias = body["model"].as_str().unwrap();
    let route: Value = Client::builder()
        .timeout(WAIT)
        .build()
        .unwrap()
        .get(format!("{gateway}/v1/responses/routes/{alias}"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    if wants_summary(&route, allowed) {
        body["reasoning"] = json!({"summary":"auto"});
    }
    body
}

fn unsupported() -> Value {
    json!({"error":{"type":"invalid_request_error","code":"unsupported_parameter",
        "param":"reasoning.summary","message":"upstream-marker Bearer secret-a"}})
}

fn with_summary() -> Value {
    let mut body = question();
    body["reasoning"] = json!({"summary":"auto"});
    body
}
