use super::*;
use reqwest::RequestBuilder;

async fn status(request: RequestBuilder) -> StatusCode {
    request.send().await.unwrap().status()
}

async fn get_json(request: RequestBuilder) -> Value {
    request
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn budget_settings_are_write_only_for_keys_and_machine_reads_are_tenant_scoped(
    pool: TestPool,
) {
    let h = Harness::new(pool).await;
    let auth = AuthRepository::new(h.pool.clone());
    let tenant = h.tenants[0];
    for (role, session) in [
        ("tenant_admin", "tenant-session"),
        ("viewer", "viewer-session"),
    ] {
        let user = auth
            .create_user(&format!("{role}@test"), "unused", Some(tenant), Some(role))
            .await
            .unwrap();
        auth.create_session(
            user.id,
            &token_hash(session),
            chrono::Utc::now() + chrono::Duration::hours(1),
        )
        .await
        .unwrap();
    }

    let http = Client::new();
    let settings = |id| format!("{}/api/admin/tenants/{id}/budget/openai", h.gateway.url);
    let summary = format!("{}/api/v1/budget/openai", h.gateway.url);
    let config = json!({"project_id":"proj_a","admin_api_key":"test-budget-secret"});
    let unavailable = json!({"available":false});
    // Both tenants already have a model credential.
    assert_eq!(
        get_json(http.get(&summary).bearer_auth("client-a")).await,
        unavailable
    );
    for (id, token, expected) in [
        (tenant, "viewer-session", StatusCode::FORBIDDEN),
        (h.tenants[1], "tenant-session", StatusCode::FORBIDDEN),
        (tenant, "client-a", StatusCode::UNAUTHORIZED),
    ] {
        for request in [
            http.get(settings(id)),
            http.put(settings(id)).json(&config),
            http.delete(settings(id)),
        ] {
            assert_eq!(status(request.bearer_auth(token)).await, expected);
        }
    }

    let save = |body: Value| {
        http.put(settings(tenant))
            .bearer_auth("tenant-session")
            .json(&body)
    };
    assert_eq!(
        status(save(json!({"project_id":"proj_a"}))).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(status(save(config)).await, StatusCode::NO_CONTENT);
    let ciphertext: Vec<u8> =
        sqlx::query_scalar("SELECT ciphertext FROM tenant_openai_budgets WHERE tenant_id = $1")
            .bind(tenant)
            .fetch_one(&h.pool)
            .await
            .unwrap();
    assert_ne!(ciphertext, b"test-budget-secret");
    assert_eq!(
        status(save(json!({"project_id":"proj_b"}))).await,
        StatusCode::NO_CONTENT
    );
    let current = || http.get(settings(tenant)).bearer_auth("admin-session");
    assert_eq!(get_json(current()).await, json!({"project_id":"proj_b"}));

    for bad in [
        json!({"project_id":"../costs","admin_api_key":"test-budget-secret"}),
        json!({"project_id":"proj_a","admin_api_key":["test-budget-secret"]}),
    ] {
        let response = save(bad).send().await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert!(
            !response
                .text()
                .await
                .unwrap()
                .contains("test-budget-secret")
        );
    }
    let other = http.get(&summary).bearer_auth("client-b").query(&[
        ("tenant_id", tenant.to_string()),
        ("project_id", "proj_b".into()),
    ]);
    assert_eq!(get_json(other).await, unavailable);
    assert_eq!(
        status(http.get(&summary).bearer_auth("admin-session")).await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(h.upstream_hits.load(Ordering::SeqCst), 0);
    assert_eq!(h.history(tenant).await, json!([]));

    // An explicit model request still uses the model credential on the configured provider URL.
    h.expect(
        upstream_request(),
        completion(json!("OK"), vec![], "stop"),
        StatusCode::OK,
        "secret-a",
    );
    assert_eq!(h.generate(&request(), "client-a").await.0, StatusCode::OK);
    h.assert_consumed();
    assert_eq!(
        status(http.delete(settings(tenant)).bearer_auth("tenant-session")).await,
        StatusCode::NO_CONTENT
    );
    assert_eq!(get_json(current()).await, json!({"project_id":null}));
}
