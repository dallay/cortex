use std::sync::Arc;

use anthropic_compat_transport::{
    AnthropicMessagesRequest, AnthropicMessagesResponse, AnthropicSseEvent, AnthropicStreamEncoder,
};
use futures::{stream, StreamExt};
use laravel::axum::body::Bytes;
use laravel::axum::http::{header, HeaderValue, StatusCode};
use laravel::http::{IntoResponse, Json, Request, Response, Streamed};
use laravel::routing::Router;
use rook_core::{ApiKeyRestrictions, CompletionRequest};
use rook_usecases::{classify_route, RookUsecases, RouteSelection};
use serde_json::{json, Value};
use shared_kernel::{ComboId, CortexError};

use crate::api_key_rate_limiter::ApiKeyRateLimiter;

use super::rate_limits::RateLimitRuleStore;

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) {
    route.post("/v1/messages", move |request: Request| {
        let usecases = Arc::clone(&usecases);
        let rate_limiter = Arc::clone(&rate_limiter);
        let admin_rate_limits = admin_rate_limits.clone();
        async move { messages(request, usecases, rate_limiter, admin_rate_limits).await }
    });
}

async fn messages(
    request: Request,
    usecases: Arc<RookUsecases>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) -> Response {
    let (subject, rate_limit) = match super::gateway::authenticate(
        &request,
        &usecases,
        &rate_limiter,
        "chat:write",
    )
    .await
    {
        Ok(authenticated) => authenticated,
        Err(response) => return *response,
    };
    let admin_rate_limit = if let Some(store) = admin_rate_limits {
        let decision = store
            .check_request(
                Some(subject.id.as_str()),
                Some(super::rate_limits::client_ip(&request)),
                chrono::Utc::now(),
            )
            .await;
        if !decision.allowed {
            return super::rate_limits::exceeded_response(&decision);
        }
        Some(decision)
    } else {
        None
    };

    let body: Value = match request.json() {
        Ok(body) => body,
        Err(_) => {
            return super::gateway::with_rate_limit_headers(
                messages_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Invalid Anthropic Messages request",
                ),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };
    let body: AnthropicMessagesRequest = match serde_json::from_value(body) {
        Ok(body) => body,
        Err(_) => {
            return super::gateway::with_rate_limit_headers(
                messages_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "Invalid Anthropic Messages request",
                ),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };
    let mut completion = CompletionRequest::from(body);
    completion.restrictions = ApiKeyRestrictions {
        allowed_models: subject.allowed_models,
        allowed_providers: subject.allowed_providers,
        spending_budget: subject.spending_budget,
    };
    completion.metadata.api_key_id = Some(subject.id.clone());
    match combo_id_from_headers(request.headers(), completion.model.as_str()) {
        Ok(combo_id) => completion.metadata.combo_id = combo_id,
        Err(response) => {
            return super::gateway::with_rate_limit_headers(
                *response,
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    }

    if completion.stream {
        match usecases.route_request.execute_stream(completion).await {
            Ok(upstream) => {
                let events = stream::unfold(
                    Some((upstream, AnthropicStreamEncoder::default())),
                    |state| async move {
                        let (mut upstream, mut encoder) = state?;
                        let (events, next) = match upstream.next().await {
                            Some(Ok(chunk)) => match encoder.push(chunk) {
                                Ok(events) => (events, Some((upstream, encoder))),
                                Err(error) => (vec![AnthropicSseEvent::from(error)], None),
                            },
                            Some(Err(error)) => (vec![AnthropicSseEvent::from(error)], None),
                            None => (encoder.finish(), None),
                        };
                        Some((events, next))
                    },
                )
                .flat_map(stream::iter)
                .map(anthropic_event)
                .chain(stream::once(async {
                    Bytes::from_static(b"data: [DONE]\n\n")
                }));
                let mut response = Streamed::new(events)
                    .content_type("text/event-stream")
                    .into_response();
                response
                    .headers_mut()
                    .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
                response
                    .headers_mut()
                    .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
                super::gateway::with_rate_limit_headers(
                    response,
                    rate_limit,
                    admin_rate_limit.as_ref(),
                )
            }
            Err(error) => super::gateway::with_rate_limit_headers(
                messages_stream_route_error(&error),
                rate_limit,
                admin_rate_limit.as_ref(),
            ),
        }
    } else {
        match usecases.route_request.execute(completion).await {
            Ok(response) => super::gateway::with_rate_limit_headers(
                Json(AnthropicMessagesResponse::from(&response)).into_response(),
                rate_limit,
                admin_rate_limit.as_ref(),
            ),
            Err(error) => super::gateway::with_rate_limit_headers(
                messages_completion_route_error(&error),
                rate_limit,
                admin_rate_limit.as_ref(),
            ),
        }
    }
}

fn combo_id_from_headers(
    headers: &laravel::axum::http::HeaderMap,
    model: &str,
) -> Result<Option<ComboId>, Box<Response>> {
    let mut values = Vec::new();
    for value in headers.get_all("x-rook-combo").iter() {
        values.push(
            value
                .to_str()
                .map_err(|_| {
                    Box::new(messages_error(
                        StatusCode::BAD_REQUEST,
                        "INVALID_COMBO_ID",
                        "Invalid X-Rook-Combo header: value is not valid UTF-8",
                    ))
                })?
                .to_string(),
        );
    }
    match classify_route(model, &values) {
        Ok(RouteSelection::LegacyCombo { combo_id }) => Ok(Some(combo_id)),
        Ok(_) => Ok(None),
        Err(rook_usecases::RouteError::Ambiguous) => Err(Box::new(messages_error(
            StatusCode::BAD_REQUEST,
            "AMBIGUOUS_ROUTE",
            "model selects a virtual combo and X-Rook-Combo is also present; send only one (code: ambiguous_route)",
        ))),
        Err(rook_usecases::RouteError::InvalidHeader(message)) => Err(Box::new(messages_error(
            StatusCode::BAD_REQUEST,
            "INVALID_COMBO_ID",
            &format!("Invalid X-Rook-Combo header: {message}"),
        ))),
        Err(rook_usecases::RouteError::InvalidAlias(message)) => Err(Box::new(messages_error(
            StatusCode::BAD_REQUEST,
            "INVALID_MODEL",
            &format!("Invalid virtual model '{model}': {message}"),
        ))),
    }
}

fn messages_stream_route_error(error: &CortexError) -> Response {
    if error.is_forbidden() {
        messages_error(
            StatusCode::FORBIDDEN,
            "MODEL_NOT_ALLOWED",
            &error.to_string(),
        )
    } else if error.is_not_found() {
        messages_error(StatusCode::NOT_FOUND, "MODEL_NOT_FOUND", &error.to_string())
    } else if error.is_routing_snapshot_churn() {
        messages_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "routing_snapshot_churn",
            "Routing snapshot changed",
        )
    } else if error.is_all_providers_exhausted() {
        messages_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "all_providers_exhausted",
            "All providers unavailable",
        )
    } else if error.is_spending_budget_exceeded() {
        messages_error(
            StatusCode::TOO_MANY_REQUESTS,
            "spending_budget_exceeded",
            &error.to_string(),
        )
    } else if error.is_rate_limited() {
        let mut response = messages_error(
            StatusCode::TOO_MANY_REQUESTS,
            "RATE_LIMITED",
            &error.to_string(),
        );
        if let Ok(value) = error.retry_after_secs().unwrap_or(60).to_string().parse() {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        response
    } else if error.is_cost_unavailable() {
        messages_error(
            StatusCode::BAD_REQUEST,
            "COST_UNAVAILABLE",
            &error.to_string(),
        )
    } else if error.is_invalid_request() {
        messages_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            &error.to_string(),
        )
    } else {
        messages_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "internal server error",
        )
    }
}

fn messages_completion_route_error(error: &CortexError) -> Response {
    if error.is_forbidden() {
        return (StatusCode::FORBIDDEN, error.to_string()).into_response();
    }
    if error.is_not_found() {
        return (StatusCode::NOT_FOUND, error.to_string()).into_response();
    }
    if error.is_routing_snapshot_churn() {
        return (StatusCode::SERVICE_UNAVAILABLE, "Routing snapshot changed").into_response();
    }
    if error.is_all_providers_exhausted() {
        return (StatusCode::SERVICE_UNAVAILABLE, "All providers unavailable").into_response();
    }
    if error.is_spending_budget_exceeded() {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": {
                    "type": "rate_limit_error",
                    "code": "spending_budget_exceeded",
                    "message": error.to_string()
                }
            })),
        )
            .into_response();
    }
    if error.is_cost_unavailable() || error.is_invalid_request() {
        let code = if error.is_cost_unavailable() {
            "COST_UNAVAILABLE"
        } else {
            "invalid_request_error"
        };
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": {
                    "type": "invalid_request_error",
                    "code": code,
                    "message": error.to_string()
                }
            })),
        )
            .into_response();
    }
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
}

fn messages_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}

fn anthropic_event(event: AnthropicSseEvent) -> Bytes {
    let data = serde_json::to_string(&event).unwrap_or_else(|_| {
        r#"{"type":"error","error":{"type":"internal_error","message":"serialization error"}}"#
            .to_string()
    });
    Bytes::from(format!("data: {data}\n\n"))
}
