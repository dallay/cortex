use std::sync::Arc;

use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::Router;
use rook_usecases::ValidateSession;

use crate::config::RuntimeSettingsSnapshot;
use crate::csrf::CsrfGuard;

pub(super) fn register(
    route: &mut Router,
    runtime_settings: Arc<RuntimeSettingsSnapshot>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    route.get("/api/settings", move |request: Request| {
        let runtime_settings = Arc::clone(&runtime_settings);
        let validator = Arc::clone(&validator);
        let csrf_guard = Arc::clone(&csrf_guard);
        async move { get_settings(request, runtime_settings, validator, csrf_guard).await }
    });
}

async fn get_settings(
    request: Request,
    runtime_settings: Arc<RuntimeSettingsSnapshot>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    Json(runtime_settings.as_ref()).into_response()
}
