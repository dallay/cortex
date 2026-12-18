use std::sync::Arc;

use futures::{stream, StreamExt};
use laravel::axum::body::Bytes;
use laravel::axum::http::{header, HeaderValue, StatusCode};
use laravel::http::{IntoResponse, Json, Request, Response, Streamed};
use laravel::routing::Router;
use openai_compat_transport as openai_adapter;
use openai_compat_transport::responses_adapter::{ResponseContext, ResponsesRequest};
use openai_compat_transport::responses_stream::ResponsesStream;
use rook_core::{ApiKeyRestrictions, ApiKeySubject, CompletionRequest};
use rook_usecases::{AuthenticateClientApiError, RookUsecases};
use serde_json::Value;

use crate::api_key_rate_limiter::{ApiKeyRateLimiter, RateLimitExceeded, RateLimitSnapshot};

use super::rate_limits::RateLimitRuleStore;

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) {
    let chat_usecases = Arc::clone(&usecases);
    let chat_limiter = Arc::clone(&rate_limiter);
    let chat_admin_rate_limits = admin_rate_limits.clone();
    route.post("/v1/chat/completions", move |request: Request| {
        let usecases = Arc::clone(&chat_usecases);
        let rate_limiter = Arc::clone(&chat_limiter);
        let admin_rate_limits = chat_admin_rate_limits.clone();
        async move { chat_completions(request, usecases, rate_limiter, admin_rate_limits).await }
    });

    let responses_usecases = Arc::clone(&usecases);
    let responses_limiter = Arc::clone(&rate_limiter);
    route.post("/v1/responses", move |request: Request| {
        let usecases = Arc::clone(&responses_usecases);
        let rate_limiter = Arc::clone(&responses_limiter);
        let admin_rate_limits = admin_rate_limits.clone();
        async move { responses(request, usecases, rate_limiter, admin_rate_limits).await }
    });
}

async fn chat_completions(
    request: Request,
    usecases: Arc<RookUsecases>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) -> Response {
    let (subject, rate_limit) =
        match authenticate(&request, &usecases, &rate_limiter, "chat:write").await {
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
            return with_rate_limit_headers(
                openai_error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    Some("invalid_request_error"),
                    "Invalid JSON request body.",
                    None,
                ),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };
    let body: openai_adapter::OpenAIChatRequest = match serde_json::from_value(body) {
        Ok(body) => body,
        Err(error) => {
            return with_rate_limit_headers(
                openai_error_response(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    Some("invalid_request_error"),
                    &error.to_string(),
                    None,
                ),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };

    let mut completion = CompletionRequest::from(body);
    completion.metadata.api_key_id = Some(subject.id.clone());
    completion.restrictions = ApiKeyRestrictions {
        allowed_models: subject.allowed_models,
        allowed_providers: subject.allowed_providers,
        spending_budget: subject.spending_budget,
    };

    if completion.stream {
        let stream = match usecases.route_request.execute_stream(completion).await {
            Ok(stream) => stream,
            Err(error) => {
                let (status, error_type, code) = error_response_details(&error);
                return with_rate_limit_headers(
                    openai_error_response(
                        status,
                        error_type,
                        code,
                        error_response_message(&error),
                        None,
                    ),
                    rate_limit,
                    admin_rate_limit.as_ref(),
                );
            }
        };

        let events = stream
            .map(|result| {
                let data = match result {
                    Ok(chunk) => serde_json::to_string(
                        &openai_adapter::OpenAIChatCompletionChunk::from(&chunk),
                    )
                    .unwrap_or_else(|_| {
                        r#"{"error":{"type":"internal_error","code":null,"message":"response serialization failed","param":null}}"#.to_string()
                    }),
                    Err(error) => openai_error_json(&error),
                };
                Bytes::from(format!("data: {data}\n\n"))
            })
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
        with_rate_limit_headers(response, rate_limit, admin_rate_limit.as_ref())
    } else {
        match usecases.route_request.execute(completion).await {
            Ok(response) => with_rate_limit_headers(
                Json(openai_adapter::OpenAIChatResponse::from(&response)).into_response(),
                rate_limit,
                admin_rate_limit.as_ref(),
            ),
            Err(error) => {
                let (status, error_type, code) = error_response_details(&error);
                with_rate_limit_headers(
                    openai_error_response(
                        status,
                        error_type,
                        code,
                        error_response_message(&error),
                        None,
                    ),
                    rate_limit,
                    admin_rate_limit.as_ref(),
                )
            }
        }
    }
}

async fn responses(
    request: Request,
    usecases: Arc<RookUsecases>,
    rate_limiter: Arc<ApiKeyRateLimiter>,
    admin_rate_limits: Option<RateLimitRuleStore>,
) -> Response {
    let (subject, rate_limit) =
        match authenticate(&request, &usecases, &rate_limiter, "chat:write").await {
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
            return with_rate_limit_headers(
                responses_failure(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "Invalid Responses request or unsupported fields",
                ),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };
    let body: ResponsesRequest = match serde_json::from_value(body) {
        Ok(body) => body,
        Err(_) => {
            return with_rate_limit_headers(
                responses_failure(
                    StatusCode::BAD_REQUEST,
                    "invalid_request_error",
                    "Invalid Responses request or unsupported fields",
                ),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };
    let mut completion = match body.into_domain() {
        Ok(completion) => completion,
        Err(message) => {
            return with_rate_limit_headers(
                responses_failure(StatusCode::BAD_REQUEST, "invalid_request_error", &message),
                rate_limit,
                admin_rate_limit.as_ref(),
            );
        }
    };
    completion.metadata.api_key_id = Some(subject.id.clone());
    completion.restrictions = ApiKeyRestrictions {
        allowed_models: subject.allowed_models,
        allowed_providers: subject.allowed_providers,
        spending_budget: subject.spending_budget,
    };

    let context = ResponseContext::new(&completion);
    let route_request = usecases
        .route_request
        .clone()
        .with_output_validation(Arc::new(ResponsesValidation(context.clone())));
    if completion.stream {
        let upstream = match route_request.execute_stream(completion).await {
            Ok(stream) => stream,
            Err(error) => {
                return with_rate_limit_headers(
                    responses_route_failure(&error),
                    rate_limit,
                    admin_rate_limit.as_ref(),
                );
            }
        };
        let mut encoder = ResponsesStream::new(context);
        let events = stream::iter(encoder.start())
            .chain(
                stream::unfold(Some((upstream, encoder)), |state| async move {
                    let (mut upstream, mut encoder) = state?;
                    let (events, next) = match upstream.next().await {
                        Some(Ok(chunk)) => match encoder.push(chunk) {
                            Ok(events) => (events, Some((upstream, encoder))),
                            Err(message) => (encoder.fail(message), None),
                        },
                        Some(Err(error)) => {
                            if let Some(usage) = rook_core::StreamValidationError::usage(&error) {
                                encoder.observe_usage(usage.clone());
                            }
                            (encoder.fail("The upstream stream failed"), None)
                        }
                        None => (
                            match encoder.finish() {
                                Ok(events) => events,
                                Err(message) => encoder.fail(message),
                            },
                            None,
                        ),
                    };
                    Some((events, next))
                })
                .flat_map(stream::iter),
            )
            .map(|event| {
                let name = event["type"].as_str().unwrap_or("error");
                Bytes::from(format!("event: {name}\ndata: {event}\n\n"))
            });
        let mut response = Streamed::new(events)
            .content_type("text/event-stream")
            .into_response();
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        response
            .headers_mut()
            .insert(header::CONNECTION, HeaderValue::from_static("keep-alive"));
        with_rate_limit_headers(response, rate_limit, admin_rate_limit.as_ref())
    } else {
        match route_request.execute(completion).await {
            Ok(response) => match context.response_body(&response) {
                Ok(body) => with_rate_limit_headers(
                    Json(body).into_response(),
                    rate_limit,
                    admin_rate_limit.as_ref(),
                ),
                Err(_) => with_rate_limit_headers(
                    responses_failure(
                        StatusCode::BAD_GATEWAY,
                        "upstream_error",
                        "Invalid function response",
                    ),
                    rate_limit,
                    admin_rate_limit.as_ref(),
                ),
            },
            Err(error) => with_rate_limit_headers(
                responses_route_failure(&error),
                rate_limit,
                admin_rate_limit.as_ref(),
            ),
        }
    }
}

struct ResponsesValidation(ResponseContext);

impl rook_usecases::route_request::OutputValidation for ResponsesValidation {
    fn response(
        &self,
        response: &rook_core::CompletionResponse,
    ) -> Result<(), rook_core::CortexError> {
        self.0
            .response_body(response)
            .map(|_| ())
            .map_err(rook_core::CortexError::provider)
    }

    fn stream(&self) -> Box<dyn rook_usecases::route_request::StreamOutputValidation> {
        Box::new(ResponsesStreamValidation(ResponsesStream::new(
            self.0.clone(),
        )))
    }
}

struct ResponsesStreamValidation(ResponsesStream);

impl rook_usecases::route_request::StreamOutputValidation for ResponsesStreamValidation {
    fn chunk(&mut self, chunk: &rook_core::StreamChunk) -> Result<(), rook_core::CortexError> {
        self.0.push(chunk.clone()).map(|_| ()).map_err(|message| {
            rook_core::StreamValidationError::attach(
                rook_core::CortexError::provider(message),
                chunk.usage.clone(),
            )
        })
    }

    fn finish(&mut self) -> Result<(), rook_core::CortexError> {
        self.0
            .finish()
            .map(|_| ())
            .map_err(rook_core::CortexError::provider)
    }
}

fn responses_route_failure(error: &shared_kernel::CortexError) -> Response {
    let (status, code) = if error.is_forbidden() {
        (StatusCode::FORBIDDEN, "permission_denied")
    } else if error.is_not_found() {
        (StatusCode::NOT_FOUND, "model_not_found")
    } else if error.is_spending_budget_exceeded() {
        (StatusCode::TOO_MANY_REQUESTS, "spending_budget_exceeded")
    } else if error.is_rate_limited() {
        (StatusCode::TOO_MANY_REQUESTS, "rate_limit_exceeded")
    } else if error.is_cost_unavailable() {
        (StatusCode::BAD_REQUEST, "COST_UNAVAILABLE")
    } else if error.is_invalid_request() {
        (StatusCode::BAD_REQUEST, "invalid_request_error")
    } else {
        (StatusCode::BAD_GATEWAY, "upstream_error")
    };
    let mut response = responses_failure(status, code, "The request could not be completed");
    if error.is_rate_limited() {
        if let Ok(value) = error.retry_after_secs().unwrap_or(60).to_string().parse() {
            response.headers_mut().insert("retry-after", value);
        }
    }
    response
}

fn responses_failure(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"type":code, "code":code, "message":message, "param":null}})),
    )
        .into_response()
}

pub(super) async fn authenticate(
    request: &Request,
    usecases: &RookUsecases,
    rate_limiter: &ApiKeyRateLimiter,
    required_scope: &str,
) -> Result<(ApiKeySubject, RateLimitSnapshot), Box<Response>> {
    let Some(api_key) = extract_api_key(request) else {
        return Err(Box::new(super::authentication_error_response(
            StatusCode::UNAUTHORIZED,
            "MISSING_API_KEY",
            "Missing API key",
        )));
    };
    let Some(authenticator) = usecases.authenticate_client_api.as_ref() else {
        return Err(Box::new(super::authentication_error_response(
            StatusCode::UNAUTHORIZED,
            "INVALID_API_KEY",
            "Invalid API key",
        )));
    };
    let subject = match authenticator.execute(&api_key).await {
        Ok(subject) => subject,
        Err(AuthenticateClientApiError::InvalidKey) => {
            return Err(Box::new(super::authentication_error_response(
                StatusCode::UNAUTHORIZED,
                "INVALID_API_KEY",
                "Invalid API key",
            )));
        }
        Err(AuthenticateClientApiError::Repository(_)) => {
            return Err(Box::new(super::authentication_error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "AUTH_BACKEND_ERROR",
                "Authentication backend error",
            )));
        }
    };
    if !subject
        .scopes
        .iter()
        .any(|scope| scope.as_str() == required_scope || scope.as_str() == "admin")
    {
        return Err(Box::new(super::authentication_error_response(
            StatusCode::FORBIDDEN,
            "INSUFFICIENT_SCOPE",
            "Insufficient scope for this operation",
        )));
    }
    let rate_limit = rate_limiter
        .check(subject.id.as_str(), subject.tier)
        .await
        .map_err(|error| Box::new(rate_limit_response(error)))?;
    Ok((subject, rate_limit))
}

fn extract_api_key(request: &Request) -> Option<String> {
    if let Some(value) = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        return Some(value.to_owned());
    }
    request
        .headers()
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

fn rate_limit_response(exceeded: RateLimitExceeded) -> Response {
    let mut response = openai_error_response(
        StatusCode::TOO_MANY_REQUESTS,
        "rate_limit_exceeded",
        Some("RATE_LIMITED"),
        "API key rate limit exceeded. Please try again later.",
        None,
    );
    if let Ok(value) = HeaderValue::from_str(&exceeded.retry_after_secs.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    with_rate_limit_headers(
        response,
        RateLimitSnapshot {
            limit: exceeded.limit,
            remaining: exceeded.remaining,
            reset_unix: exceeded.reset_unix,
            retry_after_secs: exceeded.retry_after_secs,
        },
        None,
    )
}

pub(super) fn with_rate_limit_headers(
    mut response: Response,
    snapshot: RateLimitSnapshot,
    admin_decision: Option<&super::rate_limits::RateLimitDecision>,
) -> Response {
    response
        .headers_mut()
        .insert("x-ratelimit-limit", HeaderValue::from(snapshot.limit));
    response.headers_mut().insert(
        "x-ratelimit-remaining",
        HeaderValue::from(snapshot.remaining),
    );
    response
        .headers_mut()
        .insert("x-ratelimit-reset", HeaderValue::from(snapshot.reset_unix));
    if let Some(admin_decision) = admin_decision {
        super::rate_limits::apply_headers(&mut response, admin_decision);
    }
    response
}

fn openai_error_response(
    status: StatusCode,
    error_type: &str,
    code: Option<&str>,
    message: &str,
    param: Option<&str>,
) -> Response {
    (
        status,
        Json(openai_adapter::OpenAIErrorResponse {
            error: openai_adapter::OpenAIErrorBody {
                error_type: error_type.to_owned(),
                code: code.map(str::to_owned),
                message: message.to_owned(),
                param: param.map(str::to_owned),
            },
        }),
    )
        .into_response()
}

fn error_response_details(
    error: &shared_kernel::CortexError,
) -> (StatusCode, &'static str, Option<&'static str>) {
    if error.is_forbidden() {
        (
            StatusCode::FORBIDDEN,
            "invalid_request_error",
            Some("model_not_allowed"),
        )
    } else if error.is_not_found() {
        (
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            Some("model_not_found"),
        )
    } else if error.is_spending_budget_exceeded() {
        (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_exceeded",
            Some("spending_budget_exceeded"),
        )
    } else if error.is_rate_limited() {
        (
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limit_exceeded",
            Some("rate_limited"),
        )
    } else if error.is_all_providers_exhausted() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            Some("all_providers_exhausted"),
        )
    } else if error.is_routing_snapshot_churn() {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "internal_error",
            Some("routing_snapshot_churn"),
        )
    } else if error.is_cost_unavailable() {
        (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("COST_UNAVAILABLE"),
        )
    } else if error.is_invalid_request() {
        (
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("invalid_request_error"),
        )
    } else {
        (StatusCode::INTERNAL_SERVER_ERROR, "internal_error", None)
    }
}

fn openai_error_json(error: &shared_kernel::CortexError) -> String {
    let (_, error_type, code) = error_response_details(error);
    serde_json::to_string(&openai_adapter::OpenAIErrorResponse {
        error: openai_adapter::OpenAIErrorBody {
            error_type: error_type.to_owned(),
            code: code.map(str::to_owned),
            message: error_response_message(error).to_owned(),
            param: None,
        },
    })
    .unwrap_or_else(|_| {
        r#"{"error":{"type":"internal_error","code":null,"message":"stream error","param":null}}"#
            .to_string()
    })
}

fn error_response_message(error: &shared_kernel::CortexError) -> &'static str {
    if error.is_forbidden() {
        "The requested model or provider is not allowed."
    } else if error.is_not_found() {
        "The requested model was not found."
    } else if error.is_spending_budget_exceeded() {
        "The spending budget for this API key has been exceeded."
    } else if error.is_rate_limited() {
        "The request rate limit has been exceeded."
    } else if error.is_all_providers_exhausted() {
        "All providers failed or are unavailable"
    } else if error.is_routing_snapshot_churn() {
        "Routing is temporarily unavailable."
    } else if error.is_cost_unavailable() {
        "Cost information is unavailable for this request."
    } else if error.is_invalid_request() {
        "The request is invalid."
    } else {
        "The request could not be completed."
    }
}
