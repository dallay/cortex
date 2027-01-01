//! HTTP failure mapping shared by the HTTP adapters.
//!
//! Messages name the provider and the status or failure class only: never
//! the response body, a header value, the URL or a key (upstream uses
//! `str(exc)` with the body; documented divergence D-14).

use std::time::Duration;

use muninn_core::error::{parse_retry_after, ProviderErrorKind};
use muninn_core::MemoryError;
use reqwest::header::{HeaderMap, RETRY_AFTER};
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
