use std::{str::FromStr, sync::Arc};

use chrono::{DateTime, Utc};
use laravel::axum::http::{header, HeaderValue, StatusCode};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::{
    ApiKeyId, ApiKeyRestrictions, ApiKeyScope, ApiKeyTier, ModelId, ModelListing,
    ProviderConnection, ProviderId, ProviderRegistryPort,
};
use rook_usecases::{
    AuthenticateClientApiError, ManageApiKeys, ManageApiKeysError, RookUsecases, ValidateSession,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};

use super::rate_limits::RateLimitRuleStore;
use crate::api_key_rate_limiter::{ApiKeyRateLimiter, RateLimitExceeded, RateLimitSnapshot};
use crate::csrf::CsrfGuard;

type RouteResult<T> = Result<T, Box<Response>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateApiKeyRequest {
    label: String,
    scopes: Vec<String>,
    tier: String,
    expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    allowed_models: Vec<String>,
    #[serde(default)]
    allowed_providers: Vec<String>,
    #[serde(default)]
    spending_budget: Option<rook_core::SpendingBudgetRequest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UpdateApiKeyRequest {
    label: Option<String>,
    scopes: Option<Vec<String>>,
    tier: Option<String>,
    is_active: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    expires_at: Option<Option<DateTime<Utc>>>,
    allowed_models: Option<Vec<String>>,
    allowed_providers: Option<Vec<String>>,
    #[serde(default, deserialize_with = "double_option")]
    spending_budget: Option<Option<rook_core::SpendingBudgetRequest>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ApiKeyRecordResponse {
    id: String,
    label: String,
    key_prefix: String,
    scopes: Vec<String>,
    tier: String,
    is_active: bool,
    revoked_at: Option<DateTime<Utc>>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    last_used_at: Option<DateTime<Utc>>,
    allowed_models: Vec<String>,
    allowed_providers: Vec<String>,
    spending_budget: Option<rook_core::SpendingBudgetRequest>,
}

impl From<&rook_core::ApiKeyRecord> for ApiKeyRecordResponse {
    fn from(record: &rook_core::ApiKeyRecord) -> Self {
        Self {
            id: record.id.to_string(),
            label: record.label.clone(),
            key_prefix: record.key_prefix.clone(),
            scopes: record
                .scopes
                .iter()
                .map(|scope| scope.as_str().to_owned())
                .collect(),
            tier: record.tier.as_str().to_owned(),
            is_active: record.is_active,
            revoked_at: record.revoked_at,
            expires_at: record.expires_at,
            created_at: record.created_at,
            last_used_at: record.last_used_at,
            allowed_models: record
                .allowed_models
                .iter()
                .map(ToString::to_string)
                .collect(),
            allowed_providers: record
                .allowed_providers
                .iter()
                .map(ToString::to_string)
                .collect(),
            spending_budget: record.spending_budget.as_ref().map(|budget| {
                rook_core::SpendingBudgetRequest {
                    amount_micros_usd: budget.amount_micros_usd,
                    request_limit_micros_usd: budget.request_limit_micros_usd,
                    window: budget.window,
                }
            }),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct CreateApiKeyResponse {
    key: ApiKeyRecordResponse,
    plaintext_key: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PaginationResponse {
    total: i64,
    limit: i64,
    offset: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ListApiKeysResponse {
    keys: Vec<ApiKeyRecordResponse>,
    pagination: PaginationResponse,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderModelsGroup {
    provider_id: String,
    provider_name: String,
    provider_kind: String,
    models: Vec<String>,
}

#[derive(Debug, Serialize)]
struct ListModelsResponse {
    models: Vec<ProviderModelsGroup>,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    session_validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) {
    let models_usecases = Arc::clone(&usecases);
    let models_validator = Arc::clone(&session_validator);
    let models_csrf = Arc::clone(&csrf_guard);
    route.get("/api/models", move |request: Request| {
        let usecases = Arc::clone(&models_usecases);
        let validator = Arc::clone(&models_validator);
        let csrf = Arc::clone(&models_csrf);
        async move { list_available_models(request, usecases, validator, csrf).await }
    });

    let client_models_usecases = Arc::clone(&usecases);
    let client_models_limiter = Arc::clone(&rate_limiter);
    let client_models_admin_limiter = admin_rate_limits;
    route.get("/v1/models", move |request: Request| {
        let usecases = Arc::clone(&client_models_usecases);
        let rate_limiter = Arc::clone(&client_models_limiter);
        let admin_rate_limits = client_models_admin_limiter.clone();
        async move { list_client_models(request, usecases, rate_limiter, admin_rate_limits).await }
    });

    if usecases.manage_api_keys.is_none() {
        return;
    }

    let list_usecases = Arc::clone(&usecases);
    let list_validator = Arc::clone(&session_validator);
    let list_csrf = Arc::clone(&csrf_guard);
    route.get("/api/api-keys", move |request: Request| {
        let usecases = Arc::clone(&list_usecases);
        let validator = Arc::clone(&list_validator);
        let csrf = Arc::clone(&list_csrf);
        async move { list_api_keys(request, usecases, validator, csrf).await }
    });

    let create_usecases = Arc::clone(&usecases);
    let create_validator = Arc::clone(&session_validator);
    let create_csrf = Arc::clone(&csrf_guard);
    route.post("/api/api-keys", move |request: Request| {
        let usecases = Arc::clone(&create_usecases);
        let validator = Arc::clone(&create_validator);
        let csrf = Arc::clone(&create_csrf);
        async move { create_api_key(request, usecases, validator, csrf).await }
    });

    let get_usecases = Arc::clone(&usecases);
    let get_validator = Arc::clone(&session_validator);
    let get_csrf = Arc::clone(&csrf_guard);
    route.get(
        "/api/api-keys/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&get_usecases);
            let validator = Arc::clone(&get_validator);
            let csrf = Arc::clone(&get_csrf);
            async move { get_api_key(id, request, usecases, validator, csrf).await }
        },
    );

    let update_usecases = Arc::clone(&usecases);
    let update_validator = Arc::clone(&session_validator);
    let update_csrf = Arc::clone(&csrf_guard);
    route.put(
        "/api/api-keys/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&update_usecases);
            let validator = Arc::clone(&update_validator);
            let csrf = Arc::clone(&update_csrf);
            async move { update_api_key(id, request, usecases, validator, csrf).await }
        },
    );

    let revoke_usecases = Arc::clone(&usecases);
    let revoke_validator = Arc::clone(&session_validator);
    let revoke_csrf = Arc::clone(&csrf_guard);
    route.delete(
        "/api/api-keys/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&revoke_usecases);
            let validator = Arc::clone(&revoke_validator);
            let csrf = Arc::clone(&revoke_csrf);
            async move { revoke_api_key(id, request, usecases, validator, csrf).await }
        },
    );

    let rotate_usecases = Arc::clone(&usecases);
    let rotate_validator = Arc::clone(&session_validator);
    let rotate_csrf = Arc::clone(&csrf_guard);
    route.post(
        "/api/api-keys/{id}/rotate",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&rotate_usecases);
            let validator = Arc::clone(&rotate_validator);
            let csrf = Arc::clone(&rotate_csrf);
            async move { rotate_api_key(id, request, usecases, validator, csrf).await }
        },
    );
}

pub(super) async fn list_api_keys(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, false).await {
        return *response;
    }
    let (limit, offset) = match pagination(&request) {
        Ok(values) => values,
        Err(response) => return *response,
    };
    let manager = match manage_api_keys(&usecases) {
        Ok(manager) => manager,
        Err(response) => return *response,
    };
    match manager.list_paginated(limit, offset).await {
        Ok((records, total)) => Json(ListApiKeysResponse {
            keys: records.iter().map(ApiKeyRecordResponse::from).collect(),
            pagination: PaginationResponse {
                total,
                limit,
                offset,
            },
        })
        .into_response(),
        Err(error) => map_error(error),
    }
}

async fn create_api_key(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let request = match parse_json::<CreateApiKeyRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let manager = match manage_api_keys(&usecases) {
        Ok(manager) => manager,
        Err(response) => return *response,
    };
    let scopes = match parse_scopes(request.scopes) {
        Ok(scopes) => scopes,
        Err(response) => return *response,
    };
    let tier = match parse_tier(&request.tier) {
        Ok(tier) => tier,
        Err(response) => return *response,
    };
    let spending_budget = request
        .spending_budget
        .map(|budget| rook_core::SpendingBudget {
            api_key_id: ApiKeyId::new("pending"),
            amount_micros_usd: budget.amount_micros_usd,
            request_limit_micros_usd: budget.request_limit_micros_usd,
            window: budget.window,
        });
    let request = rook_usecases::CreateApiKeyRequest {
        label: request.label,
        scopes,
        tier,
        expires_at: request.expires_at,
        allowed_models: request
            .allowed_models
            .into_iter()
            .map(ModelId::new)
            .collect(),
        allowed_providers: request
            .allowed_providers
            .into_iter()
            .map(ProviderId::new)
            .collect(),
        spending_budget,
    };
    match manager.create(request).await {
        Ok((record, plaintext_key)) => (
            StatusCode::CREATED,
            Json(CreateApiKeyResponse {
                key: ApiKeyRecordResponse::from(&record),
                plaintext_key,
            }),
        )
            .into_response(),
        Err(error) => map_error(error),
    }
}

async fn get_api_key(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, false).await {
        return *response;
    }
    let manager = match manage_api_keys(&usecases) {
        Ok(manager) => manager,
        Err(response) => return *response,
    };
    match manager.get(&ApiKeyId::new(id)).await {
        Ok(Some(record)) => Json(ApiKeyRecordResponse::from(&record)).into_response(),
        Ok(None) => not_found("API key not found"),
        Err(error) => map_error(error),
    }
}

async fn update_api_key(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let request = match parse_json::<UpdateApiKeyRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let manager = match manage_api_keys(&usecases) {
        Ok(manager) => manager,
        Err(response) => return *response,
    };
    let key_id = ApiKeyId::new(id);
    let scopes = match request.scopes.map(parse_scopes).transpose() {
        Ok(scopes) => scopes,
        Err(response) => return *response,
    };
    let tier = match request.tier.as_deref().map(parse_tier).transpose() {
        Ok(tier) => tier,
        Err(response) => return *response,
    };
    let spending_budget = request.spending_budget.map(|budget| {
        budget.map(|budget| rook_core::SpendingBudget {
            api_key_id: key_id.clone(),
            amount_micros_usd: budget.amount_micros_usd,
            request_limit_micros_usd: budget.request_limit_micros_usd,
            window: budget.window,
        })
    });
    let update = rook_usecases::UpdateApiKeyRequest {
        label: request.label,
        scopes,
        tier,
        is_active: request.is_active,
        expires_at: request.expires_at,
        allowed_models: request
            .allowed_models
            .map(|values| values.into_iter().map(ModelId::new).collect()),
        allowed_providers: request
            .allowed_providers
            .map(|values| values.into_iter().map(ProviderId::new).collect()),
        spending_budget,
    };
    match manager.update(&key_id, update).await {
        Ok(record) => Json(ApiKeyRecordResponse::from(&record)).into_response(),
        Err(error) => map_error(error),
    }
}

async fn revoke_api_key(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let manager = match manage_api_keys(&usecases) {
        Ok(manager) => manager,
        Err(response) => return *response,
    };
    match manager.revoke(&ApiKeyId::new(id)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => map_error(error),
    }
}

async fn rotate_api_key(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let manager = match manage_api_keys(&usecases) {
        Ok(manager) => manager,
        Err(response) => return *response,
    };
    match manager.rotate(&ApiKeyId::new(id)).await {
        Ok((record, plaintext_key)) => Json(CreateApiKeyResponse {
            key: ApiKeyRecordResponse::from(&record),
            plaintext_key,
        })
        .into_response(),
        Err(error) => map_error(error),
    }
}

async fn list_available_models(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, false).await {
        return *response;
    }
    let connections: Vec<ProviderConnection> = match usecases.manage_connections.as_ref() {
        Some(manager) => match manager.list().await {
            Ok(connections) => connections,
            Err(_) => return internal_error(),
        },
        None => Vec::new(),
    };
    let catalog = usecases.model_catalog.list().await;
    let mut groups = connections
        .iter()
        .filter(|connection| connection.is_active)
        .map(|connection| {
            let models = match connection.provider.model_listing {
                ModelListing::Deployment => connection
                    .config
                    .default_model
                    .as_ref()
                    .map(ToString::to_string)
                    .into_iter()
                    .collect(),
                ModelListing::SupportedModels => connection
                    .config
                    .supported_models
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
                ModelListing::Catalog => catalog
                    .iter()
                    .filter(|entry| entry.provider_id == connection.provider.id)
                    .map(|entry| entry.model_id.clone())
                    .collect(),
            };
            ProviderModelsGroup {
                provider_id: connection.id.to_string(),
                provider_name: connection.name.clone(),
                provider_kind: connection.provider.id.to_string(),
                models,
            }
        })
        .filter(|group: &ProviderModelsGroup| !group.models.is_empty())
        .collect::<Vec<_>>();
    groups.sort_by(|left, right| left.provider_id.cmp(&right.provider_id));
    Json(ListModelsResponse { models: groups }).into_response()
}

async fn list_client_models(
    request: Request,
    usecases: Arc<RookUsecases>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) -> Response {
    let Some(api_key) = extract_api_key(request.headers()) else {
        return client_api_error(
            StatusCode::UNAUTHORIZED,
            "MISSING_API_KEY",
            "Missing API key",
        );
    };
    let Some(authenticator) = usecases.authenticate_client_api.as_ref() else {
        return client_api_error(
            StatusCode::UNAUTHORIZED,
            "INVALID_API_KEY",
            "Invalid API key",
        );
    };
    let subject = match authenticator.execute(&api_key).await {
        Ok(subject) => subject,
        Err(AuthenticateClientApiError::InvalidKey) => {
            return client_api_error(
                StatusCode::UNAUTHORIZED,
                "INVALID_API_KEY",
                "Invalid API key",
            );
        }
        Err(AuthenticateClientApiError::Repository(_)) => {
            return client_api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "AUTH_BACKEND_ERROR",
                "Authentication backend error",
            );
        }
    };
    if !subject
        .scopes
        .iter()
        .any(|scope| matches!(scope.as_str(), "chat:read" | "admin"))
    {
        return client_api_error(
            StatusCode::FORBIDDEN,
            "INSUFFICIENT_SCOPE",
            "Insufficient scope for this operation",
        );
    }
    match rate_limiter.check(subject.id.as_str(), subject.tier).await {
        Ok(snapshot) => {
            let admin_decision = if let Some(store) = admin_rate_limits {
                let decision = store
                    .check_request(
                        Some(subject.id.as_str()),
                        Some(super::rate_limits::client_ip(&request)),
                        chrono::Utc::now(),
                    )
                    .await;
                if !decision.allowed {
                    let mut response = super::rate_limits::exceeded_response(&decision);
                    set_rate_limit_headers(response.headers_mut(), snapshot);
                    return response;
                }
                Some(decision)
            } else {
                None
            };
            let restrictions = ApiKeyRestrictions {
                allowed_models: subject.allowed_models.clone(),
                allowed_providers: subject.allowed_providers.clone(),
                spending_budget: subject.spending_budget.clone(),
            };
            let data = model_entries(&usecases, &restrictions).await;
            let mut response = Json(json!({"object": "list", "data": data})).into_response();
            set_rate_limit_headers(response.headers_mut(), snapshot);
            if let Some(decision) = admin_decision {
                super::rate_limits::apply_headers(&mut response, &decision);
            }
            response
        }
        Err(exceeded) => rate_limit_response(exceeded),
    }
}

async fn model_entries(usecases: &RookUsecases, restrictions: &ApiKeyRestrictions) -> Vec<Value> {
    let providers: Vec<(String, Vec<String>)> = usecases
        .fallback_router
        .providers()
        .iter()
        .map(|provider_id| {
            let models = usecases
                .fallback_router
                .get(provider_id)
                .map(|provider| {
                    provider
                        .supported_models()
                        .iter()
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (provider_id.to_string(), models)
        })
        .collect();
    let aliases: Vec<String> = usecases
        .route_request
        .visible_combo_aliases(restrictions)
        .await
        .iter()
        .map(ToString::to_string)
        .collect();
    let allowed_models: Vec<String> = restrictions
        .allowed_models
        .iter()
        .map(ToString::to_string)
        .collect();
    let allowed_providers: Vec<String> = restrictions
        .allowed_providers
        .iter()
        .map(ToString::to_string)
        .collect();
    compute_model_entries(&providers, &aliases, &allowed_models, &allowed_providers)
        .iter()
        .map(|entry| {
            let model = entry
                .id
                .strip_prefix(&format!("{}/", entry.owned_by))
                .unwrap_or(&entry.id);
            let capabilities = usecases
                .fallback_router
                .get(&ProviderId::new(&entry.owned_by))
                .map(|provider| provider.model_capabilities(&ModelId::new(model)))
                .unwrap_or_default();
            json!({
                "id": entry.id,
                "object": "model",
                "created": 0,
                "owned_by": entry.owned_by,
                "rook": {
                    "capabilities": capabilities,
                    "presence_source": if entry.owned_by == "combo" { "combo_alias" } else { "runtime_registry" },
                    "unknown_policy": "reject_required"
                }
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelEntry {
    id: String,
    owned_by: String,
}

fn compute_model_entries(
    providers: &[(String, Vec<String>)],
    aliases: &[String],
    allowed_models: &[String],
    allowed_providers: &[String],
) -> Vec<ModelEntry> {
    let restrictions = ApiKeyRestrictions {
        allowed_providers: allowed_providers.iter().map(ProviderId::new).collect(),
        ..Default::default()
    };
    let mut entries = Vec::new();
    for (provider, models) in providers {
        // Same rule as dispatch: exclusive-pin providers (SIWC) are listed only
        // for a key pinned to exactly that provider.
        if !restrictions.permits_provider(&ProviderId::new(provider)) {
            continue;
        }
        for model in models {
            entries.push(ModelEntry {
                id: format!("{provider}/{model}"),
                owned_by: provider.clone(),
            });
        }
    }
    entries.extend(aliases.iter().map(|alias| ModelEntry {
        id: alias.clone(),
        owned_by: "combo".to_string(),
    }));
    if allowed_models.is_empty() {
        return entries;
    }
    entries
        .into_iter()
        .filter(|entry| {
            allowed_models.iter().any(|allowed| {
                allowed == &entry.id
                    || (entry.owned_by != "combo"
                        && entry.id.strip_prefix(&format!("{}/", entry.owned_by))
                            == Some(allowed.as_str()))
            })
        })
        .collect()
}

async fn authorize(
    request: &Request,
    validator: &ValidateSession,
    csrf_guard: &CsrfGuard,
    csrf_required: bool,
) -> RouteResult<()> {
    let Some(token) = super::cookie_value(request.headers(), "auth_token") else {
        return Err(Box::new(super::json_response(
            StatusCode::UNAUTHORIZED,
            json!({"error": "missing_token", "message": "No auth token provided."}),
        )));
    };
    match validator.execute(&token).await {
        Ok(Some(_)) => {}
        Ok(None) | Err(rook_usecases::ValidateSessionError::InvalidTokenFormat) => {
            return Err(Box::new(super::json_response(
                StatusCode::UNAUTHORIZED,
                json!({"error": "invalid_session", "message": "Session is invalid or expired."}),
            )));
        }
        Err(_) => {
            return Err(Box::new(super::json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error", "message": "An internal error occurred."}),
            )));
        }
    }
    if csrf_required {
        super::validate_csrf(request, csrf_guard, false)?;
    }
    Ok(())
}

fn parse_json<T: DeserializeOwned>(request: &Request) -> RouteResult<T> {
    let value: Value = request
        .json()
        .map_err(|_| Box::new(validation_error("Invalid JSON request body.")))?;
    serde_json::from_value(value)
        .map_err(|_| Box::new(validation_error("Invalid JSON request body.")))
}

fn pagination(request: &Request) -> RouteResult<(i64, i64)> {
    let mut limit = 20;
    let mut offset = 0;
    let mut seen_limit = false;
    let mut seen_offset = false;
    if let Some(query) = request.uri().query() {
        for pair in query.split('&') {
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            match name {
                "limit" => {
                    if seen_limit {
                        return Err(Box::new(validation_error("Invalid pagination parameters.")));
                    }
                    seen_limit = true;
                    limit = value.parse().map_err(|_| {
                        Box::new(validation_error("Invalid pagination parameters."))
                    })?;
                }
                "offset" => {
                    if seen_offset {
                        return Err(Box::new(validation_error("Invalid pagination parameters.")));
                    }
                    seen_offset = true;
                    offset = value.parse().map_err(|_| {
                        Box::new(validation_error("Invalid pagination parameters."))
                    })?;
                }
                _ => {}
            }
        }
    }
    Ok((limit.clamp(1, 100), offset.max(0)))
}

fn parse_scopes(values: Vec<String>) -> RouteResult<Vec<ApiKeyScope>> {
    values
        .iter()
        .map(|value| {
            ApiKeyScope::parse(value).map_err(|error| Box::new(validation_error(error.to_string())))
        })
        .collect()
}

fn parse_tier(value: &str) -> RouteResult<ApiKeyTier> {
    ApiKeyTier::from_str(value).map_err(|error| Box::new(validation_error(error.to_string())))
}

fn manage_api_keys(usecases: &RookUsecases) -> RouteResult<&ManageApiKeys> {
    usecases
        .manage_api_keys
        .as_ref()
        .ok_or_else(|| Box::new(not_found("API key management is not enabled")))
}

fn map_error(error: ManageApiKeysError) -> Response {
    match error {
        ManageApiKeysError::NotFound(_) => not_found("API key not found"),
        ManageApiKeysError::Revoked(_) => api_error(
            StatusCode::CONFLICT,
            "KEY_REVOKED",
            "API key has been revoked",
        ),
        ManageApiKeysError::Repository(rook_core::ApiKeyRepositoryError::NotFound(_)) => {
            not_found("API key not found")
        }
        ManageApiKeysError::Repository(rook_core::ApiKeyRepositoryError::DuplicateHash) => {
            api_error(StatusCode::CONFLICT, "CONFLICT", "API key conflict")
        }
        ManageApiKeysError::Repository(_) => internal_error(),
        ManageApiKeysError::Validation(message) => {
            api_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", &message)
        }
    }
}

fn extract_api_key(headers: &laravel::axum::http::HeaderMap) -> Option<String> {
    if let Some(value) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(value.to_owned());
    }
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn set_rate_limit_headers(
    headers: &mut laravel::axum::http::HeaderMap,
    snapshot: RateLimitSnapshot,
) {
    headers.insert("x-ratelimit-limit", HeaderValue::from(snapshot.limit));
    headers.insert(
        "x-ratelimit-remaining",
        HeaderValue::from(snapshot.remaining),
    );
    headers.insert("x-ratelimit-reset", HeaderValue::from(snapshot.reset_unix));
}

fn rate_limit_response(exceeded: RateLimitExceeded) -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "error": "rate_limit_exceeded",
            "message": "API key rate limit exceeded. Please try again later.",
            "code": "RATE_LIMITED",
            "retry_after": exceeded.retry_after_secs
        })),
    )
        .into_response();
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(exceeded.retry_after_secs),
    );
    set_rate_limit_headers(
        response.headers_mut(),
        RateLimitSnapshot {
            limit: exceeded.limit,
            remaining: exceeded.remaining,
            reset_unix: exceeded.reset_unix,
            retry_after_secs: exceeded.retry_after_secs,
        },
    );
    response
}

fn client_api_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(json!({"error": {"code": code, "message": message}})),
    )
        .into_response()
}

fn validation_error(message: impl Into<String>) -> Response {
    let message = message.into();
    api_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", &message)
}

fn not_found(message: &str) -> Response {
    api_error(StatusCode::NOT_FOUND, "NOT_FOUND", message)
}

fn internal_error() -> Response {
    api_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "internal server error",
    )
}

fn api_error(status: StatusCode, code: &'static str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}

fn double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use super::{compute_model_entries, ModelEntry};

    #[test]
    fn client_model_catalog_includes_visible_aliases_and_applies_restrictions() {
        let providers = vec![(
            "openai".to_string(),
            vec!["gpt-4o".to_string(), "gpt-4.1".to_string()],
        )];
        let aliases = vec!["rook/allowed".to_string(), "rook/hidden".to_string()];

        let entries = compute_model_entries(
            &providers,
            &aliases,
            &["gpt-4o".to_string(), "rook/allowed".to_string()],
            &["openai".to_string()],
        );

        assert_eq!(
            entries,
            vec![
                ModelEntry {
                    id: "openai/gpt-4o".to_string(),
                    owned_by: "openai".to_string(),
                },
                ModelEntry {
                    id: "rook/allowed".to_string(),
                    owned_by: "combo".to_string(),
                },
            ]
        );
    }

    #[test]
    fn siwc_models_are_listed_only_for_a_key_pinned_to_that_registration() {
        let siwc_a = "chatgpt-siwc:0b6f0c1e-7c3a-4f5e-9d2a-1a2b3c4d5e6f".to_string();
        let siwc_b = "chatgpt-siwc:5d7c9e11-2f4a-4b6c-8d0e-aa11bb22cc33".to_string();
        let providers = vec![
            ("openai".to_string(), vec!["gpt-4o".to_string()]),
            (siwc_a.clone(), vec!["model-a".to_string()]),
            (siwc_b.clone(), vec!["model-b".to_string()]),
        ];
        let owners = |allowed: &[String]| -> Vec<String> {
            compute_model_entries(&providers, &[], &[], allowed)
                .into_iter()
                .map(|entry| entry.owned_by)
                .collect()
        };
        assert_eq!(
            owners(&[]),
            vec!["openai"],
            "unrestricted keys never see SIWC"
        );
        assert_eq!(
            owners(&[siwc_a.clone(), "openai".to_string()]),
            vec!["openai"],
            "mixed keys never see SIWC"
        );
        assert_eq!(owners(std::slice::from_ref(&siwc_a)), vec![siwc_a]);
    }
}
