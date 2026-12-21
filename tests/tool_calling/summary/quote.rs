use super::*;

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn only_client_requotes_after_precise_rejection_and_preserves_effort(pool: TestPool) {
    let logs = captured_logs();
    let f = Fixture::new(pool).await;
    let mut body = client_request(&f.h.gateway.url, "client-a", question(), true).await;
    body["reasoning"]["effort"] = json!("low");
    f.calls
        .lock()
        .unwrap()
        .count_replies
        .push_back((StatusCode::BAD_REQUEST, Json(unsupported())).into_response());
    let response = f.post("/quote", &body).send().await.unwrap();
    let err = check_error(response, StatusCode::BAD_REQUEST, "unsupported_parameter").await;
    assert_eq!(
        err["error"],
        json!({"code":"unsupported_parameter","param":"reasoning.summary",
        "message":"Маршрут не поддерживает публичное резюме модели."})
    );
    f.assert_totals(1, 0, 0).await;
    body["reasoning"].as_object_mut().unwrap().remove("summary");
    let quote = f.quote(&body).await;
    f.assert_totals(2, 0, 0).await;
    let id = Uuid::new_v4();
    f.run_stream(id, &quote, &body).await;
    f.assert_totals(3, 1, 1).await;
    assert_eq!(f.receipt(id).await["charged_micro"], 220);
    f.assert_route("client-a", "gpt-5.5", false, true).await;
    let calls = f.calls.lock().unwrap();
    let mut original = calls.counts[0].clone();
    assert_eq!(
        original["reasoning"]
            .as_object_mut()
            .unwrap()
            .remove("summary"),
        Some(json!("auto"))
    );
    assert_eq!(original, calls.counts[1]);
    assert_eq!(original, calls.counts[2]);
    assert_eq!(calls.generations[0]["reasoning"], json!({"effort":"low"}));
    assert_eq!(calls.generations[0]["max_output_tokens"], 4096);
    let output = String::from_utf8_lossy(&logs.lock().unwrap()).into_owned();
    assert!(output.contains(err["request_id"].as_str().unwrap()));
    assert!(!output.contains("upstream-marker"));
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn counter_errors_require_exact_status_code_parameter_and_request(pool: TestPool) {
    let f = Fixture::new(pool).await;
    let mut wrong_param = unsupported();
    wrong_param["error"]["param"] = "reasoning.effort".into();
    let mut wrong_code = unsupported();
    wrong_code["error"]["code"] = "invalid_value".into();
    let mut oversized = unsupported();
    oversized["error"]["message"] = "a".repeat(16384).into();
    let mut n = 0;
    for (status, reply, expected) in [
        (401, unsupported(), "provider_auth"),
        (403, unsupported(), "provider_auth"),
        (404, unsupported(), "route_not_found"),
        (429, unsupported(), "provider_limit"),
        (500, unsupported(), "provider_error"),
        (503, unsupported(), "provider_error"),
        (
            400,
            json!({"error":{"message":"Unsupported parameter: 'reasoning.summary' upstream-marker"}}),
            "provider_error",
        ),
        (400, wrong_param, "provider_error"),
        (422, wrong_code, "provider_error"),
        (400, oversized, "provider_error"),
        (
            200,
            json!({"object":"response.input_tokens","input_tokens":5001}),
            "price_unbounded",
        ),
        (200, json!({"error":"upstream-marker"}), "price_unbounded"),
    ] {
        f.calls
            .lock()
            .unwrap()
            .count_replies
            .push_back((StatusCode::from_u16(status).unwrap(), Json(reply)).into_response());
        let mut body = with_summary();
        if status == 400 {
            body["reasoning"]["effort"] = json!("invalid");
        }
        let response = f.post("/quote", &body).send().await.unwrap();
        check_error(
            response,
            if status == 200 {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_GATEWAY
            },
            expected,
        )
        .await;
        n += 1;
        f.assert_totals(n, 0, 0).await;
    }
    for (body, status, code) in [
        (question(), StatusCode::BAD_GATEWAY, "provider_error"),
        (
            with_summary(),
            StatusCode::BAD_REQUEST,
            "unsupported_parameter",
        ),
    ] {
        f.calls
            .lock()
            .unwrap()
            .count_replies
            .push_back((StatusCode::UNPROCESSABLE_ENTITY, Json(unsupported())).into_response());
        let err = check_error(f.post("/quote", &body).send().await.unwrap(), status, code).await;
        if status == StatusCode::BAD_REQUEST {
            assert_eq!(err["error"]["param"], "reasoning.summary");
        }
    }
    f.assert_totals(n + 2, 0, 0).await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn known_prohibition_applies_only_to_summary_after_auth_and_validation(pool: TestPool) {
    let f = Fixture::new(pool).await;
    for model in ["gpt-4.1", "gpt-4.1-2025-04-14"] {
        f.assign(0, "mock", model, tariff()).await;
        let err = check_error(
            f.post("/quote", &with_summary()).send().await.unwrap(),
            StatusCode::BAD_REQUEST,
            "unsupported_parameter",
        )
        .await;
        assert_eq!(err["error"]["param"], "reasoning.summary");
    }
    let mut body = with_summary();
    body["max_output_tokens"] = 0.into();
    check_error(
        f.post("/quote", &body).send().await.unwrap(),
        StatusCode::BAD_REQUEST,
        "invalid_request",
    )
    .await;
    check_error(
        f.http
            .post(format!("{}/v1/responses/quote", f.h.gateway.url))
            .json(&with_summary())
            .send()
            .await
            .unwrap(),
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    f.assert_totals(0, 0, 0).await;
    let mut plain = question();
    plain["reasoning"] = json!({"effort":"low"});
    f.quote(&plain).await;
    f.assert_totals(1, 0, 0).await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn counter_timeout_or_connect_failure_never_enables_a_retry(pool: TestPool) {
    let mut f = Fixture::new(pool).await;
    f.admin(
        0,
        "providers",
        json!({"code":"mock","base_url":OFFICIAL,"kind":"openai-compatible","timeout_ms":250}),
    )
    .await;
    let (waiting, release) = f.hold_count();
    let task = tokio::spawn(f.post("/quote", &with_summary()).send());
    timeout(WAIT, waiting).await.unwrap().unwrap();
    check_error(
        task.await.unwrap().unwrap(),
        StatusCode::GATEWAY_TIMEOUT,
        "provider_timeout",
    )
    .await;
    drop(release);
    f.provider("mock", OFFICIAL).await;
    f.upstream.task.abort();
    let _ = (&mut f.upstream.task).await;
    check_error(
        f.post("/quote", &with_summary()).send().await.unwrap(),
        StatusCode::BAD_GATEWAY,
        "provider_transport_error",
    )
    .await;
    f.assert_totals(1, 0, 0).await;
}

async fn changed(request: reqwest::RequestBuilder) {
    let r = request.send().await.unwrap();
    assert_eq!(r.headers()["x-gateway-dispatch"], "not-started");
    check_error(r, StatusCode::CONFLICT, "quote_changed").await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn stale_bindings_never_claim_or_dispatch(pool: TestPool) {
    let f = Fixture::new(pool).await;
    let id = Uuid::new_v4();
    let mut body = with_summary();
    body["reasoning"]["effort"] = json!("medium");
    let quote = f.quote(&body).await;
    for reasoning in [
        json!({"effort":"medium"}),
        json!({"summary":"detailed","effort":"medium"}),
        json!({"summary":"auto","effort":"low"}),
    ] {
        let mut modified = body.clone();
        modified["reasoning"] = reasoning;
        changed(f.execute(id, &quote, &modified)).await;
    }
    let other = f.admin(0, "gateway-clients", json!({"name":"other"})).await;
    changed(
        f.http
            .post(format!("{}/v1/responses", f.h.gateway.url))
            .bearer_auth(other["token"].as_str().unwrap())
            .header("x-gateway-operation", id.to_string())
            .header("x-gateway-quote", quote["binding"].as_str().unwrap())
            .json(&body),
    )
    .await;
    let attempt = || f.execute(id, &quote, &body);
    f.assign(0, "mock", "gpt-6.3-astra", tariff()).await;
    changed(attempt()).await;
    f.assign(0, "mock", "gpt-4.1", tariff()).await;
    changed(attempt()).await;
    let mut new_price = tariff();
    new_price["version"] = json!("fixture-2");
    f.assign(0, "mock", "gpt-5.5", new_price).await;
    changed(attempt()).await;
    f.assign(0, "mock", "gpt-5.5", tariff()).await;
    f.provider("mock", "https://proxy.example/v1").await;
    changed(attempt()).await;
    f.provider("other", OFFICIAL).await;
    f.assign(0, "other", "gpt-5.5", tariff()).await;
    changed(attempt()).await;
    f.assert_totals(9, 0, 0).await;
    let malformed = f
        .post("", &body)
        .header("x-gateway-operation", id.to_string())
        .send()
        .await
        .unwrap();
    assert_eq!(malformed.headers()["x-gateway-dispatch"], "not-started");
    check_error(malformed, StatusCode::BAD_REQUEST, "invalid_request").await;
    let bad_json = attempt().body("{").send().await.unwrap();
    assert_eq!(bad_json.headers()["x-gateway-dispatch"], "not-started");
    check_error(bad_json, StatusCode::BAD_REQUEST, "invalid_request").await;
    f.assert_totals(9, 0, 0).await;
}
