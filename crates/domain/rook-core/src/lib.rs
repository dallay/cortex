// rook-core — domain model and ports for the rook proxy
//
// Ports (traits) live here. Implementations live in `infrastructure/` and `application/`.

pub mod api_key;
pub mod decrypted_credentials;
pub mod endpoint_policy;
pub mod model;
pub mod model_capabilities;
pub mod ports;
pub mod probes;
pub mod provider_connection;
pub mod provider_descriptor;
pub mod quota;
pub mod stream_validation_error;

pub use api_key::*;
pub use decrypted_credentials::*;
pub use endpoint_policy::*;
pub use model::*;
pub use model_capabilities::*;
pub use ports::*;
pub use provider_connection::*;
pub use provider_descriptor::*;
pub use quota::*;
pub use stream_validation_error::StreamValidationError;

// Re-export shared_kernel types that are used across the domain
pub use shared_kernel::{
    CacheKey, ComboId, ConnectionId, CortexError, CortexResult, Instant, ModelId, ProviderId,
    RequestId,
};

#[cfg(test)]
mod api_key_tests {
    use std::str::FromStr;

    use super::{ApiKeyScope, ApiKeyTier};

    #[test]
    fn api_key_tier_parses_supported_values() {
        assert_eq!(
            ApiKeyTier::from_str("free").expect("free"),
            ApiKeyTier::Free
        );
        assert_eq!(ApiKeyTier::from_str("pro").expect("pro"), ApiKeyTier::Pro);
        assert_eq!(
            ApiKeyTier::from_str("enterprise").expect("enterprise"),
            ApiKeyTier::Enterprise
        );
        assert!(ApiKeyTier::from_str("unknown").is_err());
    }

    #[test]
    fn api_key_scope_trims_and_rejects_empty_values() {
        // Only canonical scope values are accepted by parse().
        let scope = ApiKeyScope::parse(" chat:read ").expect("scope");
        assert_eq!(scope.as_str(), "chat:read");
        assert!(ApiKeyScope::parse(" ").is_err());
        assert!(ApiKeyScope::parse("read").is_err()); // non-canonical → UnknownScope
    }
}

pub mod codex_accounts;

pub mod siwc;
