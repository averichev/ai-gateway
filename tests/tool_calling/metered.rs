use super::*;

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn bound_generation_records_one_receipt_and_never_redispatches(pool: TestPool) {
    let h = Harness::new(pool).await;
    let url = format!("{}/api/v1/generate", h.gateway.url);
    let client = Client::new();
    let mut body = request();
    body["options"] = json!({"max_tokens":100});
    let quote = || {
        client
            .post(format!("{url}/quote"))
            .bearer_auth("client-a")
            .json(&body)
    };
    let unknown: Value = quote().send().await.unwrap().json().await.unwrap();
    assert!(unknown["ceiling_micro"].is_null());
    let tariff = json!({"mode":"tariff","source":"fixture","version":"v1","max_input_tokens":1100,
        "rates":{"input":"2","cached_input":"0.5","output":"8","write_30m":"2","write_12h":"2"}});
    let save = |pricing: Value| {
        client.post(format!("{}/api/admin/tenants/{}/model-routes",h.gateway.url,h.tenants[0])).bearer_auth("admin-session")
        .json(&json!({"alias":"smart-default","provider_code":"mock","external_model":"tenant-a-model","pricing":pricing}))
    };
    save(tariff)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let get = || async {
        quote()
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<Value>()
            .await
            .unwrap()
    };
    let q = get().await;
    assert_eq!(q["ceiling_micro"], 3000);
    assert_eq!(q["tariff_version"], "v1");
    assert_eq!(q["model"], "tenant-a-model");
    let id = Uuid::new_v4();
    let op = format!("{url}/operations/{id}");
    let execute = |binding: &Value, payload: &Value| {
        client
            .post(&op)
            .bearer_auth("client-a")
            .header("x-gateway-quote", binding.as_str().unwrap())
            .json(payload)
    };
    let mut changed = body.clone();
    changed["tools"][0]["description"] = json!("changed after reservation");
    assert_eq!(
        execute(&q["binding"], &changed)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(
        execute(&unknown["binding"], &body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    assert_eq!(h.upstream_hits.load(Ordering::SeqCst), 0);
    let mut wire = upstream_request();
    wire["max_tokens"] = json!(100);
    let mut reply = completion(json!("hello"), vec![], "stop");
    reply["usage"] = json!({"prompt_tokens":1000,"prompt_tokens_details":{"cached_tokens":400},
        "completion_tokens":100,"completion_tokens_details":{"reasoning_tokens":60}});
    h.expect(wire, reply, StatusCode::OK, "secret-a");
    let reply = execute(&q["binding"], &body).send().await.unwrap();
    let status = reply.status();
    let first: Value = reply.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["charged_micro"], 2200);
    assert_eq!(first["response"]["output_text"], "hello");
    let replay: Value = execute(&q["binding"], &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first, replay);
    assert_eq!(
        execute(&q["binding"], &changed)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::CONFLICT
    );
    let recovered: Value = client
        .get(&op)
        .bearer_auth("client-a")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(first, recovered);
    assert_eq!(
        client
            .get(&op)
            .bearer_auth("client-b")
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(h.upstream_hits.load(Ordering::SeqCst), 1);
    save(json!({"mode":"free"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(get().await["ceiling_micro"], 0);

    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let closed_url = format!("http://{}", closed.local_addr().unwrap());
    // Bound but not listening after drop: connection refusal is conclusive before generation.
    drop(closed);
    RoutesRepository::new(h.pool.clone())
        .save_provider(
            h.tenants[0],
            &SaveProviderRequestDto {
                code: "mock".into(),
                kind: "openai-compatible".into(),
                base_url: closed_url,
                is_enabled: true,
                timeout_ms: 1500,
                api_key: None,
            },
        )
        .await
        .unwrap();
    let q = get().await;
    let refused = format!("{url}/operations/{}", Uuid::new_v4());
    let response = client
        .post(&refused)
        .bearer_auth("client-a")
        .header("x-gateway-quote", q["binding"].as_str().unwrap())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let receipt: Value = client
        .get(&refused)
        .bearer_auth("client-a")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(receipt["state"], "rejected");
    assert_eq!(receipt["charged_micro"], 0);
}

#[test]
fn cache_writes_use_disjoint_tiers_and_round_the_final_sum_once() {
    use ai_gateway::domain::{TokenUsageDto, pricing::RoutePricing};
    let p:RoutePricing=serde_json::from_value(json!({"mode":"tariff","source":"fixture","version":"v","max_input_tokens":10000,
        "rates":{"input":"1","cached_input":"0.1","output":"2","write_30m":"1.25","write_12h":"2.5"},
        "long_context":{"above_input_tokens":10,"rates":{"input":"2","cached_input":"0.2","output":"3","write_30m":"2.5","write_12h":"5"}}})).unwrap();
    let cost = |n| {
        p.cost(Some(
            &serde_json::from_value::<TokenUsageDto>(json!({"input_tokens":n,"output_tokens":1,
        "cached_input_tokens":3,"cache_write_short_tokens":2,"cache_write_long_tokens":4}))
            .unwrap(),
        ))
    };
    assert_eq!(cost(10), Some(16));
    assert_eq!(cost(11), Some(33));
    assert_eq!(cost(2), None);
    assert_eq!(p.cost(None), None);
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn responses_quote_counts_conversation_and_schemas_before_a_single_generation(
    pool: TestPool,
) {
    type Captured = Arc<Mutex<Vec<Value>>>;
    let wire: Captured = Default::default();
    let upstream=serve(Router::new()
        .route("/responses/input_tokens",post(|State(w):State<Captured>,headers:HeaderMap,Json(body):Json<Value>|async move{
            assert_eq!(headers["authorization"],"Bearer secret-a");
            w.lock().unwrap().push(body);
            Json(json!({"object":"response.input_tokens","input_tokens":1000}))
        }))
        .route("/responses",post(|State(w):State<Captured>,Json(body):Json<Value>|async move {
            w.lock().unwrap().push(body);
            Json(json!({"status":"completed","service_tier":"default","output":[{"type":"message","content":[{"type":"output_text","text":"Cloudy"}]}],
                "usage":{"input_tokens":1000,"output_tokens":100,"input_tokens_details":{"cached_tokens":400}}}))
        })).with_state(wire.clone())).await;
    let h = Harness::new(pool).await;
    let c = Client::new();
    let routes = RoutesRepository::new(h.pool.clone());
    routes
        .save_provider(
            h.tenants[0],
            &SaveProviderRequestDto {
                code: "mock".into(),
                kind: "openai-compatible".into(),
                base_url: upstream.url.clone(),
                is_enabled: true,
                timeout_ms: 2000,
                api_key: None,
            },
        )
        .await
        .unwrap();
    let rates =
        json!({"input":"2","cached_input":"0.5","output":"8","write_30m":"2","write_12h":"2"});
    let route=serde_json::from_value(json!({"alias":"auto","provider_code":"mock","external_model":"chosen-route","pricing":{"mode":"tariff","source":"public fixture","version":"fixture-2","rates":rates,
        "max_input_tokens":5000,"input_counting":"responses","long_context":{"above_input_tokens":2000,"rates":{"input":"4","cached_input":"1","output":"12","write_30m":"4","write_12h":"4"}}}})).unwrap();
    routes.save_model_route(h.tenants[0], &route).await.unwrap();
    let mut body = request();
    body["model"] = json!("auto");
    body["options"] = json!({"max_tokens":100});
    let messages = body["messages"].as_array_mut().unwrap();
    messages.push(json!({"role":"assistant","tool_calls":[{"id":"call1","name":"weather","arguments":{"city":"Tula"}}]}));
    messages.push(json!({"role":"tool","tool_call_id":"call1","content":"Cloudy"}));
    let url = format!("{}/api/v1/generate", h.gateway.url);
    let q: Value = c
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
    assert_eq!(q["ceiling_micro"], 2800);
    assert_eq!(q["model"], "chosen-route");
    assert_eq!(wire.lock().unwrap().len(), 1);
    let response: Value = c
        .post(format!("{url}/operations/{}", Uuid::new_v4()))
        .bearer_auth("client-a")
        .header("X-Gateway-Quote", q["binding"].as_str().unwrap())
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["charged_micro"], 2200);
    assert_eq!(response["response"]["output_text"], "Cloudy");
    let inputs = wire.lock().unwrap();
    assert_eq!(inputs.len(), 3);
    assert_eq!(inputs[0], inputs[1]);
    for field in ["model", "input", "tools", "tool_choice"] {
        assert_eq!(inputs[0][field], inputs[2][field]);
    }
    assert_eq!(inputs[0]["input"][2]["type"], "function_call_output");
    assert_eq!(
        inputs[0]["tools"][0]["parameters"],
        definition()["parameters"]
    );
    assert_eq!(inputs[2]["max_output_tokens"], 100);
    assert_eq!(inputs[2]["service_tier"], "default");
    assert_eq!(inputs[2]["store"], false);
}
