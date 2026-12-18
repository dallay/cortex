use std::sync::Arc;

use chrono::{DateTime, Utc};
use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::Router;
use rook_core::{
    ApiKeyId, ConnectionId, ModelId, Pagination, ProviderId, RequestStatus, UsageEntry,
    UsageFilters,
};
use rook_usecases::{RookUsecases, ValidateSession};
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageListResponse {
    entries: Vec<UsageEntry>,
    total: u64,
}

struct UsageQuery {
    provider: Option<String>,
    model: Option<String>,
    api_key_id: Option<String>,
    connection_id: Option<String>,
    start: Option<String>,
    end: Option<String>,
    status: Option<String>,
    offset: Option<String>,
    limit: Option<String>,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
) {
    let list_usecases = Arc::clone(&usecases);
    let list_validator = Arc::clone(&validator);
    route.get("/api/usage", move |request: Request| {
        let usecases = Arc::clone(&list_usecases);
        let validator = Arc::clone(&list_validator);
        async move { list_usage(request, usecases, validator).await }
    });

    let summary_usecases = Arc::clone(&usecases);
    let summary_validator = Arc::clone(&validator);
    route.get("/api/usage/summary", move |request: Request| {
        let usecases = Arc::clone(&summary_usecases);
        let validator = Arc::clone(&summary_validator);
        async move { usage_summary(request, usecases, validator).await }
    });

    route.get("/api/usage/cost", move |request: Request| {
        let usecases = Arc::clone(&usecases);
        let validator = Arc::clone(&validator);
        async move { usage_cost(request, usecases, validator).await }
    });
}

pub(super) async fn list_usage(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
) -> Response {
    if let Err(response) = require_admin_session(&request, &validator).await {
        return *response;
    }
    let Some(recorder) = usecases.usage_recorder.as_ref() else {
        return usage_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "USAGE_RECORDER_UNAVAILABLE",
            "Usage recording is not available",
        );
    };
    let query = UsageQuery::from_request(&request);
    let (filters, pagination) = match query.filters_and_pagination(true) {
        Ok(values) => values,
        Err((code, message)) => return usage_error(StatusCode::BAD_REQUEST, code, &message),
    };
    let entries = match recorder.list(filters.clone(), pagination).await {
        Ok(entries) => entries,
        Err(_) => {
            return usage_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "USAGE_QUERY_FAILED",
                "Unable to read usage history",
            );
        }
    };
    let total = match recorder.count(filters).await {
        Ok(total) => total,
        Err(_) => {
            return usage_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "USAGE_QUERY_FAILED",
                "Unable to read usage history",
            );
        }
    };
    Json(UsageListResponse { entries, total }).into_response()
}

pub(super) async fn usage_summary(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
) -> Response {
    if let Err(response) = require_admin_session(&request, &validator).await {
        return *response;
    }
    let Some(recorder) = usecases.usage_recorder.as_ref() else {
        return usage_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "USAGE_RECORDER_UNAVAILABLE",
            "Usage recording is not available",
        );
    };
    let query = UsageQuery::from_request(&request);
    let (filters, _) = match query.filters_and_pagination(false) {
        Ok(values) => values,
        Err((code, message)) => return usage_error(StatusCode::BAD_REQUEST, code, &message),
    };
    match recorder.summary(filters).await {
        Ok(summary) => Json(summary).into_response(),
        Err(_) => usage_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "USAGE_QUERY_FAILED",
            "Unable to read usage summary",
        ),
    }
}

pub(super) async fn usage_cost(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
) -> Response {
    if let Err(response) = require_admin_session(&request, &validator).await {
        return *response;
    }
    let Some(recorder) = usecases.usage_recorder.as_ref() else {
        return usage_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "USAGE_RECORDER_UNAVAILABLE",
            "Usage recording is not available",
        );
    };
    let query = UsageQuery::from_request(&request);
    let (filters, _) = match query.filters_and_pagination(false) {
        Ok(values) => values,
        Err((code, message)) => return usage_error(StatusCode::BAD_REQUEST, code, &message),
    };
    match recorder.cost_breakdown(filters).await {
        Ok(breakdown) => Json(breakdown).into_response(),
        Err(_) => usage_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "USAGE_QUERY_FAILED",
            "Unable to read usage cost",
        ),
    }
}

async fn require_admin_session(
    request: &Request,
    validator: &ValidateSession,
) -> Result<(), Box<Response>> {
    let Some(token) = super::cookie_value(request.headers(), "auth_token") else {
        return Err(Box::new(usage_error(
            StatusCode::UNAUTHORIZED,
            "missing_token",
            "No auth token provided.",
        )));
    };
    match validator.execute(&token).await {
        Ok(Some(_)) => Ok(()),
        Ok(None) | Err(rook_usecases::ValidateSessionError::InvalidTokenFormat) => {
            Err(Box::new(usage_error(
                StatusCode::UNAUTHORIZED,
                "invalid_session",
                "Session is invalid or expired.",
            )))
        }
        Err(_) => Err(Box::new(usage_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "An internal error occurred.",
        ))),
    }
}

impl UsageQuery {
    fn from_request(request: &Request) -> Self {
        let query = request.uri().query().unwrap_or_default();
        let pairs = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect::<std::collections::HashMap<_, _>>();
        let get = |name: &str| pairs.get(name).cloned();
        Self {
            provider: get("provider"),
            model: get("model"),
            api_key_id: get("apiKeyId"),
            connection_id: get("connectionId"),
            start: get("start"),
            end: get("end"),
            status: get("status"),
            offset: get("offset"),
            limit: get("limit"),
        }
    }

    fn filters_and_pagination(
        &self,
        include_pagination: bool,
    ) -> Result<(UsageFilters, Pagination), (&'static str, String)> {
        let filters = UsageFilters {
            provider: self.provider.clone().map(ProviderId::new),
            model: self.model.clone().map(ModelId::new),
            api_key_id: self.api_key_id.clone().map(ApiKeyId::new),
            connection_id: self
                .connection_id
                .as_ref()
                .map(|id| {
                    ConnectionId::parse_str(id).map_err(|_| {
                        (
                            "INVALID_CONNECTION_ID",
                            "Invalid connection ID format (expected UUID)".to_owned(),
                        )
                    })
                })
                .transpose()?,
            start: parse_date(self.start.as_deref(), "start")?,
            end: parse_date(self.end.as_deref(), "end")?,
            status: self
                .status
                .as_ref()
                .map(|status| serde_json::from_str::<RequestStatus>(&format!("\"{status}\"")))
                .transpose()
                .map_err(|_| ("INVALID_STATUS", "Invalid status value".to_owned()))?,
        };
        if matches!((&filters.start, &filters.end), (Some(start), Some(end)) if start > end) {
            return Err((
                "INVALID_DATE_RANGE",
                "start must be before or equal to end".to_owned(),
            ));
        }
        let pagination = if include_pagination {
            Pagination {
                offset: parse_integer(self.offset.as_deref(), "offset")?.unwrap_or(0),
                limit: parse_integer(self.limit.as_deref(), "limit")?
                    .unwrap_or(Pagination::DEFAULT_LIMIT),
            }
            .clamped()
        } else {
            Pagination {
                offset: 0,
                limit: Pagination::DEFAULT_LIMIT,
            }
        };
        Ok((filters, pagination))
    }
}

fn parse_date(
    value: Option<&str>,
    field: &'static str,
) -> Result<Option<DateTime<Utc>>, (&'static str, String)> {
    value
        .map(|value| {
            DateTime::parse_from_rfc3339(value)
                .map(|date| date.with_timezone(&Utc))
                .map_err(|_| {
                    (
                        "INVALID_DATE",
                        format!("Invalid {field} date format (use RFC 3339)"),
                    )
                })
        })
        .transpose()
}

fn parse_integer(
    value: Option<&str>,
    field: &'static str,
) -> Result<Option<u64>, (&'static str, String)> {
    value
        .map(|value| {
            value.parse().map_err(|_| {
                (
                    if field == "offset" {
                        "INVALID_OFFSET"
                    } else {
                        "INVALID_LIMIT"
                    },
                    format!("{field} must be a non-negative integer"),
                )
            })
        })
        .transpose()
}

fn usage_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}
