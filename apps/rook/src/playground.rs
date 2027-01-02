use std::sync::Arc;

use chrono::Utc;
use laravel::axum::http::StatusCode;
use laravel::http::{Request, Response};
use laravel::routing::Router;
use openai_compat_transport as openai_adapter;
use rook_core::{ApiKeyId, ApiKeyRestrictions, CompletionRequest};
use rook_usecases::{RookUsecases, ValidateSession};
use serde_json::{json, Value};
use shared_kernel::ComboId;

use crate::csrf::CsrfGuard;

use super::gateway;

type RouteResult<T> = Result<T, Box<Response>>;

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    session_validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    route.post("/api/playground/chat", move |request: Request| {
        let usecases = Arc::clone(&usecases);
        let validator = Arc::clone(&session_validator);
        let csrf_guard = Arc::clone(&csrf_guard);
        async move { playground_chat(request, usecases, validator, csrf_guard).await }
    });
}

async fn playground_chat(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) = authorize(&request, &validator, &csrf_guard).await {
        return *response;
    }

    let mut body: Value = match request.json() {
        Ok(body) => body,
        Err(_) => {
            return gateway::openai_error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("invalid_request_error"),
                "Invalid JSON request body.",
                None,
            );
        }
    };

    let (api_key_id, combo_id) = match extract_playground_options(&mut body) {
        Ok(options) => options,
        Err(response) => return *response,
    };

    let chat_request: openai_adapter::OpenAIChatRequest = match serde_json::from_value(body) {
        Ok(req) => req,
        Err(error) => {
            return gateway::openai_error_response(
                StatusCode::BAD_REQUEST,
                "invalid_request_error",
                Some("invalid_request_error"),
                &error.to_string(),
                None,
            );
        }
    };

    let mut completion = CompletionRequest::from(chat_request);

    if let Some(key_id) = api_key_id {
        if let Err(response) = apply_api_key_scoping(&mut completion, &key_id, &usecases).await {
            return *response;
        }
    }

    if let Some(combo_id) = combo_id {
        let parsed = match ComboId::parse_str(&combo_id) {
            Ok(id) => id,
            Err(_) => {
                return gateway::openai_error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    Some("invalid_request_error"),
                    "comboId must be a valid UUID.",
                    Some("comboId"),
                );
            }
        };
        completion.metadata.combo_id = Some(parsed);
    } else if !completion.model.as_str().starts_with("rook/") {
        if let Some(combo_repo) = usecases.route_request.combo_repository() {
            completion.metadata.combo_id =
                resolve_exact_combo_id(combo_repo.as_ref(), completion.model.as_str()).await;
        }
    }

    gateway::execute_chat_completion(completion, &usecases).await
}

fn extract_playground_options(body: &mut Value) -> RouteResult<(Option<String>, Option<String>)> {
    let Some(map) = body.as_object_mut() else {
        return Err(Box::new(gateway::openai_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("invalid_request_error"),
            "Request body must be a JSON object.",
            None,
        )));
    };

    let api_key_id = parse_optional_string_field(map.remove("apiKeyId"), "apiKeyId")?;
    let combo_id = parse_optional_string_field(map.remove("comboId"), "comboId")?;

    Ok((api_key_id, combo_id))
}

fn parse_optional_string_field(value: Option<Value>, field: &str) -> RouteResult<Option<String>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(Box::new(gateway::openai_error_response(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("invalid_request_error"),
            &format!("{field} must be a string."),
            Some(field),
        ))),
    }
}

async fn apply_api_key_scoping(
    completion: &mut CompletionRequest,
    key_id: &str,
    usecases: &RookUsecases,
) -> RouteResult<()> {
    let Some(manager) = usecases.manage_api_keys.as_ref() else {
        return Err(Box::new(gateway::openai_error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "api_keys_unavailable",
            Some("api_keys_unavailable"),
            "API key management is not enabled.",
            Some("apiKeyId"),
        )));
    };

    let record = match manager.get(&ApiKeyId::new(key_id)).await {
        Ok(Some(record)) => record,
        Ok(None) => {
            return Err(Box::new(gateway::openai_error_response(
                StatusCode::NOT_FOUND,
                "invalid_request_error",
                Some("api_key_not_found"),
                "The selected API key was not found.",
                Some("apiKeyId"),
            )));
        }
        Err(_) => {
            return Err(Box::new(gateway::openai_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                None,
                "Failed to load API key restrictions.",
                None,
            )));
        }
    };

    if !record.is_active || record.revoked_at.is_some() {
        return Err(Box::new(gateway::openai_error_response(
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            Some("api_key_inactive"),
            "The selected API key is inactive or revoked.",
            Some("apiKeyId"),
        )));
    }

    if record.expires_at.is_some_and(|exp| exp <= Utc::now()) {
        return Err(Box::new(gateway::openai_error_response(
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            Some("api_key_expired"),
            "The selected API key has expired.",
            Some("apiKeyId"),
        )));
    }

    if !record
        .scopes
        .iter()
        .any(|scope| scope.as_str() == "chat:write" || scope.as_str() == "admin")
    {
        return Err(Box::new(gateway::openai_error_response(
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            Some("INSUFFICIENT_SCOPE"),
            "The selected API key does not have the chat:write scope.",
            Some("apiKeyId"),
        )));
    }

    completion.metadata.api_key_id = Some(record.id.clone());
    completion.restrictions = ApiKeyRestrictions {
        allowed_models: record.allowed_models,
        allowed_providers: record.allowed_providers,
        spending_budget: record.spending_budget,
    };
    Ok(())
}

async fn authorize(
    request: &Request,
    validator: &ValidateSession,
    csrf_guard: &CsrfGuard,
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
    super::validate_csrf(request, csrf_guard, false)?;
    Ok(())
}

async fn resolve_exact_combo_id(
    combo_repo: &dyn rook_core::ComboRepositoryPort,
    model_name: &str,
) -> Option<ComboId> {
    match combo_repo.find_by_name(model_name).await {
        Ok(Some(matched)) if matched.name == model_name => Some(matched.id),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use rook_core::{
        Combo, ComboRepositoryError, ComboRepositoryPort, ComboStep, ComboStrategy, ModelId,
        ProviderId,
    };
    use shared_kernel::ComboId;

    use super::resolve_exact_combo_id;

    struct TargetedComboRepo {
        combo: Combo,
        list_calls: AtomicUsize,
        find_by_name_calls: AtomicUsize,
    }

    #[async_trait]
    impl ComboRepositoryPort for TargetedComboRepo {
        async fn list(&self) -> Result<Vec<Combo>, ComboRepositoryError> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            panic!("playground combo resolution must not call combo_repo.list()");
        }

        async fn find(&self, _id: &ComboId) -> Result<Option<Combo>, ComboRepositoryError> {
            Ok(None)
        }

        async fn find_by_name(&self, name: &str) -> Result<Option<Combo>, ComboRepositoryError> {
            self.find_by_name_calls.fetch_add(1, Ordering::SeqCst);
            if self.combo.name.eq_ignore_ascii_case(name) {
                Ok(Some(self.combo.clone()))
            } else {
                Ok(None)
            }
        }

        async fn create(&self, _combo: &Combo) -> Result<(), ComboRepositoryError> {
            Ok(())
        }

        async fn update(&self, _combo: &Combo) -> Result<(), ComboRepositoryError> {
            Ok(())
        }

        async fn delete(&self, _id: &ComboId) -> Result<(), ComboRepositoryError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn resolve_exact_combo_id_uses_find_by_name_and_enforces_exact_case() {
        let combo = Combo::new(
            "MyCombo".to_string(),
            ComboStrategy::Priority,
            vec![ComboStep {
                provider_id: ProviderId::new("openai"),
                model: ModelId::new("gpt-4o"),
                connection_id: None,
                priority: 1,
            }],
        );
        let expected_id = combo.id;
        let repo = TargetedComboRepo {
            combo,
            list_calls: AtomicUsize::new(0),
            find_by_name_calls: AtomicUsize::new(0),
        };

        assert_eq!(
            resolve_exact_combo_id(&repo, "MyCombo").await,
            Some(expected_id)
        );
        assert_eq!(resolve_exact_combo_id(&repo, "mycombo").await, None);
        assert_eq!(resolve_exact_combo_id(&repo, "other").await, None);
        assert_eq!(repo.list_calls.load(Ordering::SeqCst), 0);
        assert_eq!(repo.find_by_name_calls.load(Ordering::SeqCst), 3);
    }
}
