use std::sync::Arc;

use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use rook_core::{
    descriptor_for, ApiFormat, AuthKind, AuthType, ConnectionConfig, ConnectionId, Credentials,
    Protocol, ProviderConnection, QuotaWindowThresholds, RepositoryError, TestStatus,
    PROVIDER_DESCRIPTORS,
};
use rook_usecases::manage_connections::{
    CreateConnectionRequest, CredentialsInput as UsecaseCredentialsInput, ManageConnectionsError,
    TestConnectionResult, TestCredentialsRequest, UpdateConnectionRequest,
};
use rook_usecases::{ManageConnections, RookUsecases, ValidateSession};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};
use shared_kernel::{ModelId as SharedModelId, ProviderId};

use crate::csrf::CsrfGuard;

pub(super) type RouteResult<T> = Result<T, Box<Response>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateProviderRequest {
    provider_kind: String,
    provider_runtime_id: ProviderId,
    auth_type: String,
    name: String,
    priority: u8,
    is_active: bool,
    credentials: CredentialsInput,
    config: ConnectionConfigDto,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateProviderRequest {
    expected_updated_at: String,
    provider_kind: Option<String>,
    provider_runtime_id: Option<ProviderId>,
    auth_type: Option<String>,
    name: Option<String>,
    priority: Option<u8>,
    is_active: Option<bool>,
    credentials: Option<CredentialsInput>,
    config: Option<ConnectionConfigDto>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetProviderKindActiveRequest {
    is_active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TestCredentialsRequestDto {
    provider_kind: String,
    provider_runtime_id: String,
    auth_type: String,
    credentials: CredentialsInput,
    config: ConnectionConfigDto,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum CredentialsInput {
    ApiKey(ApiKeyCredentialsInput),
    OAuth(OAuthCredentialsInput),
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApiKeyCredentialsInput {
    api_key: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OAuthCredentialsInput {
    email: String,
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    scope: String,
    id_token: String,
    project_id: String,
    #[serde(default)]
    oauth_client_id: Option<String>,
    #[serde(default)]
    oauth_client_secret: Option<String>,
    #[serde(default)]
    oauth_tenant_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ConnectionConfigDto {
    max_concurrent: u32,
    quota_window_thresholds: QuotaWindowThresholdsDto,
    default_model: Option<String>,
    base_url: Option<String>,
    #[serde(default)]
    supported_models: Vec<String>,
    #[serde(default)]
    api_format: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuotaWindowThresholdsDto {
    warning: f32,
    error: f32,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    session_validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    if usecases.manage_connections.is_none() {
        return;
    }

    let descriptor_validator = Arc::clone(&session_validator);
    let descriptor_csrf = Arc::clone(&csrf_guard);
    route.get("/api/provider-descriptors", move |request: Request| {
        let validator = Arc::clone(&descriptor_validator);
        let csrf = Arc::clone(&descriptor_csrf);
        async move {
            if let Err(response) = authorize(&request, &validator, &csrf, false).await {
                return *response;
            }
            Json(provider_descriptors()).into_response()
        }
    });

    let list_usecases = Arc::clone(&usecases);
    let list_validator = Arc::clone(&session_validator);
    let list_csrf = Arc::clone(&csrf_guard);
    route.get("/api/providers", move |request: Request| {
        let usecases = Arc::clone(&list_usecases);
        let validator = Arc::clone(&list_validator);
        let csrf = Arc::clone(&list_csrf);
        async move { list_providers(request, usecases, validator, csrf).await }
    });

    let create_usecases = Arc::clone(&usecases);
    let create_validator = Arc::clone(&session_validator);
    let create_csrf = Arc::clone(&csrf_guard);
    route.post("/api/providers", move |request: Request| {
        let usecases = Arc::clone(&create_usecases);
        let validator = Arc::clone(&create_validator);
        let csrf = Arc::clone(&create_csrf);
        async move { create_provider(request, usecases, validator, csrf).await }
    });

    let credentials_usecases = Arc::clone(&usecases);
    let credentials_validator = Arc::clone(&session_validator);
    let credentials_csrf = Arc::clone(&csrf_guard);
    route.post(
        "/api/providers/test-credentials",
        move |request: Request| {
            let usecases = Arc::clone(&credentials_usecases);
            let validator = Arc::clone(&credentials_validator);
            let csrf = Arc::clone(&credentials_csrf);
            async move { test_credentials(request, usecases, validator, csrf).await }
        },
    );

    let get_usecases = Arc::clone(&usecases);
    let get_validator = Arc::clone(&session_validator);
    let get_csrf = Arc::clone(&csrf_guard);
    route.get(
        "/api/providers/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&get_usecases);
            let validator = Arc::clone(&get_validator);
            let csrf = Arc::clone(&get_csrf);
            async move { get_provider(id, request, usecases, validator, csrf).await }
        },
    );

    let update_usecases = Arc::clone(&usecases);
    let update_validator = Arc::clone(&session_validator);
    let update_csrf = Arc::clone(&csrf_guard);
    route.put(
        "/api/providers/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&update_usecases);
            let validator = Arc::clone(&update_validator);
            let csrf = Arc::clone(&update_csrf);
            async move { update_provider(id, request, usecases, validator, csrf).await }
        },
    );

    let delete_usecases = Arc::clone(&usecases);
    let delete_validator = Arc::clone(&session_validator);
    let delete_csrf = Arc::clone(&csrf_guard);
    route.delete(
        "/api/providers/{id}",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&delete_usecases);
            let validator = Arc::clone(&delete_validator);
            let csrf = Arc::clone(&delete_csrf);
            async move { delete_provider(id, request, usecases, validator, csrf).await }
        },
    );

    let test_usecases = Arc::clone(&usecases);
    let test_validator = Arc::clone(&session_validator);
    let test_csrf = Arc::clone(&csrf_guard);
    route.post(
        "/api/providers/{id}/test",
        move |Params(id): Params<String>, request: Request| {
            let usecases = Arc::clone(&test_usecases);
            let validator = Arc::clone(&test_validator);
            let csrf = Arc::clone(&test_csrf);
            async move { test_provider(id, request, usecases, validator, csrf).await }
        },
    );

    let kind_usecases = Arc::clone(&usecases);
    let kind_validator = Arc::clone(&session_validator);
    let kind_csrf = Arc::clone(&csrf_guard);
    route.put(
        "/api/providers/kind/{provider_kind}/active",
        move |Params(provider_kind): Params<String>, request: Request| {
            let usecases = Arc::clone(&kind_usecases);
            let validator = Arc::clone(&kind_validator);
            let csrf = Arc::clone(&kind_csrf);
            async move {
                set_provider_kind_active(provider_kind, request, usecases, validator, csrf).await
            }
        },
    );
}

pub(super) async fn list_providers(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, false).await {
        return *response;
    }
    let connections = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.list().await {
            Ok(connections) => connections,
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    Json(
        connections
            .iter()
            .map(provider_connection_response)
            .collect::<Vec<_>>(),
    )
    .into_response()
}

async fn create_provider(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let request = match parse_json::<CreateProviderRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let domain_request = match request.try_into_domain() {
        Ok(request) => request,
        Err(message) => return validation_error(message),
    };
    let connection = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.create(domain_request).await {
            Ok(connection) => connection,
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    (
        StatusCode::CREATED,
        Json(provider_connection_response(&connection)),
    )
        .into_response()
}

async fn get_provider(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, false).await {
        return *response;
    }
    let id = match parse_connection_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let connection = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.get(&id).await {
            Ok(Some(connection)) => connection,
            Ok(None) => return not_found("connection not found"),
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    Json(provider_connection_response(&connection)).into_response()
}

async fn update_provider(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let id = match parse_connection_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let request = match parse_json::<UpdateProviderRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let domain_request = match request.try_into_domain() {
        Ok(request) => request,
        Err(message) => return validation_error(message),
    };
    let connection = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.update(&id, domain_request).await {
            Ok(connection) => connection,
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    Json(provider_connection_response(&connection)).into_response()
}

async fn set_provider_kind_active(
    provider_kind: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let request = match parse_json::<SetProviderKindActiveRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let connections = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections
            .set_provider_kind_active(&provider_kind, request.is_active)
            .await
        {
            Ok(connections) => connections,
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    Json(
        connections
            .iter()
            .map(provider_connection_response)
            .collect::<Vec<_>>(),
    )
    .into_response()
}

async fn delete_provider(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let id = match parse_connection_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.delete(&id).await {
            Ok(()) => StatusCode::NO_CONTENT.into_response(),
            Err(error) => map_error(error),
        },
        Err(response) => *response,
    }
}

async fn test_provider(
    id: String,
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let id = match parse_connection_id(&id) {
        Ok(id) => id,
        Err(response) => return *response,
    };
    let result = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.test(&id).await {
            Ok(result) => result,
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    Json(test_connection_response(&result)).into_response()
}

async fn test_credentials(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf, true).await {
        return *response;
    }
    let request = match parse_json::<TestCredentialsRequestDto>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    let domain_request = match request.try_into_domain() {
        Ok(request) => request,
        Err(message) => return validation_error(message),
    };
    let result = match manage_connections(&usecases) {
        Ok(manage_connections) => match manage_connections.test_credentials(domain_request).await {
            Ok(result) => result,
            Err(error) => return map_error(error),
        },
        Err(response) => return *response,
    };
    Json(test_connection_response(&result)).into_response()
}

pub(super) async fn authorize(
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
                json!({
                    "error": "invalid_session",
                    "message": "Session is invalid or expired."
                }),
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
        .map_err(|_| Box::new(validation_error("Invalid JSON request body.".to_string())))?;
    serde_json::from_value(value)
        .map_err(|_| Box::new(validation_error("Invalid JSON request body.".to_string())))
}

impl CreateProviderRequest {
    fn try_into_domain(self) -> Result<CreateConnectionRequest, String> {
        Ok(CreateConnectionRequest {
            provider: descriptor_for(&self.provider_kind)
                .ok_or_else(|| format!("unknown provider id: {}", self.provider_kind))?,
            provider_runtime_id: self.provider_runtime_id,
            auth_type: parse_auth_type(&self.auth_type)?,
            name: self.name,
            priority: self.priority,
            is_active: self.is_active,
            credentials: self.credentials.into_domain(),
            config: self.config.into_domain()?,
        })
    }
}

impl UpdateProviderRequest {
    fn try_into_domain(self) -> Result<UpdateConnectionRequest, String> {
        Ok(UpdateConnectionRequest {
            expected_updated_at: chrono::DateTime::parse_from_rfc3339(&self.expected_updated_at)
                .map_err(|error| format!("invalid expectedUpdatedAt: {error}"))?
                .with_timezone(&chrono::Utc),
            provider: self
                .provider_kind
                .as_deref()
                .map(|kind| {
                    descriptor_for(kind).ok_or_else(|| format!("unknown provider id: {kind}"))
                })
                .transpose()?,
            provider_runtime_id: self.provider_runtime_id,
            auth_type: self.auth_type.as_deref().map(parse_auth_type).transpose()?,
            name: self.name,
            priority: self.priority,
            is_active: self.is_active,
            credentials: self.credentials.map(CredentialsInput::into_domain),
            config: self
                .config
                .map(ConnectionConfigDto::into_domain)
                .transpose()?,
        })
    }
}

impl TestCredentialsRequestDto {
    fn try_into_domain(self) -> Result<TestCredentialsRequest, String> {
        Ok(TestCredentialsRequest {
            provider: descriptor_for(&self.provider_kind)
                .ok_or_else(|| format!("unknown provider id: {}", self.provider_kind))?,
            provider_runtime_id: ProviderId::new(self.provider_runtime_id),
            auth_type: parse_auth_type(&self.auth_type)?,
            credentials: self.credentials.into_domain(),
            config: self.config.into_domain()?,
        })
    }
}

impl CredentialsInput {
    fn into_domain(self) -> UsecaseCredentialsInput {
        match self {
            Self::ApiKey(credentials) => UsecaseCredentialsInput::ApiKey {
                api_key: credentials.api_key,
            },
            Self::OAuth(credentials) => UsecaseCredentialsInput::OAuth {
                email: credentials.email,
                access_token: credentials.access_token,
                refresh_token: credentials.refresh_token,
                expires_at: credentials.expires_at,
                scope: credentials.scope,
                id_token: credentials.id_token,
                project_id: credentials.project_id,
                oauth_client_id: credentials.oauth_client_id.unwrap_or_default(),
                oauth_client_secret: credentials.oauth_client_secret,
                oauth_tenant_id: credentials.oauth_tenant_id,
            },
        }
    }
}

impl ConnectionConfigDto {
    pub(super) fn into_domain(self) -> Result<ConnectionConfig, String> {
        let api_format = match self.api_format.as_deref() {
            None => None,
            Some("openai") => Some(ApiFormat::OpenAI),
            Some("anthropic") => Some(ApiFormat::Anthropic),
            Some(_) => return Err("invalid apiFormat".to_string()),
        };
        Ok(ConnectionConfig {
            max_concurrent: self.max_concurrent,
            quota_window_thresholds: QuotaWindowThresholds {
                warning: self.quota_window_thresholds.warning,
                error: self.quota_window_thresholds.error,
            },
            default_model: self.default_model.map(SharedModelId::new),
            base_url: self.base_url,
            supported_models: self
                .supported_models
                .into_iter()
                .map(SharedModelId::new)
                .collect(),
            api_format,
        })
    }
}

pub(super) fn provider_descriptors() -> Vec<Value> {
    PROVIDER_DESCRIPTORS
        .iter()
        .map(|descriptor| {
            let auth_kinds: Vec<&str> = descriptor
                .accepted_auth_kinds
                .iter()
                .filter_map(|kind| match kind {
                    AuthKind::ApiKey => Some("apiKey"),
                    AuthKind::OAuth if descriptor.oauth.is_some() => Some("oauth"),
                    AuthKind::OAuth => None,
                    AuthKind::ImportedToken => Some("importedToken"),
                })
                .collect();
            json!({
                "id": descriptor.id,
                "label": descriptor.label,
                "category": descriptor.category.as_str(),
                "protocol": protocol_name(descriptor.protocol),
                "authKinds": auth_kinds,
                "capabilityCeiling": {
                    "tools": capability_name(descriptor.capability_ceiling.tools),
                    "vision": capability_name(descriptor.capability_ceiling.vision),
                    "reasoning": capability_name(descriptor.capability_ceiling.reasoning),
                    "streaming": capability_name(descriptor.capability_ceiling.streaming),
                    "contextTokens": descriptor.capability_ceiling.context_tokens,
                },
                "supportsOAuth": descriptor.oauth.is_some(),
                "iconKey": descriptor.id,
            })
        })
        .collect()
}

fn protocol_name(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::OpenAiChat => "openAiChat",
        Protocol::AnthropicMessages => "anthropicMessages",
        Protocol::GeminiGenerateContent => "geminiGenerateContent",
        Protocol::OllamaNative => "ollamaNative",
    }
}

fn capability_name(state: rook_core::CapabilityState) -> &'static str {
    match state {
        rook_core::CapabilityState::Supported => "supported",
        rook_core::CapabilityState::Unsupported => "unsupported",
        rook_core::CapabilityState::Unknown => "unknown",
    }
}

fn provider_connection_response(connection: &ProviderConnection) -> Value {
    let (test_status, last_test_at, latency_ms, test_error) = match &connection.test_status {
        TestStatus::NeverTested => ("neverTested", None, None, None),
        TestStatus::Active {
            last_test_at,
            latency_ms,
        } => (
            "active",
            Some(last_test_at.to_rfc3339()),
            Some(*latency_ms),
            None,
        ),
        TestStatus::Unhealthy {
            last_test_at,
            error,
        } => (
            "unhealthy",
            Some(last_test_at.to_rfc3339()),
            None,
            Some(error.clone()),
        ),
        TestStatus::Expired {
            last_test_at,
            expires_at,
        } => (
            "expired",
            Some(last_test_at.to_rfc3339()),
            None,
            Some(format!("token expired at {expires_at}")),
        ),
        TestStatus::Unknown {
            last_test_at,
            reason,
        } => (
            "unknown",
            Some(last_test_at.to_rfc3339()),
            None,
            Some(reason.clone()),
        ),
    };
    let api_format = connection
        .config
        .api_format
        .unwrap_or(match connection.provider.protocol {
            Protocol::AnthropicMessages => ApiFormat::Anthropic,
            _ => ApiFormat::OpenAI,
        });
    let (oauth_status, oauth_expires_at, oauth_client_id, oauth_tenant_id) =
        match &connection.credentials {
            Credentials::ApiKey { .. } => (None, None, None, None),
            Credentials::OAuth {
                expires_at,
                oauth_client_id,
                oauth_tenant_id,
                ..
            } => {
                let status = if matches!(
                    &connection.test_status,
                    TestStatus::Unhealthy { error, .. }
                        if error.contains("OAuth token refresh failed")
                ) {
                    "reauthentication_required"
                } else if *expires_at <= chrono::Utc::now().timestamp() {
                    "expired"
                } else {
                    "connected"
                };
                (
                    Some(status),
                    Some(*expires_at),
                    (!oauth_client_id.is_empty()).then_some(oauth_client_id.as_str()),
                    oauth_tenant_id.as_deref(),
                )
            }
        };

    let mut response = json!({
        "id": connection.id.to_string(),
        "providerKind": connection.provider.id,
        "providerRuntimeId": connection.provider_runtime_id,
        "authType": auth_type_name(connection.auth_type),
        "name": connection.name,
        "priority": connection.priority,
        "isActive": connection.is_active,
        "credentials": {},
        "config": {
            "maxConcurrent": connection.config.max_concurrent,
            "quotaWindowThresholds": {
                "warning": connection.config.quota_window_thresholds.warning,
                "error": connection.config.quota_window_thresholds.error,
            },
            "defaultModel": connection.config.default_model.as_ref().map(ToString::to_string),
            "baseUrl": connection.config.base_url,
            "supportedModels": connection.config.supported_models.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "apiFormat": match api_format {
                ApiFormat::OpenAI => "openai",
                ApiFormat::Anthropic => "anthropic",
            },
        },
        "testStatus": {
            "status": test_status,
            "lastTestAt": last_test_at,
            "latencyMs": latency_ms,
            "error": test_error,
        },
        "createdAt": connection.created_at.to_rfc3339(),
        "updatedAt": connection.updated_at.to_rfc3339(),
    });
    if let Some(value) = oauth_status {
        response["oauthStatus"] = json!(value);
    }
    if let Some(value) = oauth_expires_at {
        response["oauthExpiresAt"] = json!(value);
    }
    if let Some(value) = oauth_client_id {
        response["oauthClientId"] = json!(value);
    }
    if let Some(value) = oauth_tenant_id {
        response["oauthTenantId"] = json!(value);
    }
    response
}

fn test_connection_response(result: &TestConnectionResult) -> Value {
    json!({
        "valid": result.valid,
        "status": result.status,
        "latencyMs": result.latency_ms,
        "error": result.error,
        "warning": result.warning,
        "method": result.method,
    })
}

fn auth_type_name(auth_type: AuthType) -> &'static str {
    match auth_type {
        AuthType::ApiKey => "apiKey",
        AuthType::OAuth => "oauth",
    }
}

fn parse_auth_type(value: &str) -> Result<AuthType, String> {
    match value.to_ascii_lowercase().as_str() {
        "apikey" | "api_key" | "api-key" => Ok(AuthType::ApiKey),
        "oauth" => Ok(AuthType::OAuth),
        _ => Err(format!("invalid authType: {value}")),
    }
}

fn manage_connections(usecases: &RookUsecases) -> RouteResult<&ManageConnections> {
    usecases
        .manage_connections
        .as_ref()
        .ok_or_else(|| Box::new(not_found("not found")))
}

fn parse_connection_id(id: &str) -> RouteResult<ConnectionId> {
    ConnectionId::parse_str(id).map_err(|_| {
        Box::new(provider_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "invalid connection id",
        ))
    })
}

pub(super) fn map_error(error: ManageConnectionsError) -> Response {
    match error {
        ManageConnectionsError::Validation(error) => validation_error(error.to_string()),
        ManageConnectionsError::OAuth(_) => provider_error(
            StatusCode::BAD_REQUEST,
            "OAUTH_ERROR",
            "OAuth operation failed",
        ),
        ManageConnectionsError::Repository(RepositoryError::NotFound(_))
        | ManageConnectionsError::ProviderRuntimeNotFound(_) => not_found("connection not found"),
        ManageConnectionsError::Repository(RepositoryError::DuplicateConnection(_))
        | ManageConnectionsError::Repository(RepositoryError::DuplicateId(_))
        | ManageConnectionsError::Repository(RepositoryError::StaleUpdate) => {
            provider_error(StatusCode::CONFLICT, "CONFLICT", "connection conflict")
        }
        ManageConnectionsError::Repository(_) | ManageConnectionsError::Encryption(_) => {
            internal_error()
        }
        ManageConnectionsError::RegistryUpdateFailed(_) => internal_error(),
    }
}

fn validation_error(message: String) -> Response {
    provider_error(StatusCode::BAD_REQUEST, "VALIDATION_ERROR", &message)
}

fn not_found(message: &str) -> Response {
    provider_error(StatusCode::NOT_FOUND, "NOT_FOUND", message)
}

fn internal_error() -> Response {
    provider_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL_ERROR",
        "internal server error",
    )
}

fn provider_error(status: StatusCode, code: &'static str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}
