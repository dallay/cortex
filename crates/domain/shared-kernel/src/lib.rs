// shared-kernel — common types shared across all cortex crates
//
// Design principles:
// - No external service dependencies (no DB, no HTTP, no async runtime)
// - All types are Send + Sync where possible
// - Newtypes for IDs to prevent mixing up ProviderId vs ModelId at the type level

pub mod error;
pub mod id;
pub mod rate_limit;
pub mod time_;

pub use error::{CortexError, CortexResult, RestrictionViolation};
pub use id::{ComboId, ConnectionId, ModelId, ProviderId, RequestId};
pub use rate_limit::{ProviderRateLimit, RateLimitRule, RateLimitScope, RateLimitStatus};
pub use time_::Instant;

// Re-export chrono for convenience in downstream crates
pub use chrono::{DateTime, Utc};

// ---------------------------------------------------------------------------
// Blanket re-exports — most used items live here
// ---------------------------------------------------------------------------

/// A cache key derived from a request.
/// Uses the content signature for cache identity and retains the request ID for tracing.
#[derive(Debug, Clone)]
pub struct CacheKey {
    pub request_id: RequestId,
    /// SHA-256 signature of semantic request fields and client scope.
    pub signature: String,
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        if self.signature.is_empty() || other.signature.is_empty() {
            self.request_id == other.request_id && self.signature == other.signature
        } else {
            self.signature == other.signature
        }
    }
}

impl Eq for CacheKey {}

impl std::hash::Hash for CacheKey {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        if self.signature.is_empty() {
            std::hash::Hash::hash(&self.request_id, state);
        }
        std::hash::Hash::hash(&self.signature, state);
    }
}

impl From<&RequestId> for CacheKey {
    fn from(request_id: &RequestId) -> Self {
        Self {
            request_id: request_id.clone(),
            signature: String::new(),
        }
    }
}

impl CacheKey {
    /// Test helper for constructing cache keys with explicit signature
    pub const fn test_key(request_id: RequestId, signature: String) -> Self {
        Self {
            request_id,
            signature,
        }
    }
}

impl std::fmt::Display for CacheKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let sig_preview = if self.signature.len() >= 8 {
            &self.signature[..8]
        } else {
            &self.signature
        };
        write!(f, "{}:{}", self.request_id, sig_preview)
    }
}
