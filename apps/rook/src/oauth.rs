use std::{collections::HashMap, sync::Arc};

use chrono::Utc;
use laravel::axum::http::{header, HeaderValue, StatusCode};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use oauth_callback_page::{CallbackOutcome, Locale};
use rook_core::{
    descriptor_by_id, AuthType, ConnectionId, Credentials, ProviderConnection, ProviderDescriptor,
    TestStatus,
};
use rook_usecases::manage_connections::{ManageConnections, OAuthFlowType, StartOAuthFlowRequest};
use rook_usecases::{RookUsecases, ValidateSession};
use serde::Deserialize;
use serde_json::{json, Value};
use shared_kernel::ProviderId;

use crate::{app::providers, csrf::CsrfGuard};

const MAX_CALLBACK_QUERY_BYTES: usize = 8192;
const CALLBACK_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
type OAuthRouteResult<T> = Result<T, Box<Response>>;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartOAuthRequest {
    flow_type: String,
    connection_id: Option<String>,
    provider_runtime_id: ProviderId,
    name: String,
    priority: u8,
    is_active: bool,
    config: providers::ConnectionConfigDto,
    client_id: String,
    client_secret: Option<String>,
    tenant_id: Option<String>,
    redirect_uri: String,
    project_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OAuthConnectionRequest {
    connection_id: String,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    if usecases.manage_connections.is_some() {
        let authorize_usecases = Arc::clone(&usecases);
        let authorize_validator = Arc::clone(&validator);
        let authorize_csrf = Arc::clone(&csrf_guard);
        route.post(
            "/api/oauth/{provider}/authorize",
            move |Params(provider): Params<String>, request: Request| {
                let usecases = Arc::clone(&authorize_usecases);
                let validator = Arc::clone(&authorize_validator);
                let csrf_guard = Arc::clone(&authorize_csrf);
                async move {
                    authorize_flow(request, provider, usecases, validator, csrf_guard).await
                }
            },
        );

        let status_usecases = Arc::clone(&usecases);
        let status_validator = Arc::clone(&validator);
        let status_csrf = Arc::clone(&csrf_guard);
        route.get(
            "/api/oauth/{provider}/status",
            move |Params(provider): Params<String>, request: Request| {
                let usecases = Arc::clone(&status_usecases);
                let validator = Arc::clone(&status_validator);
                let csrf_guard = Arc::clone(&status_csrf);
                async move { oauth_status(request, provider, usecases, validator, csrf_guard).await }
            },
        );

        let refresh_usecases = Arc::clone(&usecases);
        let refresh_validator = Arc::clone(&validator);
        let refresh_csrf = Arc::clone(&csrf_guard);
        route.post(
            "/api/oauth/{provider}/refresh",
            move |Params(provider): Params<String>, request: Request| {
                let usecases = Arc::clone(&refresh_usecases);
                let validator = Arc::clone(&refresh_validator);
                let csrf_guard = Arc::clone(&refresh_csrf);
                async move {
                    refresh_oauth(request, provider, usecases, validator, csrf_guard).await
                }
            },
        );

        let disconnect_usecases = Arc::clone(&usecases);
        let disconnect_validator = Arc::clone(&validator);
        let disconnect_csrf = Arc::clone(&csrf_guard);
        route.delete(
            "/api/oauth/{provider}",
            move |Params(provider): Params<String>, request: Request| {
                let usecases = Arc::clone(&disconnect_usecases);
                let validator = Arc::clone(&disconnect_validator);
                let csrf_guard = Arc::clone(&disconnect_csrf);
                async move {
                    disconnect_oauth(request, provider, usecases, validator, csrf_guard).await
                }
            },
        );

        let callback_usecases = Arc::clone(&usecases);
        route.get("/api/oauth/callback", move |request: Request| {
            let usecases = Arc::clone(&callback_usecases);
            async move { oauth_callback(request, usecases).await }
        });
    }
}

async fn authorize_flow(
    request: Request,
    provider_id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let provider = match oauth_provider(&provider_id) {
        Ok(provider) => provider,
        Err(response) => return private_no_store(*response),
    };
    let value = match request.json() {
        Ok(value) => value,
        Err(_) => {
            return private_no_store(oauth_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Invalid JSON request body.",
            ));
        }
    };
    let body: StartOAuthRequest = match serde_json::from_value(value) {
        Ok(body) => body,
        Err(_) => {
            return private_no_store(oauth_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Invalid JSON request body.",
            ));
        }
    };
    let flow_type = match body.flow_type.as_str() {
        "authorizationCode" => OAuthFlowType::AuthorizationCode,
        "deviceCode" => OAuthFlowType::DeviceCode,
        _ => {
            return private_no_store(oauth_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Invalid flowType",
            ));
        }
    };
    let connection_id = match body
        .connection_id
        .as_deref()
        .map(parse_connection_id)
        .transpose()
    {
        Ok(id) => id,
        Err(response) => return private_no_store(*response),
    };
    let config = match body.config.into_domain() {
        Ok(config) => config,
        Err(message) => {
            return private_no_store(oauth_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                &message,
            ));
        }
    };
    let flow = StartOAuthFlowRequest {
        flow_type,
        connection_id,
        provider_runtime_id: body.provider_runtime_id,
        name: body.name,
        priority: body.priority,
        is_active: body.is_active,
        config,
        client_id: body.client_id,
        client_secret: body.client_secret,
        tenant_id: body.tenant_id,
        redirect_uri: body.redirect_uri,
        project_id: body.project_id,
    };
    let connections = match manage_connections(&usecases) {
        Ok(connections) => connections,
        Err(response) => return private_no_store(*response),
    };
    match connections.start_oauth_flow(provider, flow).await {
        Ok(result) => private_no_store(Json(result).into_response()),
        Err(error) => private_no_store(providers::map_error(error)),
    }
}

async fn oauth_status(
    request: Request,
    provider_id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, false).await {
        return private_no_store(*response);
    }
    let provider = match oauth_provider(&provider_id) {
        Ok(provider) => provider,
        Err(response) => return private_no_store(*response),
    };
    let query = match query_parameters(&request) {
        Ok(query) => query,
        Err(()) => {
            return private_no_store(oauth_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "Invalid OAuth query parameters",
            ));
        }
    };
    let connections = match manage_connections(&usecases) {
        Ok(connections) => connections,
        Err(response) => return private_no_store(*response),
    };
    if let Some(flow_id) = query.get("flowId") {
        return match connections.oauth_flow_status(flow_id).await {
            Ok(flow) if flow.provider_id == provider.id => {
                private_no_store(Json(flow_status_json(flow)).into_response())
            }
            Ok(_) => private_no_store(oauth_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "OAuth flow not found",
            )),
            Err(error) => private_no_store(providers::map_error(error)),
        };
    }
    let Some(connection_id) = query.get("connectionId") else {
        return private_no_store(oauth_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "flowId or connectionId is required",
        ));
    };
    let id = match parse_connection_id(connection_id) {
        Ok(id) => id,
        Err(response) => return private_no_store(*response),
    };
    match oauth_connection(connections, provider, &id).await {
        Ok(connection) => private_no_store(Json(connection_status(&connection)).into_response()),
        Err(response) => private_no_store(*response),
    }
}

async fn refresh_oauth(
    request: Request,
    provider_id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let provider = match oauth_provider(&provider_id) {
        Ok(provider) => provider,
        Err(response) => return private_no_store(*response),
    };
    let body = match parse_connection_request(&request) {
        Ok(body) => body,
        Err(response) => return private_no_store(*response),
    };
    let id = match parse_connection_id(&body.connection_id) {
        Ok(id) => id,
        Err(response) => return private_no_store(*response),
    };
    let connections = match manage_connections(&usecases) {
        Ok(connections) => connections,
        Err(response) => return private_no_store(*response),
    };
    if let Err(response) = oauth_connection(connections, provider, &id).await {
        return private_no_store(*response);
    }
    match connections.refresh_oauth_connection(&id).await {
        Ok(()) => private_no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => private_no_store(providers::map_error(error)),
    }
}

async fn disconnect_oauth(
    request: Request,
    provider_id: String,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = providers::authorize(&request, &validator, &csrf_guard, true).await {
        return private_no_store(*response);
    }
    let provider = match oauth_provider(&provider_id) {
        Ok(provider) => provider,
        Err(response) => return private_no_store(*response),
    };
    let body = match parse_connection_request(&request) {
        Ok(body) => body,
        Err(response) => return private_no_store(*response),
    };
    let id = match parse_connection_id(&body.connection_id) {
        Ok(id) => id,
        Err(response) => return private_no_store(*response),
    };
    let connections = match manage_connections(&usecases) {
        Ok(connections) => connections,
        Err(response) => return private_no_store(*response),
    };
    if let Err(response) = oauth_connection(connections, provider, &id).await {
        return private_no_store(*response);
    }
    match connections.disconnect_oauth_connection(&id).await {
        Ok(()) => private_no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => private_no_store(providers::map_error(error)),
    }
}

async fn oauth_callback(request: Request, usecases: Arc<RookUsecases>) -> Response {
    let locale = Locale::from_headers(request.headers());
    let query = match query_parameters(&request) {
        Ok(query) => query,
        Err(()) => return callback_page(StatusCode::BAD_REQUEST, locale, CallbackOutcome::Error),
    };
    if query.contains_key("error") {
        if let Some(state) = query.get("state") {
            if let Some(connections) = usecases.manage_connections.as_ref() {
                connections.cancel_oauth_authorization(state).await;
            }
        }
        return callback_page(StatusCode::OK, locale, CallbackOutcome::Cancelled);
    }
    let (Some(state), Some(code)) = (query.get("state"), query.get("code")) else {
        return callback_page(StatusCode::BAD_REQUEST, locale, CallbackOutcome::Error);
    };
    let Some(connections) = usecases.manage_connections.as_ref() else {
        return callback_page(StatusCode::NOT_FOUND, locale, CallbackOutcome::Error);
    };
    match connections.complete_oauth_authorization(state, code).await {
        Ok(_) => callback_page(StatusCode::OK, locale, CallbackOutcome::Success),
        Err(error) => callback_page(
            providers::map_error(error).status(),
            locale,
            CallbackOutcome::Error,
        ),
    }
}

fn callback_page(status: StatusCode, locale: Locale, outcome: CallbackOutcome) -> Response {
    let mut response = (status, oauth_callback_page::render(locale, outcome)).into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    let mut response = private_no_store(response);
    let headers = response.headers_mut();
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CALLBACK_CONTENT_SECURITY_POLICY),
    );
    response
}

fn oauth_provider(provider_id: &str) -> OAuthRouteResult<&'static ProviderDescriptor> {
    descriptor_by_id(provider_id)
        .filter(|provider| provider.oauth.is_some())
        .ok_or_else(|| {
            Box::new(oauth_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "OAuth provider not found",
            ))
        })
}

fn manage_connections(usecases: &RookUsecases) -> OAuthRouteResult<&ManageConnections> {
    usecases.manage_connections.as_ref().ok_or_else(|| {
        Box::new(oauth_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "OAuth is not configured",
        ))
    })
}

fn parse_connection_id(value: &str) -> OAuthRouteResult<ConnectionId> {
    ConnectionId::parse_str(value).map_err(|_| {
        Box::new(oauth_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "invalid connectionId",
        ))
    })
}

fn parse_connection_request(request: &Request) -> OAuthRouteResult<OAuthConnectionRequest> {
    let value: Value = request.json().map_err(|_| {
        Box::new(oauth_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Invalid JSON request body.",
        ))
    })?;
    serde_json::from_value(value).map_err(|_| {
        Box::new(oauth_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Invalid JSON request body.",
        ))
    })
}

async fn oauth_connection(
    connections: &ManageConnections,
    provider: &ProviderDescriptor,
    id: &ConnectionId,
) -> OAuthRouteResult<ProviderConnection> {
    let connection = connections
        .get(id)
        .await
        .map_err(|error| Box::new(providers::map_error(error)))?
        .ok_or_else(|| {
            Box::new(oauth_error(
                StatusCode::NOT_FOUND,
                "NOT_FOUND",
                "OAuth connection not found",
            ))
        })?;
    if connection.provider.id != provider.id || connection.auth_type != AuthType::OAuth {
        return Err(Box::new(oauth_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "OAuth connection not found",
        )));
    }
    Ok(connection)
}

fn query_parameters(request: &Request) -> Result<HashMap<String, String>, ()> {
    let Some(query) = request.uri().query() else {
        return Ok(HashMap::new());
    };
    if query.len() > MAX_CALLBACK_QUERY_BYTES {
        return Err(());
    }
    let mut values = HashMap::new();
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if matches!(
            key.as_ref(),
            "flowId" | "connectionId" | "state" | "code" | "error"
        ) && values
            .insert(key.into_owned(), value.into_owned())
            .is_some()
        {
            return Err(());
        }
    }
    Ok(values)
}

fn flow_status_json(status: rook_usecases::manage_connections::OAuthFlowStatus) -> Value {
    json!({
        "flowId": status.flow_id,
        "providerKind": status.provider_id,
        "status": status.status,
        "message": status.message,
        "connectionId": status.connection_id,
    })
}

fn connection_status(connection: &ProviderConnection) -> Value {
    let (status, expires_at, message) = match &connection.credentials {
        Credentials::OAuth { expires_at, .. } => {
            let status = if matches!(
                &connection.test_status,
                TestStatus::Unhealthy { error, .. }
                    if error.contains("OAuth token refresh failed")
            ) {
                "reauthentication_required"
            } else if *expires_at <= Utc::now().timestamp() {
                "expired"
            } else {
                "connected"
            };
            let message = match status {
                "expired" => Some("OAuth token expired"),
                "reauthentication_required" => Some("OAuth reauthentication required"),
                _ => None,
            };
            (status, *expires_at, message)
        }
        _ => ("not_connected", 0, None),
    };
    json!({
        "connectionId": connection.id,
        "providerKind": connection.provider.id.to_string(),
        "status": status,
        "expiresAt": expires_at,
        "updatedAt": connection.updated_at,
        "message": message,
    })
}

fn oauth_error(status: StatusCode, code: &'static str, message: &str) -> Response {
    super::json_response(status, json!({"error": message, "code": code}))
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
