use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use laravel::axum::{
    extract::ConnectInfo,
    http::{header, HeaderValue, StatusCode},
};
use laravel::http::{IntoResponse, Json, Request, Response};
use laravel::routing::{Params, Router};
use parking_lot::RwLock;
use rook_usecases::ValidateSession;
use serde::{Deserialize, Serialize};
use serde_json::json;
use shared_kernel::{RateLimitRule, RateLimitScope, RateLimitStatus};
use tokio::sync::Mutex;

use crate::csrf::CsrfGuard;

#[derive(Clone, Default)]
pub(crate) struct RateLimitRuleStore(Arc<RwLock<StoreState>>);

#[derive(Default)]
struct StoreState {
    rules: HashMap<String, StoredRule>,
    identities: HashMap<(RateLimitScope, String), String>,
}

struct StoredRule {
    rule: RateLimitRule,
    counter: Arc<Mutex<Counter>>,
}

#[derive(Default)]
struct Counter {
    minute_start: i64,
    minute_count: u64,
    day_start: i64,
    day_count: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct RateLimitDecision {
    pub matched: bool,
    pub allowed: bool,
    pub limit: u32,
    pub remaining: u64,
    pub reset_unix: u64,
    pub retry_after_secs: u64,
}

#[derive(Debug, Serialize)]
struct RateLimitStatusWithLimits {
    #[serde(flatten)]
    status: RateLimitStatus,
    active_requests_per_minute: u32,
    active_requests_per_day: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateRateLimitRuleRequest {
    scope: RateLimitScope,
    target: String,
    requests_per_minute: u32,
    requests_per_day: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateRateLimitRuleRequest {
    requests_per_minute: Option<u32>,
    requests_per_day: Option<u32>,
}

#[derive(Debug, Serialize)]
struct RateLimitRuleResponse {
    id: String,
    scope: RateLimitScope,
    target: String,
    requests_per_minute: u32,
    requests_per_day: Option<u32>,
}

impl From<&RateLimitRule> for RateLimitRuleResponse {
    fn from(rule: &RateLimitRule) -> Self {
        Self {
            id: rule.id.clone(),
            scope: rule.scope,
            target: rule.target.clone(),
            requests_per_minute: rule.requests_per_minute,
            requests_per_day: rule.requests_per_day,
        }
    }
}

impl RateLimitRuleStore {
    fn insert(&self, rule: RateLimitRule) -> bool {
        let mut state = self.0.write();
        let identity = (rule.scope, rule.target.clone());
        if state.identities.contains_key(&identity) || state.rules.contains_key(&rule.id) {
            return false;
        }
        state.identities.insert(identity, rule.id.clone());
        state.rules.insert(
            rule.id.clone(),
            StoredRule {
                rule,
                counter: Arc::new(Mutex::new(Counter::default())),
            },
        );
        true
    }

    fn list(&self) -> Vec<RateLimitRule> {
        self.0
            .read()
            .rules
            .values()
            .map(|entry| entry.rule.clone())
            .collect()
    }

    fn update(&self, id: &str, update: impl FnOnce(&mut RateLimitRule)) -> Option<RateLimitRule> {
        let mut state = self.0.write();
        let entry = state.rules.get_mut(id)?;
        update(&mut entry.rule);
        Some(entry.rule.clone())
    }

    fn remove(&self, id: &str) -> Option<RateLimitRule> {
        let mut state = self.0.write();
        let entry = state.rules.remove(id)?;
        state
            .identities
            .remove(&(entry.rule.scope, entry.rule.target.clone()));
        Some(entry.rule)
    }

    pub(crate) async fn check_request(
        &self,
        api_key: Option<&str>,
        ip: Option<IpAddr>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> RateLimitDecision {
        let now_seconds = now.timestamp();
        let minute_start = now_seconds.div_euclid(60) * 60;
        let day_start = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .expect("start of day is valid")
            .and_utc()
            .timestamp();
        let candidates = [
            Some((RateLimitScope::Global, "global".to_owned())),
            api_key.map(|target| (RateLimitScope::ApiKey, target.to_owned())),
            ip.map(|target| (RateLimitScope::IpAddress, canonical_ip(target).to_string())),
        ];
        let matching = {
            let state = self.0.read();
            candidates
                .into_iter()
                .flatten()
                .filter_map(|identity| {
                    let id = state.identities.get(&identity)?;
                    let entry = state.rules.get(id)?;
                    Some((entry.rule.clone(), Arc::clone(&entry.counter)))
                })
                .collect::<Vec<_>>()
        };
        let effective_limit = matching
            .iter()
            .map(|(rule, _)| rule.requests_per_minute)
            .min()
            .unwrap_or(u32::MAX);
        if matching.is_empty() {
            return RateLimitDecision {
                matched: false,
                allowed: true,
                limit: u32::MAX,
                remaining: u64::MAX,
                reset_unix: minute_start as u64 + 60,
                retry_after_secs: 0,
            };
        }

        let mut allowed = true;
        let mut retry_after = 1;
        let mut reset_unix = minute_start as u64 + 60;
        let mut remaining = u64::from(effective_limit);
        let mut counters = Vec::with_capacity(matching.len());
        for (rule, counter) in &matching {
            let counter = counter.lock().await;
            let minute_count = if counter.minute_start == minute_start {
                counter.minute_count
            } else {
                0
            };
            let day_count = if counter.day_start == day_start {
                counter.day_count
            } else {
                0
            };
            remaining =
                remaining.min(u64::from(rule.requests_per_minute).saturating_sub(minute_count));
            if minute_count >= u64::from(rule.requests_per_minute) {
                allowed = false;
                let minute_reset = minute_start + 60;
                retry_after = retry_after.max((minute_reset - now_seconds).max(1) as u64);
                reset_unix = reset_unix.max(minute_reset as u64);
            }
            if rule
                .requests_per_day
                .is_some_and(|limit| day_count >= u64::from(limit))
            {
                allowed = false;
                let day_reset = day_start + 86_400;
                retry_after = retry_after.max((day_reset - now_seconds).max(1) as u64);
                reset_unix = reset_unix.max(day_reset as u64);
            }
            counters.push(counter);
        }
        if allowed {
            for ((rule, _), counter) in matching.iter().zip(counters.iter_mut()) {
                if counter.minute_start != minute_start {
                    counter.minute_start = minute_start;
                    counter.minute_count = 0;
                }
                if counter.day_start != day_start {
                    counter.day_start = day_start;
                    counter.day_count = 0;
                }
                counter.minute_count += 1;
                counter.day_count += 1;
                remaining = remaining
                    .min(u64::from(rule.requests_per_minute).saturating_sub(counter.minute_count));
            }
        }
        RateLimitDecision {
            matched: true,
            allowed,
            limit: effective_limit,
            remaining,
            reset_unix,
            retry_after_secs: if allowed { 0 } else { retry_after },
        }
    }

    async fn status(
        &self,
        scope: RateLimitScope,
        target: &str,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Option<RateLimitStatusWithLimits> {
        let target = if scope == RateLimitScope::IpAddress {
            canonical_ip(target.parse::<IpAddr>().ok()?).to_string()
        } else {
            target.to_owned()
        };
        let (rule, counter) = {
            let state = self.0.read();
            let id = state.identities.get(&(scope, target.clone()))?;
            let entry = state.rules.get(id)?;
            (entry.rule.clone(), Arc::clone(&entry.counter))
        };
        let counter = counter.lock().await;
        let now_seconds = now.timestamp();
        let minute_start = now_seconds.div_euclid(60) * 60;
        let day_start = now
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .expect("start of day is valid")
            .and_utc()
            .timestamp();
        let minute = if counter.minute_start == minute_start {
            counter.minute_count
        } else {
            0
        };
        let day = if counter.day_start == day_start {
            counter.day_count
        } else {
            0
        };
        let reset = if rule
            .requests_per_day
            .is_some_and(|limit| day >= u64::from(limit))
        {
            day_start + 86_400
        } else {
            minute_start + 60
        };
        Some(RateLimitStatusWithLimits {
            status: RateLimitStatus {
                scope,
                target,
                current_minute_count: minute,
                current_day_count: day,
                remaining_minute: u64::from(rule.requests_per_minute).saturating_sub(minute),
                remaining_day: rule
                    .requests_per_day
                    .map_or(u64::MAX, |limit| u64::from(limit).saturating_sub(day)),
                reset_at: chrono::DateTime::from_timestamp(reset, 0)
                    .expect("rate limit reset timestamp is valid")
                    .to_rfc3339(),
            },
            active_requests_per_minute: rule.requests_per_minute,
            active_requests_per_day: rule.requests_per_day,
        })
    }
}

pub(crate) fn client_ip(request: &Request) -> IpAddr {
    request
        .extension::<ConnectInfo<SocketAddr>>()
        .map(|ConnectInfo(address)| canonical_ip(address.ip()))
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
}

pub(crate) fn apply_headers(response: &mut Response, decision: &RateLimitDecision) {
    if !decision.matched {
        return;
    }
    response
        .headers_mut()
        .insert("x-admin-ratelimit-limit", HeaderValue::from(decision.limit));
    response.headers_mut().insert(
        "x-admin-ratelimit-remaining",
        HeaderValue::from(decision.remaining),
    );
    response.headers_mut().insert(
        "x-admin-ratelimit-reset",
        HeaderValue::from(decision.reset_unix),
    );
}

pub(crate) fn exceeded_response(decision: &RateLimitDecision) -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "error": "rate_limit_exceeded",
            "message": "Administrative request rate limit exceeded.",
            "code": "RATE_LIMITED",
            "retry_after": decision.retry_after_secs,
        })),
    )
        .into_response();
    if let Ok(value) = HeaderValue::from_str(&decision.retry_after_secs.to_string()) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
    apply_headers(&mut response, decision);
    response
}

pub(super) fn register(
    route: &mut Router,
    store: Option<RateLimitRuleStore>,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) {
    let Some(store) = store else {
        return;
    };
    let list_store = store.clone();
    let list_validator = Arc::clone(&validator);
    let list_csrf = Arc::clone(&csrf_guard);
    route.get("/api/rate-limits", move |request: Request| {
        let store = list_store.clone();
        let validator = Arc::clone(&list_validator);
        let csrf_guard = Arc::clone(&list_csrf);
        async move { list_rules(request, store, validator, csrf_guard).await }
    });

    let create_store = store.clone();
    let create_validator = Arc::clone(&validator);
    let create_csrf = Arc::clone(&csrf_guard);
    route.post("/api/rate-limits", move |request: Request| {
        let store = create_store.clone();
        let validator = Arc::clone(&create_validator);
        let csrf_guard = Arc::clone(&create_csrf);
        async move { create_rule(request, store, validator, csrf_guard).await }
    });

    let update_store = store.clone();
    let update_validator = Arc::clone(&validator);
    let update_csrf = Arc::clone(&csrf_guard);
    route.put(
        "/api/rate-limits/{id}",
        move |Params(id): Params<String>, request: Request| {
            let store = update_store.clone();
            let validator = Arc::clone(&update_validator);
            let csrf_guard = Arc::clone(&update_csrf);
            async move { update_rule(id, request, store, validator, csrf_guard).await }
        },
    );

    let delete_store = store.clone();
    let delete_validator = Arc::clone(&validator);
    let delete_csrf = Arc::clone(&csrf_guard);
    route.delete(
        "/api/rate-limits/{id}",
        move |Params(id): Params<String>, request: Request| {
            let store = delete_store.clone();
            let validator = Arc::clone(&delete_validator);
            let csrf_guard = Arc::clone(&delete_csrf);
            async move { delete_rule(id, request, store, validator, csrf_guard).await }
        },
    );

    route.get(
        "/api/rate-limits/{scope}/{target}/status",
        move |Params((scope, target)): Params<(String, String)>, request: Request| {
            let store = store.clone();
            let validator = Arc::clone(&validator);
            let csrf_guard = Arc::clone(&csrf_guard);
            async move { get_status(scope, target, request, store, validator, csrf_guard).await }
        },
    );
}

async fn list_rules(
    request: Request,
    store: RateLimitRuleStore,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    Json(
        store
            .list()
            .iter()
            .map(RateLimitRuleResponse::from)
            .collect::<Vec<_>>(),
    )
    .into_response()
}

async fn create_rule(
    request: Request,
    store: RateLimitRuleStore,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let request = match read_json::<CreateRateLimitRuleRequest>(&request) {
        Ok(request) => request,
        Err(response) => return *response,
    };
    if request.target.is_empty() {
        return rule_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "target cannot be empty",
        );
    }
    if request.scope == RateLimitScope::Global && request.target != "global" {
        return rule_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "Global scope must have target 'global'",
        );
    }
    if request.requests_per_minute == 0 {
        return rule_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "requests_per_minute must be greater than 0",
        );
    }
    let target = if request.scope == RateLimitScope::IpAddress {
        match request.target.parse::<IpAddr>() {
            Ok(ip) => canonical_ip(ip).to_string(),
            Err(_) => {
                return rule_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "IP-address scope target must be a valid IP address",
                );
            }
        }
    } else {
        request.target
    };
    let id = format!(
        "rl_{}_{}",
        match request.scope {
            RateLimitScope::ApiKey => "key",
            RateLimitScope::IpAddress => "ip",
            RateLimitScope::Global => "global",
        },
        uuid::Uuid::new_v4()
    );
    let rule = RateLimitRule {
        id,
        scope: request.scope,
        target,
        requests_per_minute: request.requests_per_minute,
        requests_per_day: request.requests_per_day,
        burst: None,
        provider_limits: Default::default(),
    };
    if !store.insert(rule.clone()) {
        return rule_error(
            StatusCode::CONFLICT,
            "DUPLICATE_RULE",
            &format!(
                "A rate limit rule already exists for {:?}:{}",
                rule.scope, rule.target
            ),
        );
    }
    (
        StatusCode::CREATED,
        Json(RateLimitRuleResponse::from(&rule)),
    )
        .into_response()
}

async fn update_rule(
    id: String,
    request: Request,
    store: RateLimitRuleStore,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    let update = match read_json::<UpdateRateLimitRuleRequest>(&request) {
        Ok(update) => update,
        Err(response) => return *response,
    };
    if update.requests_per_minute == Some(0) {
        return rule_error(
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
            "requests_per_minute must be greater than 0",
        );
    }
    let updated = store.update(&id, |rule| {
        if let Some(requests_per_minute) = update.requests_per_minute {
            rule.requests_per_minute = requests_per_minute;
        }
        if let Some(requests_per_day) = update.requests_per_day {
            rule.requests_per_day = Some(requests_per_day);
        }
    });
    let Some(updated) = updated else {
        return rule_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            &format!("Rate limit rule {id} not found"),
        );
    };
    Json(RateLimitRuleResponse::from(&updated)).into_response()
}

async fn delete_rule(
    id: String,
    request: Request,
    store: RateLimitRuleStore,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, true).await
    {
        return *response;
    }
    if store.remove(&id).is_none() {
        return rule_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            &format!("Rate limit rule {id} not found"),
        );
    }
    StatusCode::NO_CONTENT.into_response()
}

async fn get_status(
    scope: String,
    target: String,
    request: Request,
    store: RateLimitRuleStore,
    validator: Arc<ValidateSession>,
    csrf_guard: Arc<CsrfGuard>,
) -> Response {
    if let Err(response) =
        super::providers::authorize(&request, &validator, &csrf_guard, false).await
    {
        return *response;
    }
    let scope_value = match scope.as_str() {
        "api_key" => RateLimitScope::ApiKey,
        "ip_address" => RateLimitScope::IpAddress,
        "global" => RateLimitScope::Global,
        _ => {
            return rule_error(
                StatusCode::BAD_REQUEST,
                "INVALID_SCOPE",
                &format!("Invalid scope: {scope}"),
            )
        }
    };
    match store.status(scope_value, &target, chrono::Utc::now()).await {
        Some(status) => Json(status).into_response(),
        None => rule_error(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            &format!("No rate limit rule for {scope}:{target}"),
        ),
    }
}

fn read_json<T: serde::de::DeserializeOwned>(request: &Request) -> Result<T, Box<Response>> {
    let value: serde_json::Value = request.json().map_err(|_| {
        Box::new(rule_error(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "Invalid JSON request body.",
        ))
    })?;
    serde_json::from_value(value).map_err(|_| {
        Box::new(rule_error(
            StatusCode::BAD_REQUEST,
            "INVALID_REQUEST",
            "Invalid JSON request body.",
        ))
    })
}

fn rule_error(status: StatusCode, code: &str, message: &str) -> Response {
    (status, Json(json!({"error": message, "code": code}))).into_response()
}

fn canonical_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(ip)),
        ip => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn api_key_rule_resets_at_the_utc_minute_boundary() {
        let store = RateLimitRuleStore::default();
        assert!(store.insert(RateLimitRule {
            id: "minute-boundary".to_owned(),
            scope: RateLimitScope::ApiKey,
            target: "key".to_owned(),
            requests_per_minute: 1,
            requests_per_day: None,
            burst: None,
            provider_limits: Default::default(),
        }));
        let before_boundary =
            chrono::DateTime::<chrono::Utc>::from_timestamp(86_459, 0).expect("timestamp is valid");

        let first = store
            .check_request(Some("key"), None, before_boundary)
            .await;
        let next_minute = store
            .check_request(
                Some("key"),
                None,
                before_boundary + chrono::Duration::seconds(1),
            )
            .await;
        let repeated = store
            .check_request(
                Some("key"),
                None,
                before_boundary + chrono::Duration::seconds(2),
            )
            .await;

        assert!(first.allowed);
        assert!(next_minute.allowed);
        assert!(!repeated.allowed);
        let status = store
            .status(
                RateLimitScope::ApiKey,
                "key",
                before_boundary + chrono::Duration::seconds(2),
            )
            .await
            .expect("the API-key rule has status");
        assert_eq!(status.status.current_minute_count, 1);
    }
}
