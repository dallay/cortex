use std::sync::Arc;

use chrono::{Duration, Utc};
use laravel::axum::http::StatusCode;
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::Router;
use rook_core::{
    effective_reset_at, AuthKind, ConnectionId, Protocol, ProviderConnection, ProviderDescriptor,
    QuotaObservationQuery, RequestStatus, UsageFilters, UsageSummary,
};
use rook_usecases::{RookUsecases, UsageRecorderPort, ValidateSession};
use serde::Serialize;
use serde_json::json;

use crate::csrf::CsrfGuard;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProvidersQuotaResponse {
    generated_at: chrono::DateTime<Utc>,
    items: Vec<ProviderQuotaSummaryResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderQuotaSummaryResponse {
    provider_kind: String,
    connection_count: u32,
    active_connection_count: u32,
    coverage: &'static str,
    usage_availability: &'static str,
    account_quota: ProviderAccountQuotaResponse,
    local_thresholds: Vec<ProviderQuotaThresholdResponse>,
    rate_limit_observation: ProviderRateLimitObservationResponse,
    upstream_observations: ProviderUpstreamObservationsResponse,
    local_warning_level: &'static str,
    all_time: ProviderQuotaWindowResponse,
    last_24h: ProviderQuotaWindowResponse,
    last_7d: ProviderQuotaWindowResponse,
    trend: Vec<ProviderQuotaTrendPointResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderAccountQuotaResponse {
    availability: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderUpstreamObservationsResponse {
    availability: &'static str,
    observations: Vec<ProviderUpstreamObservationResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderUpstreamObservationResponse {
    connection_id: Option<String>,
    metric: String,
    source: String,
    scope: Option<String>,
    window: Option<String>,
    limit: Option<f64>,
    remaining: Option<f64>,
    observed_at: chrono::DateTime<Utc>,
    age_seconds: i64,
    reset_at: Option<chrono::DateTime<Utc>>,
    freshness: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderQuotaThresholdResponse {
    warning: f32,
    error: f32,
    connection_count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderRateLimitObservationResponse {
    source: &'static str,
    availability: &'static str,
    window: &'static str,
    rate_limited_requests: Option<u64>,
    requests: Option<u64>,
    ratio: Option<f32>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderQuotaWindowResponse {
    availability: &'static str,
    rate_limit_availability: &'static str,
    requests: Option<u64>,
    rate_limited_requests: Option<u64>,
    prompt_tokens: Option<u64>,
    completion_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_creation_tokens: Option<u64>,
    reasoning_tokens: Option<u64>,
    total_tokens: Option<u64>,
    cost_usd: Option<f64>,
    cost_availability: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderQuotaTrendPointResponse {
    date: String,
    usage_availability: &'static str,
    requests: Option<u64>,
    rate_limited_requests: Option<u64>,
    total_tokens: Option<u64>,
    cost_usd: Option<f64>,
    cost_availability: &'static str,
}

#[derive(Debug)]
enum ProviderQuotaError {
    UsageRecorderUnavailable,
    ProviderManagementUnavailable,
}

struct UpstreamQuotaObservations {
    observations: Vec<rook_core::QuotaObservation>,
    read_availability: &'static str,
}

struct QuotaWindowBounds {
    last_24h_start: Option<chrono::DateTime<Utc>>,
    last_7d_start: Option<chrono::DateTime<Utc>>,
}

pub(super) fn register(
    route: &mut Router,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    route.get("/api/providers/quota", move |request: Request| {
        let usecases = Arc::clone(&usecases);
        let validator = Arc::clone(&validator);
        let csrf_guard = Arc::clone(&csrf_guard);
        async move { provider_quota(request, usecases, validator, csrf_guard).await }
    });
}

pub(super) async fn provider_quota(
    request: Request,
    usecases: Arc<RookUsecases>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    match summarize_provider_quota(&usecases).await {
        Ok(report) => Json(report).into_response(),
        Err(ProviderQuotaError::UsageRecorderUnavailable) => quota_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "USAGE_RECORDER_UNAVAILABLE",
            "Usage recording is not available",
        ),
        Err(ProviderQuotaError::ProviderManagementUnavailable) => quota_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "PROVIDER_MANAGEMENT_UNAVAILABLE",
            "Provider management is not available",
        ),
    }
}

async fn summarize_provider_quota(
    usecases: &RookUsecases,
) -> Result<ProvidersQuotaResponse, ProviderQuotaError> {
    let recorder = usecases
        .usage_recorder
        .as_ref()
        .ok_or(ProviderQuotaError::UsageRecorderUnavailable)?;
    let manage_connections = usecases
        .manage_connections
        .as_ref()
        .ok_or(ProviderQuotaError::ProviderManagementUnavailable)?;
    let connections = manage_connections.list().await.map_err(|error| {
        tracing::warn!(%error, "failed to list provider connections for quota summary");
        ProviderQuotaError::ProviderManagementUnavailable
    })?;
    let generated_at = Utc::now();
    let upstream = match &usecases.quota_observation_reader {
        Some(reader) => match reader
            .latest_observations(&QuotaObservationQuery {
                limit: QuotaObservationQuery::MAX_LIMIT,
                ..QuotaObservationQuery::default()
            })
            .await
        {
            Ok(observations) => UpstreamQuotaObservations {
                observations,
                read_availability: "available",
            },
            Err(error) => {
                tracing::warn!(%error, "failed to read upstream quota observations");
                UpstreamQuotaObservations {
                    observations: Vec::new(),
                    read_availability: "unavailable",
                }
            }
        },
        None => UpstreamQuotaObservations {
            observations: Vec::new(),
            read_availability: "unavailable",
        },
    };
    let windows = QuotaWindowBounds {
        last_24h_start: Some(generated_at - Duration::hours(24)),
        last_7d_start: Some(generated_at - Duration::days(7)),
    };
    let mut items = Vec::new();
    for descriptor in rook_core::PROVIDER_DESCRIPTORS {
        items.push(
            summarize_provider_descriptor(
                recorder,
                &connections,
                &upstream,
                descriptor,
                generated_at,
                &windows,
            )
            .await,
        );
    }
    Ok(ProvidersQuotaResponse {
        generated_at,
        items,
    })
}

async fn summarize_provider_descriptor(
    recorder: &Arc<dyn UsageRecorderPort>,
    connections: &[ProviderConnection],
    upstream: &UpstreamQuotaObservations,
    descriptor: &'static ProviderDescriptor,
    generated_at: chrono::DateTime<Utc>,
    windows: &QuotaWindowBounds,
) -> ProviderQuotaSummaryResponse {
    let provider_connections = connections
        .iter()
        .filter(|connection| connection.provider.id == descriptor.id)
        .collect::<Vec<_>>();
    let ids = provider_connections
        .iter()
        .map(|connection| connection.id)
        .collect::<Vec<_>>();
    let (all_time, last_24h, last_7d, trend) = if ids.is_empty() {
        (
            empty_window(),
            empty_window(),
            empty_window(),
            empty_trend(generated_at),
        )
    } else {
        (
            summarize_window(recorder, &ids, None, None).await,
            summarize_window(recorder, &ids, windows.last_24h_start, None).await,
            summarize_window(recorder, &ids, windows.last_7d_start, None).await,
            build_trend(recorder, &ids, generated_at).await,
        )
    };
    let upstream_observations = upstream_observations_for_kind(
        &upstream.observations,
        upstream.read_availability,
        descriptor,
        generated_at,
    );
    let connection_count = provider_connections.len() as u32;
    let active_connection_count = provider_connections
        .iter()
        .filter(|connection| connection.is_active)
        .count() as u32;
    let has_available_rate_limit =
        last_7d.rate_limit_availability == "available" && last_7d.availability != "unavailable";
    let ratio = if has_available_rate_limit {
        rate_limited_ratio(&last_7d)
    } else {
        None
    };
    let connection_ratios = if has_available_rate_limit {
        connection_rate_limit_ratios(recorder, &provider_connections, windows.last_7d_start).await
    } else {
        vec![None; provider_connections.len()]
    };
    let local_warning_level = classify_warning_level(&provider_connections, &connection_ratios);

    ProviderQuotaSummaryResponse {
        provider_kind: descriptor.id.to_string(),
        connection_count,
        active_connection_count,
        coverage: "cortex_routed",
        usage_availability: all_time.availability,
        account_quota: ProviderAccountQuotaResponse {
            availability: if descriptor.protocol == Protocol::OllamaNative
                && descriptor.auth == AuthKind::ApiKey
            {
                "not_applicable"
            } else {
                "not_provided"
            },
        },
        local_thresholds: grouped_thresholds(&provider_connections),
        rate_limit_observation: ProviderRateLimitObservationResponse {
            source: "recorded_routed_request_status",
            availability: if ratio.is_some() {
                "available"
            } else {
                "unavailable"
            },
            window: "last_7d",
            rate_limited_requests: if ratio.is_some() {
                last_7d.rate_limited_requests
            } else {
                None
            },
            requests: if ratio.is_some() {
                last_7d.requests
            } else {
                None
            },
            ratio,
        },
        upstream_observations,
        local_warning_level,
        all_time,
        last_24h,
        last_7d,
        trend,
    }
}

async fn summarize_window(
    recorder: &Arc<dyn UsageRecorderPort>,
    ids: &[ConnectionId],
    start: Option<chrono::DateTime<Utc>>,
    end: Option<chrono::DateTime<Utc>>,
) -> ProviderQuotaWindowResponse {
    let mut total = empty_window();
    let mut cost_sum = 0.0;
    let mut cost_unavailable = false;
    for id in ids {
        let filters = UsageFilters {
            connection_id: Some(*id),
            start,
            end,
            ..UsageFilters::default()
        };
        let summary = recorder.summary(filters.clone()).await;
        let rate_count = recorder
            .count(UsageFilters {
                status: Some(RequestStatus::RateLimited),
                ..filters.clone()
            })
            .await;
        let request_count = recorder.count(filters.clone()).await;
        let cost = recorder.cost_breakdown(filters).await;

        match summary {
            Ok(summary) => {
                let window = window_from_parts(summary, 0, 0.0, 0, 0);
                total.availability =
                    merge_usage_availability(total.availability, window.availability);
                total.requests = add_optional(total.requests, window.requests);
                total.prompt_tokens = add_optional(total.prompt_tokens, window.prompt_tokens);
                total.completion_tokens =
                    add_optional(total.completion_tokens, window.completion_tokens);
                total.cache_read_tokens =
                    add_optional(total.cache_read_tokens, window.cache_read_tokens);
                total.cache_creation_tokens =
                    add_optional(total.cache_creation_tokens, window.cache_creation_tokens);
                total.reasoning_tokens =
                    add_optional(total.reasoning_tokens, window.reasoning_tokens);
                total.total_tokens = add_optional(total.total_tokens, window.total_tokens);
            }
            Err(error) => {
                tracing::warn!(%error, connection_id = %id, "failed to summarize provider usage");
                total.availability = "unavailable";
                total.requests = None;
                total.prompt_tokens = None;
                total.completion_tokens = None;
                total.cache_read_tokens = None;
                total.cache_creation_tokens = None;
                total.reasoning_tokens = None;
                total.total_tokens = None;
            }
        }

        match (request_count, rate_count) {
            (Ok(requests), Ok(limited)) if limited <= requests => {
                total.rate_limited_requests =
                    add_optional(total.rate_limited_requests, Some(limited));
            }
            (request_count, rate_count) => {
                if let Err(error) = request_count.as_ref() {
                    tracing::warn!(%error, connection_id = %id, "failed to count provider requests");
                }
                if let Err(error) = rate_count.as_ref() {
                    tracing::warn!(%error, connection_id = %id, "failed to count rate-limited provider requests");
                }
                total.rate_limit_availability = "unavailable";
                total.rate_limited_requests = None;
            }
        }

        match cost {
            Ok(cost) => {
                let availability = if cost.known_cost_entries + cost.unknown_cost_entries == 0 {
                    "no_data"
                } else if cost.known_cost_entries == 0 {
                    "unknown"
                } else if cost.unknown_cost_entries > 0 {
                    "partial"
                } else {
                    "complete"
                };
                total.cost_availability =
                    combine_cost_availability(total.cost_availability, availability);
                if availability == "complete" || availability == "partial" {
                    cost_sum += cost.total_cost_usd;
                }
            }
            Err(error) => {
                tracing::warn!(%error, connection_id = %id, "failed to retrieve provider cost breakdown");
                cost_unavailable = true;
                total.cost_availability = "unavailable";
            }
        }
    }
    total.cost_usd = aggregate_cost_result(total.cost_availability, cost_sum, cost_unavailable);
    if total.availability == "unavailable" {
        total.requests = None;
        total.prompt_tokens = None;
        total.completion_tokens = None;
        total.cache_read_tokens = None;
        total.cache_creation_tokens = None;
        total.reasoning_tokens = None;
        total.total_tokens = None;
    }
    if total.rate_limit_availability == "unavailable" {
        total.rate_limited_requests = None;
    }
    total
}

async fn connection_rate_limit_ratios(
    recorder: &Arc<dyn UsageRecorderPort>,
    connections: &[&ProviderConnection],
    start: Option<chrono::DateTime<Utc>>,
) -> Vec<Option<f32>> {
    let mut ratios = Vec::with_capacity(connections.len());
    for connection in connections {
        let filters = UsageFilters {
            connection_id: Some(connection.id),
            start,
            ..UsageFilters::default()
        };
        let requests = recorder.count(filters.clone()).await;
        let limited = recorder
            .count(UsageFilters {
                status: Some(RequestStatus::RateLimited),
                ..filters
            })
            .await;
        match (&requests, &limited) {
            (Err(error), _) => {
                tracing::warn!(%error, connection_id = %connection.id, "failed to count provider requests for rate-limit ratio")
            }
            (_, Err(error)) => {
                tracing::warn!(%error, connection_id = %connection.id, "failed to count rate-limited provider requests for rate-limit ratio")
            }
            _ => {}
        }
        ratios.push(match (limited, requests) {
            (Ok(limited), Ok(requests)) if requests > 0 && limited <= requests => {
                Some(limited as f32 / requests as f32)
            }
            _ => None,
        });
    }
    ratios
}

fn aggregate_cost_result(availability: &str, cost_sum: f64, lookup_failed: bool) -> Option<f64> {
    if lookup_failed {
        None
    } else {
        cost_for_availability(availability, cost_sum)
    }
}

fn cost_for_availability(availability: &str, cost_sum: f64) -> Option<f64> {
    (availability == "complete").then_some(cost_sum)
}

fn add_optional(current: Option<u64>, next: Option<u64>) -> Option<u64> {
    current.zip(next).map(|(left, right)| left + right)
}

fn merge_usage_availability(current: &'static str, next: &'static str) -> &'static str {
    match (current, next) {
        ("unavailable", _) | (_, "unavailable") => "unavailable",
        ("available", _) | (_, "available") => "available",
        _ => "no_data",
    }
}

fn empty_window() -> ProviderQuotaWindowResponse {
    ProviderQuotaWindowResponse {
        availability: "no_data",
        rate_limit_availability: "available",
        requests: Some(0),
        rate_limited_requests: Some(0),
        prompt_tokens: Some(0),
        completion_tokens: Some(0),
        cache_read_tokens: Some(0),
        cache_creation_tokens: Some(0),
        reasoning_tokens: Some(0),
        total_tokens: Some(0),
        cost_usd: None,
        cost_availability: "no_data",
    }
}

fn empty_trend(generated_at: chrono::DateTime<Utc>) -> Vec<ProviderQuotaTrendPointResponse> {
    (0..7)
        .rev()
        .map(|days_ago| {
            let date = (generated_at - Duration::days(days_ago)).date_naive();
            ProviderQuotaTrendPointResponse {
                date: date.format("%Y-%m-%d").to_string(),
                usage_availability: "no_data",
                requests: Some(0),
                rate_limited_requests: Some(0),
                total_tokens: Some(0),
                cost_usd: None,
                cost_availability: "no_data",
            }
        })
        .collect()
}

async fn build_trend(
    recorder: &Arc<dyn UsageRecorderPort>,
    ids: &[ConnectionId],
    generated: chrono::DateTime<Utc>,
) -> Vec<ProviderQuotaTrendPointResponse> {
    let mut points = Vec::new();
    for days_ago in (0..7).rev() {
        let day = (generated - Duration::days(days_ago)).date_naive();
        let start = day.and_hms_opt(0, 0, 0).expect("midnight").and_utc();
        let end = (day + Duration::days(1))
            .and_hms_opt(0, 0, 0)
            .expect("midnight")
            .and_utc();
        let window = summarize_window(recorder, ids, Some(start), Some(end)).await;
        points.push(ProviderQuotaTrendPointResponse {
            date: day.format("%Y-%m-%d").to_string(),
            usage_availability: window.availability,
            requests: window.requests,
            rate_limited_requests: window.rate_limited_requests,
            total_tokens: window.total_tokens,
            cost_usd: window.cost_usd,
            cost_availability: window.cost_availability,
        });
    }
    points
}

fn window_from_parts(
    summary: UsageSummary,
    rate_limited: u64,
    cost: f64,
    known: u64,
    unknown: u64,
) -> ProviderQuotaWindowResponse {
    let tokens = summary.total_prompt_tokens
        + summary.total_completion_tokens
        + summary.total_cache_read_tokens
        + summary.total_cache_creation_tokens
        + summary.total_reasoning_tokens;
    let cost_availability = if summary.total_requests == 0 {
        "no_data"
    } else if known == 0 {
        "unknown"
    } else if unknown > 0 {
        "partial"
    } else {
        "complete"
    };
    ProviderQuotaWindowResponse {
        availability: if summary.total_requests == 0 {
            "no_data"
        } else {
            "available"
        },
        rate_limit_availability: "available",
        requests: Some(summary.total_requests),
        rate_limited_requests: Some(rate_limited),
        prompt_tokens: Some(summary.total_prompt_tokens),
        completion_tokens: Some(summary.total_completion_tokens),
        cache_read_tokens: Some(summary.total_cache_read_tokens),
        cache_creation_tokens: Some(summary.total_cache_creation_tokens),
        reasoning_tokens: Some(summary.total_reasoning_tokens),
        total_tokens: Some(tokens),
        cost_usd: (cost_availability == "complete").then_some(cost),
        cost_availability,
    }
}

fn combine_cost_availability(a: &str, b: &str) -> &'static str {
    match (a, b) {
        ("unavailable", _) | (_, "unavailable") => "unavailable",
        ("partial", _) | (_, "partial") => "partial",
        ("unknown", "complete") | ("complete", "unknown") => "partial",
        ("unknown", "unknown") => "unknown",
        ("complete", "no_data") | ("no_data", "complete") => "complete",
        ("unknown", "no_data") | ("no_data", "unknown") => "unknown",
        ("no_data", "no_data") => "no_data",
        ("complete", "complete") => "complete",
        _ => "partial",
    }
}

fn rate_limited_ratio(window: &ProviderQuotaWindowResponse) -> Option<f32> {
    match (window.rate_limited_requests, window.requests) {
        (Some(limited), Some(requests)) if requests > 0 => Some(limited as f32 / requests as f32),
        _ => None,
    }
}

fn grouped_thresholds(connections: &[&ProviderConnection]) -> Vec<ProviderQuotaThresholdResponse> {
    let mut thresholds: Vec<ProviderQuotaThresholdResponse> = Vec::new();
    for connection in connections {
        let configured = &connection.config.quota_window_thresholds;
        if let Some(existing) = thresholds
            .iter_mut()
            .find(|entry| entry.warning == configured.warning && entry.error == configured.error)
        {
            existing.connection_count += 1;
        } else {
            thresholds.push(ProviderQuotaThresholdResponse {
                warning: configured.warning,
                error: configured.error,
                connection_count: 1,
            });
        }
    }
    thresholds
}

fn classify_warning_level(
    connections: &[&ProviderConnection],
    ratios: &[Option<f32>],
) -> &'static str {
    if connections.is_empty() {
        return "not_configured";
    }
    let mut result = "ok";
    let mut observed = false;
    let mut missing = false;
    for (connection, ratio) in connections.iter().zip(ratios) {
        let Some(ratio) = ratio else {
            missing = true;
            continue;
        };
        observed = true;
        let thresholds = &connection.config.quota_window_thresholds;
        if *ratio >= thresholds.error {
            return "critical";
        }
        if *ratio >= thresholds.warning {
            result = "warning";
        }
    }
    if !observed || (missing && result == "ok") {
        "unknown"
    } else {
        result
    }
}

fn upstream_observations_for_kind(
    observations: &[rook_core::QuotaObservation],
    read_availability: &'static str,
    descriptor: &'static ProviderDescriptor,
    now: chrono::DateTime<Utc>,
) -> ProviderUpstreamObservationsResponse {
    let observations = observations
        .iter()
        .filter(|observation| observation.provider_id == descriptor.id)
        .map(|observation| {
            let reset_at = effective_reset_at(observation);
            let freshness = match reset_at {
                Some(reset_at) if now >= reset_at => "stale",
                Some(_) => "fresh",
                None => "unknown_expiry",
            };
            ProviderUpstreamObservationResponse {
                connection_id: observation.connection_id.map(|id| id.to_string()),
                metric: observation.metric.clone(),
                source: observation.source.clone(),
                scope: observation.scope.clone(),
                window: observation.window.clone(),
                limit: observation.limit,
                remaining: observation.remaining,
                observed_at: observation.observed_at,
                age_seconds: now
                    .signed_duration_since(observation.observed_at)
                    .num_seconds()
                    .max(0),
                reset_at,
                freshness,
            }
        })
        .collect::<Vec<_>>();
    let availability = if read_availability == "unavailable" {
        "unavailable"
    } else if observations.is_empty() {
        "not_reported"
    } else {
        "available"
    };
    ProviderUpstreamObservationsResponse {
        availability,
        observations,
    }
}

fn quota_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}
