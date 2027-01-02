//! HTTP failure mapping shared by the HTTP adapters.
//!
//! Messages name the provider and the status or failure class only: never
//! the response body, a header value, the URL or a key (upstream uses
//! `str(exc)` with the body; documented divergence D-14).

use std::time::Duration;

use muninn_core::error::{parse_retry_after, ProviderErrorKind};
use muninn_core::{MemoryError, MemoryResult};
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::StatusCode;

/// Which upstream translation table applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorTable {
    /// The OpenAI SDK table, also used by Anthropic and Vertex chat: every
    /// other 4xx is an invalid request and every other 5xx a service error.
    OpenAi,
    /// LiteLLM's table: statuses outside 401, 429, 400 and 503 stay
    /// unclassified.
    Gateway,
}

/// Numeric `Retry-After` seconds; an HTTP-date or `retry-after-ms` is
/// ignored.
pub fn retry_after_from_headers(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(parse_retry_after)
}

/// Map a non-success HTTP status to a provider error.
pub fn map_status(
    table: ErrorTable,
    provider: &str,
    status: StatusCode,
    headers: &HeaderMap,
) -> MemoryError {
    let message = format!("{provider} returned HTTP {}", status.as_u16());
    let kind = match status.as_u16() {
        401 => Some(ProviderErrorKind::Auth),
        429 => Some(ProviderErrorKind::RateLimit {
            retry_after: retry_after_from_headers(headers),
        }),
        400 => Some(ProviderErrorKind::InvalidRequest),
        503 => Some(ProviderErrorKind::Service),
        _ if table == ErrorTable::Gateway => None,
        code if code >= 500 => Some(ProviderErrorKind::Service),
        _ => Some(ProviderErrorKind::InvalidRequest),
    };
    match kind {
        Some(kind) => MemoryError::provider_failure(kind, message),
        None => MemoryError::provider(message),
    }
}

/// Map a transport failure: a timeout is `timeout`, a connection or request
/// failure is `service`, anything else stays unclassified.
pub fn map_transport(provider: &str, error: &reqwest::Error) -> MemoryError {
    if error.is_timeout() {
        MemoryError::provider_failure(
            ProviderErrorKind::Timeout,
            format!("{provider} request timed out"),
        )
    } else if error.is_connect() || error.is_request() {
        MemoryError::provider_failure(
            ProviderErrorKind::Service,
            format!("{provider} connection failed"),
        )
    } else {
        MemoryError::provider(format!("{provider} request failed"))
    }
}

/// A success response whose body does not parse (unclassified).
pub fn invalid_response(provider: &str) -> MemoryError {
    MemoryError::provider(format!("{provider} returned an invalid response"))
}

/// Retry policy of the HTTP adapters (user decision Q-1: like the OpenAI and
/// Anthropic SDKs). Rate limits, 5xx statuses, timeouts and connection
/// failures are retried with exponential backoff and jitter; a numeric
/// `Retry-After` of at most 60 seconds replaces the computed delay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Retries after the first attempt; 0 disables retries.
    pub max_retries: u32,
    /// Delay before the first retry; doubles for each further retry.
    pub base_delay: Duration,
    /// Upper bound of the computed delay.
    pub max_delay: Duration,
}

impl RetryPolicy {
    /// The SDKs' retry count as upstream configures it.
    pub const DEFAULT_MAX_RETRIES: u32 = 3;
    /// The OpenAI SDK's initial retry delay.
    pub const DEFAULT_BASE_DELAY: Duration = Duration::from_millis(500);
    /// The OpenAI SDK's maximum retry delay.
    pub const DEFAULT_MAX_DELAY: Duration = Duration::from_secs(8);

    /// One attempt, no retries.
    pub const fn none() -> Self {
        Self::with_max_retries(0)
    }

    /// The default backoff with `max_retries` retries.
    pub const fn with_max_retries(max_retries: u32) -> Self {
        Self {
            max_retries,
            base_delay: Self::DEFAULT_BASE_DELAY,
            max_delay: Self::DEFAULT_MAX_DELAY,
        }
    }
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::with_max_retries(Self::DEFAULT_MAX_RETRIES)
    }
}

/// A JSON-over-HTTP endpoint shared by the OpenAI-compatible, gateway and
/// Anthropic adapters: base URL, fixed headers (credentials marked
/// sensitive), default timeout, retry policy and error table.
#[derive(Clone)]
pub(crate) struct JsonEndpoint {
    http: reqwest::Client,
    base_url: String,
    headers: HeaderMap,
    pub(crate) timeout: Duration,
    pub(crate) retry: RetryPolicy,
    table: ErrorTable,
    provider: &'static str,
}

impl JsonEndpoint {
    pub(crate) fn new(
        base_url: &str,
        table: ErrorTable,
        provider: &'static str,
        timeout: Duration,
    ) -> MemoryResult<Self> {
        // A redirect would carry custom key headers such as `x-api-key` to
        // another origin (reqwest strips only `Authorization`).
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| MemoryError::provider(format!("{provider} client setup failed")))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_owned(),
            headers: HeaderMap::new(),
            timeout,
            retry: RetryPolicy::default(),
            table,
            provider,
        })
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The provider name used in error messages.
    pub(crate) const fn provider(&self) -> &'static str {
        self.provider
    }

    /// Add a fixed header. A sensitive value is never shown by `reqwest`.
    pub(crate) fn set_header(
        &mut self,
        name: &'static str,
        value: &str,
        sensitive: bool,
    ) -> MemoryResult<()> {
        let mut value = HeaderValue::from_str(value).map_err(|_| {
            MemoryError::invalid(format!(
                "{} {name} is not a valid header value",
                self.provider
            ))
        })?;
        value.set_sensitive(sensitive);
        self.headers.insert(name, value);
        Ok(())
    }

    /// POST `body` to `{base_url}{path}` and return the parsed JSON reply.
    /// `per_call` replaces the default timeout, unclamped. Retryable
    /// failures are retried under the endpoint's [`RetryPolicy`]; the last
    /// error is returned once the retries run out.
    pub(crate) async fn post(
        &self,
        path: &str,
        body: &serde_json::Value,
        per_call: Option<Duration>,
    ) -> MemoryResult<serde_json::Value> {
        let url = format!("{}{path}", self.base_url);
        let timeout = per_call.unwrap_or(self.timeout);
        let mut retries = 0;
        loop {
            let failure = match self.attempt(&url, body, timeout).await {
                Ok(reply) => return Ok(reply),
                Err(failure) => failure,
            };
            if !failure.retryable || retries >= self.retry.max_retries {
                return Err(failure.error);
            }
            let delay = self.retry.delay(retries, failure.retry_after);
            tracing::debug!(
                provider = self.provider,
                retry = retries + 1,
                max_retries = self.retry.max_retries,
                delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                "retrying provider request"
            );
            tokio::time::sleep(delay).await;
            retries += 1;
        }
    }

    async fn attempt(
        &self,
        url: &str,
        body: &serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, Failure> {
        let response = self
            .http
            .post(url)
            .headers(self.headers.clone())
            .timeout(timeout)
            .json(body)
            .send()
            .await
            .map_err(|error| Failure {
                // Timeouts and connection failures, as the SDKs retry them.
                retryable: error.is_timeout() || error.is_connect() || error.is_request(),
                retry_after: None,
                error: map_transport(self.provider, &error),
            })?;
        let status = response.status();
        if !status.is_success() {
            let retry_after = retry_after_from_headers(response.headers());
            return Err(Failure {
                retryable: status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error(),
                retry_after,
                error: map_status(self.table, self.provider, status, response.headers()),
            });
        }
        response.json().await.map_err(|error| {
            let body_failure = is_body_failure(&error);
            let retryable = error.is_timeout() || body_failure;
            let mapped = if error.is_timeout() {
                map_transport(self.provider, &error)
            } else if body_failure {
                MemoryError::provider_failure(
                    ProviderErrorKind::Service,
                    format!("{} response body failed", self.provider),
                )
            } else {
                invalid_response(self.provider)
            };
            Failure {
                error: mapped,
                retryable,
                retry_after: None,
            }
        })
    }
}

fn is_body_failure(error: &reqwest::Error) -> bool {
    if error.is_body() {
        return true;
    }
    if !error.is_decode() {
        return false;
    }
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        if cause.is::<serde_json::Error>() {
            return false;
        }
        source = std::error::Error::source(cause);
    }
    true
}

/// One failed attempt and whether the retry policy applies to it.
struct Failure {
    error: MemoryError,
    retryable: bool,
    retry_after: Option<Duration>,
}

/// The longest `Retry-After` honored; a longer one falls back to the
/// computed backoff, as the OpenAI SDK does.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(60);

impl RetryPolicy {
    /// Delay before retry number `retry` (0-based): a numeric `Retry-After`
    /// in `(0, 60]` seconds, else `min(base * 2^retry, max)` reduced by up to
    /// 25 % of jitter.
    fn delay(&self, retry: u32, retry_after: Option<Duration>) -> Duration {
        if let Some(delay) =
            retry_after.filter(|delay| !delay.is_zero() && *delay <= MAX_RETRY_AFTER)
        {
            return delay;
        }
        let backoff = self
            .base_delay
            .saturating_mul(2_u32.saturating_pow(retry))
            .min(self.max_delay);
        backoff.mul_f64(1.0 - jitter_fraction())
    }
}

/// A value in `[0, 0.25)` from the standard library's per-process random
/// hash keys (no extra dependency; not for cryptographic use).
fn jitter_fraction() -> f64 {
    use std::hash::BuildHasher;
    let sample = std::collections::hash_map::RandomState::new().hash_one(std::time::Instant::now());
    // 1000 buckets are enough resolution for a backoff spread.
    f64::from(u32::try_from(sample % 1000).unwrap_or(0)) / 4000.0
}
