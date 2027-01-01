//! Integration tests for provider CRUD, provider descriptors, OpenAI-compatible
//! declarations, and `/api/models` routes through `apps/rook`'s production
//! `build_application` (`laravel::Application`).
//!
//! Covers all unique assertions migrated from `transport-axum`'s `provider_routes_test.rs`,
//! `provider_routes.rs`, `provider_dto_test.rs`, `openai_compatible_contract.rs`, and
//! `api_models_dto.rs`.

#[path = "support/laravel_app.rs"]
mod laravel_app;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use laravel::axum::body::{to_bytes, Body};
use laravel::axum::http::{header::CONTENT_TYPE, Method, Request, StatusCode};
use rook_core::{
    ApiFormat, AuthType, ConnectionConfig, ConnectionId, CredentialEncryptionError, Credentials,
    EncryptedBlob, EndpointPolicy, HealthStatus, KeyManager, ModelId, ProviderConnection,
    ProviderPort, ProviderRepositoryPort, QuotaWindowThresholds, RepositoryError, TestStatus,
};
use rook_usecases::{
    manage_connections::{ManageConnectionsError, ProviderBuilderPort},
    ManageConnections, ProviderBuildInput,
};
use serde_json::{json, Value};
use shared_kernel::ProviderId;
use tower::ServiceExt;

struct InMemoryProviderRepo {
    connections: Mutex<Vec<ProviderConnection>>,
    list_error: Option<RepositoryError>,
}

impl InMemoryProviderRepo {
    fn new(connections: Vec<ProviderConnection>) -> Self {
        Self {
            connections: Mutex::new(connections),
            list_error: None,
        }
    }

    fn failing_list(error: RepositoryError) -> Self {
        Self {
            connections: Mutex::new(vec![]),
            list_error: Some(error),
        }
    }

    fn snapshot(&self) -> Vec<ProviderConnection> {
        self.connections.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProviderRepositoryPort for InMemoryProviderRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        if let Some(error) = &self.list_error {
            return Err(error.clone());
        }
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

struct StubKeyManager;

impl KeyManager for StubKeyManager {
    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(format!("enc:v1:{plaintext}"))
    }

    fn decrypt(&self, ciphertext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(ciphertext
            .strip_prefix("enc:v1:")
            .unwrap_or(ciphertext)
            .to_string())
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

struct StubProvider(ProviderId);

#[async_trait]
impl ProviderPort for StubProvider {
    fn id(&self) -> &ProviderId {
        &self.0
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
        HealthStatus::Healthy {
            provider: self.0.clone(),
            latency_ms: 42,
        }
    }
    async fn complete(
        &self,
        _: &rook_core::CompletionRequest,
    ) -> shared_kernel::CortexResult<rook_core::CompletionResponse> {
        unreachable!("complete not used in provider_routes tests")
    }
    async fn stream(
        &self,
        _: &rook_core::CompletionRequest,
    ) -> shared_kernel::CortexResult<
        rook_core::BoxStream<'static, shared_kernel::CortexResult<rook_core::StreamChunk>>,
    > {
        unreachable!("stream not used in provider_routes tests")
    }
}

fn sample_connection(kind: &str, runtime_id: &str, is_active: bool) -> ProviderConnection {
    let now = Utc::now();
    ProviderConnection {
        id: ConnectionId::new(),
        provider: rook_core::descriptor_for(kind).expect("known provider kind"),
        provider_runtime_id: ProviderId::new(runtime_id),
        name: format!("{kind}-{runtime_id}"),
        priority: 1,
        is_active,
        auth_type: AuthType::ApiKey,
        credentials: Credentials::ApiKey {
            api_key: EncryptedBlob("enc:v1:secret-material".to_string()),
        },
        config: ConnectionConfig {
            max_concurrent: 5,
            quota_window_thresholds: QuotaWindowThresholds {
                warning: 0.7,
                error: 0.9,
            },
            default_model: None,
            base_url: None,
            supported_models: Vec::new(),
            api_format: None,
        },
        adapter_revision: 1,
        test_status: TestStatus::NeverTested,
        created_at: now,
        updated_at: now,
    }
}

fn create_request() -> Value {
    json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-1",
        "authType": "apiKey",
        "name": "Test provider",
        "priority": 1,
        "isActive": true,
        "credentials": {"apiKey": "synthetic-key"},
        "config": {
            "maxConcurrent": 5,
            "quotaWindowThresholds": {"warning": 0.1, "error": 0.5},
            "defaultModel": null,
            "baseUrl": null
        }
    })
}

async fn setup_app(
    repo: Arc<InMemoryProviderRepo>,
    failing_builder: bool,
) -> (laravel_app::TestApp, laravel_app::AdminSession) {
    let repo_port: Arc<dyn ProviderRepositoryPort> = repo;
    let app = laravel_app::build_test_app_with_customizer(move |container| {
        let usecases = Arc::get_mut(&mut container.usecases).expect("unique usecases");
        let registry = usecases.fallback_router.clone();
        let builder: Arc<dyn ProviderBuilderPort> = if failing_builder {
            Arc::new(FailingProviderBuilder)
        } else {
            Arc::new(OkProviderBuilder)
        };
        usecases.manage_connections = Some(ManageConnections::new(
            repo_port,
            registry,
            Arc::new(StubKeyManager),
            builder,
        ));
    })
    .await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    (app, session)
}

async fn send_json(
    router: &laravel::axum::Router,
    session: Option<&laravel_app::AdminSession>,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(session) = session {
        builder = laravel_app::with_admin_auth(builder, session);
    }
    let request = match body {
        Some(body) => builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let value: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }))
    };
    (status, value)
}

#[tokio::test]
async fn parse_connection_id_and_missing_connection_through_routes() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo, true).await;

    let valid_id = ConnectionId::new();
    let (status, body) = send_json(
        &app.router,
        Some(&session),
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

    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::GET,
        "/api/providers/invalid-id-xyz",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"code": "VALIDATION_ERROR", "error": "invalid connection id"})
    );
}

#[tokio::test]
async fn map_error_through_provider_routes() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo, true).await;

    let mut request = create_request();
    request["name"] = json!("");
    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::POST,
        "/api/providers",
        Some(request),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_ERROR");

    for (error, expected_status, expected_code) in [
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
        let failing_repo = Arc::new(InMemoryProviderRepo::failing_list(error));
        let (app, session) = setup_app(failing_repo, true).await;
        let (status, body) = send_json(
            &app.router,
            Some(&session),
            Method::GET,
            "/api/providers",
            None,
        )
        .await;
        assert_eq!(status, expected_status);
        assert_eq!(body["code"], expected_code);
    }

    let (status, body) = send_json(
        &app.router,
        Some(&session),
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
async fn manage_connections_disabled_returns_not_found() {
    let app = laravel_app::build_test_app_with_customizer(|container| {
        Arc::get_mut(&mut container.usecases)
            .expect("unique usecases")
            .manage_connections = None;
    })
    .await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    let (status, _) = send_json(
        &app.router,
        Some(&session),
        Method::GET,
        "/api/providers",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn create_azure_api_key_connection_and_never_leak_encrypted_credentials() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo.clone(), false).await;

    let mut request = create_request();
    request["providerKind"] = json!("azure-openai");
    request["providerRuntimeId"] = json!("azure-openai-primary");
    request["authType"] = json!("apikey");
    request["credentials"] = json!({"apiKey": "azure-synthetic-secret"});
    request["config"]["baseUrl"] = json!("https://example.openai.azure.com");
    request["config"]["defaultModel"] = json!("deployment-chat");

    let (status, response) = send_json(
        &app.router,
        Some(&session),
        Method::POST,
        "/api/providers",
        Some(request),
    )
    .await;

    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(response["providerKind"], "azure-openai");
    assert_eq!(response["authType"], "apiKey");
    assert_eq!(response["credentials"], json!({}));
    assert!(!response.to_string().contains("azure-synthetic-secret"));
    assert_eq!(
        response["config"]["baseUrl"],
        "https://example.openai.azure.com"
    );
    assert_eq!(response["config"]["defaultModel"], "deployment-chat");

    let stored = repo.snapshot();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].provider.id, "azure-openai");
    assert_eq!(stored[0].auth_type, AuthType::ApiKey);
    assert!(matches!(&stored[0].credentials, Credentials::ApiKey { .. }));
}

#[tokio::test]
async fn set_provider_kind_active_toggles_only_matching_kind_and_requires_auth() {
    let openai_a = sample_connection("openai", "openai-a", true);
    let openai_b = sample_connection("openai", "openai-b", false);
    let anthropic = sample_connection("anthropic", "anthropic-a", true);
    let repo = Arc::new(InMemoryProviderRepo::new(vec![
        openai_a.clone(),
        openai_b.clone(),
        anthropic.clone(),
    ]));
    let (app, session) = setup_app(repo.clone(), false).await;

    // Requires management auth
    let (unauth_status, _) = send_json(
        &app.router,
        None,
        Method::PUT,
        "/api/providers/kind/openai/active",
        Some(json!({"isActive": false})),
    )
    .await;
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    let (status, body) = send_json(
        &app.router,
        Some(&session),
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

    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::PUT,
        "/api/providers/kind/openai/active",
        Some(json!({"isActive": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let items = body.as_array().expect("response array");
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item["isActive"] == json!(true)));

    // Unknown kind rejected
    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::PUT,
        "/api/providers/kind/not-a-provider/active",
        Some(json!({"isActive": false})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_ERROR");
}

#[tokio::test]
async fn provider_descriptors_expose_catalog_fields() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo, false).await;

    let (status, descriptors) = send_json(
        &app.router,
        Some(&session),
        Method::GET,
        "/api/provider-descriptors",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let openai = descriptors
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["id"] == "openai")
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
        .find(|d| d["id"] == "gemini")
        .unwrap();
    assert_eq!(gemini["label"], "Gemini");
    assert_eq!(gemini["authKinds"], json!(["apiKey", "oauth"]));
    assert_eq!(gemini["supportsOAuth"], true);
}

#[tokio::test]
async fn openai_compatible_declarations_validation_and_unknown_policy_fields() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo.clone(), false).await;

    // Create preserves physical models and explicit apiFormat
    let compatible_req = json!({
        "providerKind": "openai-compatible",
        "providerRuntimeId": "compatible-runtime",
        "name": "compatible",
        "priority": 5,
        "isActive": false,
        "authType": "apiKey",
        "credentials": { "apiKey": "synthetic-secret" },
        "config": {
            "maxConcurrent": 3,
            "quotaWindowThresholds": { "warning": 0.7, "error": 0.9 },
            "baseUrl": "https://upstream.example/v1",
            "defaultModel": null,
            "supportedModels": ["vendor/model:latest", "model-雪"],
            "apiFormat": "openai"
        }
    });
    let (status, created) = send_json(
        &app.router,
        Some(&session),
        Method::POST,
        "/api/providers",
        Some(compatible_req.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body={created}");
    assert_eq!(created["providerKind"], "openai-compatible");
    assert_eq!(
        created["config"]["supportedModels"],
        json!(["vendor/model:latest", "model-雪"])
    );
    assert_eq!(created["config"]["apiFormat"], "openai");
    assert_eq!(created["credentials"], json!({}));
    assert!(!created.to_string().contains("synthetic-secret"));

    // Invalid apiFormat rejected
    for invalid_format in ["OPENAI", "OpenAI", "responses"] {
        let mut bad = compatible_req.clone();
        bad["config"]["apiFormat"] = json!(invalid_format);
        let (status, body) = send_json(
            &app.router,
            Some(&session),
            Method::POST,
            "/api/providers",
            Some(bad),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "format={invalid_format}");
        assert_eq!(body["code"], "VALIDATION_ERROR");
    }

    // Clients cannot supply endpointPolicy / allowedOrigins / grants
    for forbidden_field in ["endpointPolicy", "allowedOrigins", "grants"] {
        let mut bad = compatible_req.clone();
        bad["config"][forbidden_field] = json!(["https://attacker.example"]);
        let (status, body) = send_json(
            &app.router,
            Some(&session),
            Method::POST,
            "/api/providers",
            Some(bad),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "forbidden field={forbidden_field}"
        );
        assert_eq!(body["code"], "VALIDATION_ERROR");
    }

    // Mixed API key + OAuth credentials rejected
    let mut mixed = compatible_req.clone();
    mixed["credentials"] = json!({
        "apiKey": "synthetic-key",
        "email": "test@example.com",
        "accessToken": "access",
        "refreshToken": "refresh",
        "expiresAt": 1772150400,
        "scope": "cloud-platform",
        "idToken": "id",
        "projectId": "project"
    });
    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::POST,
        "/api/providers",
        Some(mixed),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_ERROR");
}

#[tokio::test]
async fn oauth_connection_response_exposes_canonical_auth_type_and_redacts_secrets() {
    let mut oauth_conn = sample_connection("azure-openai", "azure-oauth-1", true);
    oauth_conn.auth_type = AuthType::OAuth;
    oauth_conn.credentials = Credentials::OAuth {
        email: EncryptedBlob("encrypted-email".to_string()),
        access_token: EncryptedBlob("access-secret".to_string()),
        refresh_token: EncryptedBlob("refresh-secret".to_string()),
        expires_at: Utc::now().timestamp() + 3600,
        scope: EncryptedBlob("encrypted-scope".to_string()),
        id_token: EncryptedBlob("id-token-secret".to_string()),
        project_id: EncryptedBlob("encrypted-project".to_string()),
        oauth_client_id: "safe-client-id".to_string(),
        oauth_client_secret: Some(EncryptedBlob("client-secret-value".to_string())),
        oauth_tenant_id: Some("tenant-guid".to_string()),
    };
    let conn_id = oauth_conn.id;
    let repo = Arc::new(InMemoryProviderRepo::new(vec![oauth_conn]));
    let (app, session) = setup_app(repo, false).await;

    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::GET,
        &format!("/api/providers/{conn_id}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["authType"], "oauth");
    assert_eq!(body["oauthStatus"], "connected");
    assert_eq!(body["oauthClientId"], "safe-client-id");
    assert_eq!(body["credentials"], json!({}));
    let serialized = body.to_string();
    for (field, marker) in [
        ("access_token", "access-secret"),
        ("refresh_token", "refresh-secret"),
        ("id_token", "id-token-secret"),
        ("oauth_client_secret", "client-secret-value"),
    ] {
        assert!(
            !serialized.contains(marker),
            "credential field '{field}' leaked in provider response"
        );
    }
}

#[tokio::test]
async fn update_provider_stale_timestamp_returns_409_and_unknown_kind_returns_400() {
    let conn = sample_connection("openai", "openai-upd", true);
    let conn_id = conn.id;
    let repo = Arc::new(InMemoryProviderRepo::new(vec![conn]));
    let (app, session) = setup_app(repo, false).await;

    // Unknown providerKind rejected
    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::PUT,
        &format!("/api/providers/{conn_id}"),
        Some(json!({
            "expectedUpdatedAt": Utc::now().to_rfc3339(),
            "providerKind": "unknown-provider"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "VALIDATION_ERROR");

    // Stale expectedUpdatedAt returns 409 CONFLICT
    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::PUT,
        &format!("/api/providers/{conn_id}"),
        Some(json!({
            "expectedUpdatedAt": "2020-01-01T00:00:00Z",
            "name": "Renamed"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "CONFLICT");
}

#[tokio::test]
async fn ollama_config_preserves_local_base_url_and_endpoint_policy_blocks_metadata() {
    let local_policy = EndpointPolicy {
        allowed_origins: vec!["http://localhost:11434".to_string()],
    };
    let local_url = reqwest::Url::parse("http://localhost:11434/api/chat").unwrap();
    assert_eq!(local_policy.validate_url(&local_url), Ok(()));
    let metadata_url = reqwest::Url::parse("http://169.254.169.254/latest/meta-data/").unwrap();
    assert!(local_policy.validate_url(&metadata_url).is_err());

    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo, false).await;

    let (status, created) = send_json(
        &app.router,
        Some(&session),
        Method::POST,
        "/api/providers",
        Some(json!({
            "providerKind": "ollama",
            "providerRuntimeId": "ollama",
            "authType": "apiKey",
            "name": "local",
            "priority": 1,
            "isActive": true,
            "credentials": {"apiKey": "local-placeholder"},
            "config": {
                "baseUrl": "http://localhost:11434",
                "defaultModel": null,
                "maxConcurrent": 1,
                "quotaWindowThresholds": {"warning": 0.7, "error": 0.9}
            }
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "body={created}");
    assert_eq!(created["config"]["baseUrl"], "http://localhost:11434");
}

#[tokio::test]
async fn api_models_returns_connection_specific_compatible_models_and_omits_inactive_or_undeclared()
{
    let mut first = sample_connection("openai-compatible", "compat-1", true);
    first.id = ConnectionId::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
    first.name = "Compat First".to_string();
    first.config.supported_models = vec![ModelId::new("only-first"), ModelId::new("shared")];

    let mut second = sample_connection("openai-compatible", "compat-2", true);
    second.id = ConnectionId::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
    second.name = "Compat Second".to_string();
    second.config.supported_models = vec![ModelId::new("only-second"), ModelId::new("shared")];

    let mut inactive = sample_connection("openai-compatible", "compat-inactive", false);
    inactive.config.supported_models = vec![ModelId::new("hidden")];

    let mut undeclared = sample_connection("openai-compatible", "compat-empty", true);
    undeclared.config.default_model = Some(ModelId::new("must-not-be-used-as-a-declaration"));

    let repo = Arc::new(InMemoryProviderRepo::new(vec![
        second, first, inactive, undeclared,
    ]));
    let (app, session) = setup_app(repo, false).await;

    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::GET,
        "/api/models",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({
            "models": [
                {
                    "providerId": "00000000-0000-0000-0000-000000000001",
                    "providerName": "Compat First",
                    "providerKind": "openai-compatible",
                    "models": ["only-first", "shared"]
                },
                {
                    "providerId": "00000000-0000-0000-0000-000000000002",
                    "providerName": "Compat Second",
                    "providerKind": "openai-compatible",
                    "models": ["only-second", "shared"]
                }
            ]
        })
    );
}

#[tokio::test]
async fn api_models_returns_empty_array_when_no_active_connections() {
    let repo = Arc::new(InMemoryProviderRepo::new(vec![]));
    let (app, session) = setup_app(repo, false).await;

    let (status, body) = send_json(
        &app.router,
        Some(&session),
        Method::GET,
        "/api/models",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({ "models": [] }));
}
