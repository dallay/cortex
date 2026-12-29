use std::sync::Arc;

use axum::{extract::State, Json};
use rook_usecases::provider_quota::{summarize_provider_quota, ProviderQuotaError};

use crate::{provider_dto::ProvidersQuotaResponse, HttpError};

type Usecases = Arc<rook_usecases::RookUsecases>;

pub async fn list_provider_quota(
    State(usecases): State<Usecases>,
) -> Result<Json<ProvidersQuotaResponse>, HttpError> {
    summarize_provider_quota(&usecases)
        .await
        .map(Json)
        .map_err(|error| match error {
            ProviderQuotaError::UsageRecorderUnavailable => HttpError {
                status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
                code: "USAGE_RECORDER_UNAVAILABLE",
                message: "Usage recording is not available".to_string(),
            },
            ProviderQuotaError::ProviderManagementUnavailable => HttpError {
                status: axum::http::StatusCode::SERVICE_UNAVAILABLE,
                code: "PROVIDER_MANAGEMENT_UNAVAILABLE",
                message: "Provider management is not available".to_string(),
            },
            ProviderQuotaError::ListConnectionsFailed => HttpError {
                status: axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                code: "INTERNAL_ERROR",
                message: "internal server error".to_string(),
            },
        })
}
