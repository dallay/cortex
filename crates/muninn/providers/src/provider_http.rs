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
        let http = reqwest::Client::builder()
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
    /// `per_call` replaces the default timeout, unclamped.
    pub(crate) async fn post(
        &self,
        path: &str,
        body: &serde_json::Value,
        per_call: Option<Duration>,
    ) -> MemoryResult<serde_json::Value> {
        let url = format!("{}{path}", self.base_url);
        let timeout = per_call.unwrap_or(self.timeout);
        let response = self
            .http
            .post(&url)
            .headers(self.headers.clone())
            .timeout(timeout)
            .json(body)
            .send()
            .await
            .map_err(|error| map_transport(self.provider, &error))?;
        let status = response.status();
        if !status.is_success() {
            return Err(map_status(
                self.table,
                self.provider,
                status,
                response.headers(),
            ));
        }
        response
            .json()
            .await
            .map_err(|_| invalid_response(self.provider))
    }
}
