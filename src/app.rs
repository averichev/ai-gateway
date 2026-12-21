use std::sync::Arc;
#[cfg(not(feature = "embedded-admin"))]
use {
    axum::{extract::Request, http::Uri, middleware::map_request, routing::get_service},
    std::path::Path,
    tower_http::services::ServeDir,
};

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, MatchedPath},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_swagger_ui::SwaggerUi;
use uuid::Uuid;

use crate::{
    domain::{ErrorBodyDto, ErrorResponseDto, HealthResponseDto},
    http::{admin, auth, budget, generate, updates},
    openapi::ApiDoc,
    providers::{ProviderError, ProviderRegistry},
    repositories::{AuthRepository, RepositoryError, RequestsRepository, RoutesRepository},
    security::SecretCrypto,
    usecases::generate::{GenerateService, ServiceError},
    usecases::readiness::ReadinessService,
};

const HEALTHCHECK_DESCRIPTION: &str = r#"Проверяет, что HTTP-сервис запущен и способен ответить.

Это shallow healthcheck текущего процесса. Он не проверяет хранилище, provider routes, наличие API keys и доступность upstream AI providers."#;

#[derive(Clone)]
pub struct AppState {
    pub openai_budget: Arc<crate::usecases::openai_budget::OpenAiBudget>,
    pub generate_service: Arc<GenerateService>,
    pub readiness_service: Arc<ReadinessService>,
    pub provider_registry: ProviderRegistry,
    pub auth_repo: Arc<AuthRepository>,
    pub routes_repo: Arc<RoutesRepository>,
    pub requests_repo: Arc<RequestsRepository>,
    pub secret_crypto: SecretCrypto,
    pub admin_dist_dir: String,
    pub updates: crate::updates::Updates,
}

pub fn build_app(state: AppState) -> Router {
    #[cfg(not(feature = "embedded-admin"))]
    let admin_dist_dir = state.admin_dist_dir.clone();

    let router = Router::new()
        .route("/v1/responses", post(crate::http::responses::stream))
        .route(
            "/v1/responses/routes/{alias}",
            get(crate::http::responses::route),
        )
        .route("/v1/responses/quote", post(crate::http::responses::quote))
        .route("/health", get(healthcheck))
        .route("/api/admin/diagnostics", get(crate::diagnostics::overview))
        .route("/ready", get(updates::readiness))
        .merge(updates::routes(state.clone()))
        .route("/api/auth/bootstrap", get(auth::bootstrap_status))
        .route("/api/auth/register", post(auth::bootstrap_register))
        .route("/api/auth/login", post(auth::login))
        .route("/api/auth/me", get(auth::me))
        .route(
            "/api/v1/generate/quote",
            post(crate::http::metered::quote).layer(DefaultBodyLimit::max(
                crate::domain::validation::MAX_GENERATE_BODY_BYTES,
            )),
        )
        .route(
            "/api/v1/generate/operations/{id}",
            get(crate::http::metered::lookup)
                .post(crate::http::metered::execute)
                .layer(DefaultBodyLimit::max(
                    crate::domain::validation::MAX_GENERATE_BODY_BYTES,
                )),
        )
        .route("/api/v1/budget/openai", get(budget::summary))
        .route(
            "/api/admin/tenants/{tenant_id}/budget/openai",
            get(budget::settings)
                .put(budget::save)
                .delete(budget::remove),
        )
        .route(
            "/api/v1/generate",
            post(generate::handle_generate).layer(DefaultBodyLimit::max(
                crate::domain::validation::MAX_GENERATE_BODY_BYTES,
            )),
        )
        .route("/api/admin/tenants", get(admin::list_tenants))
        .route("/api/admin/tenants", post(admin::create_tenant))
        .route("/api/admin/users", get(admin::list_users))
        .route("/api/admin/users", post(admin::create_user))
        .route(
            "/api/admin/tenants/{tenant_id}/generate",
            post(admin::handle_generate).layer(DefaultBodyLimit::max(
                crate::domain::validation::MAX_GENERATE_BODY_BYTES,
            )),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/requests",
            get(admin::list_requests),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/requests/{id}",
            get(admin::get_request_details),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/providers",
            get(admin::list_providers),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/providers",
            post(admin::save_provider),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/providers/{provider_id}/models",
            get(admin::list_provider_models),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/providers/{provider_id}/secret",
            post(admin::save_provider_secret),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/model-routes",
            get(admin::list_model_routes),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/model-routes",
            post(admin::save_model_route),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/model-routes/{alias}/readiness",
            get(admin::model_route_readiness),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/gateway-clients",
            get(admin::list_gateway_clients),
        )
        .route(
            "/api/admin/tenants/{tenant_id}/gateway-clients",
            post(admin::create_gateway_client),
        )
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .layer(TraceLayer::new_for_http().make_span_with(safe_http_span))
        .with_state(state);

    #[cfg(feature = "embedded-admin")]
    return router.fallback(get(crate::http::assets::serve));

    #[cfg(not(feature = "embedded-admin"))]
    if Path::new(&admin_dist_dir).exists() {
        router.fallback_service(
            get_service(ServeDir::new(&admin_dist_dir)).layer(map_request(
                |mut request: Request| async move {
                    if crate::http::is_admin_page(request.uri().path()) {
                        *request.uri_mut() = Uri::from_static("/index.html");
                    }
                    request
                },
            )),
        )
    } else {
        router
    }
}

fn safe_http_span(request: &axum::http::Request<axum::body::Body>) -> tracing::Span {
    // Raw URI, query, headers and bodies can all contain secrets.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
        .unwrap_or("unmatched");
    tracing::info_span!("http_request", method = %request.method(), route)
}

#[utoipa::path(
    get,
    path = "/health",
    tag = "health",
    operation_id = "healthcheck",
    summary = "Проверить доступность HTTP-сервиса",
    description = HEALTHCHECK_DESCRIPTION,
    responses(
        (
            status = 200,
            description = "HTTP-сервис отвечает.",
            body = HealthResponseDto,
            example = json!({
                "status": "ok"
            })
        )
    )
)]
pub async fn healthcheck() -> Json<HealthResponseDto> {
    Json(HealthResponseDto {
        status: "ok".to_owned(),
    })
}

#[derive(Debug)]
pub struct AppHttpError {
    status_code: StatusCode,
    pub(crate) body: ErrorResponseDto,
}

impl AppHttpError {
    pub fn new(status_code: StatusCode, body: ErrorResponseDto) -> Self {
        Self { status_code, body }
    }

    pub fn body(code: impl Into<String>, message: impl Into<String>) -> ErrorResponseDto {
        ErrorResponseDto {
            request_id: format!("req_{}", Uuid::new_v4().simple()),
            error: ErrorBodyDto {
                code: code.into(),
                param: None,
                message: message.into(),
            },
        }
    }

    pub fn bad_request(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, Self::body(code, message))
    }

    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            Self::body("unauthorized", message),
        )
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, Self::body("forbidden", message))
    }

    pub fn internal(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, Self::body(code, message))
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        let service_error = ServiceError::new(
            format!("req_{}", Uuid::new_v4().simple()),
            StatusCode::NOT_FOUND,
            "not_found",
            message.into(),
        );

        service_error.into()
    }
}

impl From<ServiceError> for AppHttpError {
    fn from(value: ServiceError) -> Self {
        Self::new(value.status_code, value.to_error_response())
    }
}

impl From<RepositoryError> for AppHttpError {
    fn from(value: RepositoryError) -> Self {
        ServiceError::from(value).into()
    }
}

impl From<ProviderError> for AppHttpError {
    fn from(error: ProviderError) -> Self {
        Self::new(
            error.http_status(),
            Self::body(error.client_code(), error.client_message()),
        )
    }
}

impl IntoResponse for AppHttpError {
    fn into_response(self) -> Response {
        crate::technical_log!(
            warn,
            "HTTP request failed",
            request_id = self.body.request_id.as_str(),
            error_code = self.body.error.code.as_str(),
            http_status = self.status_code.as_u16()
        );
        (self.status_code, Json(self.body)).into_response()
    }
}
