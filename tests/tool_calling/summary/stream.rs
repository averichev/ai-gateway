use super::*;

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn reasoning_survives_count_and_live_sse_without_affecting_usage(pool: TestPool) {
    let logs = captured_logs();
    let f = Fixture::new(pool).await;
    let tx = f.hold_stream();
    let mut body = question();
    body["reasoning"] = json!({"effort":"medium","summary":"auto"});
    body["instructions"] = json!("Сравните суммы.");
    body["tools"] = json!([{"type":"function","name":"total","parameters":{"type":"object"}}]);
    body["tool_choice"] = json!("auto");
    body["parallel_tool_calls"] = json!(false);
    body["text"] = json!({"format":{"type":"text"}});
    body["client_metadata"] = json!({"origin":"private-client-marker"});
    let quote = f.quote(&body).await;
    assert_eq!(quote["ceiling_micro"], 16584);
    let id = Uuid::new_v4();
    let mut stream = f
        .execute(id, &quote, &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let reasoning = json!({"type":"reasoning","id":"rs_original","summary":[
        {"type":"summary_text","text":"public-marker Доставка 🚚"},
        {"type":"reasoning_text","text":"raw-marker"},
        {"type":"summary_text","text":"Учли обе партии."}],
        "content":[{"type":"reasoning_text","text":"hidden-marker"}],
        "reasoning_content":"private-marker","encrypted_content":"cipher-marker"});
    let tool = json!({"type":"function_call","id":"fc_original","call_id":"call_original",
        "name":"total","arguments":"{\"value\":\"args-marker\"}"});
    let answer = "Б дешевле на 2 тысячи.";
    let mut prefix = String::from(": comment-marker\r\n");
    for event in [
        json!({"type":"response.reasoning_summary_text.delta","delta":"delta-marker"}),
        json!({"type":"response.reasoning_text.delta","delta":"<think>think-marker</think>"}),
        json!({"type":"response.output_item.done","item":reasoning}),
        json!({"type":"response.output_item.done","item":tool}),
        json!({"type":"response.output_text.delta","delta":answer}),
    ] {
        prefix.push_str(&format!(
            "event: {}\r\ndata: {event}\r\n\r\n",
            event["type"].as_str().unwrap()
        ));
    }
    // A cut inside an emoji, a cut inside CRLF, and no final event until the client sees the delta.
    let cut = prefix.find('🚚').unwrap() + 1;
    let mut received = Vec::new();
    for end in [cut, prefix.len() - 1, prefix.len()] {
        tx.send(Ok(Bytes::copy_from_slice(
            &prefix.as_bytes()[received.len()..end],
        )))
        .await
        .unwrap();
        timeout(WAIT, async {
            while received.len() < end {
                received.extend_from_slice(&stream.chunk().await.unwrap().unwrap());
            }
        })
        .await
        .unwrap();
        assert_eq!(received, &prefix.as_bytes()[..end]);
    }
    assert_eq!(f.receipt(id).await["state"], "pending");
    let last = terminal(
        "response.completed",
        json!([reasoning,tool,
        {"type":"reasoning","id":"rs_second","summary":[{"type":"summary_text","text":"Итог 📊"}]},
        {"type":"message","content":[{"type":"output_text","text":answer}]}]),
    );
    tx.send(Ok(Bytes::from(last.clone()))).await.unwrap();
    drop(tx);
    let final_bytes = stream.bytes().await.unwrap();
    assert_eq!(final_bytes.as_ref(), last.as_bytes());
    received.extend_from_slice(&final_bytes);
    assert_eq!(
        public_parts(&received),
        ["public-marker Доставка 🚚", "Учли обе партии.", "Итог 📊"]
    );
    let receipt = f.receipt(id).await;
    assert_eq!(receipt["state"], "completed");
    assert_eq!(receipt["charged_micro"], 220);
    assert!(receipt["response"].is_null());
    let row: (String, String, String, i64, bool) = sqlx::query_as(
        "SELECT binding, request_hash, state, charged_micro, ciphertext IS NULL AND nonce IS NULL
         FROM generation_operations WHERE client_id=$1 AND operation_id=$2",
    )
    .bind(f.h.clients[0])
    .bind(id)
    .fetch_one(&f.h.pool)
    .await
    .unwrap();
    assert_eq!(row.0, quote["binding"]);
    assert_eq!(row.1.len(), 64);
    assert_eq!(row.2, "completed");
    assert_eq!(row.3, 220);
    assert!(row.4);
    let history = f.h.history(f.h.tenants[0]).await;
    assert_eq!(history, json!([]));
    let requests: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM requests")
        .fetch_one(&f.h.pool)
        .await
        .unwrap();
    assert_eq!(requests, 0);
    let diagnostics = f
        .http
        .get(format!("{}/api/admin/diagnostics", f.h.gateway.url))
        .bearer_auth("admin-session")
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    let logs = String::from_utf8_lossy(&logs.lock().unwrap()).into_owned();
    assert!(logs.contains("/v1/responses"));
    let private = format!("{logs} {diagnostics} {receipt} {history} {row:?}");
    for marker in [
        "public-marker",
        "hidden-marker",
        "raw-marker",
        "private-marker",
        "cipher-marker",
        "args-marker",
        "private-client-marker",
        "think-marker",
        "comment-marker",
        "delta-marker",
        "secret-a",
        "client-a",
        "admin-session",
        "Bearer ",
        "Учли обе партии",
        "Итог 📊",
    ] {
        assert!(!private.contains(marker), "leak outside native SSE");
    }
    let mut expected = body;
    expected["model"] = "gpt-5.5".into();
    expected["service_tier"] = "default".into();
    expected["store"] = false.into();
    expected.as_object_mut().unwrap().remove("client_metadata");
    let calls = f.calls.lock().unwrap();
    assert_eq!(calls.generations, [expected.clone()]);
    for field in ["stream", "store", "max_output_tokens", "service_tier"] {
        expected.as_object_mut().unwrap().remove(field);
    }
    assert_eq!(calls.counts, [expected.clone(), expected]);
}

// Consumer of the single-data-line fixtures below, never part of SSE forwarding.
fn public_parts(stream: &[u8]) -> Vec<String> {
    let mut parts = Vec::new();
    for data in std::str::from_utf8(stream)
        .unwrap()
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
    {
        let event: Value = serde_json::from_str(data).unwrap();
        if event["type"] != "response.completed" {
            continue;
        }
        for item in event["response"]["output"].as_array().unwrap() {
            if item["type"] == "reasoning"
                && let Some(summary) = item["summary"].as_array()
            {
                for part in summary {
                    if part["type"] == "summary_text" {
                        parts.push(part["text"].as_str().unwrap().to_owned());
                    }
                }
            }
        }
    }
    parts
}

async fn existing(r: reqwest::Response) {
    assert!(!r.headers().contains_key("x-gateway-dispatch"));
    check_error(r, StatusCode::CONFLICT, "operation_exists").await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn concurrent_uuid_and_disconnect_only_charge_once(pool: TestPool) {
    let f = Fixture::new(pool).await;
    let body = with_summary();
    let quote = f.quote(&body).await;
    let id = Uuid::new_v4();
    let tx = f.hold_stream();
    let (waiting, release) = f.hold_count();
    let stale = tokio::spawn(f.execute(id, &quote, &question()).send());
    timeout(WAIT, waiting).await.unwrap().unwrap();
    let send = || f.execute(id, &quote, &body).send();
    let (waiting, resume_duplicate) = f.hold_count();
    let duplicate = tokio::spawn(send());
    timeout(WAIT, waiting).await.unwrap().unwrap();
    let mut winner = send().await.unwrap().error_for_status().unwrap();
    let delta =
        Bytes::from_static(b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"B\"}\n\n");
    tx.send(Ok(delta.clone())).await.unwrap();
    assert_eq!(winner.chunk().await.unwrap().unwrap(), delta);
    drop(winner);
    resume_duplicate.send(()).unwrap();
    existing(duplicate.await.unwrap().unwrap()).await;
    release.send(()).unwrap();
    existing(stale.await.unwrap().unwrap()).await;
    existing(send().await.unwrap()).await;
    assert_eq!(f.receipt(id).await["state"], "pending");
    tx.send(Ok(Bytes::from(terminal("response.completed", json!([])))))
        .await
        .unwrap();
    drop(tx);
    let receipt = settled(&f, id).await;
    assert_eq!(receipt["state"], "completed");
    assert_eq!(receipt["binding"], quote["binding"]);
    assert_eq!(receipt["charged_micro"], 220);
    existing(send().await.unwrap()).await;
    f.assert_totals(4, 1, 1).await;
}

async fn settled(f: &Fixture, id: Uuid) -> Value {
    timeout(WAIT, async {
        loop {
            let r = f.receipt(id).await;
            if r["state"] != "pending" {
                break r;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn generation_errors_are_never_preflight_rejections(pool: TestPool) {
    let f = Fixture::new(pool).await;
    let body = with_summary();
    let quote = f.quote(&body).await;
    for (status, state, cost) in [
        (StatusCode::BAD_REQUEST, "rejected", json!(0)),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "indeterminate",
            Value::Null,
        ),
    ] {
        let id = Uuid::new_v4();
        f.calls
            .lock()
            .unwrap()
            .streams
            .push_back((status, Json(unsupported())).into_response());
        let send = || f.execute(id, &quote, &body).send();
        let response = send().await.unwrap();
        assert!(!response.headers().contains_key("x-gateway-dispatch"));
        check_error(response, StatusCode::BAD_GATEWAY, "provider_error").await;
        let row = f.receipt(id).await;
        assert_eq!(row["state"], state);
        assert_eq!(row["charged_micro"], cost);
        existing(send().await.unwrap()).await;
    }
    f.assert_totals(3, 2, 2).await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn missing_snapshot_empty_summary_and_terminal_usage_are_independent(pool: TestPool) {
    let f = Fixture::new(pool).await;
    let body = with_summary();
    let quote = f.quote(&body).await;
    let separate =
        "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"ignored\"}\r\n\r\n";
    for (event, item) in [
        (
            "response.completed",
            json!({"type":"reasoning","summary":[]}),
        ),
        (
            "response.completed",
            json!({"type":"reasoning","encrypted_content":"opaque"}),
        ),
        (
            "response.incomplete",
            json!({"type":"reasoning","summary":[{"type":"summary_text","text":"unfinished"}]}),
        ),
        ("response.failed", json!({"type":"reasoning","summary":[]})),
    ] {
        let wire = format!(
            "{separate}{}",
            terminal(
                event,
                json!([item,{"type":"message","content":[
            {"type":"output_text","text":"<think>not a summary</think>Б"}]}])
            )
        );
        f.calls.lock().unwrap().streams.push_back(sse(wire.clone()));
        let id = Uuid::new_v4();
        let data = f.run_stream(id, &quote, &body).await;
        assert_eq!(data.as_ref(), wire.as_bytes());
        assert!(public_parts(&data).is_empty());
        assert_eq!(f.receipt(id).await["charged_micro"], 220);
        f.assert_route("client-a", "gpt-5.5", false, true).await;
    }
    for wire in [
        separate,
        "data: {\"type\":\"error\",\"message\":\"interrupted\"}\n\n",
        "data: {\"type\":\"response.failed\",\"response\":{\"usage\":null}}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"output_tokens\":10}}}\n\n",
    ] {
        f.calls.lock().unwrap().streams.push_back(sse(wire));
        let id = Uuid::new_v4();
        let data = f.run_stream(id, &quote, &body).await;
        assert_eq!(data.as_ref(), wire.as_bytes());
        let row = f.receipt(id).await;
        assert_eq!(row["state"], "indeterminate");
        assert!(row["charged_micro"].is_null());
    }
    f.assert_totals(9, 8, 8).await;
    f.assign(0, "mock", "gpt-5.5", json!({"mode":"free"})).await;
    let free = f.quote(&body).await;
    assert_eq!(free["ceiling_micro"], 0);
    let id = Uuid::new_v4();
    f.run_stream(id, &free, &body).await;
    assert_eq!(f.receipt(id).await["charged_micro"], 0);
    f.assert_totals(9, 9, 9).await;
}

#[sqlx::test(migrator = "TEST_MIGRATOR")]
async fn separate_proxy_events_neither_confirm_support_nor_establish_cost(pool: TestPool) {
    let f = Fixture::new(pool).await;
    f.provider("mock", "https://proxy.example/v1").await;
    f.assert_route("client-a", "gpt-5.5", false, false).await;
    let body = with_summary();
    let quote = f.quote(&body).await;
    let delta = Bytes::from_static(
        b"data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"partial\"}\n\n",
    );
    let wire = [
        delta.as_ref(),
        terminal("response.completed", json!([])).as_bytes(),
    ]
    .concat();
    f.calls.lock().unwrap().streams.push_back(sse(wire.clone()));
    let complete = Uuid::new_v4();
    let data = f.run_stream(complete, &quote, &body).await;
    assert_eq!(data.as_ref(), wire);
    assert!(public_parts(&data).is_empty());
    assert_eq!(f.receipt(complete).await["charged_micro"], 220);
    f.assert_route("client-a", "gpt-5.5", false, false).await;

    let tx = f.hold_stream();
    let id = Uuid::new_v4();
    let mut stream = f
        .execute(id, &quote, &body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    tx.send(Ok(delta.clone())).await.unwrap();
    assert_eq!(stream.chunk().await.unwrap().unwrap(), delta);
    tx.send(Err(std::io::Error::other("broken upstream")))
        .await
        .unwrap();
    assert!(stream.chunk().await.is_err());
    let receipt = settled(&f, id).await;
    assert_eq!(receipt["state"], "indeterminate");
    assert!(receipt["charged_micro"].is_null());
    existing(f.execute(id, &quote, &body).send().await.unwrap()).await;
    f.assert_totals(3, 2, 2).await;
}
