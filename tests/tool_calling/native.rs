use super::*;
use axum::{
    body::{Body, Bytes},
    response::Response,
};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_stream::wrappers::ReceiverStream;

const FIRST: &[u8]=b"event: response.output_item.done\ndata: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"function_call\",\"call_id\":\"call_1\"}}\n\n";
const LAST: &[u8]=b"event: response.completed\r\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":100,\"input_tokens_details\":{\"cached_tokens\":20},\"output_tokens\":10}}}\r\n\r\n";

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn native_stream_disconnect_replay_and_unknown_usage(pool: TestPool) {
    let h = Harness::new(pool).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(Notify::new());
    let upstream = serve(
        Router::new()
            .route(
                "/responses/input_tokens",
                post(|Json(raw): Json<Value>| async move {
                    if raw["instructions"] == "reject-count" {
                        return (StatusCode::TOO_MANY_REQUESTS, Json(Value::Null));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({"object":"response.input_tokens","input_tokens":100})),
                    )
                }),
            )
            .route(
                "/responses",
                post({
                    let hits = hits.clone();
                    let release = release.clone();
                    move |headers: HeaderMap, Json(body): Json<Value>| {
                        let hits = hits.clone();
                        let release = release.clone();
                        async move {
                            assert_eq!(headers["authorization"], "Bearer secret-a");
                            assert_eq!(body["model"], "gpt-5.4");
                            let n = hits.fetch_add(1, Ordering::SeqCst);
                            let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(2);
                            tx.send(Ok(Bytes::from_static(FIRST))).await.unwrap();
                            if n == 0 {
                                tokio::spawn(async move {
                                    release.notified().await;
                                    tx.send(Ok(Bytes::from_static(LAST))).await.unwrap();
                                });
                            }
                            Response::builder()
                                .header("content-type", "text/event-stream")
                                .body(Body::from_stream(ReceiverStream::new(rx)))
                                .unwrap()
                        }
                    }
                }),
            ),
    )
    .await;
    let routes = RoutesRepository::new(h.pool.clone());
    routes
        .save_provider(
            h.tenants[0],
            &SaveProviderRequestDto {
                code: "mock".into(),
                kind: "openai-compatible".into(),
                base_url: upstream.url.clone(),
                is_enabled: true,
                timeout_ms: 5000,
                api_key: None,
            },
        )
        .await
        .unwrap();
    let route=serde_json::from_value(json!({"alias":"native","provider_code":"mock","external_model":"gpt-5.4",
        "pricing":{"mode":"tariff","source":"fixture","version":"fixture-1","max_input_tokens":5000,"input_counting":"responses",
        "rates":{"input":"2","cached_input":"1","output":"4","write_30m":"2","write_12h":"2"}}})).unwrap();
    routes.save_model_route(h.tenants[0], &route).await.unwrap();
    let c = Client::new();
    let url = format!("{}/v1/responses", h.gateway.url);
    let status = |key: &str| c.get(format!("{url}/routes/native")).bearer_auth(key);
    assert_eq!(
        status("client-a")
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()["model"],
        "gpt-5.4"
    );
    assert_eq!(
        status("client-b").send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let body = json!({"model":"native","stream":true,"input":[{"role":"user","content":"read the selected file"}],"max_output_tokens":20});
    let quote: Value = c
        .post(format!("{url}/quote"))
        .bearer_auth("client-a")
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(quote["ceiling_micro"], 280);
    let send = |id: Uuid, payload: &Value| {
        c.post(&url)
            .bearer_auth("client-a")
            .header("x-gateway-operation", id.to_string())
            .header("x-gateway-quote", quote["binding"].as_str().unwrap())
            .json(payload)
    };
    let receipt = |id: Uuid| {
        c.get(format!("{}/api/v1/generate/operations/{id}", h.gateway.url))
            .bearer_auth("client-a")
    };
    let id = Uuid::new_v4();
    let mut uncounted = body.clone();
    uncounted["instructions"] = "reject-count".into();
    let failed = send(id, &uncounted).send().await.unwrap();
    assert_eq!(failed.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(failed.headers()["x-gateway-dispatch"], "not-started");
    assert_eq!(
        receipt(id).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    let mut changed = body.clone();
    changed["input"][0]["content"] = "different input".into();
    assert_eq!(
        send(id, &changed).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    let mut stream = send(id, &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(stream.chunk().await.unwrap().unwrap().as_ref(), FIRST);
    drop(stream);
    assert_eq!(
        send(id, &body).send().await.unwrap().status(),
        StatusCode::CONFLICT
    );
    release.notify_one();
    let billed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let value: Value = receipt(id).send().await.unwrap().json().await.unwrap();
            if value["state"] != "pending" {
                break value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(billed["state"], "completed");
    assert_eq!(billed["charged_micro"], 220);
    assert_eq!(billed["response"], Value::Null);
    let incomplete = Uuid::new_v4();
    let data = send(incomplete, &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(data.as_ref(), FIRST);
    let unresolved: Value = receipt(incomplete)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unresolved["state"], "indeterminate");
    assert!(unresolved["charged_micro"].is_null());
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}
