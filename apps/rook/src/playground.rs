use std::sync::Arc;

use chrono::Utc;
use laravel::axum::http::StatusCode;
use laravel::http::{Request, Response};
use laravel::routing::Router;
use openai_compat_transport as openai_adapter;
use rook_core::{ApiKeyId, ApiKeyRestrictions, CompletionRequest};
use rook_usecases::{RookUsecases, ValidateSession};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::csrf::CsrfGuard;

#[derive(Debug, Deserialize)]
struct PlaygroundChatRequest {
    #[serde(default, rename = "apiKeyId", alias = "api_key_id")]
    api_key_id: Option<String>,
    #[serde(flatten)]
    chat: openai_adapter::OpenAIChatRequest,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    session_validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    route.post("/api/playground/chat", move |request: Request| {
        let usecases = Arc::clone(&usecases);
        let validator = Arc::clone(&session_validator);
        let csrf = Arc::clone(&csrf_guard);
        async move { playground_chat(request, usecases, validator, csrf).await }
    });
}

async fn playground_chat(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf).await {
        return *response;
    }

    let body: Value = match request.json() {
        Ok(body) => body,
        Err(_) => {
            return super::gateway::openai_error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("invalid_request_error"),
                "Invalid JSON request body.",
                None,
            );
        }
    };

    let parsed: PlaygroundChatRequest = match serde_json::from_value(body) {
        Ok(parsed) => parsed,
        Err(error) => {
            return super::gateway::openai_error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("invalid_request_error"),
                &error.to_string(),
                None,
            );
        }
    };

    if parsed.chat.model.trim().is_empty() {
        return super::gateway::openai_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("invalid_request_error"),
            "Model is required.",
            Some("model"),
        );
    }

    if parsed.chat.messages.is_empty() {
        return super::gateway::openai_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("invalid_request_error"),
            "At least one message is required.",
            Some("messages"),
        );
    }

    let mut completion = CompletionRequest::from(parsed.chat);

    if let Some(raw_key_id) = parsed
        .api_key_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let Some(manager) = usecases.manage_api_keys.as_ref() else {
            return super::gateway::openai_error_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "service_unavailable",
                Some("api_keys_unavailable"),
                "API key management is not enabled.",
                Some("apiKeyId"),
            );
        };

        let record = match manager.get(&ApiKeyId::new(raw_key_id)).await {
            Ok(Some(record)) => record,
            Ok(None) => {
                return super::gateway::openai_error_response(
                    StatusCode::NOT_FOUND,
                    "invalid_request_error",
                    Some("api_key_not_found"),
                    "The selected API key was not found.",
                    Some("apiKeyId"),
                );
            }
            Err(_) => {
                return super::gateway::openai_error_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    Some("internal_error"),
                    "Unable to load the selected API key.",
                    Some("apiKeyId"),
                );
            }
        };

        if !record.is_active || record.revoked_at.is_some() {
            return super::gateway::openai_error_response(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("api_key_inactive"),
                "The selected API key is revoked or inactive.",
                Some("apiKeyId"),
            );
        }

        if record.expires_at.is_some_and(|exp| exp <= Utc::now()) {
            return super::gateway::openai_error_response(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("api_key_expired"),
                "The selected API key has expired.",
                Some("apiKeyId"),
            );
        }

        if !record
            .scopes
            .iter()
            .any(|scope| scope.as_str() == "chat:write" || scope.as_str() == "admin")
        {
            return super::gateway::openai_error_response(
                StatusCode::FORBIDDEN,
                "invalid_request_error",
                Some("insufficient_scope"),
                "The selected API key does not have the chat:write scope.",
                Some("apiKeyId"),
            );
        }

        completion.metadata.api_key_id = Some(record.id.clone());
        completion.restrictions = ApiKeyRestrictions {
            allowed_models: record.allowed_models,
            allowed_providers: record.allowed_providers,
            spending_budget: record.spending_budget,
        };
    }

    super::gateway::execute_chat_completion(completion, &usecases).await
}

async fn authorize(
    request: &Request,
    validator: &ValidateSession,
    csrf_guard: &CsrfGuard,
) -> Result<(), Box<Response>> {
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
    super::validate_csrf(request, csrf_guard, false)?;
    Ok(())
}
