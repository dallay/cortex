use std::fmt;
use std::time::Duration;

use thiserror::Error;

/// Error categories surfaced by every Muninn operation.
///
/// Categories are stable so transports (TCK bridge, MCP) can map them to
/// wire errors without inspecting messages.
#[derive(Debug, Error)]
pub enum MemoryError {
    /// The caller supplied an invalid argument.
    #[error("invalid input: {0}")]
    InvalidInput(String),
    /// A referenced node does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// The graph database is unreachable or rejected the operation.
    #[error("storage error: {0}")]
    Storage(String),
    /// An embedding or LLM provider failed.
    #[error("provider error: {0}")]
    Provider(String),
    /// The configured embedder does not match the persisted vector indexes.
    #[error("embedding dimension mismatch: {0}")]
    DimensionMismatch(String),
    /// The operation exists upstream but is not available in this backend.
    #[error("not supported: {0}")]
    NotSupported(String),
    /// A provider failure classified by an adapter's error table
    /// (`ProviderError` subclasses).
    #[error("provider error: {0}")]
    ProviderFailure(Box<ProviderError>),
    /// An embedder does not match a vector index
    /// (`EmbeddingDimensionMismatchError`).
    #[error("embedding dimension mismatch: {0}")]
    EmbeddingDimensionMismatch(Box<DimensionMismatch>),
}

impl MemoryError {
    /// The category alone, without the message. Provider messages can carry
    /// response bodies, so results and logs that outlive the call use this.
    pub const fn category(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "invalid input",
            Self::NotFound(_) => "not found",
            Self::Storage(_) => "storage error",
            Self::Provider(_) | Self::ProviderFailure(_) => "provider error",
            Self::DimensionMismatch(_) | Self::EmbeddingDimensionMismatch(_) => {
                "embedding dimension mismatch"
            }
            Self::NotSupported(_) => "not supported",
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidInput(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(message.into())
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::Storage(message.into())
    }

    pub fn provider(message: impl Into<String>) -> Self {
        Self::Provider(message.into())
    }

    /// A classified provider failure. `message` must carry no body, key,
    /// prompt or model output.
    pub fn provider_failure(kind: ProviderErrorKind, message: impl Into<String>) -> Self {
        ProviderError::new(kind, message).into()
    }

    /// An embedder of `actual` dimensions against an index of `expected`.
    pub fn dimension_mismatch(
        expected: usize,
        actual: usize,
        index_name: impl Into<String>,
    ) -> Self {
        Self::EmbeddingDimensionMismatch(Box::new(DimensionMismatch {
            expected,
            actual,
            index_name: index_name.into(),
        }))
    }

    /// The provider error kind, for classified provider failures only.
    pub fn provider_kind(&self) -> Option<&ProviderErrorKind> {
        match self {
            Self::ProviderFailure(failure) => Some(failure.kind()),
            _ => None,
        }
    }
}

/// Classification of a provider failure (`llm/errors.py`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProviderErrorKind {
    /// Bad or missing credentials (`ProviderAuthError`).
    Auth,
    /// The provider asked the caller to slow down (`ProviderRateLimitError`).
    /// No adapter sleeps on `retry_after`.
    RateLimit { retry_after: Option<Duration> },
    /// The request timed out (`ProviderTimeoutError`).
    Timeout,
    /// The provider rejected the request (`ProviderInvalidRequestError`).
    InvalidRequest,
    /// Transient provider or connection failure (`ProviderServiceError`).
    Service,
    /// Structured output never validated (`StructuredExtractionError`).
    StructuredExtraction,
}

impl ProviderErrorKind {
    /// Stable snake-case name of the kind.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::RateLimit { .. } => "rate_limit",
            Self::Timeout => "timeout",
            Self::InvalidRequest => "invalid_request",
            Self::Service => "service",
            Self::StructuredExtraction => "structured_extraction",
        }
    }
}

impl fmt::Display for ProviderErrorKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name())
    }
}

/// A classified provider failure.
///
/// `Display` is `"{kind}: {message}"`. The raw attempts and validation
/// messages of a structured failure live on the value only: neither
/// `Display` nor `Debug` prints them.
#[derive(Clone, PartialEq, Eq)]
pub struct ProviderError {
    kind: ProviderErrorKind,
    message: String,
    attempts: Vec<String>,
    validation_errors: Vec<String>,
}

impl ProviderError {
    pub fn new(kind: ProviderErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            attempts: Vec::new(),
            validation_errors: Vec::new(),
        }
    }

    /// A structured extraction failure with the raw text of every attempt.
    pub fn structured(
        message: impl Into<String>,
        attempts: Vec<String>,
        validation_errors: Vec<String>,
    ) -> Self {
        Self {
            kind: ProviderErrorKind::StructuredExtraction,
            message: message.into(),
            attempts,
            validation_errors,
        }
    }

    pub const fn kind(&self) -> &ProviderErrorKind {
        &self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// Raw model output of every attempt (structured failures only).
    pub fn attempts(&self) -> &[String] {
        &self.attempts
    }

    pub fn attempt_count(&self) -> usize {
        self.attempts.len()
    }

    /// Validation messages; JSON parse failures add none.
    pub fn validation_errors(&self) -> &[String] {
        &self.validation_errors
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.kind, self.message)
    }
}

impl fmt::Debug for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProviderError")
            .field("kind", &self.kind)
            .field("message", &self.message)
            .field("attempts", &self.attempts.len())
            .field("validation_errors", &self.validation_errors.len())
            .finish()
    }
}

impl std::error::Error for ProviderError {}

impl From<ProviderError> for MemoryError {
    fn from(error: ProviderError) -> Self {
        Self::ProviderFailure(Box::new(error))
    }
}

/// An embedder whose dimensions differ from a vector index's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DimensionMismatch {
    pub expected: usize,
    pub actual: usize,
    pub index_name: String,
}

impl fmt::Display for DimensionMismatch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "index {} expects {} dimensions, the embedder produces {}",
            self.index_name, self.expected, self.actual
        )
    }
}

/// Parse a `Retry-After` value given in seconds. An HTTP-date, a negative
/// or non-finite number and anything else unparseable yield `None`.
pub fn parse_retry_after(value: &str) -> Option<Duration> {
    let seconds: f64 = value.trim().parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

pub type MemoryResult<T> = Result<T, MemoryError>;
