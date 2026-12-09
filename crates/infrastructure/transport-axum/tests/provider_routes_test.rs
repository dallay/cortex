use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Method, Request, StatusCode},
    Router,
};
use chrono::{DateTime, Utc};
use cortex_test_support::FakeApiKeyRepository;
use encryption_inmemory::Argon2idHasher;
use http_body_util::BodyExt;
use rook_core::{
    ConnectionId, CredentialEncryptionError, KeyManager, ProviderConnection, ProviderPort,
    ProviderRepositoryPort, RepositoryError,
};
use rook_usecases::{
    manage_connections::{ManageConnectionsError, ProviderBuilderPort},
    ManageConnections, ProviderBuildInput,
};
use serde_json::{json, Value};
use tower::ServiceExt;

#[tokio::test]
async fn test_parse_connection_id_through_routes() {
    let server = server(true, None);
    let valid_id = ConnectionId::new();
    let (status, body) = send_request(
        &server,
        Method::GET,
        &format!("/api/providers/{valid_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"code": "NOT_FOUND", "error": "connection not found"})
    );

    let (status, body) =
        send_request(&server, Method::GET, "/api/providers/invalid-id-xyz", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"code": "VALIDATION_ERROR", "error": "invalid connection id"})
    );
}

#[tokio::test]
async fn test_map_error_through_routes() {
    let server = server(true, None);
    let mut request = create_request();
    request["name"] = json!("");
    let (status, body) = send_request(&server, Method::POST, "/api/providers", Some(request)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_ERROR");

    for (error, status, code) in [
        (
            RepositoryError::NotFound(ConnectionId::new()),
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        ),
        (
            RepositoryError::DuplicateConnection("conn".to_string()),
            StatusCode::CONFLICT,
            "CONFLICT",
        ),
    ] {
        let server = self::server(true, Some(error));
        let (actual_status, body) =
            send_request(&server, Method::GET, "/api/providers", None).await;
        assert_eq!(actual_status, status);
        assert_eq!(body["code"], code);
    }

    // The builder failure travels through ManageConnections and the HTTP error mapper.
    let (status, body) = send_request(
        &server,
        Method::POST,
        "/api/providers/test-credentials",
        Some(create_request()),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body,
        json!({"code": "INTERNAL_ERROR", "error": "internal server error"})
    );
}

#[tokio::test]
async fn test_manage_connections_missing_through_routes() {
    let server = server(false, None);
    let (status, body) = send_request(&server, Method::GET, "/api/providers", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body, json!({"code": "NOT_FOUND", "error": "not found"}));
}

#[tokio::test]
async fn create_azure_api_key_connection_passes_through_http_validation() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let server = server_with_repo(repo.clone());
    let mut request = create_request();
    request["providerKind"] = json!("azure-openai");
    request["providerRuntimeId"] = json!("azure-openai-primary");
    request["authType"] = json!("apikey");
    request["credentials"] = json!({"apiKey": "azure-test-key"});
    request["config"]["baseUrl"] = json!("https://example.openai.azure.com");
    request["config"]["defaultModel"] = json!("deployment-chat");

    let (status, response) =
        send_request(&server, Method::POST, "/api/providers", Some(request)).await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(response["providerKind"], "azure-openai");
    assert_eq!(response["authType"], "apiKey");
    assert_eq!(
        response["config"]["baseUrl"],
        "https://example.openai.azure.com"
    );
    assert_eq!(response["config"]["defaultModel"], "deployment-chat");
    let stored = repo.snapshot();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].provider.id, "azure-openai");
    assert_eq!(stored[0].auth_type, rook_core::AuthType::ApiKey);
    assert!(matches!(
        &stored[0].credentials,
        rook_core::Credentials::ApiKey { .. }
    ));
}

#[tokio::test]
async fn set_provider_kind_active_toggles_only_matching_kind() {
    let openai_a = sample_connection("openai", "openai-a", true);
    let openai_b = sample_connection("openai", "openai-b", false);
    let anthropic = sample_connection("anthropic", "anthropic-a", true);
    let repo = Arc::new(InMemoryProviderRepo::new(vec![
        openai_a.clone(),
        openai_b.clone(),
        anthropic.clone(),
    ]));
    let server = server_with_repo(repo.clone());

    let (status, body) = send_request(
        &server,
        Method::PUT,
        "/api/providers/kind/openai/active",
        Some(json!({"isActive": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("response array");
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item["isActive"] == json!(false)));

    let stored = repo.snapshot();
    assert!(
        stored
            .iter()
            .find(|c| c.id == anthropic.id)
            .expect("anthropic connection")
            .is_active
    );
    assert!(stored
        .iter()
        .filter(|c| c.provider.id == "openai")
        .all(|c| !c.is_active));

    let (status, body) = send_request(
        &server,
        Method::PUT,
        "/api/providers/kind/openai/active",
        Some(json!({"isActive": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("response array");
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item["isActive"] == json!(true)));
}

#[tokio::test]
async fn set_provider_kind_active_rejects_unknown_kind() {
    let server = server(true, None);
    let (status, body) = send_request(
        &server,
        Method::PUT,
        "/api/providers/kind/not-a-provider/active",
        Some(json!({"isActive": false})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_ERROR");
}

#[test]
fn set_provider_kind_active_route_requires_management_auth() {
    assert_eq!(
        transport_axum::authz::classify_route(&Method::PUT, "/api/providers/kind/openai/active"),
        transport_axum::authz::AuthTier::Management
    );
}

#[tokio::test]
async fn provider_descriptors_expose_catalog_fields() {
    let server = server(true, None);
    let (status, descriptors) =
        send_request(&server, Method::GET, "/api/provider-descriptors", None).await;
    assert_eq!(status, StatusCode::OK);
    let openai = descriptors
        .as_array()
        .unwrap()
        .iter()
        .find(|descriptor| descriptor["id"] == "openai")
        .unwrap();
    assert_eq!(openai["label"], "OpenAI");
    assert_eq!(openai["protocol"], "openAiChat");
    assert_eq!(openai["authKinds"], json!(["apiKey"]));
    assert!(openai.get("capabilityCeiling").is_some());
    assert_eq!(openai["supportsOAuth"], false);
    assert_eq!(openai["iconKey"], "openai");

    let gemini = descriptors
        .as_array()
        .unwrap()
        .iter()
        .find(|descriptor| descriptor["id"] == "gemini")
        .unwrap();
    assert_eq!(gemini["label"], "Gemini");
    assert_eq!(gemini["authKinds"], json!(["apiKey", "oauth"]));
    assert_eq!(gemini["supportsOAuth"], true);
}

fn create_request() -> Value {
    json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-1",
        "authType": "apiKey",
        "name": "Test provider",
        "priority": 1,
        "isActive": true,
        "credentials": {"apiKey": "sk-test"},
        "config": {
            "maxConcurrent": 5,
            "quotaWindowThresholds": {"warning": 0.1, "error": 0.5},
            "defaultModel": null,
            "baseUrl": null
        }
    })
}

async fn send_request(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder().method(method).uri(uri);
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&body).unwrap();
    (status, body)
}

fn server(enabled: bool, list_error: Option<RepositoryError>) -> Router {
    let user_repo: Arc<dyn rook_core::UserRepositoryPort> = Arc::new(DummyUserRepo);
    let hasher: Arc<dyn rook_core::PasswordHasher> = Arc::new(Argon2idHasher::new());
    let mut usecases = transport_axum::bootstrap_helpers::make_test_bootstrap_usecases(
        user_repo.clone(),
        hasher.clone(),
        Arc::new(FakeApiKeyRepository::default()),
        rook_usecases::BootstrapStatus::new(user_repo.clone()),
        rook_usecases::SetAdminPassword::new(user_repo, hasher),
        None,
    );
    if enabled {
        let registry = usecases.fallback_router.clone();
        Arc::get_mut(&mut usecases).unwrap().manage_connections = Some(ManageConnections::new(
            Arc::new(StubProviderRepo { list_error }),
            registry,
            Arc::new(StubKeyManager),
            Arc::new(FailingProviderBuilder),
        ));
    }
    transport_axum::provider_routes::router(usecases)
}

fn server_with_repo(repo: Arc<dyn ProviderRepositoryPort>) -> Router {
    let user_repo: Arc<dyn rook_core::UserRepositoryPort> = Arc::new(DummyUserRepo);
    let hasher: Arc<dyn rook_core::PasswordHasher> = Arc::new(Argon2idHasher::new());
    let mut usecases = transport_axum::bootstrap_helpers::make_test_bootstrap_usecases(
        user_repo.clone(),
        hasher.clone(),
        Arc::new(FakeApiKeyRepository::default()),
        rook_usecases::BootstrapStatus::new(user_repo.clone()),
        rook_usecases::SetAdminPassword::new(user_repo, hasher),
        None,
    );
    let registry = usecases.fallback_router.clone();
    Arc::get_mut(&mut usecases).unwrap().manage_connections = Some(ManageConnections::new(
        repo,
        registry,
        Arc::new(StubKeyManager),
        Arc::new(OkProviderBuilder),
    ));
    transport_axum::provider_routes::router(usecases)
}

fn sample_connection(kind: &str, runtime_id: &str, is_active: bool) -> ProviderConnection {
    ProviderConnection {
        id: ConnectionId::new(),
        provider: rook_core::descriptor_for(kind).expect("known provider kind"),
        provider_runtime_id: shared_kernel::ProviderId::new(runtime_id),
        name: format!("{kind}-{runtime_id}"),
        priority: 1,
        is_active,
        auth_type: rook_core::AuthType::ApiKey,
        credentials: rook_core::Credentials::ApiKey {
            api_key: rook_core::EncryptedBlob("sk-test".to_string()),
        },
        config: rook_core::ConnectionConfig {
            max_concurrent: 5,
            quota_window_thresholds: rook_core::QuotaWindowThresholds {
                warning: 0.7,
                error: 0.9,
            },
            default_model: None,
            base_url: None,
            supported_models: Vec::new(),
            api_format: None,
        },
        adapter_revision: 1,
        test_status: rook_core::TestStatus::NeverTested,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    }
}

struct InMemoryProviderRepo {
    connections: Mutex<Vec<ProviderConnection>>,
}

impl InMemoryProviderRepo {
    fn new(connections: Vec<ProviderConnection>) -> Self {
        Self {
            connections: Mutex::new(connections),
        }
    }

    fn snapshot(&self) -> Vec<ProviderConnection> {
        self.connections.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProviderRepositoryPort for InMemoryProviderRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(self.connections.lock().unwrap().clone())
    }
    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(self
            .connections
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.id == *id)
            .cloned())
    }
    async fn create(&self, conn: &ProviderConnection) -> Result<(), RepositoryError> {
        self.connections.lock().unwrap().push(conn.clone());
        Ok(())
    }
    async fn update(
        &self,
        conn: &ProviderConnection,
        expected_updated_at: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        let mut guard = self.connections.lock().unwrap();
        let Some(existing) = guard.iter_mut().find(|c| c.id == conn.id) else {
            return Err(RepositoryError::NotFound(conn.id));
        };
        if existing.updated_at != expected_updated_at {
            return Err(RepositoryError::StaleUpdate);
        }
        *existing = conn.clone();
        Ok(())
    }
    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
        self.connections.lock().unwrap().retain(|c| c.id != *id);
        Ok(())
    }
}

struct OkProviderBuilder;

#[async_trait]
impl ProviderBuilderPort for OkProviderBuilder {
    async fn build(
        &self,
        input: ProviderBuildInput,
    ) -> Result<Arc<dyn ProviderPort>, ManageConnectionsError> {
        Ok(Arc::new(StubProvider(input.provider_runtime_id)))
    }
}

struct StubProvider(shared_kernel::ProviderId);

#[async_trait]
impl ProviderPort for StubProvider {
    fn id(&self) -> &shared_kernel::ProviderId {
        &self.0
    }
    fn supported_models(&self) -> &[rook_core::ModelId] {
        &[]
    }
    fn api_format(&self) -> rook_core::ApiFormat {
        rook_core::ApiFormat::OpenAI
    }
    fn is_available(&self) -> bool {
        true
    }
    async fn health_check(&self) -> rook_core::HealthStatus {
        rook_core::HealthStatus::Healthy {
            provider: self.0.clone(),
            latency_ms: 1,
        }
    }
    async fn complete(
        &self,
        _: &rook_core::CompletionRequest,
    ) -> shared_kernel::CortexResult<rook_core::CompletionResponse> {
        unreachable!("complete not used in provider_routes_test")
    }
    async fn stream(
        &self,
        _: &rook_core::CompletionRequest,
    ) -> shared_kernel::CortexResult<
        rook_core::BoxStream<'static, shared_kernel::CortexResult<rook_core::StreamChunk>>,
    > {
        unreachable!("stream not used in provider_routes_test")
    }
}

struct StubProviderRepo {
    list_error: Option<RepositoryError>,
}

#[async_trait]
impl ProviderRepositoryPort for StubProviderRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        match &self.list_error {
            Some(error) => Err(error.clone()),
            None => Ok(vec![]),
        }
    }
    async fn find(&self, _: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(None)
    }
    async fn create(&self, _: &ProviderConnection) -> Result<(), RepositoryError> {
        Ok(())
    }
    async fn update(
        &self,
        _: &ProviderConnection,
        _: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        unreachable!("update not used by these route tests")
    }
    async fn delete(&self, _: &ConnectionId) -> Result<(), RepositoryError> {
        unreachable!("delete not used by these route tests")
    }
}

struct StubKeyManager;

impl KeyManager for StubKeyManager {
    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(plaintext.to_string())
    }
    fn decrypt(&self, ciphertext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(ciphertext.to_string())
    }
}

struct FailingProviderBuilder;

#[async_trait]
impl ProviderBuilderPort for FailingProviderBuilder {
    async fn build(
        &self,
        _: ProviderBuildInput,
    ) -> Result<Arc<dyn ProviderPort>, ManageConnectionsError> {
        Err(ManageConnectionsError::RegistryUpdateFailed(
            "failed".to_string(),
        ))
    }
}

struct DummyUserRepo;

#[async_trait]
impl rook_core::UserRepositoryPort for DummyUserRepo {
    async fn find_by_username(
        &self,
        _: &str,
    ) -> Result<Option<rook_core::User>, rook_core::UserRepositoryError> {
        Ok(None)
    }
    async fn find_by_id(
        &self,
        _: &rook_core::UserId,
    ) -> Result<Option<rook_core::User>, rook_core::UserRepositoryError> {
        Ok(None)
    }
    async fn has_any_user(&self) -> Result<bool, rook_core::UserRepositoryError> {
        Ok(false)
    }
    async fn create(
        &self,
        _: &rook_core::NewUser,
    ) -> Result<rook_core::User, rook_core::UserRepositoryError> {
        Err(rook_core::UserRepositoryError::DuplicateUsername)
    }
    async fn update_password_hash(
        &self,
        _: &rook_core::UserId,
        _: &rook_core::PasswordHash,
    ) -> Result<(), rook_core::UserRepositoryError> {
        Ok(())
    }
}
