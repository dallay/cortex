//! TCK HTTP bridge for Muninn.
//!
//! Implements the `agent-memory-tck` bridge protocol (`POST /{method}` with
//! flat JSON arguments) by delegating every call to the real
//! [`MemoryClient`]. It never simulates behavior: a method either reaches
//! Muninn or fails.
//!
//! `clear_all_data` wipes the whole graph, so it requires `bridge:admin`
//! scope and is refused unless the operator explicitly marks the backing
//! database as disposable.

mod auth;
mod long_term;
mod reasoning;
mod short_term;
mod wire;

use std::sync::Arc;

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use muninn_application::MemoryClient;
use muninn_core::auth::{TokenVerifier, VerifiedPrincipal};
use muninn_core::error::ProviderErrorKind;
use muninn_core::ports::GraphMaintenance;
use muninn_core::MemoryError;
use serde_json::{json, Map, Value};

pub use auth::{
    BoundBridge, BridgeAdminToken, BridgeBindError, BridgeConfigError, BridgeHttpConfig,
    BridgeStaticToken,
};
pub use wire::Args;

/// Bridge protocol version reported by `/setup`.
pub const PROTOCOL_VERSION: &str = "0.1.0";

pub struct BridgeState {
    pub memory: Arc<MemoryClient>,
    /// Present only when the graph is disposable and may be wiped.
    pub maintenance: Option<Arc<dyn GraphMaintenance>>,
}

/// Successful bridge result.
pub enum Reply {
    Json(Value),
    NoContent,
}

#[derive(Debug)]
pub enum BridgeError {
    BadRequest(String),
    Forbidden(String),
    UnknownMethod(String),
    Memory(MemoryError),
}

impl From<MemoryError> for BridgeError {
    fn from(err: MemoryError) -> Self {
        Self::Memory(err)
    }
}

impl IntoResponse for BridgeError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            Self::BadRequest(message) => (StatusCode::BAD_REQUEST, message),
            Self::Forbidden(message) => (StatusCode::FORBIDDEN, message),
            Self::UnknownMethod(method) => {
                (StatusCode::NOT_FOUND, format!("unknown method '{method}'"))
            }
            Self::Memory(err) => {
                let status = match &err {
                    MemoryError::InvalidInput(_) => StatusCode::BAD_REQUEST,
                    MemoryError::NotFound(_) => StatusCode::NOT_FOUND,
                    MemoryError::NotSupported(_) => StatusCode::NOT_IMPLEMENTED,
                    MemoryError::DimensionMismatch(_)
                    | MemoryError::EmbeddingDimensionMismatch(_) => StatusCode::CONFLICT,
                    MemoryError::ProviderFailure(failure) => match failure.kind() {
                        ProviderErrorKind::Service | ProviderErrorKind::Timeout => {
                            StatusCode::BAD_GATEWAY
                        }
                        ProviderErrorKind::RateLimit { .. } => StatusCode::TOO_MANY_REQUESTS,
                        _ => StatusCode::INTERNAL_SERVER_ERROR,
                    },
                    MemoryError::Storage(_) | MemoryError::Provider(_) => {
                        StatusCode::INTERNAL_SERVER_ERROR
                    }
                };
                // Safe to echo: provider failures carry no body (AD12).
                (status, err.to_string())
            }
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}

pub type BridgeResult = Result<Reply, BridgeError>;

pub(crate) fn router_with_verifier(
    state: Arc<BridgeState>,
    verifier: Arc<dyn TokenVerifier>,
) -> Router {
    Router::new()
        .route("/{method}", post(handle))
        .layer(middleware::from_fn_with_state(verifier, auth::authenticate))
        .with_state(state)
}

async fn handle(
    State(state): State<Arc<BridgeState>>,
    Path(method): Path<String>,
    Extension(principal): Extension<VerifiedPrincipal>,
    body: Option<Json<Value>>,
) -> Response {
    if requires_admin_scope(&method)
        && !principal
            .scopes
            .iter()
            .any(|scope| scope == auth::ADMIN_SCOPE)
    {
        return BridgeError::Forbidden(format!("{method} requires bridge:admin scope"))
            .into_response();
    }

    let args = match body.map(|Json(value)| value) {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map,
        Some(_) => {
            return BridgeError::BadRequest("request body must be a JSON object".into())
                .into_response()
        }
    };
    let args = match bind_owner_scope(&method, args, &principal) {
        Ok(args) => Args::new(args),
        Err(error) => return error.into_response(),
    };
    match dispatch(&state, &method, args).await {
        Ok(Reply::Json(value)) => (StatusCode::OK, Json(value)).into_response(),
        Ok(Reply::NoContent) => StatusCode::NO_CONTENT.into_response(),
        Err(err) => {
            tracing::debug!(method, error = ?err, "bridge call failed");
            err.into_response()
        }
    }
}

fn requires_admin_scope(method: &str) -> bool {
    matches!(method, "cypher_query" | "clear_all_data")
}

fn bind_owner_scope(
    method: &str,
    mut args: Map<String, Value>,
    principal: &VerifiedPrincipal,
) -> Result<Map<String, Value>, BridgeError> {
    if let Some(value) = args.get("user_identifier").filter(|value| !value.is_null()) {
        let owner = value
            .as_str()
            .ok_or_else(|| BridgeError::BadRequest("'user_identifier' must be a string".into()))?;
        if owner.trim().is_empty() {
            return Err(BridgeError::BadRequest(
                "'user_identifier' must not be blank".into(),
            ));
        }
        if owner != principal.subject {
            return Err(BridgeError::Forbidden(
                "user_identifier must match the authenticated principal".into(),
            ));
        }
    }

    if method == "create_conversation" {
        if let Some(value) = args.get("user_id") {
            let owner = value
                .as_str()
                .ok_or_else(|| BridgeError::BadRequest("'user_id' must be a string".into()))?;
            if owner != principal.subject {
                return Err(BridgeError::Forbidden(
                    "user_id must match the authenticated principal".into(),
                ));
            }
        }
    }

    if private_owner_method(method) {
        args.insert(
            "user_identifier".into(),
            Value::String(principal.subject.clone()),
        );
    }

    Ok(args)
}

fn private_owner_method(method: &str) -> bool {
    matches!(
        method,
        "start_trace"
            | "record_tool_call"
            | "add_message"
            | "add_preference"
            | "bulk_add_messages"
            | "clear_session"
            | "create_conversation"
            | "create_observation"
            | "create_session_conversation"
            | "delete_conversation"
            | "delete_message"
            | "explain_step"
            | "get_context"
            | "get_conversation"
            | "get_conversation_metadata"
            | "get_entity_provenance"
            | "get_observations"
            | "get_preferences_for"
            | "get_trace_by_conversation"
            | "list_conversations"
            | "list_sessions"
            | "list_steps"
            | "record_step"
            | "search_messages"
            | "search_preferences"
            | "supersede_preference"
    )
}

async fn dispatch(state: &BridgeState, method: &str, args: Args) -> BridgeResult {
    match method {
        "setup" => Ok(Reply::Json(
            json!({"ok": true, "protocol_version": PROTOCOL_VERSION}),
        )),
        "teardown" => Ok(Reply::NoContent),
        "cypher_query" => {
            let query = args.string("cypher")?;
            let params = args.object("params")?;
            let result = state.memory.cypher(&query, &params).await?;
            Ok(Reply::Json(
                json!({"columns": result.columns, "rows": result.rows}),
            ))
        }
        "clear_all_data" => {
            let maintenance = state.maintenance.as_ref().ok_or_else(|| {
                BridgeError::Forbidden(
                    "clear_all_data is disabled; start the bridge against a disposable \
                     database with destructive clearing explicitly allowed"
                        .into(),
                )
            })?;
            maintenance.clear_all_data().await?;
            Ok(Reply::NoContent)
        }
        _ => {
            if let Some(result) = short_term::dispatch(state, method, &args).await {
                return result;
            }
            if let Some(result) = long_term::dispatch(state, method, &args).await {
                return result;
            }
            if let Some(result) = reasoning::dispatch(state, method, &args).await {
                return result;
            }
            Err(BridgeError::UnknownMethod(method.to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_bound_routes_use_principal_and_global_trace_routes_stay_unscoped() {
        let principal = VerifiedPrincipal {
            subject: "owner-a".into(),
            scopes: Vec::new(),
            issuer: "test".into(),
            audience: "test".into(),
        };

        for method in ["start_trace", "record_tool_call", "supersede_preference"] {
            let args = bind_owner_scope(method, Map::new(), &principal).unwrap();
            assert_eq!(args.get("user_identifier"), Some(&json!("owner-a")));

            let args = serde_json::from_value(json!({"user_identifier":"owner-b"}))
                .expect("valid owner arguments");
            assert!(matches!(
                bind_owner_scope(method, args, &principal),
                Err(BridgeError::Forbidden(_))
            ));
        }

        for method in ["list_traces", "get_similar_traces", "find_similar_traces"] {
            assert!(
                !private_owner_method(method),
                "{method} is documented global"
            );
        }
    }
}
