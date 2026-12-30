//! Shared provider quota aggregation use case.
//!
//! Used by both `apps/rook` and `transport-axum` so every HTTP surface
//! executes the same single batched rollup query and produces identical JSON.

use chrono::{DateTime, Duration, Utc};
use rook_core::{
    effective_reset_at, AuthKind, ConnectionQuotaRollup, Protocol, ProviderConnection,
    ProviderDescriptor, QuotaObservationQuery, QuotaRollup, QuotaTrendPointRollup,
    QuotaWindowRollup,
};
use serde::Serialize;

use crate::RookUsecases;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersQuotaResponse {
    pub generated_at: DateTime<Utc>,
    pub items: Vec<ProviderQuotaSummaryResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaSummaryResponse {
    pub provider_kind: String,
    pub connection_count: u32,
    pub active_connection_count: u32,
    pub coverage: &'static str,
    pub usage_availability: &'static str,
    pub account_quota: ProviderAccountQuotaResponse,
    pub local_thresholds: Vec<ProviderQuotaThresholdResponse>,
    pub rate_limit_observation: ProviderRateLimitObservationResponse,
    pub upstream_observations: ProviderUpstreamObservationsResponse,
    pub local_warning_level: &'static str,
    pub all_time: ProviderQuotaWindowResponse,
    pub last_24h: ProviderQuotaWindowResponse,
    pub last_7d: ProviderQuotaWindowResponse,
    pub trend: Vec<ProviderQuotaTrendPointResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAccountQuotaResponse {
    pub availability: &'static str,
}

/// Actual upstream response observations; this is separate from Cortex-routed
/// rate-limited request counts and from local threshold configuration.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUpstreamObservationsResponse {
    /// `available`, `not_reported`, or `unavailable`.
    pub availability: &'static str,
    pub observations: Vec<ProviderUpstreamObservationResponse>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUpstreamObservationResponse {
    pub connection_id: Option<String>,
    pub metric: String,
    pub source: String,
    pub scope: Option<String>,
    pub window: Option<String>,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub observed_at: DateTime<Utc>,
    pub age_seconds: i64,
    /// Effective reset from the absolute or observed-at-anchored duration.
    pub reset_at: Option<DateTime<Utc>>,
    /// `fresh`, `stale`, or `unknown_expiry`.
    pub freshness: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaThresholdResponse {
    pub warning: f32,
    pub error: f32,
    pub connection_count: u32,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRateLimitObservationResponse {
    pub source: &'static str,
    pub availability: &'static str,
    pub window: &'static str,
    pub rate_limited_requests: Option<u64>,
    pub requests: Option<u64>,
    pub ratio: Option<f32>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaWindowResponse {
    pub availability: &'static str,
    pub rate_limit_availability: &'static str,
    pub requests: Option<u64>,
    pub rate_limited_requests: Option<u64>,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_availability: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaTrendPointResponse {
    pub date: String,
    pub usage_availability: &'static str,
    pub requests: Option<u64>,
    pub rate_limited_requests: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_availability: &'static str,
}

#[derive(Debug)]
pub enum ProviderQuotaError {
    UsageRecorderUnavailable,
    ProviderManagementUnavailable,
    ListConnectionsFailed,
}

/// Latest upstream quota observations plus the availability of the read that produced them.
///
/// The availability is kept separate from the observation list so a failed or
/// missing read is reported honestly instead of looking like "no limit".
struct UpstreamQuotaObservations {
    observations: Vec<rook_core::QuotaObservation>,
    read_availability: &'static str,
}

/// Aggregate provider quota metrics across all declared providers using a single
/// batched rollup query.
pub async fn summarize_provider_quota(
    usecases: &RookUsecases,
) -> Result<ProvidersQuotaResponse, ProviderQuotaError> {
    summarize_provider_quota_at(usecases, Utc::now()).await
}

/// Aggregate provider quota metrics relative to an explicit `generated_at` timestamp.
pub async fn summarize_provider_quota_at(
    usecases: &RookUsecases,
    generated_at: DateTime<Utc>,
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
        ProviderQuotaError::ListConnectionsFailed
    })?;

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

    let all_connection_ids = connections
        .iter()
        .map(|connection| connection.id)
        .collect::<Vec<_>>();
    let rollup_result = if all_connection_ids.is_empty() {
        Ok(QuotaRollup::default())
    } else {
        recorder
            .quota_rollup(&all_connection_ids, generated_at)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "failed to compute batched provider quota rollup");
                error
            })
    };

    let mut items = Vec::with_capacity(rook_core::PROVIDER_DESCRIPTORS.len());
    for descriptor in rook_core::PROVIDER_DESCRIPTORS {
        items.push(summarize_provider_descriptor(
            &connections,
            &upstream,
            rollup_result.as_ref().ok(),
            descriptor,
            generated_at,
        ));
    }

    Ok(ProvidersQuotaResponse {
        generated_at,
        items,
    })
}

fn summarize_provider_descriptor(
    connections: &[ProviderConnection],
    upstream: &UpstreamQuotaObservations,
    rollup: Option<&QuotaRollup>,
    descriptor: &'static ProviderDescriptor,
    generated_at: DateTime<Utc>,
) -> ProviderQuotaSummaryResponse {
    let provider_connections = connections
        .iter()
        .filter(|connection| connection.provider.id == descriptor.id)
        .collect::<Vec<_>>();

    let (all_time, last_24h, last_7d, trend, connection_ratios) = if provider_connections.is_empty()
    {
        (
            empty_window(),
            empty_window(),
            empty_window(),
            empty_trend(generated_at),
            Vec::new(),
        )
    } else if let Some(rollup) = rollup {
        let conn_rollups = provider_connections
            .iter()
            .map(|connection| rollup.by_connection.get(&connection.id))
            .collect::<Vec<_>>();

        let all_time =
            aggregate_window(conn_rollups.iter().map(|entry| entry.map(|r| &r.all_time)));
        let last_24h =
            aggregate_window(conn_rollups.iter().map(|entry| entry.map(|r| &r.last_24h)));
        let last_7d = aggregate_window(conn_rollups.iter().map(|entry| entry.map(|r| &r.last_7d)));
        let trend = aggregate_trend(&conn_rollups, generated_at);

        let has_available_rate_limit =
            last_7d.rate_limit_availability == "available" && last_7d.availability != "unavailable";
        let connection_ratios = if has_available_rate_limit {
            conn_rollups
                .iter()
                .map(|entry| connection_rate_limit_ratio(entry.map(|r| &r.last_7d)))
                .collect()
        } else {
            vec![None; provider_connections.len()]
        };

        (all_time, last_24h, last_7d, trend, connection_ratios)
    } else {
        (
            unavailable_window(),
            unavailable_window(),
            unavailable_window(),
            unavailable_trend(generated_at),
            vec![None; provider_connections.len()],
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
    let local_warning_level = classify_warning_level(&provider_connections, &connection_ratios);

    ProviderQuotaSummaryResponse {
        provider_kind: descriptor.id.to_string(),
        connection_count,
        active_connection_count,
        coverage: "cortex_routed",
        usage_availability: all_time.availability,
        account_quota: ProviderAccountQuotaResponse {
            // A self-hosted Ollama has no upstream account quota.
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

fn aggregate_window<'a>(
    windows: impl Iterator<Item = Option<&'a QuotaWindowRollup>>,
) -> ProviderQuotaWindowResponse {
    let mut total = empty_window();
    let mut cost_sum = 0.0;
    let mut cost_unavailable = false;

    for window in windows {
        let Some(window) = window else {
            continue;
        };

        if window.usage_available {
            let next_availability = if window.requests == 0 {
                "no_data"
            } else {
                "available"
            };
            total.availability = merge_usage_availability(total.availability, next_availability);
            total.requests = add_optional(total.requests, Some(window.requests));
            total.prompt_tokens = add_optional(total.prompt_tokens, Some(window.prompt_tokens));
            total.completion_tokens =
                add_optional(total.completion_tokens, Some(window.completion_tokens));
            total.cache_read_tokens =
                add_optional(total.cache_read_tokens, Some(window.cache_read_tokens));
            total.cache_creation_tokens = add_optional(
                total.cache_creation_tokens,
                Some(window.cache_creation_tokens),
            );
            total.reasoning_tokens =
                add_optional(total.reasoning_tokens, Some(window.reasoning_tokens));
            total.total_tokens = add_optional(total.total_tokens, Some(window.total_tokens()));
        } else {
            total.availability = "unavailable";
            total.requests = None;
            total.prompt_tokens = None;
            total.completion_tokens = None;
            total.cache_read_tokens = None;
            total.cache_creation_tokens = None;
            total.reasoning_tokens = None;
            total.total_tokens = None;
        }

        if window.rate_limit_available {
            total.rate_limited_requests = add_optional(
                total.rate_limited_requests,
                Some(window.rate_limited_requests),
            );
        } else {
            total.rate_limit_availability = "unavailable";
            total.rate_limited_requests = None;
        }

        if window.cost_available {
            let availability = cost_availability_from_counts(
                window.known_cost_entries,
                window.unknown_cost_entries,
            );
            total.cost_availability =
                combine_cost_availability(total.cost_availability, availability);
            if availability == "complete" || availability == "partial" {
                cost_sum += window.cost_usd;
            }
        } else {
            cost_unavailable = true;
            total.cost_availability = "unavailable";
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

fn aggregate_trend(
    conn_rollups: &[Option<&ConnectionQuotaRollup>],
    generated_at: DateTime<Utc>,
) -> Vec<ProviderQuotaTrendPointResponse> {
    let mut points = Vec::with_capacity(7);
    for (index, days_ago) in (0..7).rev().enumerate() {
        let day = (generated_at - Duration::days(days_ago)).date_naive();
        let date = day.format("%Y-%m-%d").to_string();

        let mut usage_availability = "no_data";
        let mut rate_limit_availability = "available";
        let mut requests = Some(0u64);
        let mut rate_limited_requests = Some(0u64);
        let mut total_tokens = Some(0u64);
        let mut cost_availability = "no_data";
        let mut cost_sum = 0.0;
        let mut cost_unavailable = false;

        for entry in conn_rollups {
            let Some(point) = entry.and_then(|rollup| {
                rollup
                    .trend
                    .get(index)
                    .filter(|p| p.date == date)
                    .or_else(|| rollup.trend.iter().find(|p| p.date == date))
            }) else {
                continue;
            };

            merge_trend_point(
                point,
                &mut usage_availability,
                &mut rate_limit_availability,
                &mut requests,
                &mut rate_limited_requests,
                &mut total_tokens,
                &mut cost_availability,
                &mut cost_sum,
                &mut cost_unavailable,
            );
        }

        if usage_availability == "unavailable" {
            requests = None;
            total_tokens = None;
        }
        if rate_limit_availability == "unavailable" {
            rate_limited_requests = None;
        }

        points.push(ProviderQuotaTrendPointResponse {
            date,
            usage_availability,
            requests,
            rate_limited_requests,
            total_tokens,
            cost_usd: aggregate_cost_result(cost_availability, cost_sum, cost_unavailable),
            cost_availability,
        });
    }
    points
}

#[allow(clippy::too_many_arguments)]
fn merge_trend_point(
    point: &QuotaTrendPointRollup,
    usage_availability: &mut &'static str,
    rate_limit_availability: &mut &'static str,
    requests: &mut Option<u64>,
    rate_limited_requests: &mut Option<u64>,
    total_tokens: &mut Option<u64>,
    cost_availability: &mut &'static str,
    cost_sum: &mut f64,
    cost_unavailable: &mut bool,
) {
    if point.usage_available {
        let next = if point.requests == 0 {
            "no_data"
        } else {
            "available"
        };
        *usage_availability = merge_usage_availability(usage_availability, next);
        *requests = add_optional(*requests, Some(point.requests));
        *total_tokens = add_optional(*total_tokens, Some(point.total_tokens));
    } else {
        *usage_availability = "unavailable";
        *requests = None;
        *total_tokens = None;
    }

    if point.rate_limit_available {
        *rate_limited_requests =
            add_optional(*rate_limited_requests, Some(point.rate_limited_requests));
    } else {
        *rate_limit_availability = "unavailable";
        *rate_limited_requests = None;
    }

    if point.cost_available {
        let availability =
            cost_availability_from_counts(point.known_cost_entries, point.unknown_cost_entries);
        *cost_availability = combine_cost_availability(cost_availability, availability);
        if availability == "complete" || availability == "partial" {
            *cost_sum += point.cost_usd;
        }
    } else {
        *cost_unavailable = true;
        *cost_availability = "unavailable";
    }
}

fn connection_rate_limit_ratio(last_7d: Option<&QuotaWindowRollup>) -> Option<f32> {
    let window = last_7d?;
    if window.usage_available
        && window.rate_limit_available
        && window.requests > 0
        && window.rate_limited_requests <= window.requests
    {
        Some(window.rate_limited_requests as f32 / window.requests as f32)
    } else {
        None
    }
}

fn cost_availability_from_counts(known: u64, unknown: u64) -> &'static str {
    if known + unknown == 0 {
        "no_data"
    } else if known == 0 {
        "unknown"
    } else if unknown > 0 {
        "partial"
    } else {
        "complete"
    }
}

fn aggregate_cost_result(availability: &str, cost_sum: f64, lookup_failed: bool) -> Option<f64> {
    if lookup_failed {
        None
    } else {
        (availability == "complete").then_some(cost_sum)
    }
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

fn unavailable_window() -> ProviderQuotaWindowResponse {
    ProviderQuotaWindowResponse {
        availability: "unavailable",
        rate_limit_availability: "unavailable",
        requests: None,
        rate_limited_requests: None,
        prompt_tokens: None,
        completion_tokens: None,
        cache_read_tokens: None,
        cache_creation_tokens: None,
        reasoning_tokens: None,
        total_tokens: None,
        cost_usd: None,
        cost_availability: "unavailable",
    }
}

fn empty_trend(generated_at: DateTime<Utc>) -> Vec<ProviderQuotaTrendPointResponse> {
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

fn unavailable_trend(generated_at: DateTime<Utc>) -> Vec<ProviderQuotaTrendPointResponse> {
    (0..7)
        .rev()
        .map(|days_ago| {
            let date = (generated_at - Duration::days(days_ago)).date_naive();
            ProviderQuotaTrendPointResponse {
                date: date.format("%Y-%m-%d").to_string(),
                usage_availability: "unavailable",
                requests: None,
                rate_limited_requests: None,
                total_tokens: None,
                cost_usd: None,
                cost_availability: "unavailable",
            }
        })
        .collect()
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
    now: DateTime<Utc>,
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
