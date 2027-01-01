//! Shared HTTP hardening for the loopback extraction sidecars (spaCy and
//! GLiNER2).
//!
//! Every error names the stage and a fixed cause; none includes the URL, a
//! response body or the input text.

use std::time::Duration;

use muninn_core::extraction::ExtractedEntity;
use muninn_core::{MemoryError, MemoryResult};

/// A client that never follows redirects, for an endpoint without
/// credentials.
pub(crate) fn client(
    stage: &'static str,
    endpoint: &str,
    timeout: Duration,
) -> MemoryResult<(reqwest::Client, reqwest::Url)> {
    let endpoint = reqwest::Url::parse(endpoint)
        .map_err(|_| MemoryError::provider(format!("{stage} invalid endpoint")))?;
    if !matches!(endpoint.scheme(), "http" | "https")
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || timeout.is_zero()
    {
        return Err(MemoryError::provider(format!(
            "{stage} invalid configuration"
        )));
    }
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| MemoryError::provider(format!("{stage} client initialization failed")))?;
    Ok((client, endpoint))
}

/// Send a request and read a successful body of at most `max` bytes.
pub(crate) async fn send(
    stage: &'static str,
    request: reqwest::RequestBuilder,
    max: usize,
) -> MemoryResult<Vec<u8>> {
    let transport = || MemoryError::provider(format!("{stage} transport failed"));
    let mut response = request.send().await.map_err(|_| transport())?;
    if !response.status().is_success() {
        return Err(MemoryError::provider(format!("{stage} service failed")));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| transport())? {
        if chunk.len() > max.saturating_sub(bytes.len()) {
            return Err(MemoryError::provider(format!("{stage} response too large")));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Upstream `_get_context`/`_context`: `window` characters each side of the
/// span, counted in Unicode scalar values like Python string indices.
pub(crate) fn context(text: &str, start: usize, end: usize, window: usize) -> String {
    let from = start.saturating_sub(window);
    let to = end.saturating_add(window);
    text.chars()
        .skip(from)
        .take(to.saturating_sub(from))
        .collect()
}

/// Whether an entity's `context` is exactly the window around its span.
pub(crate) fn context_matches(entity: &ExtractedEntity, text: &str, window: usize) -> bool {
    match (entity.context.as_deref(), entity.start_pos, entity.end_pos) {
        (Some(found), Some(start), Some(end)) => {
            match (usize::try_from(start), usize::try_from(end)) {
                (Ok(start), Ok(end)) => found == context(text, start, end, window),
                _ => false,
            }
        }
        _ => false,
    }
}
