use std::sync::Arc;

use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::CachePort;
use rook_usecases::{RookUsecases, ValidateSession};

use crate::csrf::CsrfGuard;

type Cache = Arc<dyn CachePort>;

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let cache = usecases.route_request.cache();

    let stats_cache = Arc::clone(&cache);
    let stats_validator = Arc::clone(&validator);
    let stats_csrf = Arc::clone(&csrf_guard);
    route.get("/api/cache/stats", move |request: Request| {
        let cache = Arc::clone(&stats_cache);
        let validator = Arc::clone(&stats_validator);
        let csrf_guard = Arc::clone(&stats_csrf);
        async move { cache_stats(request, cache, validator, csrf_guard).await }
    });

    let signatures_cache = Arc::clone(&cache);
    let signatures_validator = Arc::clone(&validator);
    let signatures_csrf = Arc::clone(&csrf_guard);
    route.get("/api/cache/signatures", move |request: Request| {
        let cache = Arc::clone(&signatures_cache);
        let validator = Arc::clone(&signatures_validator);
        let csrf_guard = Arc::clone(&signatures_csrf);
        async move { list_signatures(request, cache, validator, csrf_guard).await }
    });

    let inspect_cache = Arc::clone(&cache);
    let inspect_validator = Arc::clone(&validator);
    let inspect_csrf = Arc::clone(&csrf_guard);
    route.get(
        "/api/cache/signature/{signature}",
        move |Params(signature): Params<String>, request: Request| {
            let cache = Arc::clone(&inspect_cache);
            let validator = Arc::clone(&inspect_validator);
            let csrf_guard = Arc::clone(&inspect_csrf);
            async move { inspect_signature(signature, request, cache, validator, csrf_guard).await }
        },
    );

    let delete_cache = Arc::clone(&cache);
    let delete_validator = Arc::clone(&validator);
    let delete_csrf = Arc::clone(&csrf_guard);
    route.delete(
        "/api/cache/{signature}",
        move |Params(signature): Params<String>, request: Request| {
            let cache = Arc::clone(&delete_cache);
            let validator = Arc::clone(&delete_validator);
            let csrf_guard = Arc::clone(&delete_csrf);
            async move { delete_signature(signature, request, cache, validator, csrf_guard).await }
        },
    );

    route.delete("/api/cache", move |request: Request| {
        let cache = Arc::clone(&cache);
        let validator = Arc::clone(&validator);
        let csrf_guard = Arc::clone(&csrf_guard);
        async move { clear_cache(request, cache, validator, csrf_guard).await }
    });
}

async fn cache_stats(
    request: Request,
    cache: Cache,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    match cache.stats().await {
        Ok(stats) => Json(stats).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn list_signatures(
    request: Request,
    cache: Cache,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    match cache.list_signatures().await {
        Ok(signatures) => Json(signatures).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn inspect_signature(
    signature: String,
    request: Request,
    cache: Cache,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    if !valid_signature(&signature) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match cache.get_by_signature(&signature).await {
        Ok(Some(response)) => Json(response).into_response(),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn delete_signature(
    signature: String,
    request: Request,
    cache: Cache,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    if !valid_signature(&signature) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    match cache.delete_by_signature(&signature).await {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn clear_cache(
    request: Request,
    cache: Cache,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    match cache.clear().await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn valid_signature(signature: &str) -> bool {
    signature.len() == 64
        && signature
            .chars()
            .all(|character| character.is_ascii_hexdigit())
}
