use crate::{
    app::{AppHttpError, AppState},
    domain::{GenerateRequestDto, pricing::CostQuote},
    http::auth::require_gateway_client,
    usecases::generate::{Binding, MeteredResult},
};
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use uuid::Uuid;

#[utoipa::path(post,path="/api/v1/generate/quote",tag="generation",request_body=GenerateRequestDto,responses((status=200,body=CostQuote)),security(("gateway_client"=[])))]
pub async fn quote(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<GenerateRequestDto>,
) -> Result<Json<CostQuote>, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    Ok(Json(
        state
            .generate_service
            .quote(request, client.tenant_id, client.id)
            .await?,
    ))
}
#[utoipa::path(post,path="/api/v1/generate/operations/{id}",tag="generation",params(("id"=Uuid,Path),("X-Gateway-Quote"=String,Header)),request_body=GenerateRequestDto,responses((status=200,body=MeteredResult),(status=409)),security(("gateway_client"=[])))]
pub async fn execute(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<GenerateRequestDto>,
) -> Result<Json<MeteredResult>, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    let token = headers
        .get("x-gateway-quote")
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.len() == 64)
        .ok_or_else(|| AppHttpError::bad_request("invalid_request", "Требуется привязка тарифа."))?
        .to_owned();
    let request_hash = crate::domain::pricing::fingerprint(&request).ok_or_else(|| {
        AppHttpError::bad_request("invalid_request", "Не удалось прочитать запрос.")
    })?;
    let service = state.generate_service;
    // Keep recording the result when the HTTP caller disconnects during generation.
    let result = tokio::spawn(async move {
        service
            .generate_bound(
                request,
                client.tenant_id,
                Binding {
                    client: client.id,
                    id,
                    token,
                    request_hash,
                },
            )
            .await
    })
    .await
    .map_err(|_| {
        AppHttpError::new(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            AppHttpError::body("storage_error", "Результат операции недоступен."),
        )
    })??;
    Ok(Json(result))
}
#[utoipa::path(get,path="/api/v1/generate/operations/{id}",tag="generation",params(("id"=Uuid,Path)),responses((status=200,body=MeteredResult),(status=404)),security(("gateway_client"=[])))]
pub async fn lookup(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Json<MeteredResult>, AppHttpError> {
    let client = require_gateway_client(&state, &headers).await?;
    Ok(Json(state.generate_service.receipt(client.id, id).await?))
}
