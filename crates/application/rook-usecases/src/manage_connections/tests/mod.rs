use super::*;
use async_trait::async_trait;
use chrono::Utc;
use rook_core::{
    ApiFormat, BoxStream, CompletionRequest, CompletionResponse, CortexResult, ModelId,
    ProviderPort, RegistryError, StreamChunk,
};
use rook_core::{
    AuthType, ConnectionConfig, Credentials, EncryptedBlob, HealthStatus, ProviderConnection,
    QuotaWindowThresholds, TestStatus, ValidationError,
};
use shared_kernel::{ConnectionId, ProviderId};
use std::sync::Arc;

struct NoopRepository;

#[async_trait]
impl ProviderRepositoryPort for NoopRepository {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(Vec::new())
    }

    async fn find(
        &self,
        _id: &ConnectionId,
    ) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(None)
    }

    async fn create(&self, _conn: &ProviderConnection) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn update(
        &self,
        _conn: &ProviderConnection,
        _expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn delete(&self, _id: &ConnectionId) -> Result<(), RepositoryError> {
        Ok(())
    }
}

struct EmptyRegistry;

impl ProviderRegistryPort for EmptyRegistry {
    fn providers(&self) -> Vec<ProviderId> {
        Vec::new()
    }

    fn get(&self, _id: &ProviderId) -> Option<Arc<dyn ProviderPort>> {
        None
    }

    fn replace_all(&self, _providers: Vec<Arc<dyn ProviderPort>>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn upsert(&self, _provider: Arc<dyn ProviderPort>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn remove(&self, _id: &ProviderId) -> Result<(), RegistryError> {
        Ok(())
    }
}

struct PlainKeyManager;

impl KeyManager for PlainKeyManager {
    fn encrypt(&self, plaintext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Ok(format!("enc:v1:{plaintext}"))
    }

    fn decrypt(&self, ciphertext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Ok(ciphertext.to_string())
    }
}

struct NonceKeyManager(std::sync::atomic::AtomicUsize);

impl KeyManager for NonceKeyManager {
    fn encrypt(&self, plaintext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        let nonce = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(format!("nonce-{nonce}|{plaintext}"))
    }

    fn decrypt(&self, ciphertext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        ciphertext
            .split_once('|')
            .map(|(_, plaintext)| plaintext.to_string())
            .ok_or_else(|| {
                rook_core::CredentialEncryptionError::Decrypt("invalid test blob".into())
            })
    }
}

struct NoopProviderBuilder;

#[async_trait]
impl ProviderBuilderPort for NoopProviderBuilder {
    async fn build(
        &self,
        _input: ProviderBuildInput,
    ) -> ManageConnectionsResult<Arc<dyn ProviderPort>> {
        Err(ManageConnectionsError::RegistryUpdateFailed(
            "NoopProviderBuilder cannot build providers".to_string(),
        ))
    }
}

fn usecase() -> ManageConnections {
    ManageConnections::new(
        Arc::new(NoopRepository),
        Arc::new(EmptyRegistry),
        Arc::new(PlainKeyManager),
        Arc::new(NoopProviderBuilder),
    )
}

fn config() -> ConnectionConfig {
    ConnectionConfig {
        max_concurrent: 1,
        quota_window_thresholds: QuotaWindowThresholds {
            warning: 0.7,
            error: 0.9,
        },
        default_model: None,
        base_url: None,
        api_format: Some(rook_core::ApiFormat::OpenAI),
        supported_models: Vec::new(),
    }
}

fn oauth_revision_test_connection(
    project_id: &str,
    oauth_client_secret: Option<&str>,
    adapter_revision: i64,
) -> ProviderConnection {
    ProviderConnection {
        id: ConnectionId::new(),
        provider: rook_core::descriptor_by_id("gemini").expect("gemini descriptor"),
        provider_runtime_id: ProviderId::new("google-revision-test"),
        name: "oauth-revision-test".to_string(),
        priority: 1,
        is_active: true,
        auth_type: AuthType::OAuth,
        credentials: Credentials::OAuth {
            email: EncryptedBlob("nonce-0|user@example.com".to_string()),
            access_token: EncryptedBlob("nonce-0|old-access".to_string()),
            refresh_token: EncryptedBlob("nonce-0|old-refresh".to_string()),
            expires_at: Utc::now().timestamp() + 60,
            scope: EncryptedBlob("nonce-0|scope".to_string()),
            id_token: EncryptedBlob("nonce-0|old-id".to_string()),
            project_id: EncryptedBlob(project_id.to_string()),
            oauth_client_id: "client-id".to_string(),
            oauth_client_secret: oauth_client_secret
                .map(|secret| EncryptedBlob(secret.to_string())),
            oauth_tenant_id: None,
        },
        config: config(),
        adapter_revision,
        test_status: TestStatus::NeverTested,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

#[test]
fn admission_state_is_reused_for_the_same_connection_id() {
    let manager = usecase();
    let connection_id = ConnectionId::new();

    let old_state = manager.admission_state_for_connection(connection_id, 2);
    let refreshed_state = manager.admission_state_for_connection(connection_id, 1);

    assert!(Arc::ptr_eq(&old_state, &refreshed_state));
}

#[test]
fn create_rejects_credentials_that_do_not_match_auth_type() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::OAuth,
                    name: "primary".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::AuthTypeCredentialMismatch
                ))
            ));
        });
}

// ---------------------------------------------------------------------------
// list() tests
// ---------------------------------------------------------------------------

#[test]
fn list_returns_empty() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase().list().await;
            assert!(result.is_ok());
            assert_eq!(result.unwrap().len(), 0);
        });
}

struct PopulatedRepo {
    conn: ProviderConnection,
}

#[async_trait]
impl ProviderRepositoryPort for PopulatedRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(vec![self.conn.clone()])
    }

    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(if id == &self.conn.id {
            Some(self.conn.clone())
        } else {
            None
        })
    }

    async fn create(&self, _conn: &ProviderConnection) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn update(
        &self,
        _conn: &ProviderConnection,
        _expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn delete(&self, _id: &ConnectionId) -> Result<(), RepositoryError> {
        Ok(())
    }
}

#[test]
fn list_returns_populated() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "test-conn".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let result = mc.list().await;
            assert!(result.is_ok());
            let list = result.unwrap();
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].name, "test-conn");
        });
}

// ---------------------------------------------------------------------------
// get() tests
// ---------------------------------------------------------------------------

#[test]
fn get_returns_none_for_unknown_id() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase().get(&ConnectionId::new()).await;
            assert!(result.is_ok());
            assert!(result.unwrap().is_none());
        });
}

#[test]
fn get_returns_some_for_existing_id() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "test-conn".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let result = mc.get(&conn.id).await;
            assert!(result.is_ok());
            let found = result.unwrap();
            assert!(found.is_some());
            assert_eq!(found.unwrap().name, "test-conn");
        });
}

// ---------------------------------------------------------------------------
// create() validation tests
// ---------------------------------------------------------------------------

#[test]
fn create_success_with_api_key_credentials() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "primary".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test-key".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(result.is_ok());
            let conn = result.unwrap();
            assert_eq!(conn.name, "primary");
            assert_eq!(conn.auth_type, AuthType::ApiKey);
            assert!(matches!(conn.credentials, Credentials::ApiKey { .. }));
            assert!(matches!(conn.test_status, TestStatus::NeverTested));
        });
}

// 8.9 - create success with OAuth credentials
#[test]
fn create_success_with_oauth_credentials() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("gemini").expect("gemini descriptor"),
                    provider_runtime_id: ProviderId::new("google-primary"),
                    auth_type: AuthType::OAuth,
                    name: "google-oauth".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::OAuth {
                        email: "user@example.com".to_string(),
                        access_token: "fake_google_access_token_data".to_string(),
                        refresh_token: "1//refresh_token".to_string(),
                        expires_at: Utc::now().timestamp() + 3600,
                        scope: "https://www.googleapis.com/auth/bigquery".to_string(),
                        id_token: "id.token".to_string(),
                        project_id: "project-123".to_string(),
                        oauth_client_id: "google-client".to_string(),
                        oauth_client_secret: None,
                        oauth_tenant_id: None,
                    },
                    config: config(),
                })
                .await;
            assert!(result.is_ok());
            let conn = result.unwrap();
            assert_eq!(conn.name, "google-oauth");
            assert_eq!(conn.auth_type, AuthType::OAuth);
            assert!(matches!(conn.credentials, Credentials::OAuth { .. }));
            assert!(matches!(conn.test_status, TestStatus::NeverTested));
        });
}

#[test]
fn create_rejects_empty_name() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::EmptyName
                ))
            ));
        });
}

#[test]
fn create_rejects_whitespace_only_name() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "   ".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::EmptyName
                ))
            ));
        });
}

#[test]
fn create_rejects_name_too_long() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "a".repeat(300),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::NameTooLong
                ))
            ));
        });
}

#[test]
fn create_rejects_priority_out_of_range_low() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "primary".to_string(),
                    priority: 0,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::PriorityOutOfRange
                ))
            ));
        });
}

#[test]
fn create_rejects_priority_out_of_range_high() {
    // Note: u8 max is 255, so we test upper boundary by using 255 which is valid (1..=255).
    // The out-of-range case for "high" would be 256 but that doesn't fit in u8.
    // Instead we verify that 255 works (edge of valid range), and the low test catches 0.
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            // priority 255 should be accepted (within valid range 1..=255)
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "primary".to_string(),
                    priority: u8::MAX, // 255, edge of valid range
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: config(),
                })
                .await;
            assert!(result.is_ok(), "priority 255 should be valid");
        });
}

#[test]
fn create_rejects_invalid_config_max_concurrent_zero() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let invalid_config = ConnectionConfig {
                max_concurrent: 0,
                quota_window_thresholds: QuotaWindowThresholds {
                    warning: 0.7,
                    error: 0.9,
                },
                default_model: None,
                base_url: None,
                api_format: Some(rook_core::ApiFormat::OpenAI),
                supported_models: Vec::new(),
            };
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "primary".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: invalid_config,
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::MaxConcurrentTooLow
                ))
            ));
        });
}

#[test]
fn create_rejects_invalid_config_thresholds_order() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let invalid_config = ConnectionConfig {
                max_concurrent: 1,
                quota_window_thresholds: QuotaWindowThresholds {
                    warning: 0.9,
                    error: 0.7, // error <= warning
                },
                default_model: None,
                base_url: None,
                api_format: Some(rook_core::ApiFormat::OpenAI),
                supported_models: Vec::new(),
            };
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "primary".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "sk-test".to_string(),
                    },
                    config: invalid_config,
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::QuotaThresholdOrder
                ))
            ));
        });
}

#[test]
fn create_rejects_empty_api_key_credential() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let result = usecase()
                .create(CreateConnectionRequest {
                    provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    provider_runtime_id: ProviderId::new("openai-primary"),
                    auth_type: AuthType::ApiKey,
                    name: "primary".to_string(),
                    priority: 1,
                    is_active: true,
                    credentials: CredentialsInput::ApiKey {
                        api_key: "".to_string(),
                    },
                    config: config(),
                })
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::EmptyCredential
                ))
            ));
        });
}

// ---------------------------------------------------------------------------
// update() tests
// ---------------------------------------------------------------------------

#[test]
fn update_partial_update_changes_only_name() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "old-name".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let expected_updated_at = conn.updated_at;
            let result = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at,
                        name: Some("new-name".to_string()),
                        ..Default::default()
                    },
                )
                .await;

            assert!(result.is_ok());
            let updated = result.unwrap();
            assert_eq!(updated.name, "new-name");
            assert_eq!(updated.adapter_revision, 1);
        });
}

#[test]
fn update_increments_adapter_revision_when_provider_configuration_changes() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "revision-test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: config(),
                adapter_revision: 4,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let mut changed_config = conn.config.clone();
            changed_config.max_concurrent = 2;

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        config: Some(changed_config),
                        ..Default::default()
                    },
                )
                .await
                .expect("adapter configuration update succeeds");

            assert_eq!(updated.adapter_revision, 5);
        });
}

#[test]
fn update_of_quota_thresholds_does_not_increment_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "quota-revision-test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: config(),
                adapter_revision: 4,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let mut changed_config = conn.config.clone();
            changed_config.quota_window_thresholds.warning = 0.75;

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        config: Some(changed_config),
                        ..Default::default()
                    },
                )
                .await
                .expect("quota threshold update succeeds");

            assert_eq!(updated.adapter_revision, 4);
        });
}

#[test]
fn reencrypting_unchanged_credentials_does_not_increment_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "same-secret".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("nonce-0|same-secret".to_string()),
                },
                config: config(),
                adapter_revision: 4,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(CredentialsInput::ApiKey {
                            api_key: "  same-secret  ".to_string(),
                        }),
                        ..Default::default()
                    },
                )
                .await
                .expect("same credential update succeeds");

            let Credentials::ApiKey { api_key } = updated.credentials else {
                panic!("expected API key credentials");
            };
            assert_ne!(api_key.as_str(), "nonce-0|same-secret");
            assert_eq!(updated.adapter_revision, 4);
        });
}

#[test]
fn rotating_oauth_tokens_does_not_increment_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("gemini").expect("gemini descriptor"),
                provider_runtime_id: ProviderId::new("google-primary"),
                name: "oauth-token-rotation".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::OAuth,
                credentials: Credentials::OAuth {
                    email: EncryptedBlob("nonce-0|user@example.com".to_string()),
                    access_token: EncryptedBlob("nonce-0|old-access".to_string()),
                    refresh_token: EncryptedBlob("nonce-0|old-refresh".to_string()),
                    expires_at: Utc::now().timestamp() + 60,
                    scope: EncryptedBlob("nonce-0|scope".to_string()),
                    id_token: EncryptedBlob("nonce-0|old-id".to_string()),
                    project_id: EncryptedBlob("nonce-0|project-123".to_string()),
                    oauth_client_id: "client-id".to_string(),
                    oauth_client_secret: None,
                    oauth_tenant_id: None,
                },
                config: config(),
                adapter_revision: 4,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(CredentialsInput::OAuth {
                            email: " user@example.com ".to_string(),
                            access_token: "new-access".to_string(),
                            refresh_token: "new-refresh".to_string(),
                            expires_at: Utc::now().timestamp() + 3600,
                            scope: "scope".to_string(),
                            id_token: "new-id".to_string(),
                            project_id: " project-123 ".to_string(),
                            oauth_client_id: " client-id ".to_string(),
                            oauth_client_secret: None,
                            oauth_tenant_id: Some("  ".to_string()),
                        }),
                        ..Default::default()
                    },
                )
                .await
                .expect("OAuth token rotation succeeds");

            assert_eq!(updated.adapter_revision, 4);
        });
}

fn oauth_revision_test_input(
    project_id: &str,
    oauth_client_secret: Option<&str>,
) -> CredentialsInput {
    CredentialsInput::OAuth {
        email: "user@example.com".to_string(),
        access_token: "new-access".to_string(),
        refresh_token: "new-refresh".to_string(),
        expires_at: Utc::now().timestamp() + 3600,
        scope: "scope".to_string(),
        id_token: "new-id".to_string(),
        project_id: project_id.to_string(),
        oauth_client_id: "client-id".to_string(),
        oauth_client_secret: oauth_client_secret.map(str::to_string),
        oauth_tenant_id: None,
    }
}

struct SelectiveFailKeyManager;

impl KeyManager for SelectiveFailKeyManager {
    fn encrypt(&self, plaintext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Ok(format!("test:{plaintext}"))
    }

    fn decrypt(&self, ciphertext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        let Some(value) = ciphertext.strip_prefix("test:") else {
            return Err(rook_core::CredentialEncryptionError::Decrypt(
                "invalid test blob".to_string(),
            ));
        };
        if value == "broken-secret" {
            return Err(rook_core::CredentialEncryptionError::Decrypt(
                "intentional client-secret failure".to_string(),
            ));
        }
        Ok(value.to_string())
    }
}

#[test]
fn changing_auth_type_increments_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = oauth_revision_test_connection("nonce-0|project-123", None, 4);
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        auth_type: Some(AuthType::ApiKey),
                        credentials: Some(CredentialsInput::ApiKey {
                            api_key: "replacement-key".to_string(),
                        }),
                        ..Default::default()
                    },
                )
                .await
                .expect("Gemini accepts API-key credentials");

            assert_eq!(updated.adapter_revision, 5);
            assert_eq!(updated.auth_type, AuthType::ApiKey);
        });
}

#[test]
fn adapter_revision_overflow_is_rejected() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let mut conn = oauth_revision_test_connection("nonce-0|project-123", None, i64::MAX);
            conn.auth_type = AuthType::ApiKey;
            conn.credentials = Credentials::ApiKey {
                api_key: EncryptedBlob("nonce-0|current-key".to_string()),
            };
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let result = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        provider_runtime_id: Some(ProviderId::new("google-renamed")),
                        ..Default::default()
                    },
                )
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Repository(RepositoryError::Database(message)))
                    if message == "provider adapter revision overflow"
            ));
        });
}

#[test]
fn unchanged_oauth_client_secret_does_not_increment_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = oauth_revision_test_connection(
                "nonce-0|project-123",
                Some("nonce-0|client-secret"),
                4,
            );
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(oauth_revision_test_input(
                            "project-123",
                            Some("client-secret"),
                        )),
                        ..Default::default()
                    },
                )
                .await
                .expect("unchanged OAuth adapter configuration is valid");

            assert_eq!(updated.adapter_revision, 4);
        });
}

#[test]
fn changed_oauth_client_secret_increments_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = oauth_revision_test_connection(
                "nonce-0|project-123",
                Some("nonce-0|old-secret"),
                4,
            );
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(oauth_revision_test_input(
                            "project-123",
                            Some("new-secret"),
                        )),
                        ..Default::default()
                    },
                )
                .await
                .expect("changed OAuth client secret is valid");

            assert_eq!(updated.adapter_revision, 5);
        });
}

#[test]
fn undecryptable_oauth_client_secret_increments_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn =
                oauth_revision_test_connection("test:project-123", Some("test:broken-secret"), 4);
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(SelectiveFailKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(oauth_revision_test_input(
                            "project-123",
                            Some("replacement-secret"),
                        )),
                        ..Default::default()
                    },
                )
                .await
                .expect("replacement secret must recover unknown stored configuration");

            assert_eq!(updated.adapter_revision, 5);
        });
}

#[test]
fn undecryptable_oauth_project_id_increments_adapter_revision() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = oauth_revision_test_connection("corrupt-project", None, 4);
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(FailDecryptKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(oauth_revision_test_input("replacement-project", None)),
                        ..Default::default()
                    },
                )
                .await
                .expect("replacement project must recover unknown stored configuration");

            assert_eq!(updated.adapter_revision, 5);
        });
}

#[test]
fn credentials_of_a_different_type_are_rejected() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = oauth_revision_test_connection("nonce-0|project-123", None, 4);
            let mc = ManageConnections::new(
                Arc::new(PopulatedRepo { conn: conn.clone() }),
                Arc::new(EmptyRegistry),
                Arc::new(NonceKeyManager(std::sync::atomic::AtomicUsize::new(1))),
                Arc::new(NoopProviderBuilder),
            );

            let result = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(CredentialsInput::ApiKey {
                            api_key: "wrong-kind".to_string(),
                        }),
                        ..Default::default()
                    },
                )
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Validation(
                    ValidationError::AuthTypeCredentialMismatch
                ))
            ));
        });
}

#[test]
fn replacing_undecryptable_credentials_recovers_the_connection() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "corrupt-credential".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("corrupt-ciphertext".to_string()),
                },
                config: config(),
                adapter_revision: 4,
                test_status: TestStatus::Unknown {
                    last_test_at: Utc::now(),
                    reason: "credential decryption failed".to_string(),
                },
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(FailDecryptKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let updated = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at: conn.updated_at,
                        credentials: Some(CredentialsInput::ApiKey {
                            api_key: "replacement-secret".to_string(),
                        }),
                        ..Default::default()
                    },
                )
                .await
                .expect("replacement credentials recover the connection");

            assert_eq!(updated.adapter_revision, 5);
            assert!(matches!(updated.credentials, Credentials::ApiKey { .. }));
        });
}

// 8.9 - update preserves credentials when not provided in request
#[test]
fn update_preserves_credentials_when_not_provided() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "old-name".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-original".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let expected_updated_at = conn.updated_at;
            let result = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at,
                        name: Some("new-name".to_string()),
                        ..Default::default()
                    },
                )
                .await;

            assert!(result.is_ok());
            let updated = result.unwrap();
            assert_eq!(updated.name, "new-name");
            assert!(matches!(updated.credentials, Credentials::ApiKey { .. }));
        });
}

struct NotFoundRepo;

// 8.9 - update replaces credentials when provided in request
#[test]
fn update_replaces_credentials() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-old".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let expected_updated_at = conn.updated_at;
            let result = mc
                .update(
                    &conn.id,
                    UpdateConnectionRequest {
                        expected_updated_at,
                        credentials: Some(CredentialsInput::ApiKey {
                            api_key: "sk-new-replacement".to_string(),
                        }),
                        ..Default::default()
                    },
                )
                .await;

            assert!(result.is_ok());
            let updated = result.unwrap();
            assert!(matches!(updated.credentials, Credentials::ApiKey { .. }));
        });
}

impl Default for UpdateConnectionRequest {
    fn default() -> Self {
        Self {
            expected_updated_at: Utc::now(),
            provider: None,
            provider_runtime_id: None,
            auth_type: None,
            name: None,
            priority: None,
            is_active: None,
            credentials: None,
            config: None,
        }
    }
}

#[async_trait]
impl ProviderRepositoryPort for NotFoundRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(Vec::new())
    }

    async fn find(
        &self,
        _id: &ConnectionId,
    ) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(None)
    }

    async fn create(&self, _conn: &ProviderConnection) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn update(
        &self,
        _conn: &ProviderConnection,
        _expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
        Err(RepositoryError::NotFound(*id))
    }
}

#[test]
fn update_returns_not_found_for_unknown_id() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let mc = ManageConnections::new(
                Arc::new(NotFoundRepo),
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let result = mc
                .update(
                    &ConnectionId::new(),
                    UpdateConnectionRequest {
                        expected_updated_at: Utc::now(),
                        name: Some("new".to_string()),
                        ..Default::default()
                    },
                )
                .await;

            assert!(matches!(
                result,
                Err(ManageConnectionsError::Repository(
                    RepositoryError::NotFound(_)
                ))
            ));
        });
}

// ---------------------------------------------------------------------------
// delete() tests
// ---------------------------------------------------------------------------

#[test]
fn delete_returns_ok_for_existing_id() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "to-delete".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn: conn.clone() });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let result = mc.delete(&conn.id).await;
            assert!(result.is_ok());
        });
}

#[test]
fn delete_returns_not_found_for_unknown_id() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let mc = ManageConnections::new(
                Arc::new(NotFoundRepo),
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let result = mc.delete(&ConnectionId::new()).await;
            assert!(matches!(
                result,
                Err(ManageConnectionsError::Repository(
                    RepositoryError::NotFound(_)
                ))
            ));
        });
}

// ---------------------------------------------------------------------------
// test() health-check tests
// ---------------------------------------------------------------------------

struct MockProvider {
    provider_id: ProviderId,
    health_status: HealthStatus,
}

#[async_trait]
impl ProviderPort for MockProvider {
    fn id(&self) -> &ProviderId {
        &self.provider_id
    }

    fn supported_models(&self) -> &[ModelId] {
        &[]
    }

    fn api_format(&self) -> ApiFormat {
        ApiFormat::OpenAI
    }

    fn is_available(&self) -> bool {
        true
    }

    async fn health_check(&self) -> HealthStatus {
        self.health_status.clone()
    }

    async fn complete(&self, _req: &CompletionRequest) -> CortexResult<CompletionResponse> {
        unreachable!("not used in tests")
    }

    async fn stream(
        &self,
        _req: &CompletionRequest,
    ) -> CortexResult<BoxStream<'static, CortexResult<StreamChunk>>> {
        Ok(Box::pin(futures::stream::pending()))
    }
}

struct MockRegistryWithProvider {
    provider_id: ProviderId,
    provider: Arc<dyn ProviderPort>,
}

impl ProviderRegistryPort for MockRegistryWithProvider {
    fn providers(&self) -> Vec<ProviderId> {
        vec![self.provider_id.clone()]
    }

    fn get(&self, id: &ProviderId) -> Option<Arc<dyn ProviderPort>> {
        if id == &self.provider_id {
            Some(self.provider.clone())
        } else {
            None
        }
    }

    fn replace_all(&self, _providers: Vec<Arc<dyn ProviderPort>>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn upsert(&self, _provider: Arc<dyn ProviderPort>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn remove(&self, _id: &ProviderId) -> Result<(), RegistryError> {
        Ok(())
    }
}
struct RepoWithConnections {
    connections: Vec<ProviderConnection>,
}

#[async_trait]
impl ProviderRepositoryPort for RepoWithConnections {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(self.connections.clone())
    }

    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(self.connections.iter().find(|c| c.id == *id).cloned())
    }

    async fn create(&self, _conn: &ProviderConnection) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn update(
        &self,
        _conn: &ProviderConnection,
        _expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        Ok(())
    }

    async fn delete(&self, _id: &ConnectionId) -> Result<(), RepositoryError> {
        Ok(())
    }
}

struct MockRegistry {
    providers: std::sync::Mutex<Vec<Arc<dyn ProviderPort>>>,
    reject_replacement: std::sync::atomic::AtomicBool,
}

impl MockRegistry {
    fn new() -> Self {
        Self {
            providers: std::sync::Mutex::new(Vec::new()),
            reject_replacement: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl Default for MockRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ProviderRegistryPort for MockRegistry {
    fn providers(&self) -> Vec<ProviderId> {
        self.providers
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.id().clone())
            .collect()
    }

    fn get(&self, id: &ProviderId) -> Option<Arc<dyn ProviderPort>> {
        self.providers
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id() == id)
            .cloned()
    }

    fn replace_all(&self, new_providers: Vec<Arc<dyn ProviderPort>>) -> Result<(), RegistryError> {
        if self
            .reject_replacement
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(RegistryError::RegistryLocked);
        }
        *self.providers.lock().unwrap() = new_providers;
        Ok(())
    }

    fn upsert(&self, _provider: Arc<dyn ProviderPort>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn remove(&self, _id: &ProviderId) -> Result<(), RegistryError> {
        Ok(())
    }
}

struct FailDecryptKeyManager;

impl KeyManager for FailDecryptKeyManager {
    fn encrypt(&self, _plaintext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Ok("enc:v1:encrypted".to_string())
    }

    fn decrypt(&self, _ciphertext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
        Err(rook_core::CredentialEncryptionError::Decrypt(
            "intentional test failure".to_string(),
        ))
    }
}

struct SuccessProviderBuilder {
    provider: Arc<dyn ProviderPort>,
    inputs: std::sync::Mutex<Vec<ProviderBuildInput>>,
}

#[async_trait]
impl ProviderBuilderPort for SuccessProviderBuilder {
    async fn build(
        &self,
        input: ProviderBuildInput,
    ) -> ManageConnectionsResult<Arc<dyn ProviderPort>> {
        self.inputs.lock().unwrap().push(input);
        Ok(self.provider.clone())
    }
}

use std::sync::Mutex;

struct RepoWithRefreshTracker {
    store: Arc<Mutex<Vec<ProviderConnection>>>,
    refresh_count: Arc<Mutex<usize>>,
}

impl Default for RepoWithRefreshTracker {
    fn default() -> Self {
        Self {
            store: Arc::new(Mutex::new(Vec::new())),
            refresh_count: Arc::new(Mutex::new(0)),
        }
    }
}

impl RepoWithRefreshTracker {
    fn refresh_count(&self) -> usize {
        *self.refresh_count.lock().unwrap()
    }
}

#[async_trait]
impl ProviderRepositoryPort for RepoWithRefreshTracker {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        *self.refresh_count.lock().unwrap() += 1;
        Ok(self.store.lock().unwrap().clone())
    }

    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(self
            .store
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.id == *id)
            .cloned())
    }

    async fn create(&self, conn: &ProviderConnection) -> Result<(), RepositoryError> {
        self.store.lock().unwrap().push(conn.clone());
        Ok(())
    }

    async fn update(
        &self,
        conn: &ProviderConnection,
        _expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        let mut store = self.store.lock().unwrap();
        if let Some(existing) = store.iter_mut().find(|c| c.id == conn.id) {
            *existing = conn.clone();
        }
        Ok(())
    }

    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
        self.store.lock().unwrap().retain(|c| c.id != *id);
        Ok(())
    }
}

#[test]
fn test_returns_unknown_when_provider_runtime_not_found() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            // Insert a connection with a known id so we get past the repo lookup
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let conn_id = conn.id;
            // Replace NotFoundRepo with one that returns our connection
            let repo = Arc::new(PopulatedRepo { conn });
            // EmptyRegistry returns None for get(), so test() should fail with ProviderRuntimeNotFound
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            let result = mc.test(&conn_id).await;
            assert!(matches!(
                result,
                Err(ManageConnectionsError::ProviderRuntimeNotFound(_))
            ));
        });
}

#[test]
fn test_returns_active_when_health_check_succeeds() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let conn_id = conn.id;
            let registry_id = ProviderId::new(conn_id.to_string());
            let repo = Arc::new(RepoWithRefreshTracker::default());
            repo.store.lock().unwrap().push(conn);
            let mock_provider = Arc::new(MockProvider {
                provider_id: registry_id.clone(),
                health_status: HealthStatus::Healthy {
                    provider: registry_id.clone(),
                    latency_ms: 42,
                },
            });
            let registry = Arc::new(MockRegistryWithProvider {
                provider_id: registry_id,
                provider: mock_provider,
            });
            let mc = ManageConnections::new(
                repo.clone(),
                registry,
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let result = mc.test(&conn_id).await;
            assert!(result.is_ok());
            let res = result.unwrap();
            assert!(res.valid, "expected valid=true for healthy");
            assert_eq!(res.status, "ok");
            assert_eq!(res.latency_ms, Some(42));
            let updated = repo
                .find(&conn_id)
                .await
                .unwrap()
                .expect("connection remains");
            assert_eq!(updated.adapter_revision, 1);
            assert!(matches!(updated.test_status, TestStatus::Active { .. }));
        });
}

// 8.10 - test returns unhealthy when health check fails
#[test]
fn test_returns_unhealthy_when_health_check_fails() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let conn_id = conn.id;
            let registry_id = ProviderId::new(conn_id.to_string());
            let repo = Arc::new(PopulatedRepo { conn });
            let mock_provider = Arc::new(MockProvider {
                provider_id: registry_id.clone(),
                health_status: HealthStatus::Unhealthy {
                    provider: registry_id.clone(),
                    latency_ms: None,
                    error: "connection refused".to_string(),
                },
            });
            let registry = Arc::new(MockRegistryWithProvider {
                provider_id: registry_id,
                provider: mock_provider,
            });
            let mc = ManageConnections::new(
                repo,
                registry,
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let result = mc.test(&conn_id).await;
            assert!(result.is_ok());
            let res = result.unwrap();
            assert!(!res.valid, "expected valid=false for unhealthy");
            assert_eq!(res.status, "unhealthy");
        });
}

// 8.10 - test returns expired OAuth when token is expired
#[test]
fn test_returns_expired_oauth() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let expired_at = Utc::now().timestamp() - 3600;
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("gemini").expect("gemini descriptor"),
                provider_runtime_id: ProviderId::new("google-primary"),
                name: "test".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::OAuth,
                credentials: Credentials::OAuth {
                    email: EncryptedBlob("enc:v1:user@example.com".to_string()),
                    access_token: EncryptedBlob("enc:v1:fake-google-token-data".to_string()),
                    refresh_token: EncryptedBlob("enc:v1:refresh".to_string()),
                    expires_at: expired_at,
                    scope: EncryptedBlob("enc:v1:scope".to_string()),
                    id_token: EncryptedBlob("enc:v1:id".to_string()),
                    project_id: EncryptedBlob("enc:v1:project".to_string()),
                    oauth_client_id: "google-client".to_string(),
                    oauth_client_secret: None,
                    oauth_tenant_id: None,
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let conn_id = conn.id;
            let repo = Arc::new(PopulatedRepo { conn });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            let result = mc.test(&conn_id).await;
            assert!(result.is_ok());
            let res = result.unwrap();
            assert!(!res.valid, "expected valid=false for expired");
            assert_eq!(res.status, "expired");
            assert!(res.error.is_some());
            assert_eq!(res.method.as_deref(), Some("oauth_expired"));
        });
}
// ---------------------------------------------------------------------------
// Helper function tests
// ---------------------------------------------------------------------------

#[test]
fn validate_email_rejects_invalid_formats() {
    // no @
    assert!(validate_email("invalid.email.com").is_err());
    // empty local
    assert!(validate_email("@domain.com").is_err());
    // empty domain
    assert!(validate_email("user@").is_err());
    // no dot in domain
    assert!(validate_email("user@domaincom").is_err());
    // empty domain label
    assert!(validate_email("user@.com").is_err());
    assert!(validate_email("user@domain.").is_err());
    assert!(validate_email("user@domain..c").is_err());
}

#[test]
fn validate_email_accepts_valid_email() {
    assert!(validate_email("user@example.com").is_ok());
    assert!(validate_email("test.name@sub.domain.example.org").is_ok());
    assert!(validate_email("a@b.co").is_ok());
}

#[test]
fn credentials_matches_auth_type_returns_false_for_mismatch() {
    // ApiKey credentials with OAuth auth type
    let creds = Credentials::ApiKey {
        api_key: EncryptedBlob("enc:v1:key".to_string()),
    };
    assert!(!credentials_matches_auth_type(AuthType::OAuth, &creds));

    // OAuth credentials with ApiKey auth type
    let creds_oauth = Credentials::OAuth {
        email: EncryptedBlob("enc:v1:e".to_string()),
        access_token: EncryptedBlob("enc:v1:a".to_string()),
        refresh_token: EncryptedBlob("enc:v1:r".to_string()),
        expires_at: Utc::now().timestamp() + 3600,
        scope: EncryptedBlob("enc:v1:s".to_string()),
        id_token: EncryptedBlob("enc:v1:i".to_string()),
        project_id: EncryptedBlob("enc:v1:p".to_string()),
        oauth_client_id: "client".to_string(),
        oauth_client_secret: None,
        oauth_tenant_id: None,
    };
    assert!(!credentials_matches_auth_type(
        AuthType::ApiKey,
        &creds_oauth
    ));
}

// ---------------------------------------------------------------------------
// refresh_registry tests (5.6-5.12)
// ---------------------------------------------------------------------------

struct PausingBuilder {
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[async_trait]
impl ProviderBuilderPort for PausingBuilder {
    async fn build(
        &self,
        input: ProviderBuildInput,
    ) -> ManageConnectionsResult<Arc<dyn ProviderPort>> {
        self.entered.notify_one();
        self.resume.notified().await;
        Ok(Arc::new(MockProvider {
            provider_id: ProviderId::new(input.default_model.unwrap().as_str()),
            health_status: HealthStatus::Unknown {
                provider: ProviderId::new("dynamic"),
                reason: "test".into(),
            },
        }))
    }
}

#[tokio::test]
async fn concurrent_refreshes_publish_matching_snapshots_and_admission_limits() {
    let connection = ProviderConnection {
        id: ConnectionId::new(),
        provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
        provider_runtime_id: ProviderId::new("dynamic"),
        name: "dynamic".into(),
        priority: 1,
        is_active: true,
        auth_type: AuthType::ApiKey,
        credentials: Credentials::ApiKey {
            api_key: EncryptedBlob("enc:v1:test".into()),
        },
        config: ConnectionConfig {
            default_model: Some(ModelId::new("first")),
            ..config()
        },
        adapter_revision: 1,
        test_status: TestStatus::NeverTested,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };
    let repo = Arc::new(RepoWithRefreshTracker::default());
    repo.create(&connection).await.unwrap();
    let builder = Arc::new(PausingBuilder {
        entered: Default::default(),
        resume: Default::default(),
    });
    let registry = Arc::new(MockRegistry::new());
    let manager = ManageConnections::new(
        repo.clone(),
        registry.clone(),
        Arc::new(PlainKeyManager),
        builder.clone(),
    );
    let first = manager.refresh_registry();
    tokio::pin!(first);
    assert!(futures::poll!(&mut first).is_pending());
    builder.entered.notified().await;

    // A second refresh must wait before reading a snapshot or building it.
    let mut updated = connection.clone();
    updated.config.max_concurrent = 2;
    updated.config.default_model = Some(ModelId::new("second"));
    repo.update(&updated, connection.updated_at).await.unwrap();
    let second = manager.refresh_registry();
    tokio::pin!(second);
    assert!(futures::poll!(&mut second).is_pending());
    assert_eq!(repo.refresh_count(), 1);

    builder.resume.notify_one();
    first.await.unwrap();
    let old_provider = registry.get(&ProviderId::new("first")).unwrap();
    let request = CompletionRequest {
        id: shared_kernel::RequestId::new(),
        model: ModelId::new("test"),
        messages: vec![],
        stream: true,
        max_tokens: None,
        temperature: None,
        tools: None,
        tool_choice: None,
        metadata: rook_core::RequestMetadata {
            origin: "test".into(),
            cacheable: false,
            priority: 1,
            api_key_id: None,
            requested_tier: None,
            combo_id: None,
        },
        restrictions: Default::default(),
    };
    let first_stream = old_provider.stream(&request).await.unwrap();
    assert!(old_provider
        .stream(&request)
        .await
        .err()
        .unwrap()
        .is_local_backpressure());

    assert!(futures::poll!(&mut second).is_pending());
    builder.entered.notified().await;
    // The in-progress build must leave the active snapshot's cap at one.
    assert!(old_provider
        .stream(&request)
        .await
        .err()
        .unwrap()
        .is_local_backpressure());
    builder.resume.notify_one();
    second.await.unwrap();
    assert_eq!(repo.refresh_count(), 2);
    assert_eq!(registry.providers(), vec![ProviderId::new("second")]);
    let current = registry.get(&ProviderId::new("second")).unwrap();
    let second_stream = current.stream(&request).await.unwrap();
    assert!(current
        .stream(&request)
        .await
        .err()
        .unwrap()
        .is_local_backpressure());
    // Both snapshots still share capacity after the limit is raised.
    assert!(old_provider
        .stream(&request)
        .await
        .err()
        .unwrap()
        .is_local_backpressure());
    drop(first_stream);
    assert!(current.stream(&request).await.is_ok());

    // A failed publication must leave both the snapshot and cap intact.
    updated.config.max_concurrent = 1;
    repo.update(&updated, connection.updated_at).await.unwrap();
    registry
        .reject_replacement
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let failed = manager.refresh_registry();
    tokio::pin!(failed);
    assert!(futures::poll!(&mut failed).is_pending());
    builder.entered.notified().await;
    builder.resume.notify_one();
    assert!(failed.await.is_err());
    assert!(Arc::ptr_eq(
        &current,
        &registry.get(&ProviderId::new("second")).unwrap()
    ));
    assert!(current.stream(&request).await.is_ok());
    drop(second_stream);
}

#[tokio::test]
async fn fetch_oauth_email_sends_bearer_token_to_https_endpoint() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_rustls::{rustls, TlsAcceptor};

    let certified_key =
        rcgen::generate_simple_self_signed(vec!["openidconnect.googleapis.com".into()]).unwrap();
    let certificate = certified_key.cert.der().clone();
    let tls_config = rustls::ServerConfig::builder_with_provider(
        rustls::crypto::ring::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![certificate.clone()],
        rustls::pki_types::PrivateKeyDer::try_from(certified_key.signing_key.serialize_der())
            .unwrap(),
    )
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local_address = listener.local_addr().unwrap();
    let server = async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = TlsAcceptor::from(Arc::new(tls_config))
            .accept(socket)
            .await
            .unwrap();
        let mut request = Vec::new();
        loop {
            let mut buffer = [0; 1024];
            let size = socket.read(&mut buffer).await.unwrap();
            assert!(size > 0, "request ended before its headers");
            request.extend_from_slice(&buffer[..size]);
            assert!(request.len() <= 8192, "request headers too large");
            if request.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let request = String::from_utf8(request).unwrap();
        assert!(request.starts_with("GET /v1/userinfo HTTP/1.1\r\n"));
        assert!(request.lines().any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("authorization")
                    && value.trim() == "Bearer sensitive-access-token"
            })
        }));
        let body = r#"{"email":"oauth-user@example.com"}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        socket.write_all(response.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    };

    let connection = PendingOAuthConnection {
        provider: rook_core::descriptor_by_id("gemini").expect("Gemini descriptor"),
        provider_runtime_id: ProviderId::new("gemini-test"),
        name: "Gemini test".into(),
        priority: 0,
        is_active: true,
        config: config(),
        client_id: "client-id".into(),
        client_secret: None,
        tenant_id: None,
        redirect_uri: "http://localhost/callback".into(),
        project_id: String::new(),
        scopes: String::new(),
        existing_connection_id: None,
    };
    let mut manager = usecase();
    manager.oauth_http_client = Some(
        reqwest::Client::builder()
            .no_proxy()
            .resolve("openidconnect.googleapis.com", local_address)
            .redirect(reqwest::redirect::Policy::none())
            .add_root_certificate(reqwest::Certificate::from_der(certificate.as_ref()).unwrap())
            .build()
            .unwrap(),
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let (email, ()) = tokio::join!(
            manager.fetch_oauth_email(&connection, "sensitive-access-token"),
            server
        );
        assert_eq!(email.unwrap(), "oauth-user@example.com");
    })
    .await
    .expect("HTTPS userinfo lookup timed out");
}

#[tokio::test]
async fn fetch_oauth_email_does_not_send_bearer_token_to_http_endpoint() {
    use wiremock::{matchers::any, Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "email": "oauth-user@example.com"
        })))
        .mount(&server)
        .await;

    let mut provider = *rook_core::descriptor_by_id("gemini").expect("Gemini descriptor");
    let mut oauth = provider.oauth.expect("Gemini OAuth configuration");
    oauth.userinfo_endpoint = Box::leak(server.uri().into_boxed_str());
    provider.oauth = Some(oauth);
    let provider = Box::leak(Box::new(provider));
    let connection = PendingOAuthConnection {
        provider,
        provider_runtime_id: ProviderId::new("gemini-test"),
        name: "Gemini test".into(),
        priority: 0,
        is_active: true,
        config: config(),
        client_id: "client-id".into(),
        client_secret: None,
        tenant_id: None,
        redirect_uri: "http://localhost/callback".into(),
        project_id: String::new(),
        scopes: String::new(),
        existing_connection_id: None,
    };

    let email = usecase()
        .fetch_oauth_email(&connection, "sensitive-access-token")
        .await
        .expect("userinfo lookup should fail closed");

    assert_eq!(server.received_requests().await.unwrap().len(), 0);
    assert!(email.is_empty());
}

#[test]
fn gemini_authorization_ignores_unused_tenant_but_azure_validates_templated_tenant() {
    let mut gemini = PendingOAuthConnection {
        provider: rook_core::descriptor_by_id("gemini").unwrap(),
        provider_runtime_id: ProviderId::new("gemini-test"),
        name: "Gemini test".into(),
        priority: 0,
        is_active: true,
        config: config(),
        client_id: "client-id".into(),
        client_secret: None,
        tenant_id: Some("not/a/tenant".into()),
        redirect_uri: "http://localhost/callback".into(),
        project_id: String::new(),
        scopes: String::new(),
        existing_connection_id: None,
    };
    assert!(authorization_endpoint(&gemini).is_ok());

    gemini.provider = rook_core::descriptor_by_id("azure-openai").unwrap();
    assert!(authorization_endpoint(&gemini).is_err());
}

// 5.6 - refresh_registry skips inactive connections
#[test]
fn refresh_registry_skips_inactive_connections() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let active_conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "active".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-active".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let inactive_conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
                provider_runtime_id: ProviderId::new("anthropic-backup"),
                name: "inactive".to_string(),
                priority: 2,
                is_active: false,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-inactive".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let expected_connection_id = active_conn.id;
            let expected_runtime_id = active_conn.provider_runtime_id.clone();
            let repo = Arc::new(RepoWithConnections {
                connections: vec![active_conn, inactive_conn],
            });
            let mock_provider = Arc::new(MockProvider {
                provider_id: ProviderId::new("openai-primary"),
                health_status: HealthStatus::Healthy {
                    provider: ProviderId::new("openai-primary"),
                    latency_ms: 1,
                },
            });
            let builder = Arc::new(SuccessProviderBuilder {
                provider: mock_provider,
                inputs: Mutex::default(),
            });
            let mc = ManageConnections::new(
                repo,
                Arc::new(MockRegistry::new()),
                Arc::new(PlainKeyManager),
                builder.clone(),
            );
            mc.refresh_registry()
                .await
                .expect("refresh_registry should succeed");
            let providers = mc.registry.providers();
            assert_eq!(providers.len(), 1);
            assert_eq!(providers[0].as_str(), "openai-primary");
            let inputs = builder.inputs.lock().unwrap();
            assert_eq!(inputs.len(), 1);
            assert_eq!(inputs[0].connection_id, expected_connection_id);
            assert_eq!(inputs[0].provider_runtime_id, expected_runtime_id);
        });
}

// 5.7 - refresh_registry decrypts and builds provider successfully
#[test]
fn refresh_registry_decrypts_and_builds_provider() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "primary".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test-key".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn });
            let mock_provider = Arc::new(MockProvider {
                provider_id: ProviderId::new("openai-primary"),
                health_status: HealthStatus::Healthy {
                    provider: ProviderId::new("openai-primary"),
                    latency_ms: 1,
                },
            });
            let registry = Arc::new(MockRegistryWithProvider {
                provider_id: ProviderId::new("openai-primary"),
                provider: mock_provider.clone(),
            });
            let mc = ManageConnections::new(
                repo,
                registry.clone(),
                Arc::new(PlainKeyManager),
                Arc::new(SuccessProviderBuilder {
                    provider: mock_provider,
                    inputs: Mutex::default(),
                }),
            );
            mc.refresh_registry()
                .await
                .expect("refresh_registry should succeed");
            let loaded = registry.get(&ProviderId::new("openai-primary"));
            assert!(loaded.is_some());
            assert_eq!(loaded.unwrap().id().as_str(), "openai-primary");
        });
}

// 5.8 - refresh_registry partial failure: one decrypt fails, other still added
#[test]
fn refresh_registry_partial_failure_keeps_valid_providers() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn_ok = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "ok".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-ok".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let conn_bad = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("anthropic").expect("anthropic descriptor"),
                provider_runtime_id: ProviderId::new("anthropic-bad"),
                name: "bad".to_string(),
                priority: 2,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-bad".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(RepoWithConnections {
                connections: vec![conn_ok.clone(), conn_bad.clone()],
            });
            let mock_provider = Arc::new(MockProvider {
                provider_id: ProviderId::new("openai-primary"),
                health_status: HealthStatus::Healthy {
                    provider: ProviderId::new("openai-primary"),
                    latency_ms: 1,
                },
            });
            let registry = Arc::new(MockRegistryWithProvider {
                provider_id: ProviderId::new("openai-primary"),
                provider: mock_provider.clone(),
            });
            let mc = ManageConnections::new(
                repo,
                registry.clone(),
                Arc::new(FailDecryptKeyManager),
                Arc::new(SuccessProviderBuilder {
                    provider: mock_provider,
                    inputs: Mutex::default(),
                }),
            );
            mc.refresh_registry()
                .await
                .expect("refresh_registry should succeed (partial failure is warn)");
            let providers = registry.providers();
            assert_eq!(providers.len(), 1);
            assert_eq!(providers[0].as_str(), "openai-primary");
        });
}

// Failed validation and provider construction retain the prior runtime for active connections.
#[test]
fn refresh_registry_preserves_previous_provider_when_active_connection_fails_validation() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let mut connection = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("azure-openai")
                    .expect("azure-openai descriptor"),
                provider_runtime_id: ProviderId::new("azure-primary"),
                name: "azure-primary".into(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::OAuth,
                credentials: Credentials::OAuth {
                    email: EncryptedBlob("enc:v1:user@example.com".into()),
                    access_token: EncryptedBlob("enc:v1:token".into()),
                    refresh_token: EncryptedBlob("enc:v1:refresh".into()),
                    expires_at: Utc::now().timestamp() + 3600,
                    scope: EncryptedBlob("enc:v1:scope".into()),
                    id_token: EncryptedBlob("enc:v1:id".into()),
                    project_id: EncryptedBlob("enc:v1:project".into()),
                    oauth_client_id: "azure-client".into(),
                    oauth_client_secret: None,
                    oauth_tenant_id: None,
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            connection.config.default_model = Some(ModelId::new("deployment"));
            let provider_id = ProviderId::new(connection.id.to_string());
            let registry = Arc::new(MockRegistry::new());
            registry
                .replace_all(vec![Arc::new(MockProvider {
                    provider_id: provider_id.clone(),
                    health_status: HealthStatus::Unknown {
                        provider: provider_id.clone(),
                        reason: "previous".into(),
                    },
                })])
                .unwrap();
            let manager = ManageConnections::new(
                Arc::new(RepoWithConnections {
                    connections: vec![connection],
                }),
                registry.clone(),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            manager.refresh_registry().await.unwrap();

            assert_eq!(registry.providers(), vec![provider_id.clone()]);
            assert!(registry.get(&provider_id).is_some());
        });
}

#[test]
fn refresh_registry_preserves_previous_provider_when_active_connection_build_fails() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let connection = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "openai-primary".into(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:token".into()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let provider_id = ProviderId::new(connection.id.to_string());
            let registry = Arc::new(MockRegistry::new());
            registry
                .replace_all(vec![Arc::new(MockProvider {
                    provider_id: provider_id.clone(),
                    health_status: HealthStatus::Unknown {
                        provider: provider_id.clone(),
                        reason: "previous".into(),
                    },
                })])
                .unwrap();
            let manager = ManageConnections::new(
                Arc::new(RepoWithConnections {
                    connections: vec![connection],
                }),
                registry.clone(),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            manager.refresh_registry().await.unwrap();

            assert_eq!(registry.providers(), vec![provider_id.clone()]);
            assert!(registry.get(&provider_id).is_some());
        });
}

// A failed rebuild of an active connection keeps its previously published provider.
#[test]
fn refresh_registry_preserves_previous_provider_when_active_connection_fails_to_decrypt() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let connection = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "primary".into(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".into()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let provider_id = ProviderId::new(connection.id.to_string());
            let previous_provider = Arc::new(MockProvider {
                provider_id: provider_id.clone(),
                health_status: HealthStatus::Healthy {
                    provider: provider_id.clone(),
                    latency_ms: 1,
                },
            });
            let registry = Arc::new(MockRegistry::new());
            registry.replace_all(vec![previous_provider]).unwrap();
            let manager = ManageConnections::new(
                Arc::new(RepoWithConnections {
                    connections: vec![connection],
                }),
                registry.clone(),
                Arc::new(FailDecryptKeyManager),
                Arc::new(NoopProviderBuilder),
            );

            manager.refresh_registry().await.unwrap();

            assert_eq!(registry.providers(), vec![provider_id.clone()]);
            assert!(registry.get(&provider_id).is_some());
        });
}

// 5.9 - refresh_registry all failures: results in empty registry
#[test]
fn refresh_registry_all_failures_results_in_empty_registry() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "primary".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(PopulatedRepo { conn });
            let mc = ManageConnections::new(
                repo,
                Arc::new(EmptyRegistry),
                Arc::new(FailDecryptKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            mc.refresh_registry()
                .await
                .expect("refresh_registry should succeed even when all fail");
            let providers = mc.registry.providers();
            assert!(providers.is_empty());
        });
}

// 5.10 - create calls refresh_registry after write
#[test]
fn create_calls_refresh_after_write() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let repo = Arc::new(RepoWithRefreshTracker::default());
            let mc = ManageConnections::new(
                repo.clone(),
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            mc.create(CreateConnectionRequest {
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                auth_type: AuthType::ApiKey,
                name: "primary".to_string(),
                priority: 1,
                is_active: true,
                credentials: CredentialsInput::ApiKey {
                    api_key: "sk-test".to_string(),
                },
                config: config(),
            })
            .await
            .expect("create should succeed");
            assert_eq!(
                repo.refresh_count(),
                1,
                "refresh_registry should be called once after create"
            );
        });
}

// 5.11 - update calls refresh_registry after write
#[test]
fn update_calls_refresh_after_write() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let existing_conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "primary".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(RepoWithRefreshTracker::default());
            repo.store
                .clone()
                .lock()
                .unwrap()
                .push(existing_conn.clone());
            let mc = ManageConnections::new(
                repo.clone(),
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            mc.update(
                &existing_conn.id,
                UpdateConnectionRequest {
                    expected_updated_at: existing_conn.updated_at,
                    provider: None,
                    provider_runtime_id: None,
                    auth_type: None,
                    name: Some("updated-name".to_string()),
                    priority: None,
                    is_active: None,
                    credentials: None,
                    config: None,
                },
            )
            .await
            .expect("update should succeed");
            assert_eq!(
                repo.refresh_count(),
                1,
                "refresh_registry should be called once after update"
            );
        });
}

// 5.12 - delete calls refresh_registry after write
#[test]
fn delete_calls_refresh_after_write() {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let existing_conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("openai-primary"),
                name: "primary".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("enc:v1:sk-test".to_string()),
                },
                config: ConnectionConfig {
                    max_concurrent: 1,
                    quota_window_thresholds: QuotaWindowThresholds {
                        warning: 0.7,
                        error: 0.9,
                    },
                    default_model: None,
                    base_url: None,
                    api_format: Some(rook_core::ApiFormat::OpenAI),
                    supported_models: Vec::new(),
                },
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(RepoWithRefreshTracker::default());
            repo.store
                .clone()
                .lock()
                .unwrap()
                .push(existing_conn.clone());
            let mc = ManageConnections::new(
                repo.clone(),
                Arc::new(EmptyRegistry),
                Arc::new(PlainKeyManager),
                Arc::new(NoopProviderBuilder),
            );
            mc.delete(&existing_conn.id)
                .await
                .expect("delete should succeed");
            assert_eq!(
                repo.refresh_count(),
                1,
                "refresh_registry should be called once after delete"
            );
        });
}

fn connection_config(base_url: &str) -> ConnectionConfig {
    ConnectionConfig {
        max_concurrent: 1,
        quota_window_thresholds: rook_core::QuotaWindowThresholds {
            warning: 0.7,
            error: 0.9,
        },
        default_model: None,
        base_url: Some(base_url.to_string()),
        api_format: Some(rook_core::ApiFormat::OpenAI),
        supported_models: Vec::new(),
    }
}

#[test]
fn provider_config_rejects_normalized_cloud_metadata_hosts() {
    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://100.100.100.200/",
        "http://[::ffff:169.254.169.254]/",
        "http://[::ffff:100.100.100.200]/",
        "http://metadata.google.internal./",
        "http://METADATA.GOOGLE.INTERNAL/",
        "http://[fd00:ec2::254]/",
    ] {
        assert!(
            matches!(
                validate_provider_config(
                    rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                    &connection_config(url),
                    &rook_core::EndpointPolicy::default(),
                    false
                ),
                Err(ValidationError::CloudMetadataEndpointNotAllowed)
            ),
            "expected cloud metadata validation error for {url}"
        );
    }
}

#[test]
fn provider_config_requires_endpoint_policy_grant_for_private_openai_endpoints() {
    let openai = rook_core::descriptor_by_id("openai").expect("openai descriptor");
    let ollama = rook_core::descriptor_by_id("ollama").expect("ollama descriptor");
    let private_openai = "http://10.0.0.12:8080/v1";

    // Active custom private OpenAI URL must be rejected under default policy.
    assert!(
        matches!(
            validate_provider_config(
                openai,
                &connection_config(private_openai),
                &rook_core::EndpointPolicy::default(),
                true
            ),
            Err(ValidationError::InvalidBaseUrl)
        ),
        "active private OpenAI endpoint must require an explicit EndpointPolicy grant"
    );

    // Inactive custom private OpenAI URL can be saved so an operator can attach a grant.
    assert!(validate_provider_config(
        openai,
        &connection_config(private_openai),
        &rook_core::EndpointPolicy::default(),
        false
    )
    .is_ok());

    // With an explicit origin grant, active private OpenAI endpoint is allowed.
    let granted_policy = rook_core::EndpointPolicy {
        allowed_origins: vec!["http://10.0.0.12:8080".into()],
    };
    assert!(validate_provider_config(
        openai,
        &connection_config(private_openai),
        &granted_policy,
        true
    )
    .is_ok());

    // Local default Ollama loopback remains allowed under default policy.
    assert!(validate_provider_config(
        ollama,
        &connection_config("http://127.0.0.1:11434"),
        &rook_core::EndpointPolicy::default(),
        true
    )
    .is_ok());
}

#[test]
fn custom_builtin_urls_enforce_endpoint_policy_in_validation_create_update_and_test_credentials() {
    #[derive(Default)]
    struct LocalRepo(std::sync::Mutex<Vec<ProviderConnection>>);

    #[async_trait]
    impl ProviderRepositoryPort for LocalRepo {
        async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
            Ok(self.0.lock().unwrap().clone())
        }
        async fn find(
            &self,
            id: &ConnectionId,
        ) -> Result<Option<ProviderConnection>, RepositoryError> {
            Ok(self.0.lock().unwrap().iter().find(|c| c.id == *id).cloned())
        }
        async fn create(&self, conn: &ProviderConnection) -> Result<(), RepositoryError> {
            self.0.lock().unwrap().push(conn.clone());
            Ok(())
        }
        async fn update(
            &self,
            conn: &ProviderConnection,
            _expected_updated_at: DateTime<Utc>,
        ) -> Result<(), RepositoryError> {
            let mut store = self.0.lock().unwrap();
            if let Some(existing) = store.iter_mut().find(|c| c.id == conn.id) {
                *existing = conn.clone();
            }
            Ok(())
        }
        async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
            self.0.lock().unwrap().retain(|c| c.id != *id);
            Ok(())
        }
    }

    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            for provider_id in ["openai", "anthropic", "gemini"] {
                let provider = rook_core::descriptor_by_id(provider_id).expect("descriptor");

                // Canonical default (None) and explicit canonical/default URL pass without grants.
                let default_cfg = ConnectionConfig {
                    base_url: None,
                    ..connection_config(provider.default_base_url)
                };
                assert!(
                    validate_provider_config(
                        provider,
                        &default_cfg,
                        &rook_core::EndpointPolicy::default(),
                        true
                    )
                    .is_ok(),
                    "{provider_id} default (None) must pass without grants"
                );
                assert!(
                    validate_provider_config(
                        provider,
                        &connection_config(provider.default_base_url),
                        &rook_core::EndpointPolicy::default(),
                        true
                    )
                    .is_ok(),
                    "{provider_id} explicit default URL must pass without grants"
                );

                // Ungranted loopback, private, and metadata URLs must be rejected when active.
                for blocked_url in [
                    "http://127.0.0.1:19999",
                    "http://10.0.0.12:8080",
                    "http://169.254.169.254/latest/meta-data/",
                ] {
                    assert!(
                        validate_provider_config(
                            provider,
                            &connection_config(blocked_url),
                            &rook_core::EndpointPolicy::default(),
                            true
                        )
                        .is_err(),
                        "{provider_id} active {blocked_url} must be rejected under default policy"
                    );
                }

                // test_credentials must reject ungranted custom URLs on built-in providers.
                let mc = ManageConnections::new(
                    Arc::new(LocalRepo::default()),
                    Arc::new(EmptyRegistry),
                    Arc::new(PlainKeyManager),
                    Arc::new(NoopProviderBuilder),
                );
                for blocked_url in [
                    "http://127.0.0.1:19999",
                    "http://10.0.0.12:8080",
                    "http://169.254.169.254/",
                    "https://proxy.example.com/v1",
                ] {
                    let err = mc
                        .test_credentials(TestCredentialsRequest {
                            provider,
                            provider_runtime_id: ProviderId::new(format!("{provider_id}-probe")),
                            auth_type: AuthType::ApiKey,
                            credentials: CredentialsInput::ApiKey {
                                api_key: "sk-test".into(),
                            },
                            config: connection_config(blocked_url),
                        })
                        .await
                        .expect_err("test_credentials must reject custom URLs");
                    assert!(
                        matches!(
                            err,
                            ManageConnectionsError::Validation(
                                ValidationError::InvalidBaseUrl
                                    | ValidationError::CloudMetadataEndpointNotAllowed
                            )
                        ),
                        "{provider_id} test_credentials unexpected error for {blocked_url}: {err:?}"
                    );
                }

                // create with is_active: true must reject ungranted custom URL.
                let err = mc
                    .create(CreateConnectionRequest {
                        provider,
                        provider_runtime_id: ProviderId::new(format!("{provider_id}-active-probe")),
                        name: format!("{provider_id} active custom"),
                        priority: 10,
                        is_active: true,
                        auth_type: AuthType::ApiKey,
                        credentials: CredentialsInput::ApiKey {
                            api_key: "sk-test".into(),
                        },
                        config: connection_config("http://127.0.0.1:19999"),
                    })
                    .await
                    .expect_err("active create with ungranted custom URL must fail");
                assert!(matches!(
                    err,
                    ManageConnectionsError::Validation(ValidationError::InvalidBaseUrl)
                ));

                // Save inactive, then verify update without grant fails, and with grant succeeds.
                let repo = Arc::new(LocalRepo::default());
                let mc_no_grant = ManageConnections::new(
                    repo.clone(),
                    Arc::new(EmptyRegistry),
                    Arc::new(PlainKeyManager),
                    Arc::new(NoopProviderBuilder),
                );
                let created = mc_no_grant
                    .create(CreateConnectionRequest {
                        provider,
                        provider_runtime_id: ProviderId::new(format!("{provider_id}-custom")),
                        name: format!("{provider_id} custom proxy"),
                        priority: 10,
                        is_active: false,
                        auth_type: AuthType::ApiKey,
                        credentials: CredentialsInput::ApiKey {
                            api_key: "sk-test".into(),
                        },
                        config: connection_config("http://10.0.0.12:8080"),
                    })
                    .await
                    .expect("inactive custom URL connection should save");

                let activate_err = mc_no_grant
                    .update(
                        &created.id,
                        UpdateConnectionRequest {
                            expected_updated_at: created.updated_at,
                            is_active: Some(true),
                            ..Default::default()
                        },
                    )
                    .await
                    .expect_err("activating ungranted custom URL must fail");
                assert!(matches!(
                    activate_err,
                    ManageConnectionsError::Validation(ValidationError::InvalidBaseUrl)
                ));

                let granted_policy_cfg = rook_core::EndpointPolicyConfig {
                    grants: vec![rook_core::EndpointGrant {
                        connection_id: created.id.to_string(),
                        allowed_origins: vec!["http://10.0.0.12:8080".into()],
                    }],
                };
                let mc_granted = ManageConnections::new(
                    repo.clone(),
                    Arc::new(EmptyRegistry),
                    Arc::new(PlainKeyManager),
                    Arc::new(NoopProviderBuilder),
                )
                .with_endpoint_policy(granted_policy_cfg);

                let activated = mc_granted
                    .update(
                        &created.id,
                        UpdateConnectionRequest {
                            expected_updated_at: created.updated_at,
                            is_active: Some(true),
                            ..Default::default()
                        },
                    )
                    .await
                    .expect("activating granted custom URL must succeed");
                assert!(activated.is_active);
            }

            // anthropic-compatible also rejects ungranted URLs when active and allows granted ones.
            let anthropic_compat =
                rook_core::descriptor_by_id("anthropic-compatible").expect("descriptor");
            let mut compat_cfg = connection_config("http://10.0.0.12:8080");
            compat_cfg.supported_models = vec![shared_kernel::ModelId::new("claude-custom")];
            assert!(validate_provider_config(
                anthropic_compat,
                &compat_cfg,
                &rook_core::EndpointPolicy::default(),
                true
            )
            .is_err());
            assert!(validate_provider_config(
                anthropic_compat,
                &compat_cfg,
                &rook_core::EndpointPolicy {
                    allowed_origins: vec!["http://10.0.0.12:8080".into()],
                },
                true
            )
            .is_ok());
        });
}

#[test]
fn refresh_registry_skips_stored_metadata_endpoint_before_decrypting() {
    struct PanicOnDecrypt;

    impl KeyManager for PanicOnDecrypt {
        fn encrypt(&self, plaintext: &str) -> Result<String, rook_core::CredentialEncryptionError> {
            Ok(plaintext.to_string())
        }

        fn decrypt(
            &self,
            _ciphertext: &str,
        ) -> Result<String, rook_core::CredentialEncryptionError> {
            panic!("invalid provider config must be checked before decrypting")
        }
    }

    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(async {
            let conn = ProviderConnection {
                id: ConnectionId::new(),
                provider: rook_core::descriptor_by_id("openai").expect("openai descriptor"),
                provider_runtime_id: ProviderId::new("legacy-metadata-provider"),
                name: "legacy metadata endpoint".to_string(),
                priority: 1,
                is_active: true,
                auth_type: AuthType::ApiKey,
                credentials: Credentials::ApiKey {
                    api_key: EncryptedBlob("encrypted-key".to_string()),
                },
                config: connection_config("http://169.254.169.254/latest/meta-data/"),
                adapter_revision: 1,
                test_status: TestStatus::NeverTested,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            };
            let repo = Arc::new(RepoWithConnections {
                connections: vec![conn],
            });
            let registry = Arc::new(MockRegistry::new());
            let usecases = ManageConnections::new(
                repo,
                registry.clone(),
                Arc::new(PanicOnDecrypt),
                Arc::new(NoopProviderBuilder),
            );

            usecases
                .refresh_registry()
                .await
                .expect("invalid stored config is skipped, not fatal");

            assert!(registry.providers().is_empty());
        });
}

// ---------------------------------------------------------------------------
// OAuth redirect URI host allowlist (A01) regression tests
// ---------------------------------------------------------------------------

#[test]
fn redirect_uri_rejects_unlisted_https_host_with_oauth_error() {
    let origins = parse_allowed_oauth_redirect_origins("https://rook.example.com");
    let err = validate_oauth_redirect_uri_with_origins(
        "https://evil.example/api/oauth/callback",
        &origins,
    )
    .expect_err("unlisted host must be rejected");
    assert!(
        matches!(err, ManageConnectionsError::OAuth(_)),
        "must be an OAuth error, got: {err}"
    );
    assert!(err.to_string().contains("origin is not allowed"));
}

#[test]
fn redirect_uri_accepts_allowlisted_https_host() {
    let origins = parse_allowed_oauth_redirect_origins("https://rook.example.com");
    validate_oauth_redirect_uri_with_origins(
        "https://rook.example.com/api/oauth/callback",
        &origins,
    )
    .expect("allowlisted dashboard host must pass");
}

#[test]
fn redirect_uri_rejects_unlisted_port_on_allowlisted_host() {
    let origins = parse_allowed_oauth_redirect_origins("https://rook.example.com");
    let err = validate_oauth_redirect_uri_with_origins(
        "https://rook.example.com:8443/api/oauth/callback",
        &origins,
    )
    .expect_err("an unlisted port must not inherit the allowed host");
    assert!(matches!(err, ManageConnectionsError::OAuth(_)));
}

#[test]
fn redirect_uri_rejects_wrong_scheme_for_allowlisted_host() {
    let origins = parse_allowed_oauth_redirect_origins("https://rook.example.com");
    let err = validate_oauth_redirect_uri_with_origins(
        "http://rook.example.com/api/oauth/callback",
        &origins,
    )
    .expect_err("non-loopback HTTP must not inherit an HTTPS allowlist entry");
    assert!(matches!(err, ManageConnectionsError::OAuth(_)));
}

#[test]
fn redirect_uri_accepts_loopback_http_for_dev() {
    let origins = parse_allowed_oauth_redirect_origins("https://rook.example.com");
    validate_oauth_redirect_uri_with_origins("http://localhost:3000/api/oauth/callback", &origins)
        .expect("loopback HTTP must keep working for dev");
    validate_oauth_redirect_uri_with_origins("http://127.0.0.1:4747/api/oauth/callback", &origins)
        .expect("loopback HTTP must keep working for dev");
}

#[test]
fn redirect_uri_wildcard_origin_does_not_authorize_arbitrary_host() {
    let origins = parse_allowed_oauth_redirect_origins("*");
    let result = validate_oauth_redirect_uri_with_origins(
        "https://evil.example/api/oauth/callback",
        &origins,
    );
    let err = result.expect_err("wildcard must not authorize arbitrary hosts");
    assert!(matches!(err, ManageConnectionsError::OAuth(_)));
}

#[test]
fn ollama_url_validation_requires_safe_or_granted_destinations() {
    let provider = rook_core::descriptor_by_id("ollama").unwrap();
    for url in [
        "bad url",
        "http://[broken",
        "file:///tmp/socket",
        "http://10.0.0.1:11434",
        "http://169.254.169.254",
        "http://user:pass@localhost:11434",
    ] {
        assert!(
            validate_provider_config(
                provider,
                &connection_config(url),
                &rook_core::EndpointPolicy::default(),
                true
            )
            .is_err(),
            "{url}"
        );
    }
    for url in ["http://localhost:11434", "https://127.0.0.1:11434"] {
        assert!(
            validate_provider_config(
                provider,
                &connection_config(url),
                &rook_core::EndpointPolicy::default(),
                true
            )
            .is_ok(),
            "{url}"
        );
    }
    let policy = rook_core::EndpointPolicy {
        allowed_origins: vec!["http://10.0.0.1:11434".into()],
    };
    assert!(validate_provider_config(
        provider,
        &connection_config("http://10.0.0.1:11434"),
        &policy,
        true
    )
    .is_ok());
}
