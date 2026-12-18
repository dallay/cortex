use std::sync::Arc;

use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::{
    Combo, ComboAlias, ComboAliasRepositoryPort, ComboRepositoryError, ComboRepositoryPort,
    ComboStep, ComboStrategy,
};
use rook_usecases::{RookUsecases, ValidateSession};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use shared_kernel::{ComboId, ConnectionId, ModelId, ProviderId};

use crate::csrf::CsrfGuard;

type ComboRepository = Arc<dyn ComboRepositoryPort>;
type ComboAliasRepository = Arc<dyn ComboAliasRepositoryPort>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ComboRequest {
    name: String,
    strategy: String,
    steps: Vec<ComboStepRequest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ComboStepRequest {
    provider_id: String,
    model: String,
    connection_id: Option<String>,
    priority: u8,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ComboResponse {
    id: String,
    name: String,
    strategy: &'static str,
    steps: Vec<ComboStepResponse>,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ComboStepResponse {
    provider_id: String,
    model: String,
    connection_id: Option<String>,
    priority: u8,
}

#[derive(Debug, Serialize)]
struct ComboListResponse {
    combos: Vec<ComboResponse>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateComboAliasRequest {
    alias: String,
}

#[derive(Debug, Serialize)]
struct ComboAliasResponse {
    alias: String,
    combo_id: String,
}

#[derive(Debug, Serialize)]
struct ResilienceResponse {
    circuit_states: Vec<CircuitStateResponse>,
}

#[derive(Debug, Serialize)]
struct CircuitStateResponse {
    provider: String,
    failures: u32,
    state: &'static str,
    last_failure: Option<chrono::DateTime<chrono::Utc>>,
    cooldown_until: Option<chrono::DateTime<chrono::Utc>>,
    rate_limit_reset: Option<u64>,
}

impl ComboRequest {
    fn to_domain(&self, id: ComboId) -> Result<Combo, String> {
        let strategy = if self.strategy.eq_ignore_ascii_case("priority") {
            ComboStrategy::Priority
        } else {
            return Err("unsupported combo strategy".to_owned());
        };
        let steps = self
            .steps
            .iter()
            .map(ComboStepRequest::to_domain)
            .collect::<Result<Vec<_>, _>>()?;
        let mut combo = Combo::new(self.name.clone(), strategy, steps);
        combo.id = id;
        combo.validate().map_err(|error| error.to_string())?;
        Ok(combo)
    }
}

impl ComboStepRequest {
    fn to_domain(&self) -> Result<ComboStep, String> {
        let connection_id = self
            .connection_id
            .as_deref()
            .map(ConnectionId::parse_str)
            .transpose()
            .map_err(|error| format!("invalid connectionId: {error}"))?;
        Ok(ComboStep {
            provider_id: ProviderId::new(&self.provider_id),
            model: ModelId::new(&self.model),
            connection_id,
            priority: self.priority,
        })
    }
}

impl From<&Combo> for ComboResponse {
    fn from(combo: &Combo) -> Self {
        Self {
            id: combo.id.to_string(),
            name: combo.name.clone(),
            strategy: match combo.strategy {
                ComboStrategy::Priority => "priority",
            },
            steps: combo.steps.iter().map(ComboStepResponse::from).collect(),
            created_at: combo.created_at.to_rfc3339(),
            updated_at: combo.updated_at.to_rfc3339(),
        }
    }
}

impl From<&ComboStep> for ComboStepResponse {
    fn from(step: &ComboStep) -> Self {
        Self {
            provider_id: step.provider_id.to_string(),
            model: step.model.to_string(),
            connection_id: step.connection_id.as_ref().map(ToString::to_string),
            priority: step.priority,
        }
    }
}

impl From<&ComboAlias> for ComboAliasResponse {
    fn from(alias: &ComboAlias) -> Self {
        Self {
            alias: alias.alias.to_string(),
            combo_id: alias.combo_id.to_string(),
        }
    }
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    register_resilience_routes(
        route,
        Arc::clone(&usecases),
        Arc::clone(&validator),
        Arc::clone(&csrf_guard),
    );
    let Some(combo_repository) = usecases.route_request.combo_repository() else {
        return;
    };
    register_combo_routes(
        route,
        Arc::clone(&combo_repository),
        usecases.route_request.combo_alias_repository(),
        Arc::clone(&validator),
        Arc::clone(&csrf_guard),
    );
}

fn register_combo_routes(
    route: &mut Router,
    repository: ComboRepository,
    alias_repository: Option<ComboAliasRepository>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let list_repository = Arc::clone(&repository);
    let list_validator = Arc::clone(&validator);
    let list_csrf = Arc::clone(&csrf_guard);
    route.get("/api/combos", move |request: Request| {
        let repository = Arc::clone(&list_repository);
        let validator = Arc::clone(&list_validator);
        let csrf_guard = Arc::clone(&list_csrf);
        async move { list_combos(request, repository, validator, csrf_guard).await }
    });

    let create_repository = Arc::clone(&repository);
    let create_validator = Arc::clone(&validator);
    let create_csrf = Arc::clone(&csrf_guard);
    route.post("/api/combos", move |request: Request| {
        let repository = Arc::clone(&create_repository);
        let validator = Arc::clone(&create_validator);
        let csrf_guard = Arc::clone(&create_csrf);
        async move { create_combo(request, repository, validator, csrf_guard).await }
    });

    let get_repository = Arc::clone(&repository);
    let get_validator = Arc::clone(&validator);
    let get_csrf = Arc::clone(&csrf_guard);
    route.get(
        "/api/combos/{id}",
        move |Params(id): Params<String>, request: Request| {
            let repository = Arc::clone(&get_repository);
            let validator = Arc::clone(&get_validator);
            let csrf_guard = Arc::clone(&get_csrf);
            async move { get_combo(id, request, repository, validator, csrf_guard).await }
        },
    );

    let update_repository = Arc::clone(&repository);
    let update_validator = Arc::clone(&validator);
    let update_csrf = Arc::clone(&csrf_guard);
    route.put(
        "/api/combos/{id}",
        move |Params(id): Params<String>, request: Request| {
            let repository = Arc::clone(&update_repository);
            let validator = Arc::clone(&update_validator);
            let csrf_guard = Arc::clone(&update_csrf);
            async move { update_combo(id, request, repository, validator, csrf_guard).await }
        },
    );

    let delete_repository = Arc::clone(&repository);
    let delete_validator = Arc::clone(&validator);
    let delete_csrf = Arc::clone(&csrf_guard);
    route.delete(
        "/api/combos/{id}",
        move |Params(id): Params<String>, request: Request| {
            let repository = Arc::clone(&delete_repository);
            let validator = Arc::clone(&delete_validator);
            let csrf_guard = Arc::clone(&delete_csrf);
            async move { delete_combo(id, request, repository, validator, csrf_guard).await }
        },
    );

    let Some(alias_repository) = alias_repository else {
        return;
    };
    let list_combo_repository = Arc::clone(&repository);
    let list_alias_repository = Arc::clone(&alias_repository);
    let list_alias_validator = Arc::clone(&validator);
    let list_alias_csrf = Arc::clone(&csrf_guard);
    route.get(
        "/api/combos/{id}/aliases",
        move |Params(id): Params<String>, request: Request| {
            let combo_repository = Arc::clone(&list_combo_repository);
            let alias_repository = Arc::clone(&list_alias_repository);
            let validator = Arc::clone(&list_alias_validator);
            let csrf_guard = Arc::clone(&list_alias_csrf);
            async move {
                list_combo_aliases(
                    id,
                    request,
                    combo_repository,
                    alias_repository,
                    validator,
                    csrf_guard,
                )
                .await
            }
        },
    );

    let create_combo_repository = Arc::clone(&repository);
    let create_alias_repository = Arc::clone(&alias_repository);
    let create_alias_validator = Arc::clone(&validator);
    let create_alias_csrf = Arc::clone(&csrf_guard);
    route.post(
        "/api/combos/{id}/aliases",
        move |Params(id): Params<String>, request: Request| {
            let combo_repository = Arc::clone(&create_combo_repository);
            let alias_repository = Arc::clone(&create_alias_repository);
            let validator = Arc::clone(&create_alias_validator);
            let csrf_guard = Arc::clone(&create_alias_csrf);
            async move {
                create_combo_alias(
                    id,
                    request,
                    combo_repository,
                    alias_repository,
                    validator,
                    csrf_guard,
                )
                .await
            }
        },
    );

    let delete_combo_repository = Arc::clone(&repository);
    let delete_alias_repository = alias_repository;
    route.delete(
        "/api/combos/{id}/aliases/{alias}",
        move |Params((id, alias)): Params<(String, String)>, request: Request| {
            let combo_repository = Arc::clone(&delete_combo_repository);
            let alias_repository = Arc::clone(&delete_alias_repository);
            let validator = Arc::clone(&validator);
            let csrf_guard = Arc::clone(&csrf_guard);
            async move {
                delete_combo_alias(
                    id,
                    alias,
                    request,
                    combo_repository,
                    alias_repository,
                    validator,
                    csrf_guard,
                )
                .await
            }
        },
    );
}

fn register_resilience_routes(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let get_usecases = Arc::clone(&usecases);
    let get_validator = Arc::clone(&validator);
    let get_csrf = Arc::clone(&csrf_guard);
    route.get("/api/resilience", move |request: Request| {
        let usecases = Arc::clone(&get_usecases);
        let validator = Arc::clone(&get_validator);
        let csrf_guard = Arc::clone(&get_csrf);
        async move { get_resilience(request, usecases, validator, csrf_guard).await }
    });

    route.post(
        "/api/resilience/{provider}/reset",
        move |Params(provider): Params<String>, request: Request| {
            let usecases = Arc::clone(&usecases);
            let validator = Arc::clone(&validator);
            let csrf_guard = Arc::clone(&csrf_guard);
            async move { reset_resilience(provider, request, usecases, validator, csrf_guard).await }
        },
    );
}

async fn list_combos(
    request: Request,
    repository: ComboRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    match repository.list().await {
        Ok(combos) => Json(ComboListResponse {
            combos: combos.iter().map(ComboResponse::from).collect(),
        })
        .into_response(),
        Err(_) => repository_error(),
    }
}

async fn create_combo(
    request: Request,
    repository: ComboRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let request = match read_json::<ComboRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let combo = match request.to_domain(ComboId::new()) {
        Ok(combo) => combo,
        Err(message) => return combo_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", &message),
    };
    match repository.create(&combo).await {
        Ok(()) => (StatusCode::CREATED, Json(ComboResponse::from(&combo))).into_response(),
        Err(error) => map_combo_error(error),
    }
}

async fn get_combo(
    id: String,
    request: Request,
    repository: ComboRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    let id = match parse_combo_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    match repository.find(&id).await {
        Ok(Some(combo)) => Json(ComboResponse::from(&combo)).into_response(),
        Ok(None) => combo_error(StatusCode::NOT_FOUND, "NOT_FOUND", "combo not found"),
        Err(error) => map_combo_error(error),
    }
}

async fn update_combo(
    id: String,
    request: Request,
    repository: ComboRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let id = match parse_combo_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let request = match read_json::<ComboRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let existing = match repository.find(&id).await {
        Ok(Some(combo)) => combo,
        Ok(None) => return combo_error(StatusCode::NOT_FOUND, "NOT_FOUND", "combo not found"),
        Err(error) => return map_combo_error(error),
    };
    let mut combo = match request.to_domain(id) {
        Ok(combo) => combo,
        Err(message) => return combo_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", &message),
    };
    combo.created_at = existing.created_at;
    combo.updated_at = chrono::Utc::now();
    match repository.update(&combo).await {
        Ok(()) => Json(ComboResponse::from(&combo)).into_response(),
        Err(error) => map_combo_error(error),
    }
}

async fn delete_combo(
    id: String,
    request: Request,
    repository: ComboRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let id = match parse_combo_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    match repository.delete(&id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => map_combo_error(error),
    }
}

async fn list_combo_aliases(
    id: String,
    request: Request,
    combo_repository: ComboRepository,
    alias_repository: ComboAliasRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    let id = match parse_combo_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    if let Err(response) = ensure_combo_exists(&combo_repository, &id).await {
        return *response;
    }
    match alias_repository.list().await {
        Ok(aliases) => Json(
            aliases
                .iter()
                .filter(|alias| alias.combo_id == id)
                .map(ComboAliasResponse::from)
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(_) => combo_alias_repository_error(),
    }
}

async fn create_combo_alias(
    id: String,
    request: Request,
    combo_repository: ComboRepository,
    alias_repository: ComboAliasRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let id = match parse_combo_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let request = match read_json::<CreateComboAliasRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let alias = request.alias.trim();
    if let Err(message) = ComboAlias::validate_alias_format(alias) {
        return combo_error(StatusCode::BAD_REQUEST, "INVALID_ALIAS", &message);
    }
    if let Err(response) = ensure_combo_exists(&combo_repository, &id).await {
        return *response;
    }
    let alias = ComboAlias::new(ModelId::new(alias), id);
    match alias_repository.create(alias.clone()).await {
        Ok(()) => (StatusCode::CREATED, Json(ComboAliasResponse::from(&alias))).into_response(),
        Err(rook_core::ComboAliasRepositoryError::AlreadyExists(_)) => combo_error(
            StatusCode::CONFLICT,
            "ALIAS_ALREADY_EXISTS",
            "combo alias already exists",
        ),
        Err(rook_core::ComboAliasRepositoryError::ComboNotFound(_)) => {
            combo_error(StatusCode::NOT_FOUND, "NOT_FOUND", "combo not found")
        }
        Err(rook_core::ComboAliasRepositoryError::InvalidAlias(_)) => combo_error(
            StatusCode::BAD_REQUEST,
            "INVALID_ALIAS",
            "invalid combo alias",
        ),
        Err(_) => combo_alias_repository_error(),
    }
}

async fn delete_combo_alias(
    id: String,
    alias: String,
    request: Request,
    combo_repository: ComboRepository,
    alias_repository: ComboAliasRepository,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let id = match parse_combo_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    if let Err(response) = ensure_combo_exists(&combo_repository, &id).await {
        return *response;
    }
    let alias_id = ModelId::new(alias);
    match alias_repository.find_by_alias(&alias_id).await {
        Ok(Some(existing)) if existing.combo_id == id => {}
        Ok(_) => return combo_error(StatusCode::NOT_FOUND, "NOT_FOUND", "alias not found"),
        Err(_) => return combo_alias_repository_error(),
    }
    match alias_repository.delete(&alias_id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => combo_error(StatusCode::NOT_FOUND, "NOT_FOUND", "alias not found"),
        Err(_) => combo_alias_repository_error(),
    }
}

async fn get_resilience(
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
    let circuit_states = usecases
        .fallback_router
        .circuit_states()
        .into_iter()
        .map(|(provider_id, state)| CircuitStateResponse {
            provider: provider_id.to_string(),
            failures: state.failures,
            state: if state.is_open { "open" } else { "closed" },
            last_failure: state.last_failure,
            cooldown_until: state.cooldown_until,
            rate_limit_reset: state.rate_limit_reset,
        })
        .collect();
    Json(ResilienceResponse { circuit_states }).into_response()
}

async fn reset_resilience(
    provider: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    usecases
        .fallback_router
        .reset_circuit(&ProviderId::new(provider));
    Json(json!({"reset": true})).into_response()
}

async fn ensure_combo_exists(
    repository: &ComboRepository,
    id: &ComboId,
) -> Result<(), Box<Response>> {
    match repository.find(id).await {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(Box::new(combo_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "combo not found",
        ))),
        Err(error) => Err(Box::new(map_combo_error(error))),
    }
}

fn read_json<T: DeserializeOwned>(request: &Request) -> Result<T, Box<Response>> {
    let value: Value = request.json().map_err(|_| {
        Box::new(combo_error(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "Invalid JSON request body.",
        ))
    })?;
    serde_json::from_value(value).map_err(|_| {
        Box::new(combo_error(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "Invalid JSON request body.",
        ))
    })
}

fn parse_combo_id(id: &str) -> Result<ComboId, Box<Response>> {
    ComboId::parse_str(id).map_err(|_| {
        Box::new(combo_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "invalid combo id: must be a valid UUID",
        ))
    })
}

fn map_combo_error(error: ComboRepositoryError) -> Response {
    match error {
        ComboRepositoryError::NotFound(_) => {
            combo_error(StatusCode::NOT_FOUND, "NOT_FOUND", "combo not found")
        }
        ComboRepositoryError::DuplicateName(_) => combo_error(
            StatusCode::CONFLICT,
            "CONFLICT",
            "combo name already exists",
        ),
        ComboRepositoryError::Validation(_) => {
            combo_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", "invalid combo")
        }
        ComboRepositoryError::Database(_) => repository_error(),
    }
}

fn repository_error() -> Response {
    combo_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "internal server error",
    )
}

fn combo_alias_repository_error() -> Response {
    combo_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "REPOSITORY_ERROR",
        "Unable to access combo aliases",
    )
}

fn combo_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": code, "message": message}))).into_response()
}
