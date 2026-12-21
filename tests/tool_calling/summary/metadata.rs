use super::*;

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn metadata_tracks_tenant_model_snapshot_provider_and_tariff_locally(pool: TestPool) {
    let f = Fixture::new(pool).await;
    f.assert_route("client-a", "gpt-5.5", false, true).await;
    check_error(
        f.metadata("bad-token").await,
        StatusCode::UNAUTHORIZED,
        "unauthorized",
    )
    .await;
    check_error(
        f.metadata("client-b").await,
        StatusCode::NOT_FOUND,
        "route_not_found",
    )
    .await;
    f.assign(1, "mock", "gpt-5.5", tariff()).await;
    f.assert_route("client-b", "gpt-5.5", false, false).await;
    for (model, supported) in [
        ("gpt-5.5-2026-04-23", true),
        ("gpt-5.5-2026-04-24", false),
        ("gpt-5.5-2026-04-23-alt", false),
        ("gpt-5.5-pro", false),
        ("GPT-5.5", false),
        ("gpt-5.6-sol", true),
        ("gpt-5.6-terra", true),
        ("gpt-5.6-luna", true),
        ("gpt-6.2-sol", true),
        ("gpt-6.2-astra", true),
        ("gpt-6.3-astra", true),
        ("gpt-6.3-astra-latest", false),
        ("o3", false),
        ("o4-mini", false),
        ("gpt-5.4", false),
        ("gpt-4.1", false),
        ("future", false),
        ("gpt-5.5", true),
    ] {
        f.assign(0, "mock", model, tariff()).await;
        f.assert_route("client-a", model, false, supported).await;
    }
    f.assign(0, "mock", "gpt-5.5", json!({"mode":"free"})).await;
    f.assert_route("client-a", "gpt-5.5", true, true).await;
    f.assign(0, "mock", "gpt-5.5", json!({"mode":"automatic"}))
        .await;
    f.assert_route("client-a", "gpt-5.5", false, true).await;
    f.provider("proxy", "https://proxy.example/v1").await;
    f.assign(0, "proxy", "gpt-5.5", tariff()).await;
    f.assert_route("client-a", "gpt-5.5", false, false).await;
    f.assign(0, "mock", "gpt-5.5", tariff()).await;
    f.assert_route("client-a", "gpt-5.5", false, true).await;
    for base in [
        "https://api.openai.com.proxy.example/v1",
        "https://api.openai.com@proxy.example/v1",
        "https://user@api.openai.com/v1",
        "https://api.openai.com/v1?x=1",
        "https://api.openai.com/v1#x",
        "http://api.openai.com/v1",
        "https://api.openai.com:8443/v1",
        "https://api.openai.com/v1/other",
        "http://127.0.0.1/v1",
    ] {
        f.provider("mock", base).await;
        f.assert_route("client-a", "gpt-5.5", false, false).await;
    }
    f.provider("mock", "https://API.OPENAI.COM:443/v1/").await;
    f.assert_route("client-a", "gpt-5.5", false, true).await;
    f.assert_route("client-b", "gpt-5.5", false, false).await;
    f.assert_totals(0, 0, 0).await;
    assert_eq!(f.h.history(f.h.tenants[0]).await, json!([]));
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn metadata_never_downgrades_unavailable_routes_to_false(pool: TestPool) {
    let f = Fixture::new(pool).await;
    f.admin(
        0,
        "model-routes",
        json!({"alias":"smart-default","provider_code":"mock",
        "external_model":"gpt-5.5","is_enabled":false}),
    )
    .await;
    check_error(
        f.metadata("client-a").await,
        StatusCode::NOT_FOUND,
        "route_not_found",
    )
    .await;
    f.assign(0, "mock", "gpt-5.5", tariff()).await;
    f.admin(
        0,
        "providers",
        json!({"code":"mock","base_url":OFFICIAL,"kind":"openai-compatible","is_enabled":false}),
    )
    .await;
    check_error(
        f.metadata("client-a").await,
        StatusCode::NOT_FOUND,
        "route_not_found",
    )
    .await;
    f.admin(
        0,
        "providers",
        json!({"code":"missing","base_url":OFFICIAL,"kind":"openai-compatible"}),
    )
    .await;
    f.assign(0, "missing", "gpt-5.5", tariff()).await;
    check_error(
        f.metadata("client-a").await,
        StatusCode::SERVICE_UNAVAILABLE,
        "gateway_misconfigured",
    )
    .await;
    f.provider("missing", OFFICIAL).await;
    sqlx::query("UPDATE provider_secrets SET key_version = 999 WHERE tenant_id=$1")
        .bind(f.h.tenants[0])
        .execute(&f.h.pool)
        .await
        .unwrap();
    check_error(
        f.metadata("client-a").await,
        StatusCode::SERVICE_UNAVAILABLE,
        "gateway_misconfigured",
    )
    .await;
    sqlx::query("UPDATE gateway_clients SET is_enabled=FALSE WHERE id=$1")
        .bind(f.h.clients[0])
        .execute(&f.h.pool)
        .await
        .unwrap();
    check_error(
        f.metadata("client-a").await,
        StatusCode::FORBIDDEN,
        "forbidden",
    )
    .await;
    f.assert_totals(0, 0, 0).await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn client_opts_in_per_call_and_an_unknown_proxy_remains_usable(pool: TestPool) {
    let f = Fixture::new(pool).await;
    assert!(!wants_summary(
        &json!({"model":"gpt-5.5","free":false}),
        true
    ));
    assert!(!wants_summary(&json!({"capabilities":{}}), true));
    for (base, allow, expect) in [
        (OFFICIAL, true, true),
        (OFFICIAL, false, false),
        ("https://proxy.example/v1", true, false),
        (OFFICIAL, true, true),
    ] {
        f.provider("mock", base).await;
        let body = client_request(&f.h.gateway.url, "client-a", question(), allow).await;
        assert_eq!(body["reasoning"]["summary"] == "auto", expect);
        let quote = f.quote(&body).await;
        let id = Uuid::new_v4();
        let text = String::from_utf8(f.run_stream(id, &quote, &body).await.to_vec()).unwrap();
        assert!(text.contains("Б"));
        assert!(!text.contains("summary"));
        assert_eq!(f.receipt(id).await["charged_micro"], 220);
        let calls = f.calls.lock().unwrap();
        for posted in calls
            .counts
            .iter()
            .rev()
            .take(2)
            .chain(calls.generations.last())
        {
            assert_eq!(posted["model"], "gpt-5.5");
            assert_eq!(posted.get("reasoning"), body.get("reasoning"));
        }
    }
    f.assert_totals(8, 4, 4).await;
    f.provider("mock", "https://proxy.example/v1").await;
    f.assign(0, "mock", "gpt-4.1", tariff()).await;
    f.assert_route("client-a", "gpt-4.1", false, false).await;
    let mut manual = question();
    manual["reasoning"] = json!({"effort":"low","summary":"auto"});
    manual["include"] = json!(["reasoning.encrypted_content"]);
    manual.as_object_mut().unwrap().remove("max_output_tokens");
    let stream = f
        .post("", &manual)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(stream.headers().contains_key("x-gateway-operation"));
    stream.bytes().await.unwrap();
    f.assert_totals(9, 5, 5).await;
    let calls = f.calls.lock().unwrap();
    let posted = calls.generations.last().unwrap();
    assert_eq!(posted["include"], manual["include"]);
    assert_eq!(posted["reasoning"], manual["reasoning"]);
    assert_eq!(posted["max_output_tokens"], 4096);
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn published_openapi_describes_bearer_metadata_and_rejection(pool: TestPool) {
    let h = Harness::new(pool).await;
    let doc: Value = Client::new()
        .get(format!("{}/api-docs/openapi.json", h.gateway.url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let paths = &doc["paths"];
    let scheme = &doc["components"]["securitySchemes"]["gateway_client"];
    assert_eq!(scheme["type"], "http");
    assert_eq!(scheme["scheme"], "bearer");
    let route = &paths["/v1/responses/routes/{alias}"]["get"];
    let quote = &paths["/v1/responses/quote"]["post"];
    let stream = &paths["/v1/responses"]["post"];
    for op in [route, quote, stream] {
        assert_eq!(op["security"], json!([{"gateway_client":[]}]));
    }
    let schema = |value: &Value| {
        doc.pointer(value["$ref"].as_str().unwrap().strip_prefix('#').unwrap())
            .unwrap()
    };
    let json_type = "application/json";
    let success = &route["responses"]["200"];
    assert_eq!(
        success["headers"]["Cache-Control"]["description"],
        "private, no-store"
    );
    let response = &success["content"][json_type];
    let metadata = schema(&response["schema"]);
    let props = &metadata["properties"];
    assert_eq!(props["model"]["type"], "string");
    assert_eq!(props["free"]["type"], "boolean");
    assert!(
        metadata["required"]
            .as_array()
            .unwrap()
            .contains(&json!("capabilities"))
    );
    let caps = schema(&props["capabilities"]);
    assert_eq!(caps["properties"]["reasoning_summary"]["type"], "boolean");
    assert_eq!(caps["required"], json!(["reasoning_summary"]));
    for (name, expected) in [("Supported", true), ("Unconfirmed", false)] {
        let example = &response["examples"][name]["value"];
        assert!(example["model"].is_string() && example["free"].is_boolean());
        assert_eq!(example["capabilities"]["reasoning_summary"], expected);
    }
    let bad = &quote["responses"]["400"]["content"][json_type];
    let envelope = schema(&bad["schema"]);
    assert_eq!(envelope["properties"]["request_id"]["type"], "string");
    let err = schema(&envelope["properties"]["error"]);
    assert_eq!(err["properties"]["param"]["type"], "string");
    assert!(
        !err["required"]
            .as_array()
            .unwrap()
            .contains(&json!("param"))
    );
    assert_eq!(bad["example"]["error"]["code"], "unsupported_parameter");
    assert_eq!(bad["example"]["error"]["param"], "reasoning.summary");
    assert!(
        bad["example"]["request_id"].is_string() && bad["example"]["error"]["message"].is_string()
    );
    assert_eq!(
        quote["requestBody"]["content"][json_type]["example"]["reasoning"]["summary"],
        "auto"
    );
}
