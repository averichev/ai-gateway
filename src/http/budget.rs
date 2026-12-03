use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use bigdecimal::BigDecimal;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::auth::{TenantPermission, require_admin, require_gateway_client, require_tenant_access};
use crate::{
    app::{AppHttpError, AppState},
    repositories::RepositoryError,
};

#[derive(Serialize, ToSchema)]
pub struct BudgetSummary {
    available: bool,
    #[serde(
        skip_serializing_if = "Option::is_none",
        with = "bigdecimal::serde::json_num_option"
    )]
    #[schema(value_type = Option<f64>, minimum = 0, maximum = 100)]
    remaining_percent: Option<BigDecimal>,
}

#[utoipa::path(get, path = "/api/v1/budget/openai", tag = "budget",
    security(("gateway_client" = [])),
    responses((status = 200, body = BudgetSummary), (status = 401), (status = 403)))]
pub async fn summary(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    let remaining_percent = state
        .openai_budget
        .remaining_percent(client.tenant_id, &state.auth_repo, &state.secret_crypto)
        .await;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(BudgetSummary {
            available: remaining_percent.is_some(),
            remaining_percent,
        }),
    ))
}

#[derive(Serialize, ToSchema)]
pub struct BudgetSettings {
    project_id: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct SetBudgetBinding {
    project_id: String,
    #[schema(write_only)]
    admin_api_key: Option<String>,
}

async fn require_budget_admin(
    state: &AppState,
    headers: &HeaderMap,
    tenant: Uuid,
) -> Result<(), AppHttpError> {
    let principal = require_admin(state, headers).await?;
    require_tenant_access(state, &principal, tenant, TenantPermission::Write).await?;
    Ok(())
}

#[utoipa::path(get, path = "/api/admin/tenants/{tenant_id}/budget/openai", tag = "admin",
    params(("tenant_id" = Uuid, Path)), security(("admin_session" = [])),
    responses((status = 200, body = BudgetSettings), (status = 401), (status = 403)))]
pub async fn settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant): Path<Uuid>,
) -> Result<Json<BudgetSettings>, AppHttpError> {
    require_budget_admin(&state, &headers, tenant).await?;
    let project_id = state
        .auth_repo
        .budget_binding(tenant)
        .await?
        .map(|binding| binding.project_id);
    Ok(Json(BudgetSettings { project_id }))
}

#[utoipa::path(put, path = "/api/admin/tenants/{tenant_id}/budget/openai", tag = "admin",
    params(("tenant_id" = Uuid, Path)), security(("admin_session" = [])), request_body = SetBudgetBinding,
    responses((status = 204), (status = 400), (status = 401), (status = 403)))]
pub async fn save(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant): Path<Uuid>,
    payload: Result<Json<SetBudgetBinding>, JsonRejection>,
) -> Result<StatusCode, AppHttpError> {
    require_budget_admin(&state, &headers, tenant).await?;
    // Axum's default deserialization errors can contain the submitted value.
    let Json(input) = payload.map_err(super::generate::generation_json_error)?;
    let project = input.project_id.trim();
    if project.is_empty()
        || project.len() > 256
        || !project
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(AppHttpError::bad_request(
            "invalid_request",
            "Некорректный ID проекта OpenAI",
        ));
    }
    let secret = match input.admin_api_key {
        Some(key) => {
            let key = key.trim();
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(AppHttpError::bad_request(
                    "invalid_request",
                    "Некорректный OpenAI Admin API key",
                ));
            }
            Some(state.secret_crypto.encrypt(key).map_err(|_| {
                AppHttpError::internal("gateway_misconfigured", "Не удалось зашифровать ключ")
            })?)
        }
        None => None,
    };
    state
        .auth_repo
        .save_budget_binding(tenant, project, secret)
        .await
        .map_err(|error| match error {
            RepositoryError::NotFound => AppHttpError::bad_request(
                "invalid_request",
                "Для привязки проекта требуется OpenAI Admin API key",
            ),
            other => other.into(),
        })?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/admin/tenants/{tenant_id}/budget/openai", tag = "admin",
    params(("tenant_id" = Uuid, Path)), security(("admin_session" = [])),
    responses((status = 204), (status = 401), (status = 403)))]
pub async fn remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant): Path<Uuid>,
) -> Result<StatusCode, AppHttpError> {
    require_budget_admin(&state, &headers, tenant).await?;
    state.auth_repo.remove_budget_binding(tenant).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn summary_serializes_a_number_or_omits_the_percent() {
        let report = |percent: Option<BigDecimal>| {
            json!(BudgetSummary {
                available: percent.is_some(),
                remaining_percent: percent,
            })
        };
        assert_eq!(
            report(Some(72.into())),
            json!({"available":true,"remaining_percent":72})
        );
        assert_eq!(
            report(Some("71.99".parse().unwrap())),
            json!({"available":true,"remaining_percent":71.99})
        );
        assert_eq!(report(None), json!({"available":false}));
    }
}
