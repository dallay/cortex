//! Typed SDK errors.
//!
//! ADR 0001 keeps three outcomes apart. *Not supported* means the operation
//! exists upstream but this backend cannot offer it. *Not implemented* means
//! Muninn has not built it yet, and the epic that will build it is named.
//! *Operational* means it should have worked but the environment failed.
//! Caller mistakes (validation, configuration, not found) are none of the three.

use std::time::Duration;

use muninn_core::error::ProviderErrorKind;
use muninn_core::MemoryError;

/// Result alias for the SDK.
pub type SdkResult<T> = Result<T, SdkError>;

/// Every failure the SDK reports.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SdkError {
    /// The settings are malformed or incomplete.
    #[error("configuration error: {0}")]
    Configuration(String),
    /// The backend could not be reached or rejected the connection.
    #[error("connection error: {0}")]
    Connection(String),
    /// Creating or validating the schema failed.
    #[error("schema error: {0}")]
    Schema(String),
    /// An embedding provider failed.
    #[error("embedding error: {0}")]
    Embedding(String),
    /// The caller supplied an invalid argument.
    #[error("validation error: {0}")]
    Validation(String),
    /// A referenced object does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// The backend failed while running an operation.
    #[error("storage error: {0}")]
    Storage(String),
    /// The embedder does not match the persisted vector indexes.
    #[error("embedding dimension mismatch: {0}")]
    DimensionMismatch(String),
    /// The operation exists upstream but this backend does not offer it.
    #[error("not supported: {operation}")]
    NotSupported { operation: String },
    /// Muninn does not implement this upstream feature yet.
    #[error("not implemented yet: {feature} (planned in {epic})")]
    NotImplemented { feature: String, epic: &'static str },
    /// An LLM or embedding provider failed with a classified error other
    /// than a rate limit. The message carries no provider body.
    #[error("provider error: {0}")]
    Provider(String),
    /// A provider asked the caller to slow down.
    #[error("rate limited{}", retry_after.map(|delay| format!(", retry after {}s", delay.as_secs())).unwrap_or_default())]
    RateLimited { retry_after: Option<Duration> },
}

impl SdkError {
    /// An upstream feature this SDK has not built yet.
    pub fn not_implemented(feature: impl Into<String>, epic: &'static str) -> Self {
        Self::NotImplemented {
            feature: feature.into(),
            epic,
        }
    }

    /// An operation this backend does not offer.
    pub fn not_supported(operation: impl Into<String>) -> Self {
        Self::NotSupported {
            operation: operation.into(),
        }
    }

    /// True for [`SdkError::NotSupported`].
    pub const fn is_not_supported(&self) -> bool {
        matches!(self, Self::NotSupported { .. })
    }

    /// True for [`SdkError::NotImplemented`].
    pub const fn is_not_implemented(&self) -> bool {
        matches!(self, Self::NotImplemented { .. })
    }

    /// True when the environment failed rather than the caller or the SDK scope.
    pub const fn is_operational(&self) -> bool {
        matches!(
            self,
            Self::Connection(_)
                | Self::Schema(_)
                | Self::Storage(_)
                | Self::Embedding(_)
                | Self::Provider(_)
                | Self::RateLimited { .. }
        )
    }
}

impl From<MemoryError> for SdkError {
    fn from(error: MemoryError) -> Self {
        match error {
            MemoryError::InvalidInput(message) => Self::Validation(message),
            MemoryError::NotFound(message) => Self::NotFound(message),
            MemoryError::Storage(message) => Self::Storage(message),
            MemoryError::Provider(message) => Self::Embedding(message),
            MemoryError::DimensionMismatch(message) => Self::DimensionMismatch(message),
            MemoryError::NotSupported(operation) => Self::NotSupported { operation },
            MemoryError::ProviderFailure(failure) => match failure.kind() {
                ProviderErrorKind::RateLimit { retry_after } => Self::RateLimited {
                    retry_after: *retry_after,
                },
                _ => Self::Provider(failure.to_string()),
            },
            MemoryError::EmbeddingDimensionMismatch(mismatch) => {
                Self::DimensionMismatch(mismatch.to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use muninn_core::error::ProviderErrorKind;
    use muninn_core::MemoryError;

    use super::SdkError;

    fn kinds(error: &SdkError) -> (bool, bool, bool) {
        (
            error.is_not_supported(),
            error.is_not_implemented(),
            error.is_operational(),
        )
    }

    #[test]
    fn every_memory_error_maps_to_one_variant() {
        let cases = [
            (MemoryError::invalid("a"), "validation error: a"),
            (MemoryError::not_found("b"), "not found: b"),
            (MemoryError::storage("c"), "storage error: c"),
            (MemoryError::provider("d"), "embedding error: d"),
            (
                MemoryError::DimensionMismatch("e".into()),
                "embedding dimension mismatch: e",
            ),
            (MemoryError::NotSupported("f".into()), "not supported: f"),
            (
                MemoryError::provider_failure(ProviderErrorKind::Auth, "openai returned HTTP 401"),
                "provider error: auth: openai returned HTTP 401",
            ),
            (
                MemoryError::dimension_mismatch(8, 16, "message_embedding_idx"),
                "embedding dimension mismatch: index message_embedding_idx expects 8 \
                 dimensions, the embedder produces 16",
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(SdkError::from(source).to_string(), expected);
        }
    }

    #[test]
    fn not_supported_stays_distinct() {
        let error = SdkError::from(MemoryError::NotSupported("get_stats".into()));
        assert_eq!(kinds(&error), (true, false, false));
        assert_eq!(kinds(&SdkError::not_supported("x")), (true, false, false));
    }

    #[test]
    fn not_implemented_names_the_epic() {
        let error = SdkError::not_implemented("extraction settings", "E3");
        assert_eq!(kinds(&error), (false, true, false));
        assert_eq!(
            error.to_string(),
            "not implemented yet: extraction settings (planned in E3)"
        );
    }

    #[test]
    fn operational_kinds_exclude_caller_mistakes() {
        for error in [
            SdkError::Connection("down".into()),
            SdkError::Schema("index".into()),
            SdkError::Storage("tx".into()),
            SdkError::Embedding("http".into()),
            SdkError::Provider("service: http 503".into()),
            SdkError::RateLimited { retry_after: None },
        ] {
            assert_eq!(kinds(&error), (false, false, true), "{error}");
        }
        for error in [
            SdkError::Configuration("x".into()),
            SdkError::Validation("x".into()),
            SdkError::NotFound("x".into()),
            SdkError::DimensionMismatch("x".into()),
        ] {
            assert_eq!(kinds(&error), (false, false, false), "{error}");
        }
    }

    #[test]
    fn rate_limit_keeps_its_delay() {
        let error = SdkError::from(MemoryError::provider_failure(
            ProviderErrorKind::RateLimit {
                retry_after: Some(Duration::from_secs(2)),
            },
            "openai returned HTTP 429",
        ));
        assert!(matches!(
            error,
            SdkError::RateLimited {
                retry_after: Some(delay)
            } if delay == Duration::from_secs(2)
        ));
        assert_eq!(kinds(&error), (false, false, true));
    }

    #[test]
    fn classified_provider_failures_are_operational_provider_errors() {
        for kind in [
            ProviderErrorKind::Auth,
            ProviderErrorKind::Timeout,
            ProviderErrorKind::InvalidRequest,
            ProviderErrorKind::Service,
            ProviderErrorKind::StructuredExtraction,
        ] {
            let error = SdkError::from(MemoryError::provider_failure(
                kind,
                "anthropic returned HTTP 500",
            ));
            assert!(matches!(error, SdkError::Provider(_)), "{error}");
            assert_eq!(kinds(&error), (false, false, true));
        }
        let mismatch = SdkError::from(MemoryError::dimension_mismatch(8, 16, "idx"));
        assert!(matches!(mismatch, SdkError::DimensionMismatch(_)));
    }

    #[test]
    fn rate_limit_reports_the_delay() {
        let error = SdkError::RateLimited {
            retry_after: Some(Duration::from_secs(30)),
        };
        assert_eq!(error.to_string(), "rate limited, retry after 30s");
        assert_eq!(
            SdkError::RateLimited { retry_after: None }.to_string(),
            "rate limited"
        );
    }
}
