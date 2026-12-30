use std::sync::Arc;

use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::Router;
use rook_usecases::provider_quota::{summarize_provider_quota, ProviderQuotaError};
use rook_usecases::{RookUsecases, ValidateSession};
use serde_json::json;

use crate::csrf::CsrfGuard;

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    route.get("/api/providers/quota", move |request: Request| {
        let usecases = Arc::clone(&usecases);
        let validator = Arc::clone(&validator);
        let csrf_guard = Arc::clone(&csrf_guard);
        async move { provider_quota(request, usecases, validator, csrf_guard).await }
    });
}

pub(super) async fn provider_quota(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    match summarize_provider_quota(&usecases).await {
        Ok(report) => Json(report).into_response(),
        Err(ProviderQuotaError::UsageRecorderUnavailable) => quota_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "USAGE_RECORDER_UNAVAILABLE",
            "Usage recording is not available",
        ),
        Err(
            ProviderQuotaError::ProviderManagementUnavailable
            | ProviderQuotaError::ListConnectionsFailed,
        ) => quota_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "PROVIDER_MANAGEMENT_UNAVAILABLE",
            "Provider management is not available",
        ),
    }
}

fn quota_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}
