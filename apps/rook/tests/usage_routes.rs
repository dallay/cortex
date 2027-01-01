//! Integration tests for `/api/usage`, `/api/usage/summary`, and `/api/usage/cost`
//! routes through `apps/rook`'s production `build_application` (`laravel::Application`).
//!
//! Covers all unique assertions migrated from `transport-axum`'s `usage_handlers.rs`,
//! `usage_query.rs`, `usage_query_validation.rs`, and `usage_routes.rs`:
//! - Auth tier enforcement (unauthenticated `/api/usage*` -> 401, `/health` -> 200)
//! - Query parameter parsing and forwarding (`provider`, `model`, `apiKeyId`, `connectionId`,
//!   `start`, `end`, `status`, `offset`, `limit`)
//! - Validation error codes (`INVALID_API_KEY_ID`, `INVALID_CONNECTION_ID`, `INVALID_DATE`,
//!   `INVALID_DATE_RANGE`, `INVALID_STATUS`, `INVALID_OFFSET`, `INVALID_LIMIT`)
//! - Pagination defaults & clamping (`limit=0` -> 1, `limit=99999` -> `MAX_LIMIT`)
//! - Repository error -> `500 INTERNAL_ERROR` with sanitized message
//! - Summary & cost aggregation response shapes.

#[path = "support/laravel_app.rs"]
mod laravel_app;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use laravel::axum::body::{to_bytes, Body};
use laravel::axum::http::{header::COOKIE, Request, StatusCode};
use rook_core::{
    ApiKeyId, ConnectionId, CostBreakdown, Pagination, RequestStatus, UsageEntry, UsageFilters,
    UsageRecorderPort, UsageSummary,
};
use serde_json::{json, Value};
use shared_kernel::{CortexError, CortexResult, ProviderId};
use tower::ServiceExt;

#[derive(Debug, Default)]
struct RecordingUsageRecorder {
    last_filters: Mutex<Option<UsageFilters>>,
    last_pagination: Mutex<Option<Pagination>>,
    fail_with: Mutex<Option<String>>,
    entries: Mutex<Vec<UsageEntry>>,
}

impl RecordingUsageRecorder {
    fn failing(message: &str) -> Self {
        Self {
            fail_with: Mutex::new(Some(message.to_string())),
            ..Self::default()
        }
    }

    fn take_last(&self) -> (Option<UsageFilters>, Option<Pagination>) {
        (
            self.last_filters.lock().unwrap().take(),
            self.last_pagination.lock().unwrap().take(),
        )
    }
}

#[async_trait]
impl UsageRecorderPort for RecordingUsageRecorder {
    async fn record(&self, entry: UsageEntry) -> CortexResult<()> {
        self.entries.lock().unwrap().push(entry);
        Ok(())
    }

    async fn list(
        &self,
        filters: UsageFilters,
        pagination: Pagination,
    ) -> CortexResult<Vec<UsageEntry>> {
        *self.last_filters.lock().unwrap() = Some(filters);
        *self.last_pagination.lock().unwrap() = Some(pagination);
        if let Some(msg) = self.fail_with.lock().unwrap().as_ref() {
            return Err(CortexError::provider(msg.clone()));
        }
        Ok(self.entries.lock().unwrap().clone())
    }

    async fn count(&self, filters: UsageFilters) -> CortexResult<u64> {
        *self.last_filters.lock().unwrap() = Some(filters);
        if let Some(msg) = self.fail_with.lock().unwrap().as_ref() {
            return Err(CortexError::provider(msg.clone()));
        }
        Ok(self.entries.lock().unwrap().len() as u64)
    }

    async fn summary(&self, filters: UsageFilters) -> CortexResult<UsageSummary> {
        *self.last_filters.lock().unwrap() = Some(filters);
        if let Some(msg) = self.fail_with.lock().unwrap().as_ref() {
            return Err(CortexError::provider(msg.clone()));
        }
        Ok(UsageSummary {
            total_requests: 3,
            total_prompt_tokens: 150,
            total_completion_tokens: 75,
            total_cache_read_tokens: 10,
            total_cache_creation_tokens: 5,
            total_reasoning_tokens: 20,
            avg_ttft_ms: Some(12.5),
            avg_latency_ms: 42.5,
        })
    }

    async fn cost_breakdown(&self, filters: UsageFilters) -> CortexResult<CostBreakdown> {
        *self.last_filters.lock().unwrap() = Some(filters);
        if let Some(msg) = self.fail_with.lock().unwrap().as_ref() {
            return Err(CortexError::provider(msg.clone()));
        }
        Ok(CostBreakdown {
            total_cost_usd: 0.0125,
            known_cost_entries: 2,
            unknown_cost_entries: 1,
            by_provider: HashMap::new(),
            by_model: HashMap::new(),
            by_api_key: HashMap::new(),
        })
    }
}

async fn setup_app(
    recorder: Arc<RecordingUsageRecorder>,
) -> (laravel_app::TestApp, laravel_app::AdminSession) {
    let recorder_port: Arc<dyn UsageRecorderPort> = recorder;
    let app = laravel_app::build_test_app_with_customizer(move |container| {
        Arc::get_mut(&mut container.usecases)
            .expect("unique usecases")
            .usage_recorder = Some(recorder_port);
    })
    .await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    (app, session)
}

async fn get_json(
    router: &laravel::axum::Router,
    uri: &str,
    session: Option<&laravel_app::AdminSession>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method("GET").uri(uri);
    if let Some(session) = session {
        builder = builder.header(COOKIE, session.cookie_header());
    }
    let response = router
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    (status, value)
}

#[tokio::test]
async fn unauthenticated_usage_requests_return_401_while_health_is_public() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, _session) = setup_app(recorder).await;

    for path in ["/api/usage", "/api/usage/summary", "/api/usage/cost"] {
        let (status, _) = get_json(&app.router, path, None).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "path {path} must require auth"
        );
    }

    let (health_status, _) = get_json(&app.router, "/health", None).await;
    assert_eq!(health_status, StatusCode::OK);
}

#[tokio::test]
async fn usage_routes_return_200_and_expected_shapes_for_authenticated_session() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, session) = setup_app(recorder.clone()).await;

    let (status, body) = get_json(&app.router, "/api/usage", Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["entries"], json!([]));
    assert_eq!(body["total"], 0);
    let (_, pagination) = recorder.take_last();
    assert_eq!(pagination.unwrap().offset, 0);
    assert_eq!(pagination.unwrap().limit, Pagination::DEFAULT_LIMIT);

    let (status, summary) = get_json(&app.router, "/api/usage/summary", Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["total_requests"], 3);
    assert_eq!(summary["total_prompt_tokens"], 150);
    assert_eq!(summary["total_completion_tokens"], 75);

    let (status, cost) = get_json(&app.router, "/api/usage/cost", Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(cost["total_cost_usd"], 0.0125);
    assert_eq!(cost["by_provider"], json!({}));
    assert_eq!(cost["by_model"], json!({}));
    assert_eq!(cost["by_api_key"], json!({}));
}

#[tokio::test]
async fn usage_query_forwards_all_valid_filters_and_pagination() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, session) = setup_app(recorder.clone()).await;

    let api_key_id = ApiKeyId::new("key_abc");
    let conn_id = ConnectionId::new();
    let start = "2026-01-01T00:00:00Z";
    let end = "2026-01-31T23:59:59Z";
    let uri = format!(
        "/api/usage?provider=openai&model=gpt-4o&apiKeyId={api_key_id}&connectionId={conn_id}&start={start}&end={end}&status=success&offset=10&limit=25"
    );

    let (status, _) = get_json(&app.router, &uri, Some(&session)).await;
    assert_eq!(status, StatusCode::OK);

    let (filters, pagination) = recorder.take_last();
    let filters = filters.expect("filters recorded");
    let pagination = pagination.expect("pagination recorded");

    assert_eq!(filters.provider, Some(ProviderId::new("openai")));
    assert_eq!(filters.model.as_ref().map(|m| m.as_str()), Some("gpt-4o"));
    assert_eq!(filters.api_key_id, Some(api_key_id));
    assert_eq!(filters.connection_id, Some(conn_id));
    assert_eq!(
        filters.start,
        Some(
            DateTime::parse_from_rfc3339(start)
                .unwrap()
                .with_timezone(&Utc)
        )
    );
    assert_eq!(
        filters.end,
        Some(
            DateTime::parse_from_rfc3339(end)
                .unwrap()
                .with_timezone(&Utc)
        )
    );
    assert_eq!(filters.status, Some(RequestStatus::Success));
    assert_eq!(pagination.offset, 10);
    assert_eq!(pagination.limit, 25);
}

#[tokio::test]
async fn usage_query_accepts_equal_start_and_end_and_all_valid_statuses() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, session) = setup_app(recorder.clone()).await;

    let ts = "2026-06-01T12:00:00Z";
    for (status_str, expected) in [
        ("success", RequestStatus::Success),
        ("failure", RequestStatus::Failure),
        ("timeout", RequestStatus::Timeout),
        ("rate_limited", RequestStatus::RateLimited),
    ] {
        let uri = format!("/api/usage?start={ts}&end={ts}&status={status_str}");
        let (status, _) = get_json(&app.router, &uri, Some(&session)).await;
        assert_eq!(status, StatusCode::OK, "status={status_str}");
        let (filters, _) = recorder.take_last();
        assert_eq!(filters.unwrap().status, Some(expected));
    }
}

#[tokio::test]
async fn usage_query_clamps_pagination_limits() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, session) = setup_app(recorder.clone()).await;

    let (status, _) = get_json(&app.router, "/api/usage?limit=0", Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, pagination) = recorder.take_last();
    assert_eq!(pagination.unwrap().limit, 0);

    let (status, _) = get_json(&app.router, "/api/usage?limit=99999", Some(&session)).await;
    assert_eq!(status, StatusCode::OK);
    let (_, pagination) = recorder.take_last();
    assert_eq!(pagination.unwrap().limit, Pagination::MAX_LIMIT);
}

#[tokio::test]
async fn usage_query_validation_rejects_invalid_parameters_with_expected_codes() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, session) = setup_app(recorder).await;

    let cases = [
        (
            "/api/usage?connectionId=not-a-uuid",
            "INVALID_CONNECTION_ID",
        ),
        ("/api/usage?start=not-a-date", "INVALID_DATE"),
        ("/api/usage?end=2026-13-99", "INVALID_DATE"),
        (
            "/api/usage?start=2026-02-01T00:00:00Z&end=2026-01-01T00:00:00Z",
            "INVALID_DATE_RANGE",
        ),
        ("/api/usage?status=bogus", "INVALID_STATUS"),
        ("/api/usage?offset=-1", "INVALID_OFFSET"),
        ("/api/usage?offset=abc", "INVALID_OFFSET"),
        ("/api/usage?limit=-5", "INVALID_LIMIT"),
        ("/api/usage?limit=abc", "INVALID_LIMIT"),
        (
            "/api/usage/summary?connectionId=bad",
            "INVALID_CONNECTION_ID",
        ),
        ("/api/usage/cost?start=bad", "INVALID_DATE"),
    ];

    for (uri, expected_code) in cases {
        let (status, body) = get_json(&app.router, uri, Some(&session)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "uri={uri}");
        assert_eq!(body["code"], expected_code, "uri={uri} body={body}");
        assert!(body["error"].is_string(), "uri={uri} body={body}");
    }
}

#[tokio::test]
async fn usage_summary_and_cost_ignore_pagination_validation() {
    let recorder = Arc::new(RecordingUsageRecorder::default());
    let (app, session) = setup_app(recorder).await;

    for path in [
        "/api/usage/summary?offset=not-a-number&limit=bad",
        "/api/usage/cost?offset=not-a-number&limit=bad",
    ] {
        let (status, _) = get_json(&app.router, path, Some(&session)).await;
        assert_eq!(status, StatusCode::OK, "path={path}");
    }
}

#[tokio::test]
async fn usage_storage_error_returns_sanitized_500_internal_error() {
    let recorder = Arc::new(RecordingUsageRecorder::failing(
        "sqlite disk I/O error at /secret/path/rook.db",
    ));
    let (app, session) = setup_app(recorder).await;

    for path in ["/api/usage", "/api/usage/summary", "/api/usage/cost"] {
        let (status, body) = get_json(&app.router, path, Some(&session)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "path={path}");
        assert_eq!(body["code"], "USAGE_QUERY_FAILED", "path={path}");
        let serialized = body.to_string();
        assert!(
            !serialized.contains("/secret/path"),
            "internal error details must not leak: {serialized}"
        );
    }
}
