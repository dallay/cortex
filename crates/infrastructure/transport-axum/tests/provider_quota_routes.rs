use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::{
    body::to_bytes,
    http::{Request, StatusCode},
    routing::get,
    Router,
};
use chrono::Utc;
use rook_core::{
    CortexResult, CostBreakdown, Pagination, ProviderConnection, QuotaObservation,
    QuotaObservationQuery, QuotaObservationRecorderPort, UsageEntry, UsageFilters,
    UsageRecorderPort, UsageSummary,
};
use tower::ServiceExt;
use transport_axum::provider_dto::CredentialsInput;

#[test]
fn provider_credentials_reject_mixed_api_key_and_oauth_fields() {
    let mixed = serde_json::json!({
        "apiKey": "sk-test",
        "email": "ops@example.com",
        "accessToken": "access",
        "refreshToken": "refresh",
        "expiresAt": 1772150400,
        "scope": "cloud-platform",
        "idToken": "id",
        "projectId": "project"
    });

    assert!(serde_json::from_value::<CredentialsInput>(mixed).is_err());
}

#[derive(Clone, Default)]
struct FakeQuotaObservationReader {
    observations: Vec<QuotaObservation>,
    fail: bool,
}

#[async_trait]
impl QuotaObservationRecorderPort for FakeQuotaObservationReader {
    async fn record_observation(&self, _: QuotaObservation) -> CortexResult<()> {
        Ok(())
    }
    async fn list_observations(
        &self,
        _: Option<shared_kernel::ProviderId>,
    ) -> CortexResult<Vec<QuotaObservation>> {
        if self.fail {
            Err(rook_core::CortexError::provider("observation read failure"))
        } else {
            Ok(self.observations.clone())
        }
    }
    async fn latest_observations(
        &self,
        query: &QuotaObservationQuery,
    ) -> CortexResult<Vec<QuotaObservation>> {
        if self.fail {
            Err(rook_core::CortexError::provider("observation read failure"))
        } else {
            Ok(rook_core::reduce_latest_observations(
                self.observations.clone(),
                query,
            ))
        }
    }
}

// Contract fixture: the URL and handler are the same as the mounted production route.
// The remaining application services are supplied by the existing bootstrap fixture.
#[derive(Clone, Default)]
struct FakeUsageRecorder {
    summary: UsageSummary,
    cost: CostBreakdown,
    fail_summary: bool,
    fail_count: bool,
    fail_cost: bool,
    fail_summary_on_call: Option<usize>,
    costs_by_connection: std::collections::HashMap<shared_kernel::ConnectionId, CostBreakdown>,
    summary_calls: Arc<AtomicUsize>,
    rate_limited_requests: u64,
}

#[async_trait]
impl UsageRecorderPort for FakeUsageRecorder {
    async fn record(&self, _: UsageEntry) -> CortexResult<()> {
        Ok(())
    }
    async fn list(&self, _: UsageFilters, _: Pagination) -> CortexResult<Vec<UsageEntry>> {
        Ok(vec![])
    }
    async fn count(&self, filters: UsageFilters) -> CortexResult<u64> {
        if self.fail_count {
            Err(rook_core::CortexError::provider("count failure"))
        } else if filters.status == Some(rook_core::RequestStatus::RateLimited) {
            Ok(self.rate_limited_requests)
        } else {
            Ok(self.summary.total_requests)
        }
    }
    async fn summary(&self, _: UsageFilters) -> CortexResult<UsageSummary> {
        let call = self.summary_calls.fetch_add(1, Ordering::SeqCst) + 1;
        if self.fail_summary || self.fail_summary_on_call == Some(call) {
            Err(rook_core::CortexError::provider("summary failure"))
        } else {
            Ok(self.summary.clone())
        }
    }
    async fn cost_breakdown(&self, filters: UsageFilters) -> CortexResult<CostBreakdown> {
        if self.fail_cost {
            Err(rook_core::CortexError::provider("cost failure"))
        } else {
            Ok(filters
                .connection_id
                .and_then(|id| self.costs_by_connection.get(&id).cloned())
                .unwrap_or_else(|| self.cost.clone()))
        }
    }
}

#[tokio::test]
async fn create_provider_defaults_omitted_api_format_and_rejects_unknown_format() {
    let app = transport_axum::provider_routes::router(test_usecases(vec![]));
    let request_body = |api_format: Option<&str>| {
        let mut body = serde_json::json!({
            "providerKind": "openai",
            "providerRuntimeId": "openai-primary",
            "authType": "apiKey",
            "name": "OpenAI",
            "priority": 1,
            "isActive": false,
            "credentials": { "apiKey": "short" },
            "config": {
                "maxConcurrent": 10,
                "quotaWindowThresholds": { "warning": 0.7, "error": 0.9 },
                "defaultModel": null,
                "baseUrl": null,
                "supportedModels": []
            }
        });
        if let Some(api_format) = api_format {
            body["config"]["apiFormat"] = serde_json::Value::String(api_format.to_string());
        }
        body
    };

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/providers")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(request_body(None).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let response: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["config"]["apiFormat"], "openai");
    let connection_id = response["id"].as_str().expect("created id");
    let response = app
        .clone()
        .oneshot(
            Request::get(format!("/api/providers/{connection_id}"))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let persisted: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(persisted["config"]["apiFormat"], "openai");

    let response = app
        .oneshot(
            Request::post("/api/providers")
                .header("content-type", "application/json")
                .body(axum::body::Body::from(
                    request_body(Some("openai-ish")).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn get_provider_quota_returns_json_with_explicit_usage_coverage_and_source() {
    // Bootstrap helpers provide the otherwise-required auth/session usecases; replace
    // the usage port here and exercise the concrete quota handler through an HTTP route.
    let mut usecases = test_usecases(vec![]);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(FakeUsageRecorder::default()));
    let app = Router::new()
        .route(
            "/api/providers/quota",
            get(transport_axum::handlers::provider_quota::list_provider_quota),
        )
        .with_state(usecases);

    let response = app
        .oneshot(
            axum::http::Request::get("/api/providers/quota")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let items = json["items"].as_array().expect("items JSON array");
    assert!(!items.is_empty());
    let openai = items
        .iter()
        .find(|item| {
            item["providerKind"]
                == rook_core::descriptor_by_id("openai")
                    .expect("openai descriptor")
                    .as_str()
        })
        .unwrap();
    assert_eq!(openai["coverage"], "cortex_routed");
    assert_eq!(openai["accountQuota"]["availability"], "not_provided");
    assert_eq!(
        openai["rateLimitObservation"]["source"],
        "recorded_routed_request_status"
    );
    assert_eq!(openai["rateLimitObservation"]["window"], "last_7d");
    assert_eq!(openai["allTime"]["availability"], "no_data");
    assert_eq!(openai["allTime"]["costAvailability"], "no_data");
    assert!(openai["allTime"]["costUsd"].is_null());
    assert_eq!(openai["last7d"]["availability"], "no_data");
    assert_eq!(openai["localWarningLevel"], "not_configured");
    assert_eq!(openai["connectionCount"], 0);
}

#[tokio::test]
async fn get_provider_quota_exposes_upstream_observations_separately_with_provenance_and_age() {
    let mut usecases = test_usecases(vec![api_key_connection(
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
        "upstream",
    )]);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(FakeUsageRecorder::default()));
    let connection_id = usecases.manage_connections.as_ref().unwrap();
    let connection = connection_id.list().await.unwrap().remove(0);
    let observed_at = Utc::now() - chrono::Duration::seconds(12);
    let observation = QuotaObservation {
        provider_id: "openai".to_string(),
        provider: connection.provider_runtime_id,
        connection_id: Some(connection.id),
        metric: "requests".to_string(),
        source: "response_headers".to_string(),
        scope: Some("workspace".to_string()),
        window: Some("1m".to_string()),
        limit: Some(100.0),
        remaining: Some(42.0),
        reset_at: Some(Utc::now() + chrono::Duration::minutes(1)),
        reset_after_milliseconds: None,
        observed_at,
    };
    Arc::get_mut(&mut usecases)
        .unwrap()
        .quota_observation_reader = Some(Arc::new(FakeQuotaObservationReader {
        observations: vec![observation],
        fail: false,
    }));

    let json = quota_json(usecases).await;
    let openai = provider_item(
        &json,
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
    );
    assert_eq!(
        openai["rateLimitObservation"]["source"],
        "recorded_routed_request_status"
    );
    assert_eq!(openai["upstreamObservations"]["availability"], "available");
    let upstream = &openai["upstreamObservations"]["observations"][0];
    assert_eq!(upstream["metric"], "requests");
    assert_eq!(upstream["source"], "response_headers");
    assert_eq!(upstream["scope"], "workspace");
    assert_eq!(upstream["window"], "1m");
    assert_eq!(upstream["limit"], 100.0);
    assert_eq!(upstream["remaining"], 42.0);
    assert_eq!(upstream["freshness"], "fresh");
    assert!(upstream["ageSeconds"].as_i64().unwrap() >= 0);
}

#[tokio::test]
async fn get_provider_quota_marks_absent_upstream_observations_not_reported() {
    let mut usecases = test_usecases(vec![]);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(FakeUsageRecorder::default()));
    Arc::get_mut(&mut usecases)
        .unwrap()
        .quota_observation_reader = Some(Arc::new(FakeQuotaObservationReader::default()));
    let json = quota_json(usecases).await;
    assert_eq!(
        provider_item(
            &json,
            rook_core::descriptor_by_id("openai").expect("openai descriptor")
        )["upstreamObservations"]["availability"],
        "not_reported"
    );
    assert_eq!(
        provider_item(
            &json,
            rook_core::descriptor_by_id("openai").expect("openai descriptor")
        )["upstreamObservations"]["observations"],
        serde_json::json!([])
    );
}

#[tokio::test]
async fn get_provider_quota_marks_failed_upstream_observation_read_unavailable() {
    let mut usecases = test_usecases(vec![]);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(FakeUsageRecorder::default()));
    Arc::get_mut(&mut usecases)
        .unwrap()
        .quota_observation_reader = Some(Arc::new(FakeQuotaObservationReader {
        observations: vec![],
        fail: true,
    }));
    let json = quota_json(usecases).await;
    assert_eq!(
        provider_item(
            &json,
            rook_core::descriptor_by_id("openai").expect("openai descriptor")
        )["upstreamObservations"]["availability"],
        "unavailable"
    );
    assert_eq!(
        provider_item(
            &json,
            rook_core::descriptor_by_id("openai").expect("openai descriptor")
        )["usageAvailability"],
        "no_data"
    );
}

#[tokio::test]
async fn get_provider_quota_preserves_successful_windows_when_one_summary_query_fails() {
    let connection = api_key_connection(
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
        "primary",
    );
    let mut usecases = test_usecases(vec![connection]);
    let recorder = FakeUsageRecorder {
        summary: UsageSummary {
            total_requests: 5,
            total_prompt_tokens: 10,
            total_completion_tokens: 20,
            ..UsageSummary::default()
        },
        fail_summary_on_call: Some(2),
        ..FakeUsageRecorder::default()
    };
    Arc::get_mut(&mut usecases).unwrap().usage_recorder = Some(Arc::new(recorder));

    let json = quota_json(usecases).await;
    let openai = provider_item(
        &json,
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
    );
    assert_eq!(openai["coverage"], "cortex_routed");
    assert_eq!(openai["connectionCount"], 1);
    assert_eq!(openai["allTime"]["availability"], "available");
    assert_eq!(openai["allTime"]["requests"], 5);
    assert_eq!(openai["last24h"]["availability"], "unavailable");
    assert!(openai["last24h"]["requests"].is_null());
    assert_eq!(openai["last7d"]["availability"], "available");
    assert_eq!(openai["last7d"]["requests"], 5);
}

#[tokio::test]
async fn get_provider_quota_reports_partial_and_unknown_cost_without_losing_provenance() {
    let mut usecases = test_usecases(vec![
        api_key_connection(
            rook_core::descriptor_by_id("openai").expect("openai descriptor"),
            "first",
        ),
        api_key_connection(
            rook_core::descriptor_by_id("openai").expect("openai descriptor"),
            "second",
        ),
        api_key_connection(
            rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
            "anthropic",
        ),
    ]);
    let connections = usecases
        .manage_connections
        .as_ref()
        .unwrap()
        .list()
        .await
        .unwrap();
    let mut costs_by_connection = std::collections::HashMap::new();
    costs_by_connection.insert(
        connections[0].id,
        CostBreakdown {
            total_cost_usd: 1.25,
            known_cost_entries: 1,
            unknown_cost_entries: 0,
            ..CostBreakdown::default()
        },
    );
    costs_by_connection.insert(
        connections[1].id,
        CostBreakdown {
            total_cost_usd: 0.0,
            known_cost_entries: 0,
            unknown_cost_entries: 1,
            ..CostBreakdown::default()
        },
    );
    let recorder = FakeUsageRecorder {
        summary: UsageSummary {
            total_requests: 7,
            total_prompt_tokens: 11,
            total_completion_tokens: 13,
            ..UsageSummary::default()
        },
        costs_by_connection,
        ..FakeUsageRecorder::default()
    };
    Arc::get_mut(&mut usecases).unwrap().usage_recorder = Some(Arc::new(recorder));

    let json = quota_json(usecases).await;
    let items = json["items"].as_array().unwrap();
    let openai = provider_item(
        &json,
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
    );
    assert_eq!(openai["connectionCount"], 2);
    assert_eq!(openai["activeConnectionCount"], 2);
    assert_eq!(openai["coverage"], "cortex_routed");
    assert_eq!(openai["accountQuota"]["availability"], "not_provided");
    assert_eq!(openai["allTime"]["availability"], "available");
    assert_eq!(openai["allTime"]["requests"], 14);
    assert_eq!(openai["allTime"]["costAvailability"], "partial");
    assert!(openai["allTime"]["costUsd"].is_null());
    assert_eq!(openai["last24h"]["costAvailability"], "partial");
    assert!(openai["last24h"]["costUsd"].is_null());
    assert_eq!(
        openai["rateLimitObservation"]["source"],
        "recorded_routed_request_status"
    );
    let anthropic = provider_item(
        &json,
        rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
    );
    assert_eq!(anthropic["connectionCount"], 1);
    assert_eq!(anthropic["allTime"]["requests"], 7);
    // The quota view lists every descriptor in the table, including
    // OpenAI-compatible, which the old fixed array omitted.
    assert_eq!(items.len(), rook_core::PROVIDER_DESCRIPTORS.len());
    assert!(provider_item(
        &json,
        rook_core::descriptor_by_id("openai-compatible").expect("openai-compatible descriptor")
    )
    .is_object());
}

#[tokio::test]
async fn get_provider_quota_marks_ollama_account_quota_not_applicable() {
    let mut usecases = test_usecases(vec![api_key_connection(
        rook_core::descriptor_by_id("ollama").expect("ollama descriptor"),
        "ollama",
    )]);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(FakeUsageRecorder::default()));
    let json = quota_json(usecases).await;
    let ollama = provider_item(
        &json,
        rook_core::descriptor_by_id("ollama").expect("ollama descriptor"),
    );
    assert_eq!(ollama["accountQuota"]["availability"], "not_applicable");
    assert_eq!(ollama["allTime"]["costUsd"], serde_json::Value::Null);
}

#[tokio::test]
async fn get_provider_quota_reports_unknown_cost_when_all_entries_have_unknown_prices() {
    let connection = api_key_connection(
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
        "unknown-cost",
    );
    let id = connection.id;
    let mut usecases = test_usecases(vec![connection]);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder = Some(Arc::new(FakeUsageRecorder {
        summary: UsageSummary {
            total_requests: 1,
            ..UsageSummary::default()
        },
        cost: CostBreakdown {
            unknown_cost_entries: 1,
            ..CostBreakdown::default()
        },
        costs_by_connection: std::collections::HashMap::from([(
            id,
            CostBreakdown {
                unknown_cost_entries: 1,
                ..CostBreakdown::default()
            },
        )]),
        ..FakeUsageRecorder::default()
    }));

    let json = quota_json(usecases).await;
    let openai = provider_item(
        &json,
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
    );
    assert_eq!(openai["allTime"]["costAvailability"], "unknown");
    assert!(openai["allTime"]["costUsd"].is_null());
    assert_eq!(openai["last24h"]["costAvailability"], "unknown");
    assert!(openai["last24h"]["costUsd"].is_null());
}

#[tokio::test]
async fn aggregate_cost_availability_ignores_no_data_in_either_order() {
    for (costs, expected) in [
        (
            [
                CostBreakdown {
                    known_cost_entries: 1,
                    total_cost_usd: 1.25,
                    ..CostBreakdown::default()
                },
                CostBreakdown::default(),
            ],
            "complete",
        ),
        (
            [
                CostBreakdown::default(),
                CostBreakdown {
                    unknown_cost_entries: 1,
                    ..CostBreakdown::default()
                },
            ],
            "unknown",
        ),
    ] {
        for costs in [costs.clone(), [costs[1].clone(), costs[0].clone()]] {
            let connections = vec![
                api_key_connection(
                    rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    "cost-a",
                ),
                api_key_connection(
                    rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    "cost-b",
                ),
            ];
            let costs_by_connection = connections
                .iter()
                .zip(costs)
                .map(|(connection, cost)| (connection.id, cost))
                .collect();
            let mut usecases = test_usecases(connections);
            Arc::get_mut(&mut usecases).unwrap().usage_recorder =
                Some(Arc::new(FakeUsageRecorder {
                    summary: UsageSummary {
                        total_requests: 1,
                        ..UsageSummary::default()
                    },
                    costs_by_connection,
                    ..FakeUsageRecorder::default()
                }));
            let json = quota_json(usecases).await;
            let openai = provider_item(
                &json,
                rook_core::descriptor_by_id("openai").expect("openai descriptor"),
            );
            assert_eq!(openai["allTime"]["costAvailability"], expected);
        }
    }
}

#[tokio::test]
async fn aggregate_cost_availability_is_partial_for_two_connections_in_either_order() {
    for costs in [
        [
            CostBreakdown {
                known_cost_entries: 1,
                total_cost_usd: 1.25,
                ..CostBreakdown::default()
            },
            CostBreakdown {
                known_cost_entries: 1,
                unknown_cost_entries: 1,
                total_cost_usd: 0.75,
                ..CostBreakdown::default()
            },
        ],
        [
            CostBreakdown {
                known_cost_entries: 1,
                unknown_cost_entries: 1,
                total_cost_usd: 0.75,
                ..CostBreakdown::default()
            },
            CostBreakdown {
                known_cost_entries: 1,
                total_cost_usd: 1.25,
                ..CostBreakdown::default()
            },
        ],
    ] {
        let connections = vec![
            api_key_connection(
                rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                "cost-a",
            ),
            api_key_connection(
                rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                "cost-b",
            ),
        ];
        let costs_by_connection = connections
            .iter()
            .zip(costs)
            .map(|(connection, cost)| (connection.id, cost))
            .collect();
        let mut usecases = test_usecases(connections);
        Arc::get_mut(&mut usecases).unwrap().usage_recorder = Some(Arc::new(FakeUsageRecorder {
            summary: UsageSummary {
                total_requests: 1,
                ..UsageSummary::default()
            },
            costs_by_connection,
            ..FakeUsageRecorder::default()
        }));

        let json = quota_json(usecases).await;
        let openai = provider_item(
            &json,
            rook_core::descriptor_by_id("openai").expect("openai descriptor"),
        );
        assert_eq!(openai["allTime"]["costAvailability"], "partial");
        assert!(openai["allTime"]["costUsd"].is_null());
    }
}

#[tokio::test]
async fn get_provider_quota_returns_service_unavailable_without_usage_recorder() {
    let response = Router::new()
        .route(
            "/api/providers/quota",
            get(transport_axum::handlers::provider_quota::list_provider_quota),
        )
        .with_state(test_usecases(vec![]))
        .oneshot(
            axum::http::Request::get("/api/providers/quota")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(
        response.status(),
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["code"], "USAGE_RECORDER_UNAVAILABLE");
}

#[derive(Default)]
struct CountingQuotaObservationReader {
    latest_calls: Arc<AtomicUsize>,
    list_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl QuotaObservationRecorderPort for CountingQuotaObservationReader {
    async fn record_observation(&self, _: QuotaObservation) -> CortexResult<()> {
        Ok(())
    }
    async fn list_observations(
        &self,
        _: Option<shared_kernel::ProviderId>,
    ) -> CortexResult<Vec<QuotaObservation>> {
        self.list_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    async fn latest_observations(
        &self,
        _: &QuotaObservationQuery,
    ) -> CortexResult<Vec<QuotaObservation>> {
        self.latest_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
}

#[derive(Default)]
struct BatchedCountingUsageRecorder {
    rollup_calls: Arc<AtomicUsize>,
    legacy_calls: Arc<AtomicUsize>,
    fail_rollup: bool,
    rollup: rook_core::QuotaRollup,
}

#[async_trait]
impl UsageRecorderPort for BatchedCountingUsageRecorder {
    async fn record(&self, _: UsageEntry) -> CortexResult<()> {
        Ok(())
    }
    async fn list(&self, _: UsageFilters, _: Pagination) -> CortexResult<Vec<UsageEntry>> {
        self.legacy_calls.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
    async fn count(&self, _: UsageFilters) -> CortexResult<u64> {
        self.legacy_calls.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }
    async fn summary(&self, _: UsageFilters) -> CortexResult<UsageSummary> {
        self.legacy_calls.fetch_add(1, Ordering::SeqCst);
        Ok(UsageSummary::default())
    }
    async fn cost_breakdown(&self, _: UsageFilters) -> CortexResult<CostBreakdown> {
        self.legacy_calls.fetch_add(1, Ordering::SeqCst);
        Ok(CostBreakdown::default())
    }
    async fn quota_rollup(
        &self,
        _: &[shared_kernel::ConnectionId],
        _: chrono::DateTime<Utc>,
    ) -> CortexResult<rook_core::QuotaRollup> {
        self.rollup_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail_rollup {
            Err(rook_core::CortexError::provider("batched rollup failure"))
        } else {
            Ok(self.rollup.clone())
        }
    }
}

#[tokio::test]
async fn get_provider_quota_executes_at_most_two_queries_across_multiple_connections() {
    let connections = vec![
        api_key_connection(
            rook_core::descriptor_by_id("openai").expect("openai descriptor"),
            "openai-1",
        ),
        api_key_connection(
            rook_core::descriptor_by_id("openai").expect("openai descriptor"),
            "openai-2",
        ),
        api_key_connection(
            rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
            "anthropic-1",
        ),
        api_key_connection(
            rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
            "anthropic-2",
        ),
        api_key_connection(
            rook_core::descriptor_by_id("ollama").expect("ollama descriptor"),
            "ollama-1",
        ),
    ];
    let conn0_id = connections[0].id;
    let mut usecases = test_usecases(connections);

    let rollup_calls = Arc::new(AtomicUsize::new(0));
    let legacy_calls = Arc::new(AtomicUsize::new(0));
    let latest_obs_calls = Arc::new(AtomicUsize::new(0));
    let list_obs_calls = Arc::new(AtomicUsize::new(0));

    let mut by_connection = std::collections::HashMap::new();
    by_connection.insert(
        conn0_id,
        rook_core::ConnectionQuotaRollup {
            all_time: rook_core::QuotaWindowRollup {
                requests: 10,
                rate_limited_requests: 2,
                prompt_tokens: 100,
                completion_tokens: 50,
                cost_usd: 0.42,
                known_cost_entries: 10,
                unknown_cost_entries: 0,
                ..rook_core::QuotaWindowRollup::default()
            },
            last_24h: rook_core::QuotaWindowRollup {
                requests: 4,
                rate_limited_requests: 1,
                prompt_tokens: 40,
                completion_tokens: 20,
                cost_usd: 0.16,
                known_cost_entries: 4,
                unknown_cost_entries: 0,
                ..rook_core::QuotaWindowRollup::default()
            },
            last_7d: rook_core::QuotaWindowRollup {
                requests: 10,
                rate_limited_requests: 9,
                prompt_tokens: 100,
                completion_tokens: 50,
                cost_usd: 0.42,
                known_cost_entries: 10,
                unknown_cost_entries: 0,
                ..rook_core::QuotaWindowRollup::default()
            },
            trend: Vec::new(),
        },
    );

    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(BatchedCountingUsageRecorder {
            rollup_calls: Arc::clone(&rollup_calls),
            legacy_calls: Arc::clone(&legacy_calls),
            fail_rollup: false,
            rollup: rook_core::QuotaRollup { by_connection },
        }));
    Arc::get_mut(&mut usecases)
        .unwrap()
        .quota_observation_reader = Some(Arc::new(CountingQuotaObservationReader {
        latest_calls: Arc::clone(&latest_obs_calls),
        list_calls: Arc::clone(&list_obs_calls),
    }));

    let json = quota_json(usecases).await;

    assert_eq!(rollup_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        legacy_calls.load(Ordering::SeqCst),
        0,
        "batched quota endpoint must not invoke per-window summary/count/cost queries"
    );
    assert_eq!(latest_obs_calls.load(Ordering::SeqCst), 1);
    assert_eq!(list_obs_calls.load(Ordering::SeqCst), 0);
    let total_queries = rollup_calls.load(Ordering::SeqCst)
        + legacy_calls.load(Ordering::SeqCst)
        + latest_obs_calls.load(Ordering::SeqCst)
        + list_obs_calls.load(Ordering::SeqCst);
    assert!(
        total_queries <= 2,
        "expected at most 2 total queries across 5 connections, executed {total_queries}"
    );

    let openai = provider_item(
        &json,
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
    );
    assert_eq!(openai["allTime"]["requests"], 10);
    assert_eq!(openai["allTime"]["costAvailability"], "complete");
    assert_eq!(openai["allTime"]["costUsd"], 0.42);
    assert_eq!(openai["rateLimitObservation"]["availability"], "available");
    assert_eq!(openai["rateLimitObservation"]["rateLimitedRequests"], 9);
    // conn0 has 9/10 = 0.90 >= warning (0.8), < error (0.95)
    assert_eq!(openai["localWarningLevel"], "warning");
}

#[tokio::test]
async fn get_provider_quota_degrades_gracefully_when_batched_rollup_fails() {
    let connections = vec![api_key_connection(
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
        "openai-1",
    )];
    let mut usecases = test_usecases(connections);
    Arc::get_mut(&mut usecases).unwrap().usage_recorder =
        Some(Arc::new(BatchedCountingUsageRecorder {
            fail_rollup: true,
            ..BatchedCountingUsageRecorder::default()
        }));

    let json = quota_json(usecases).await;
    let openai = provider_item(
        &json,
        rook_core::descriptor_by_id("openai").expect("openai descriptor"),
    );
    assert_eq!(openai["usageAvailability"], "unavailable");
    assert_eq!(openai["allTime"]["availability"], "unavailable");
    assert!(openai["allTime"]["requests"].is_null());
    assert_eq!(openai["allTime"]["costAvailability"], "unavailable");
    assert_eq!(openai["last7d"]["availability"], "unavailable");
    assert_eq!(
        openai["rateLimitObservation"]["availability"],
        "unavailable"
    );
    assert_eq!(openai["localWarningLevel"], "unknown");
    assert_eq!(openai["trend"].as_array().unwrap().len(), 7);
    assert!(openai["trend"]
        .as_array()
        .unwrap()
        .iter()
        .all(|point| point["usageAvailability"] == "unavailable"
            && point["costAvailability"] == "unavailable"));

    // Unconfigured providers still report no_data / not_configured.
    let anthropic = provider_item(
        &json,
        rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
    );
    assert_eq!(anthropic["allTime"]["availability"], "no_data");
    assert_eq!(anthropic["localWarningLevel"], "not_configured");
}

async fn quota_json(usecases: Arc<rook_usecases::RookUsecases>) -> serde_json::Value {
    let response = Router::new()
        .route(
            "/api/providers/quota",
            get(transport_axum::handlers::provider_quota::list_provider_quota),
        )
        .with_state(usecases)
        .oneshot(
            axum::http::Request::get("/api/providers/quota")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn provider_item<'a>(
    json: &'a serde_json::Value,
    descriptor: &rook_core::ProviderDescriptor,
) -> &'a serde_json::Value {
    json["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["providerKind"] == descriptor.id)
        .unwrap()
}

fn api_key_connection(
    kind: &'static rook_core::ProviderDescriptor,
    name: &str,
) -> ProviderConnection {
    let now = Utc::now();
    ProviderConnection {
        id: shared_kernel::ConnectionId::new(),
        provider: kind,
        provider_runtime_id: shared_kernel::ProviderId::new(format!("runtime-{name}")),
        name: name.to_string(),
        priority: 10,
        is_active: true,
        auth_type: rook_core::AuthType::ApiKey,
        credentials: rook_core::Credentials::ApiKey {
            api_key: rook_core::EncryptedBlob("key".to_string()),
        },
        config: rook_core::ConnectionConfig {
            max_concurrent: 10,
            quota_window_thresholds: rook_core::QuotaWindowThresholds {
                warning: 0.8,
                error: 0.95,
            },
            default_model: None,
            base_url: None,
            api_format: Some(rook_core::ApiFormat::OpenAI),
            supported_models: Vec::new(),
        },
        adapter_revision: 1,
        test_status: rook_core::TestStatus::NeverTested,
        created_at: now,
        updated_at: now,
    }
}

fn test_usecases(connections: Vec<ProviderConnection>) -> Arc<rook_usecases::RookUsecases> {
    let user_repo: Arc<dyn rook_core::UserRepositoryPort> = Arc::new(EmptyUserRepo);
    let password_hasher: Arc<dyn rook_core::PasswordHasher> = Arc::new(TestHasher);
    let api_keys: Arc<dyn rook_core::ApiKeyRepositoryPort> =
        Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let bootstrap_status = rook_usecases::BootstrapStatus::new(user_repo.clone());
    let set_password =
        rook_usecases::SetAdminPassword::new(user_repo.clone(), password_hasher.clone());
    let mut usecases = transport_axum::bootstrap_helpers::make_test_bootstrap_usecases(
        user_repo,
        password_hasher,
        api_keys,
        bootstrap_status,
        set_password,
        None,
    );
    let connections = rook_usecases::ManageConnections::new(
        Arc::new(EmptyConnections(Mutex::new(connections))),
        usecases.fallback_router.clone(),
        Arc::new(PassThroughKeys),
        Arc::new(UnusedBuilder),
    );
    Arc::get_mut(&mut usecases).unwrap().manage_connections = Some(connections);
    usecases
}

struct EmptyConnections(Mutex<Vec<rook_core::ProviderConnection>>);
#[async_trait]
impl rook_core::ProviderRepositoryPort for EmptyConnections {
    async fn list(&self) -> Result<Vec<rook_core::ProviderConnection>, rook_core::RepositoryError> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn find(
        &self,
        id: &shared_kernel::ConnectionId,
    ) -> Result<Option<rook_core::ProviderConnection>, rook_core::RepositoryError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .find(|connection| &connection.id == id)
            .cloned())
    }
    async fn create(
        &self,
        connection: &rook_core::ProviderConnection,
    ) -> Result<(), rook_core::RepositoryError> {
        self.0.lock().unwrap().push(connection.clone());
        Ok(())
    }
    async fn update(
        &self,
        connection: &rook_core::ProviderConnection,
        _: chrono::DateTime<Utc>,
    ) -> Result<(), rook_core::RepositoryError> {
        let mut connections = self.0.lock().unwrap();
        let existing = connections
            .iter_mut()
            .find(|existing| existing.id == connection.id)
            .ok_or(rook_core::RepositoryError::NotFound(connection.id))?;
        *existing = connection.clone();
        Ok(())
    }
    async fn delete(
        &self,
        id: &shared_kernel::ConnectionId,
    ) -> Result<(), rook_core::RepositoryError> {
        self.0
            .lock()
            .unwrap()
            .retain(|connection| &connection.id != id);
        Ok(())
    }
}
struct PassThroughKeys;
impl rook_core::KeyManager for PassThroughKeys {
    fn encrypt(&self, value: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Ok(value.to_owned())
    }
    fn decrypt(&self, value: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Ok(value.to_owned())
    }
}
struct UnusedBuilder;
#[async_trait]
impl rook_usecases::manage_connections::ProviderBuilderPort for UnusedBuilder {
    async fn build(
        &self,
        _: rook_usecases::manage_connections::ProviderBuildInput,
    ) -> Result<Arc<dyn rook_core::ProviderPort>, rook_usecases::ManageConnectionsError> {
        unreachable!("quota route does not build providers")
    }
}

struct EmptyUserRepo;
#[async_trait]
impl rook_core::UserRepositoryPort for EmptyUserRepo {
    async fn find_by_username(
        &self,
        _: &str,
    ) -> Result<Option<rook_core::User>, rook_core::UserRepositoryError> {
        Ok(None)
    }
    async fn find_by_id(
        &self,
        _: &rook_core::UserId,
    ) -> Result<Option<rook_core::User>, rook_core::UserRepositoryError> {
        Ok(None)
    }
    async fn has_any_user(&self) -> Result<bool, rook_core::UserRepositoryError> {
        Ok(false)
    }
    async fn create(
        &self,
        user: &rook_core::NewUser,
    ) -> Result<rook_core::User, rook_core::UserRepositoryError> {
        Ok(rook_core::User {
            id: rook_core::UserId::new(),
            username: user.username.clone(),
            password_hash: user.password_hash.clone(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
    }
    async fn update_password_hash(
        &self,
        _: &rook_core::UserId,
        _: &rook_core::PasswordHash,
    ) -> Result<(), rook_core::UserRepositoryError> {
        Ok(())
    }
}

struct TestHasher;
impl rook_core::PasswordHasher for TestHasher {
    fn hash_password(
        &self,
        password: &str,
    ) -> Result<rook_core::PasswordHash, rook_core::PasswordHashError> {
        Ok(rook_core::PasswordHash(password.to_string()))
    }
    fn verify_password(
        &self,
        password: &str,
        hash: &rook_core::PasswordHash,
    ) -> Result<bool, rook_core::PasswordHashError> {
        Ok(password == hash.0)
    }
}
