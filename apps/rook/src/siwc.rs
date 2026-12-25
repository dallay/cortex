//! Management API for Sign in with ChatGPT registrations (ADR-0002).
//!
//! Every route requires an administrator session; every state change also
//! requires CSRF double-submit validation. Responses are `no-store` and never
//! carry credential material. There is deliberately no browser-login route:
//! a self-hosted runtime never hosts the SIWC callback (registrations arrive
//! through the offline `rook auth siwc import` workflow).

use std::sync::Arc;

use laravel::axum::http::{header, HeaderValue, StatusCode};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::siwc::{RegistrationId, SiwcAccountError, SIWC_USAGE_SETTINGS_URL};
use rook_usecases::{RookUsecases, ValidateSession};
use serde_json::json;

use crate::{app::providers, csrf::CsrfGuard};

#[derive(Clone, Copy)]
enum Action {
    Disable,
    Enable,
    Discover,
    Disconnect,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let list = (usecases.clone(), validator.clone(), csrf_guard.clone());
    route.get("/api/siwc/accounts", move |request: Request| {
        let (usecases, validator, csrf_guard) = list.clone();
        async move { list_accounts(request, usecases, validator, csrf_guard).await }
    });

    for (path, action) in [
        ("/api/siwc/accounts/{id}/disable", Action::Disable),
        ("/api/siwc/accounts/{id}/enable", Action::Enable),
        ("/api/siwc/accounts/{id}/models/discover", Action::Discover),
    ] {
        let deps = (usecases.clone(), validator.clone(), csrf_guard.clone());
        route.post(path, move |Params(id): Params<String>, request: Request| {
            let (usecases, validator, csrf_guard) = deps.clone();
            async move { mutate(request, id, action, usecases, validator, csrf_guard).await }
        });
    }

    let deps = (usecases, validator, csrf_guard);
    route.delete(
        "/api/siwc/accounts/{id}",
        move |Params(id): Params<String>, request: Request| {
            let (usecases, validator, csrf_guard) = deps.clone();
            async move {
                mutate(
                    request,
                    id,
                    Action::Disconnect,
                    usecases,
                    validator,
                    csrf_guard,
                )
                .await
            }
        },
    );
}

async fn list_accounts(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, false).await {
        return private_no_store(*response);
    }
    let body = match usecases.siwc_accounts.as_ref() {
        Some(accounts) => json!(accounts.snapshot().await),
        None => json!({
            "state": "not_configured",
            "accounts": [],
            "usageSettingsUrl": SIWC_USAGE_SETTINGS_URL,
        }),
    };
    private_no_store(Json(body).into_response())
}

async fn mutate(
    request: Request,
    id: String,
    action: Action,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    // Authorization (session + CSRF) precedes any lookup or upstream I/O.
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let Some(accounts) = usecases.siwc_accounts.as_ref() else {
        return private_no_store(error_body(
            StatusCode::SERVICE_UNAVAILABLE,
            "SIWC_NOT_CONFIGURED",
            "Sign in with ChatGPT is not configured on this runtime",
        ));
    };
    let Ok(id) = RegistrationId::parse(&id) else {
        return private_no_store(account_error(SiwcAccountError::NotFound));
    };
    let response = match action {
        Action::Disable | Action::Enable => accounts
            .set_disabled(&id, matches!(action, Action::Disable))
            .await
            .map(|()| StatusCode::NO_CONTENT.into_response()),
        Action::Discover => accounts
            .discover_models(&id)
            .await
            .map(|models| Json(json!({ "models": models })).into_response()),
        Action::Disconnect => accounts
            .disconnect(&id)
            .await
            .map(|outcome| Json(json!({ "outcome": outcome })).into_response()),
    };
    private_no_store(response.unwrap_or_else(account_error))
}

fn account_error(error: SiwcAccountError) -> Response {
    let (status, code, message) = match error {
        SiwcAccountError::NotFound => (
            StatusCode::NOT_FOUND,
            "SIWC_ACCOUNT_NOT_FOUND",
            "No matching Sign in with ChatGPT registration",
        ),
        SiwcAccountError::Busy => (
            StatusCode::CONFLICT,
            "SIWC_ACCOUNT_BUSY",
            "The registration is busy; retry shortly",
        ),
        SiwcAccountError::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "SIWC_UNAVAILABLE",
            "Sign in with ChatGPT is temporarily unavailable",
        ),
        SiwcAccountError::DiscoveryFailed => (
            StatusCode::BAD_GATEWAY,
            "SIWC_DISCOVERY_FAILED",
            "Model discovery failed",
        ),
        SiwcAccountError::ReauthorizationRequired => (
            StatusCode::CONFLICT,
            "SIWC_REAUTHORIZATION_REQUIRED",
            "The registration requires reauthorization",
        ),
    };
    error_body(status, code, message)
}

fn error_body(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}

fn private_no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}
