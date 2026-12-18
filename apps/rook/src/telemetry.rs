use std::sync::Arc;

use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_usecases::{RookUsecases, ValidateSession};
use serde_json::json;
use shared_kernel::ProviderId;

use crate::csrf::CsrfGuard;

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let summary_usecases = Arc::clone(&usecases);
    let summary_validator = Arc::clone(&validator);
    let summary_csrf = Arc::clone(&csrf_guard);
    route.get("/api/telemetry/summary", move |request: Request| {
        let usecases = Arc::clone(&summary_usecases);
        let validator = Arc::clone(&summary_validator);
        let csrf_guard = Arc::clone(&summary_csrf);
        async move { telemetry_summary(request, usecases, validator, csrf_guard).await }
    });

    let provider_usecases = Arc::clone(&usecases);
    let provider_validator = Arc::clone(&validator);
    let provider_csrf = Arc::clone(&csrf_guard);
    route.get(
        "/api/telemetry/{provider}",
        move |Params(provider): Params<String>, request: Request| {
            let usecases = Arc::clone(&provider_usecases);
            let validator = Arc::clone(&provider_validator);
            let csrf_guard = Arc::clone(&provider_csrf);
            async move { telemetry_provider(provider, request, usecases, validator, csrf_guard).await }
        },
    );

    route.get(
        "/api/telemetry/{provider}/latency",
        move |Params(provider): Params<String>, request: Request| {
            let usecases = Arc::clone(&usecases);
            let validator = Arc::clone(&validator);
            let csrf_guard = Arc::clone(&csrf_guard);
            async move { telemetry_latency(provider, request, usecases, validator, csrf_guard).await }
        },
    );
}

async fn telemetry_summary(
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
    let Some(telemetry) = usecases.route_request.telemetry() else {
        return telemetry_error(StatusCode::NOT_IMPLEMENTED, "Telemetry not enabled");
    };
    Json(json!({"providers": telemetry.get_all_summaries()})).into_response()
}

async fn telemetry_provider(
    provider: String,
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
    let Some(telemetry) = usecases.route_request.telemetry() else {
        return telemetry_error(StatusCode::NOT_IMPLEMENTED, "Telemetry not enabled");
    };
    match telemetry.get_provider_summary(&ProviderId::new(provider)) {
        Some(summary) => Json(summary).into_response(),
        None => telemetry_error(
            StatusCode::NOT_FOUND,
            "Provider not found or no observations",
        ),
    }
}

async fn telemetry_latency(
    provider: String,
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
    let Some(telemetry) = usecases.route_request.telemetry() else {
        return telemetry_error(StatusCode::NOT_IMPLEMENTED, "Telemetry not enabled");
    };
    match telemetry.compute_latency_percentiles(&ProviderId::new(provider)) {
        Some(stats) => Json(stats).into_response(),
        None => telemetry_error(
            StatusCode::NOT_FOUND,
            "Provider not found or no observations",
        ),
    }
}

fn telemetry_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"error": message}))).into_response()
}
