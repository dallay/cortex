use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use shared_kernel::{ConnectionId, ModelId, ProviderId};

use crate::provider_descriptor::ProviderDescriptor;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthType {
    ApiKey,
    OAuth,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedBlob(pub String);

impl EncryptedBlob {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    ApiKey {
        api_key: EncryptedBlob,
    },
    OAuth {
        email: EncryptedBlob,
        access_token: EncryptedBlob,
        refresh_token: EncryptedBlob,
        expires_at: i64,
        scope: EncryptedBlob,
        id_token: EncryptedBlob,
        project_id: EncryptedBlob,
        oauth_client_id: String,
        oauth_client_secret: Option<EncryptedBlob>,
        oauth_tenant_id: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindowThresholds {
    pub warning: f32,
    pub error: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub max_concurrent: u32,
    pub quota_window_thresholds: QuotaWindowThresholds,
    pub default_model: Option<ModelId>,
    pub base_url: Option<String>,
    #[serde(default)]
    pub supported_models: Vec<ModelId>,
    #[serde(default)]
    pub api_format: Option<crate::ApiFormat>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum TestStatus {
    #[default]
    NeverTested,
    Active {
        last_test_at: DateTime<Utc>,
        latency_ms: u64,
    },
    Unhealthy {
        last_test_at: DateTime<Utc>,
        error: String,
    },
    Expired {
        last_test_at: DateTime<Utc>,
        expires_at: i64,
    },
    Unknown {
        last_test_at: DateTime<Utc>,
        reason: String,
    },
}

#[derive(Debug, Clone)]
pub struct ProviderConnection {
    pub id: ConnectionId,
    /// The connection's provider, resolved from the descriptor table at load
    /// and validated at write time.
    pub provider: &'static ProviderDescriptor,
    pub provider_runtime_id: ProviderId,
    pub name: String,
    pub priority: u8,
    pub is_active: bool,
    pub auth_type: AuthType,
    pub credentials: Credentials,
    pub config: ConnectionConfig,
    /// Monotonic revision for fields that change the registered adapter.
    pub adapter_revision: i64,
    pub test_status: TestStatus,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Credential-free connection facts required by the routing eligibility stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderConnectionRoutingState {
    pub id: ConnectionId,
    pub provider_runtime_id: ProviderId,
    pub adapter_revision: i64,
    pub priority: u8,
    pub created_at: DateTime<Utc>,
    pub is_active: bool,
    pub auth_expired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    InvalidProviderId,
    EmptyRuntimeId,
    EmptyName,
    NameTooLong,
    PriorityOutOfRange,
    MaxConcurrentTooLow,
    QuotaThresholdOutOfRange,
    QuotaThresholdOrder,
    EmptyCredential,
    AuthTypeCredentialMismatch,
    OAuthFieldMissing(&'static str),
    OAuthEmailInvalid,
    OAuthExpiresAtPast,
    CloudMetadataEndpointNotAllowed,
    InvalidBaseUrl,
    EmptySupportedModels,
    UnsupportedApiFormat,
    AzureOpenAIRequiresEndpoint,
    AzureOpenAIRequiresDeployment,
    /// Legacy error kept for compatibility; current Azure validation no longer emits it.
    AzureOpenAIRequiresOAuth,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidProviderId => write!(f, "unknown provider id"),
            Self::EmptyRuntimeId => write!(f, "provider runtime id must not be empty"),
            Self::EmptyName => write!(f, "name must not be empty"),
            Self::NameTooLong => write!(f, "name must be at most 256 Unicode scalar values"),
            Self::PriorityOutOfRange => write!(f, "priority must be between 1 and 255"),
            Self::MaxConcurrentTooLow => write!(f, "max_concurrent must be at least 1"),
            Self::QuotaThresholdOutOfRange => write!(f, "quota thresholds must be in [0.0, 1.0]"),
            Self::QuotaThresholdOrder => {
                write!(f, "quota threshold error must be greater than warning")
            }
            Self::EmptyCredential => write!(f, "credential value must not be empty"),
            Self::AuthTypeCredentialMismatch => {
                write!(f, "credentials do not match auth type")
            }
            Self::OAuthFieldMissing(field) => write!(f, "OAuth {field} must not be empty"),
            Self::OAuthEmailInvalid => write!(f, "OAuth email format is invalid"),
            Self::OAuthExpiresAtPast => write!(f, "OAuth expires_at must be in the future"),
            Self::CloudMetadataEndpointNotAllowed => {
                write!(
                    f,
                    "provider endpoint must not target cloud metadata services"
                )
            }
            Self::InvalidBaseUrl => write!(
                f,
                "provider endpoint is invalid or blocked by server policy"
            ),
            Self::EmptySupportedModels => write!(
                f,
                "OpenAI-compatible providers require at least one supported model"
            ),
            Self::UnsupportedApiFormat => write!(
                f,
                "OpenAI-compatible providers currently support only OpenAI Chat Completions"
            ),
            Self::AzureOpenAIRequiresEndpoint => {
                write!(f, "Azure OpenAI requires a valid HTTPS resource endpoint")
            }
            Self::AzureOpenAIRequiresDeployment => {
                write!(
                    f,
                    "Azure OpenAI requires a deployment name as default_model"
                )
            }
            Self::AzureOpenAIRequiresOAuth => {
                write!(f, "Azure OpenAI connections require OAuth authentication")
            }
        }
    }
}

impl std::error::Error for ValidationError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryError {
    NotFound(ConnectionId),
    DuplicateId(ConnectionId),
    DuplicateConnection(String),
    StaleUpdate,
    Encryption(String),
    Database(String),
}

impl std::fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "connection not found: {id}"),
            Self::DuplicateId(id) => write!(f, "duplicate connection id: {id}"),
            Self::DuplicateConnection(name) => write!(f, "duplicate connection: {name}"),
            Self::StaleUpdate => write!(f, "connection was modified since last read"),
            Self::Encryption(message) => write!(f, "encryption error: {message}"),
            Self::Database(message) => write!(f, "database error: {message}"),
        }
    }
}

impl std::error::Error for RepositoryError {}

impl TestStatus {
    pub const fn latency_ms(&self) -> Option<u64> {
        match self {
            Self::Active { latency_ms, .. } => Some(*latency_ms),
            _ => None,
        }
    }

    pub fn error_msg(&self) -> Option<String> {
        match self {
            Self::Unhealthy { error, .. } => Some(error.clone()),
            Self::Unknown { reason, .. } => Some(reason.clone()),
            _ => None,
        }
    }

    pub const fn expires_at(&self) -> Option<i64> {
        match self {
            Self::Expired { expires_at, .. } => Some(*expires_at),
            _ => None,
        }
    }

    pub const fn last_test_at(&self) -> Option<DateTime<Utc>> {
        match self {
            Self::Active { last_test_at, .. }
            | Self::Unhealthy { last_test_at, .. }
            | Self::Expired { last_test_at, .. }
            | Self::Unknown { last_test_at, .. } => Some(*last_test_at),
            Self::NeverTested => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_ids_resolve_through_the_descriptor_table() {
        use crate::provider_descriptor::{descriptor_by_id, descriptor_for};
        for id in [
            "openai",
            "openai-compatible",
            "anthropic",
            "ollama",
            "ollama-cloud",
            "gemini",
            "groq",
            "azure-openai",
        ] {
            assert!(descriptor_by_id(id).is_some(), "{id} must be declared");
        }
        // Legacy serde spellings resolve through the alias map so
        // pre-migration rows never fail.
        assert_eq!(
            descriptor_for("ollamacloud").map(|d| d.id),
            Some("ollama-cloud")
        );
        assert_eq!(
            descriptor_for("azureopenai").map(|d| d.id),
            Some("azure-openai")
        );
        assert!(descriptor_for("unknown").is_none());
    }

    #[test]
    fn cloud_metadata_validation_error_has_specific_display_message() {
        assert_eq!(
            ValidationError::CloudMetadataEndpointNotAllowed.to_string(),
            "provider endpoint must not target cloud metadata services"
        );
    }

    #[test]
    fn test_status_accessors_expose_only_the_matching_outcome_data() {
        let timestamp = Utc::now();
        let active = TestStatus::Active {
            last_test_at: timestamp,
            latency_ms: 42,
        };
        assert_eq!(active.latency_ms(), Some(42));
        assert_eq!(active.last_test_at(), Some(timestamp));
        assert_eq!(active.error_msg(), None);
        assert_eq!(active.expires_at(), None);

        let unhealthy = TestStatus::Unhealthy {
            last_test_at: timestamp,
            error: "unauthorized".into(),
        };
        assert_eq!(unhealthy.error_msg().as_deref(), Some("unauthorized"));
        assert_eq!(unhealthy.latency_ms(), None);
        assert_eq!(unhealthy.expires_at(), None);
        assert_eq!(unhealthy.last_test_at(), Some(timestamp));

        let expired = TestStatus::Expired {
            last_test_at: timestamp,
            expires_at: 1_800_000_000,
        };
        assert_eq!(expired.expires_at(), Some(1_800_000_000));
        assert_eq!(expired.last_test_at(), Some(timestamp));
        assert_eq!(expired.error_msg(), None);

        let unknown = TestStatus::Unknown {
            last_test_at: timestamp,
            reason: "provider returned an unknown state".into(),
        };
        assert_eq!(
            unknown.error_msg().as_deref(),
            Some("provider returned an unknown state")
        );
        assert_eq!(unknown.last_test_at(), Some(timestamp));

        let never_tested = TestStatus::NeverTested;
        assert_eq!(never_tested.last_test_at(), None);
        assert_eq!(never_tested.latency_ms(), None);
        assert_eq!(never_tested.error_msg(), None);
        assert_eq!(never_tested.expires_at(), None);
    }

    #[test]
    fn validation_error_display_messages_are_stable() {
        let cases: Vec<(ValidationError, &str)> = vec![
            (ValidationError::InvalidProviderId, "unknown provider id"),
            (
                ValidationError::EmptyRuntimeId,
                "provider runtime id must not be empty",
            ),
            (ValidationError::EmptyName, "name must not be empty"),
            (
                ValidationError::NameTooLong,
                "name must be at most 256 Unicode scalar values",
            ),
            (
                ValidationError::PriorityOutOfRange,
                "priority must be between 1 and 255",
            ),
            (
                ValidationError::MaxConcurrentTooLow,
                "max_concurrent must be at least 1",
            ),
            (
                ValidationError::QuotaThresholdOutOfRange,
                "quota thresholds must be in [0.0, 1.0]",
            ),
            (
                ValidationError::QuotaThresholdOrder,
                "quota threshold error must be greater than warning",
            ),
            (
                ValidationError::EmptyCredential,
                "credential value must not be empty",
            ),
            (
                ValidationError::AuthTypeCredentialMismatch,
                "credentials do not match auth type",
            ),
            (
                ValidationError::OAuthFieldMissing("access_token"),
                "OAuth access_token must not be empty",
            ),
            (
                ValidationError::OAuthFieldMissing("email"),
                "OAuth email must not be empty",
            ),
            (
                ValidationError::OAuthEmailInvalid,
                "OAuth email format is invalid",
            ),
            (
                ValidationError::OAuthExpiresAtPast,
                "OAuth expires_at must be in the future",
            ),
            (
                ValidationError::CloudMetadataEndpointNotAllowed,
                "provider endpoint must not target cloud metadata services",
            ),
            (
                ValidationError::InvalidBaseUrl,
                "provider endpoint is invalid or blocked by server policy",
            ),
            (
                ValidationError::EmptySupportedModels,
                "OpenAI-compatible providers require at least one supported model",
            ),
            (
                ValidationError::UnsupportedApiFormat,
                "OpenAI-compatible providers currently support only OpenAI Chat Completions",
            ),
            (
                ValidationError::AzureOpenAIRequiresEndpoint,
                "Azure OpenAI requires a valid HTTPS resource endpoint",
            ),
            (
                ValidationError::AzureOpenAIRequiresDeployment,
                "Azure OpenAI requires a deployment name as default_model",
            ),
            (
                ValidationError::AzureOpenAIRequiresOAuth,
                "Azure OpenAI connections require OAuth authentication",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn repository_error_display_messages_are_stable() {
        let connection_id = ConnectionId::new();
        assert_eq!(
            RepositoryError::NotFound(connection_id).to_string(),
            format!("connection not found: {connection_id}")
        );
        assert_eq!(
            RepositoryError::DuplicateId(connection_id).to_string(),
            format!("duplicate connection id: {connection_id}")
        );
        assert_eq!(
            RepositoryError::DuplicateConnection("primary".to_string()).to_string(),
            "duplicate connection: primary"
        );
        assert_eq!(
            RepositoryError::StaleUpdate.to_string(),
            "connection was modified since last read"
        );
        assert_eq!(
            RepositoryError::Encryption("key ring locked".to_string()).to_string(),
            "encryption error: key ring locked"
        );
        assert_eq!(
            RepositoryError::Database("disk full".to_string()).to_string(),
            "database error: disk full"
        );
    }

    #[test]
    fn validation_and_repository_errors_are_std_errors() {
        fn assert_std_error<E: std::error::Error>(error: E) -> String {
            error.to_string()
        }
        assert_eq!(
            assert_std_error(ValidationError::EmptyName),
            "name must not be empty"
        );
        assert_eq!(
            assert_std_error(RepositoryError::StaleUpdate),
            "connection was modified since last read"
        );
    }

    #[test]
    fn encrypted_blob_exposes_its_inner_string() {
        let blob = EncryptedBlob("cipher-text".to_string());
        assert_eq!(blob.as_str(), "cipher-text");
    }

    #[test]
    fn auth_type_serializes_as_camel_case() {
        assert_eq!(
            serde_json::to_string(&AuthType::ApiKey).expect("serialize api key auth"),
            "\"apiKey\""
        );
        assert_eq!(
            serde_json::to_string(&AuthType::OAuth).expect("serialize oauth auth"),
            "\"oAuth\""
        );
        assert_eq!(
            serde_json::from_str::<AuthType>("\"apiKey\"").expect("deserialize api key auth"),
            AuthType::ApiKey
        );
    }

    #[test]
    fn test_status_round_trips_through_serde() {
        let timestamp = "2026-06-01T12:00:00Z"
            .parse::<DateTime<Utc>>()
            .expect("timestamp");
        let status = TestStatus::Active {
            last_test_at: timestamp,
            latency_ms: 42,
        };
        let encoded = serde_json::to_string(&status).expect("serialize status");
        assert!(encoded.contains("\"status\":\"active\""), "{encoded}");
        assert!(encoded.contains("\"last_test_at\""), "{encoded}");
        assert!(encoded.contains("\"latency_ms\":42"), "{encoded}");
        let decoded: TestStatus = serde_json::from_str(&encoded).expect("deserialize status");
        assert_eq!(decoded, status);

        let never_tested: TestStatus =
            serde_json::from_str("{\"status\":\"neverTested\"}").expect("deserialize never tested");
        assert_eq!(never_tested, TestStatus::NeverTested);
    }

    #[test]
    fn connection_config_defaults_optional_fields_when_deserializing() {
        let config: ConnectionConfig = serde_json::from_str(
            r#"{"max_concurrent":4,"quota_window_thresholds":{"warning":0.8,"error":0.95}}"#,
        )
        .expect("deserialize connection config");
        assert_eq!(config.max_concurrent, 4);
        assert_eq!(config.quota_window_thresholds.warning, 0.8);
        assert_eq!(config.quota_window_thresholds.error, 0.95);
        assert!(config.supported_models.is_empty());
        assert!(config.default_model.is_none());
        assert!(config.base_url.is_none());
        assert!(config.api_format.is_none());
    }
}
