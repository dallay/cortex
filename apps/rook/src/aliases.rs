use std::sync::Arc;

use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::{ModelAlias, ModelAliasRepositoryError, ModelAliasRepositoryPort};
use rook_usecases::{RookUsecases, ValidateSession};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_kernel::{ModelId, ProviderId};

use crate::csrf::CsrfGuard;

type AliasRepository = Arc<dyn ModelAliasRepositoryPort>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateAliasRequest {
    alias: String,
    canonical: String,
    provider_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AliasResponse {
    alias: String,
    canonical: String,
    provider_id: Option<String>,
    created_at: String,
}

impl From<&ModelAlias> for AliasResponse {
    fn from(alias: &ModelAlias) -> Self {
        Self {
            alias: alias.alias.to_string(),
            canonical: alias.canonical.to_string(),
            provider_id: alias.provider_id.as_ref().map(ToString::to_string),
            created_at: alias.created_at.to_rfc3339(),
        }
    }
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let repository = usecases.route_request.alias_repository();
    let list_repository = Arc::clone(&repository);
    let list_validator = Arc::clone(&validator);
    let list_csrf = Arc::clone(&csrf_guard);
    route.get("/api/models/aliases", move |request: Request| {
        let repository = Arc::clone(&list_repository);
        let validator = Arc::clone(&list_validator);
        let csrf_guard = Arc::clone(&list_csrf);
        async move { list_aliases(request, repository, validator, csrf_guard).await }
    });

    let create_repository = Arc::clone(&repository);
    let create_validator = Arc::clone(&validator);
    let create_csrf = Arc::clone(&csrf_guard);
    route.post("/api/models/aliases", move |request: Request| {
        let repository = Arc::clone(&create_repository);
        let validator = Arc::clone(&create_validator);
        let csrf_guard = Arc::clone(&create_csrf);
        async move { create_alias(request, repository, validator, csrf_guard).await }
    });

    route.delete(
        "/api/models/aliases/{alias}",
        move |Params(alias): Params<String>, request: Request| {
            let repository = Arc::clone(&repository);
            let validator = Arc::clone(&validator);
            let csrf_guard = Arc::clone(&csrf_guard);
            async move { delete_alias(alias, request, repository, validator, csrf_guard).await }
        },
    );
}

async fn list_aliases(
    request: Request,
    repository: AliasRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    match repository.list().await {
        Ok(aliases) => {
            Json(aliases.iter().map(AliasResponse::from).collect::<Vec<_>>()).into_response()
        }
        Err(_) => repository_error(),
    }
}

async fn create_alias(
    request: Request,
    repository: AliasRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let body: Value = match request.json() {
        Ok(body) => body,
        Err(_) => {
            return alias_error(
                StatusCode::BAD_REQUEST,
                "INVALID_REQUEST",
                "Invalid JSON request body.",
            );
        }
    };
    let request: CreateAliasRequest = match serde_json::from_value(body) {
        Ok(request) => request,
        Err(_) => {
            return alias_error(
                StatusCode::BAD_REQUEST,
                "INVALID_REQUEST",
                "Invalid JSON request body.",
            );
        }
    };
    let alias = request.alias.trim();
    let canonical = request.canonical.trim();
    if alias.is_empty() {
        return alias_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ALIAS",
            "alias must not be empty",
        );
    }
    if canonical.is_empty() {
        return alias_error(
            StatusCode::BAD_REQUEST,
            "INVALID_CANONICAL",
            "canonical must not be empty",
        );
    }
    if is_reserved_alias(alias) {
        return alias_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ALIAS",
            "alias prefix 'rook/' is reserved for virtual models",
        );
    }

    let provider_id = request.provider_id.map(ProviderId::new);
    let canonical_id = ModelId::new(canonical);
    match repository
        .find_by_alias(&canonical_id, provider_id.as_ref())
        .await
    {
        Ok(Some(_)) => {
            return alias_error(
                StatusCode::BAD_REQUEST,
                "ALIAS_CYCLE",
                "Aliases cannot point to other aliases",
            );
        }
        Ok(None) => {}
        Err(_) => return repository_error(),
    }

    let model_alias = ModelAlias {
        alias: ModelId::new(alias),
        canonical: canonical_id,
        provider_id,
        created_at: chrono::Utc::now(),
    };
    match repository.create(model_alias).await {
        Ok(()) => StatusCode::CREATED.into_response(),
        Err(ModelAliasRepositoryError::AlreadyExists(_)) => alias_error(
            StatusCode::BAD_REQUEST,
            "ALIAS_ALREADY_EXISTS",
            "Alias already exists",
        ),
        Err(_) => repository_error(),
    }
}

async fn delete_alias(
    alias: String,
    request: Request,
    repository: AliasRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let alias = ModelId::new(alias);
    match repository.delete(&alias).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => alias_error(StatusCode::NOT_FOUND, "ALIAS_NOT_FOUND", "Alias not found"),
        Err(_) => repository_error(),
    }
}

fn is_reserved_alias(alias: &str) -> bool {
    alias.trim().to_ascii_lowercase().starts_with("rook/")
}

fn repository_error() -> Response {
    alias_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "REPOSITORY_ERROR",
        "Unable to access model aliases",
    )
}

fn alias_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": code, "message": message}))).into_response()
}
