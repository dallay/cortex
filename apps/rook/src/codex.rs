use std::sync::Arc;

use laravel::axum::http::{header, HeaderValue, StatusCode};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::codex_accounts::{CodexAccountError, CodexAccounts};
use rook_usecases::{RookUsecases, ValidateSession};
use serde_json::json;

use crate::{app::providers, csrf::CsrfGuard};

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let list_usecases = Arc::clone(&usecases);
    let list_validator = Arc::clone(&validator);
    let list_csrf = Arc::clone(&csrf_guard);
    route.get("/api/codex/accounts", move |request: Request| {
        let usecases = Arc::clone(&list_usecases);
        let validator = Arc::clone(&list_validator);
        let csrf_guard = Arc::clone(&list_csrf);
        async move { list_accounts(request, usecases, validator, csrf_guard).await }
    });

    let start_usecases = Arc::clone(&usecases);
    let start_validator = Arc::clone(&validator);
    let start_csrf = Arc::clone(&csrf_guard);
    route.post("/api/codex/login", move |request: Request| {
        let usecases = Arc::clone(&start_usecases);
        let validator = Arc::clone(&start_validator);
        let csrf_guard = Arc::clone(&start_csrf);
        async move { start_login(request, usecases, validator, csrf_guard).await }
    });

    let reauth_usecases = Arc::clone(&usecases);
    let reauth_validator = Arc::clone(&validator);
    let reauth_csrf = Arc::clone(&csrf_guard);
    route.post(
        "/api/codex/accounts/{id}/reauth",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&reauth_usecases);
            let validator = Arc::clone(&reauth_validator);
            let csrf_guard = Arc::clone(&reauth_csrf);
            async move { reauthenticate_account(request, id, usecases, validator, csrf_guard).await }
        },
    );

    let cancel_usecases = Arc::clone(&usecases);
    let cancel_validator = Arc::clone(&validator);
    let cancel_csrf = Arc::clone(&csrf_guard);
    route.delete(
        "/api/codex/login/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&cancel_usecases);
            let validator = Arc::clone(&cancel_validator);
            let csrf_guard = Arc::clone(&cancel_csrf);
            async move { cancel_login(request, id, usecases, validator, csrf_guard).await }
        },
    );

    route.delete(
        "/api/codex/accounts/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&usecases);
            let validator = Arc::clone(&validator);
            let csrf_guard = Arc::clone(&csrf_guard);
            async move { disconnect_account(request, id, usecases, validator, csrf_guard).await }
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
    let result = match usecases.codex_accounts.as_ref() {
        Some(accounts) => match accounts.list().await {
            Ok(result) => result,
            Err(error) => return private_no_store(codex_error(error)),
        },
        None => CodexAccounts {
            enabled: false,
            accounts: vec![],
            attempt: None,
        },
    };
    private_no_store(Json(result).into_response())
}

async fn start_login(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let Some(accounts) = usecases.codex_accounts.as_ref() else {
        return private_no_store(codex_disabled());
    };
    match accounts.start().await {
        Ok(login) => private_no_store(Json(login).into_response()),
        Err(error) => private_no_store(codex_error(error)),
    }
}

async fn reauthenticate_account(
    request: Request,
    id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let Some(accounts) = usecases.codex_accounts.as_ref() else {
        return private_no_store(codex_disabled());
    };
    match accounts.reauthenticate(&id).await {
        Ok(login) => private_no_store(Json(login).into_response()),
        Err(error) => private_no_store(codex_error(error)),
    }
}

async fn cancel_login(
    request: Request,
    id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let Some(accounts) = usecases.codex_accounts.as_ref() else {
        return private_no_store(codex_disabled());
    };
    match accounts.cancel(&id).await {
        Ok(()) => private_no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => private_no_store(codex_error(error)),
    }
}

async fn disconnect_account(
    request: Request,
    id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let Some(accounts) = usecases.codex_accounts.as_ref() else {
        return private_no_store(codex_disabled());
    };
    match accounts.disconnect(&id).await {
        Ok(()) => private_no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => private_no_store(codex_error(error)),
    }
}

fn codex_disabled() -> Response {
    codex_error_body(
        StatusCode::SERVICE_UNAVAILABLE,
        "CODEX_DISABLED",
        "Codex account linking is disabled",
    )
}

fn codex_error(error: CodexAccountError) -> Response {
    let (status, code, message) = match error {
        CodexAccountError::Busy => (
            StatusCode::CONFLICT,
            "CODEX_LOGIN_BUSY",
            "A Codex login is already active",
        ),
        CodexAccountError::Capacity => (
            StatusCode::CONFLICT,
            "CODEX_ACCOUNT_LIMIT",
            "Codex account limit reached",
        ),
        CodexAccountError::NotFound => (
            StatusCode::NOT_FOUND,
            "CODEX_LOGIN_NOT_FOUND",
            "No matching pending login or Codex account",
        ),
        CodexAccountError::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            "CODEX_UNAVAILABLE",
            "Codex account linking is unavailable",
        ),
        CodexAccountError::CallbackBusy => (
            StatusCode::CONFLICT,
            "CODEX_CALLBACK_BUSY",
            "The Codex callback port 127.0.0.1:1455 is already in use",
        ),
    };
    codex_error_body(status, code, message)
}

fn codex_error_body(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}

fn private_no_store(mut response: Response) -> Response {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
        .headers_mut()
        .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response
}
