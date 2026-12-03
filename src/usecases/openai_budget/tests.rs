use super::*;
use crate::repositories::database::SQLITE_MIGRATOR;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, Method, Uri},
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::collections::VecDeque;

struct Call {
    path: String,
    query: HashMap<String, String>,
    auth: String,
}

#[derive(Default)]
struct Script {
    responses: VecDeque<Response>,
    calls: Vec<Call>,
    pause: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::sync::oneshot::Receiver<()>,
    )>,
}

struct Mock {
    budget: OpenAiBudget,
    script: Arc<Mutex<Script>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Mock {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Mock {
    async fn start() -> Self {
        async fn respond(
            State(script): State<Arc<Mutex<Script>>>,
            method: Method,
            uri: Uri,
            Query(query): Query<HashMap<String, String>>,
            headers: HeaderMap,
        ) -> Response {
            assert_eq!(method, Method::GET);
            let (response, pause) = {
                let mut script = script.lock().unwrap();
                script.calls.push(Call {
                    path: uri.path().to_owned(),
                    query,
                    auth: headers["authorization"].to_str().unwrap().to_owned(),
                });
                (
                    script
                        .responses
                        .pop_front()
                        .expect("unexpected OpenAI request"),
                    script.pause.take(),
                )
            };
            if let Some((started, release)) = pause {
                started.send(()).unwrap();
                release.await.unwrap();
            }
            response
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let script = Arc::new(Mutex::new(Script::default()));
        let app = Router::new().fallback(respond).with_state(script.clone());
        let mut budget = OpenAiBudget::new().unwrap();
        budget.organization_url =
            format!("http://{}/v1/organization", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            budget,
            script,
            server,
        }
    }

    fn reply(&self, response: impl IntoResponse) {
        self.script
            .lock()
            .unwrap()
            .responses
            .push_back(response.into_response());
    }

    fn limit(&self, cents: i64) {
        self.reply(Json(
            json!({"threshold_amount":cents,"currency":"USD","interval":"month"}),
        ));
    }

    fn report(&self, cents: i64, spend: Value) {
        self.limit(cents);
        self.reply(Json(json!({"data":[{"results":[{"amount":{"value":spend,"currency":"usd"}}]}],"has_more":false})));
    }
}

#[tokio::test]
async fn cents_and_decimal_costs_are_clamped_without_rounding() {
    let m = Mock::start().await;
    for (spend, expected) in [
        (json!(0), "100"),
        (json!(2.80), "72"),
        (json!(10), "0"),
        (json!(12), "0"),
        (json!(2.801), "71.99"),
        (json!(-1), "100"),
    ] {
        m.report(1000, spend);
        assert_eq!(
            m.budget
                .fetch("proj_a", "admin", 100, 200)
                .await
                .unwrap()
                .to_string(),
            expected
        );
    }
    m.limit(1000);
    m.reply(Json(json!({"data":[],"has_more":false,"next_page":null})));
    assert_eq!(
        m.budget.fetch("proj_a", "admin", 100, 200).await,
        Some(100.into())
    );
}

#[tokio::test]
async fn every_page_uses_the_same_utc_range_and_project() {
    let m = Mock::start().await;
    m.limit(1000);
    m.reply(Json(json!({"data":[
        {"results":[{"amount":{"value":0.1,"currency":"usd"}},{"amount":{"value":0.2,"currency":"usd"}}]},
        {"results":[]}],"has_more":true,"next_page":"page+/="})));
    m.reply(Json(json!({"data":[{"results":[{"project_id":"proj_a","amount":{"value":2.5,"currency":"USD"}}]}],
        "has_more":false,"next_page":null})));
    let end: DateTime<Utc> = "2026-03-31T23:59:59Z".parse().unwrap();
    let start: DateTime<Utc> = "2026-03-01T00:00:00Z".parse().unwrap();
    assert_eq!(
        m.budget
            .fetch(
                "proj_a",
                "admin-only",
                utc_month_start(end),
                end.timestamp()
            )
            .await,
        Some(72.into())
    );
    let script = m.script.lock().unwrap();
    assert_eq!(script.calls.len(), 3);
    assert_eq!(
        script.calls[0].path,
        "/v1/organization/projects/proj_a/spend_limit"
    );
    for (i, call) in script.calls.iter().enumerate() {
        assert_eq!(call.auth, "Bearer admin-only");
        if i > 0 {
            assert_eq!(call.path, "/v1/organization/costs");
            assert_eq!(call.query["project_ids"], "proj_a");
            assert_eq!(call.query["start_time"], start.timestamp().to_string());
            assert_eq!(call.query["end_time"], end.timestamp().to_string());
            assert_eq!(call.query["bucket_width"], "1d");
            assert_eq!(
                call.query.get("page").map(String::as_str),
                (i == 2).then_some("page+/=")
            );
        }
    }
}

#[tokio::test]
async fn missing_limit_permission_redirects_and_incomplete_pages_are_unavailable() {
    let m = Mock::start().await;
    let fetch = || m.budget.fetch("proj_a", "test", 100, 200);
    for limit in [
        json!({}),
        json!({"threshold_amount":null}),
        json!({"threshold_amount":1000,"currency":"EUR","interval":"month"}),
        json!({"threshold_amount":1000,"currency":"USD","interval":"week"}),
        json!({"threshold_amount":0,"currency":"USD","interval":"month"}),
    ] {
        m.reply(Json(limit));
        assert_eq!(fetch().await, None);
    }
    m.reply(StatusCode::FORBIDDEN);
    assert_eq!(fetch().await, None);
    m.reply(axum::response::Redirect::temporary("/elsewhere"));
    let before = m.script.lock().unwrap().calls.len();
    assert_eq!(fetch().await, None);
    assert_eq!(m.script.lock().unwrap().calls.len(), before + 1);
    for bad in [
        json!({"data":[]}),
        json!({"has_more":false}),
        json!({"data":[{}],"has_more":false}),
        json!({"data":[{"results":[{"amount":{"value":1,"currency":"EUR"}}]}],"has_more":false}),
        json!({"data":[{"results":[{"project_id":"other","amount":{"value":1,"currency":"USD"}}]}],"has_more":false}),
        json!({"data":[{"results":[{}]}],"has_more":false}),
        json!({"data":[],"has_more":true,"next_page":null}),
        json!({"data":[],"has_more":false,"next_page":"unfinished"}),
    ] {
        m.limit(1000);
        m.reply(Json(bad));
        assert_eq!(fetch().await, None);
    }
    let next = json!({"data":[{"results":[{"amount":{"value":1,"currency":"USD"}}]}],"has_more":true,"next_page":"two"});
    for last in [
        Json(next.clone()).into_response(),
        StatusCode::UNAUTHORIZED.into_response(),
        StatusCode::PARTIAL_CONTENT.into_response(),
        "{".into_response(),
    ] {
        m.limit(1000);
        m.reply(Json(next.clone()));
        m.reply(last);
        assert_eq!(fetch().await, None);
    }
}

#[sqlx::test(migrator = "SQLITE_MIGRATOR")]
async fn cache_coalesces_refreshes_and_scopes_them_to_tenant_binding_and_month(
    pool: sqlx::SqlitePool,
) {
    use base64::Engine;
    let m = Mock::start().await;
    let repo = AuthRepository::new(pool.clone());
    let crypto =
        SecretCrypto::from_base64(&base64::engine::general_purpose::STANDARD.encode([7; 32]))
            .unwrap();
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    for (tenant, key) in [(a, "admin-a"), (b, "admin-b")] {
        sqlx::query("INSERT INTO tenants (id, name, slug) VALUES ($1, $2, $2)")
            .bind(tenant)
            .bind(key)
            .execute(&pool)
            .await
            .unwrap();
        repo.save_budget_binding(tenant, "proj_shared", Some(crypto.encrypt(key).unwrap()))
            .await
            .unwrap();
    }
    let initial: DateTime<Utc> = "2026-12-31T23:54:50Z".parse().unwrap();
    let read = |tenant, seconds| {
        m.budget.read(tenant, &repo, &crypto, move || {
            initial + chrono::Duration::seconds(seconds)
        })
    };
    m.report(1000, json!(2.8));
    let (first, second) = tokio::join!(read(a, 0), read(a, 0));
    assert_eq!(first, Some(72.into()));
    assert_eq!(second, first);
    m.report(1000, json!(10));
    assert_eq!(read(b, 1).await, Some(0.into()));
    m.report(2000, json!(2.8));
    assert_eq!(read(a, 299).await, first);
    assert_eq!(read(a, 300).await, Some(86.into()));
    m.report(2000, json!(0));
    assert_eq!(read(a, 310).await, Some(100.into()));
    {
        let script = m.script.lock().unwrap();
        assert_eq!(script.calls.len(), 8);
        assert_eq!(script.calls[0].auth, "Bearer admin-a");
        assert_eq!(script.calls[2].auth, "Bearer admin-b");
        assert_eq!(
            script.calls[7].query["start_time"],
            (initial.timestamp() + 310).to_string()
        );
        assert_eq!(
            script.calls[7].query["end_time"],
            (initial.timestamp() + 311).to_string()
        );
    }
    repo.save_budget_binding(a, "proj_other", None)
        .await
        .unwrap();
    m.report(1000, json!(5));
    assert_eq!(read(a, 312).await, Some(50.into()));
    repo.save_budget_binding(a, "proj_other", Some(crypto.encrypt("rotated").unwrap()))
        .await
        .unwrap();
    m.reply(StatusCode::FORBIDDEN);
    assert_eq!(read(a, 313).await, None);
    assert_eq!(read(a, 314).await, None);
    repo.remove_budget_binding(a).await.unwrap();
    assert_eq!(read(a, 315).await, None);
    let script = m.script.lock().unwrap();
    assert_eq!(script.calls.len(), 11);
    assert_eq!(script.calls[9].query["project_ids"], "proj_other");
    assert_eq!(script.calls[10].auth, "Bearer rotated");
}

#[sqlx::test(migrator = "SQLITE_MIGRATOR")]
async fn refresh_discards_a_report_if_the_binding_or_month_changed_in_flight(
    pool: sqlx::SqlitePool,
) {
    use base64::Engine;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    let m = Mock::start().await;
    let tenant = Uuid::new_v4();
    sqlx::query("INSERT INTO tenants (id, name, slug) VALUES ($1,'Test','test')")
        .bind(tenant)
        .execute(&pool)
        .await
        .unwrap();
    let database = crate::repositories::Database::from(pool);
    assert!(!database.has_encrypted_secrets().await.unwrap());
    let repo = AuthRepository::new(database.clone());
    let crypto =
        SecretCrypto::from_base64(&base64::engine::general_purpose::STANDARD.encode([1; 32]))
            .unwrap();
    repo.save_budget_binding(tenant, "proj_old", Some(crypto.encrypt("old").unwrap()))
        .await
        .unwrap();
    assert!(database.has_encrypted_secrets().await.unwrap());
    let before: DateTime<Utc> = "2026-03-31T23:59:59Z".parse().unwrap();
    m.report(1000, json!(2.8));
    let (started, waiting) = oneshot::channel();
    let (release, paused) = oneshot::channel();
    m.script.lock().unwrap().pause = Some((started, paused));
    let (stale, ()) = tokio::join!(m.budget.read(tenant, &repo, &crypto, || before), async {
        waiting.await.unwrap();
        repo.save_budget_binding(tenant, "proj_new", None)
            .await
            .unwrap();
        release.send(()).unwrap();
    });
    assert_eq!(stale, None);
    m.report(1000, json!(5));
    let calls = AtomicUsize::new(0);
    let clock = || before + chrono::Duration::seconds(calls.fetch_add(1, Ordering::SeqCst) as i64);
    assert_eq!(m.budget.read(tenant, &repo, &crypto, clock).await, None);
    m.report(1000, json!(0));
    assert_eq!(
        m.budget
            .read(tenant, &repo, &crypto, || before
                + chrono::Duration::seconds(2))
            .await,
        Some(100.into())
    );
}
