#[path = "support/laravel_fixture.rs"]
mod fixture;

use fixture::build_fixture_container;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use reqwest::{RequestBuilder, StatusCode};
use rook::{config::RookConfig, di::RookContainer, server};
use rook_core::{
    codex_accounts::{
        CodexAccountError, CodexAccounts, CodexAccountsPort, CodexAttempt, CodexCallback,
        CodexLogin, CodexLoginStatus,
    },
    AuthType, CredentialEncryptionError, Credentials, EncryptedBlob, KeyManager,
    ProviderConnection, ProviderPort, ProviderRegistryPort, ProviderRepositoryPort, RegistryError,
    RepositoryError, TestStatus,
};
use rook_usecases::manage_connections::{
    ManageConnections, ManageConnectionsError, OAuthEndpointOverrides, ProviderBuildInput,
    ProviderBuilderPort,
};
use serde_json::{json, Value};
use shared_kernel::{ConnectionId, ProviderId};
use tokio::task::JoinHandle;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

#[derive(Default)]
struct FakeCodexAccounts {
    attempt: Mutex<Option<String>>,
}

#[async_trait]
impl CodexAccountsPort for FakeCodexAccounts {
    async fn list(&self) -> Result<CodexAccounts, CodexAccountError> {
        let attempt = self
            .attempt
            .lock()
            .expect("attempt lock is available")
            .as_ref()
            .map(|id| CodexAttempt {
                id: id.clone(),
                status: CodexLoginStatus::Pending,
            });
        Ok(CodexAccounts {
            enabled: true,
            accounts: Vec::new(),
            attempt,
        })
    }

    async fn start(&self) -> Result<CodexLogin, CodexAccountError> {
        let mut attempt = self.attempt.lock().expect("attempt lock is available");
        if attempt.is_some() {
            return Err(CodexAccountError::Busy);
        }
        let id = "attempt-s05".to_owned();
        *attempt = Some(id.clone());
        Ok(CodexLogin {
            id,
            auth_url: "https://auth.openai.com/oauth/authorize?code_challenge=synthetic&code_challenge_method=S256&state=synthetic-state".to_owned(),
        })
    }

    async fn reauthenticate(&self, id: &str) -> Result<CodexLogin, CodexAccountError> {
        if id != "account-s05" {
            return Err(CodexAccountError::NotFound);
        }
        let mut attempt = self.attempt.lock().expect("attempt lock is available");
        if attempt.is_some() {
            return Err(CodexAccountError::Busy);
        }
        let id = "reauth-account-s05".to_owned();
        *attempt = Some(id.clone());
        Ok(CodexLogin {
            id,
            auth_url: "https://auth.openai.com/oauth/authorize?code_challenge=synthetic&code_challenge_method=S256&state=synthetic-reauth-state".to_owned(),
        })
    }

    async fn callback(&self, _: &str, _: CodexCallback) -> Result<(), CodexAccountError> {
        Ok(())
    }

    async fn cancel(&self, id: &str) -> Result<(), CodexAccountError> {
        let mut attempt = self.attempt.lock().expect("attempt lock is available");
        if attempt.as_deref() != Some(id) {
            return Err(CodexAccountError::NotFound);
        }
        *attempt = None;
        Ok(())
    }

    async fn disconnect(&self, id: &str) -> Result<(), CodexAccountError> {
        if id == "account-s05" {
            Ok(())
        } else {
            Err(CodexAccountError::NotFound)
        }
    }

    async fn shutdown(&self) {}
}

#[derive(Default)]
struct FakeOAuthRepository {
    connections: Mutex<std::collections::HashMap<ConnectionId, ProviderConnection>>,
}

#[async_trait]
impl ProviderRepositoryPort for FakeOAuthRepository {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(self
            .connections
            .lock()
            .expect("connection lock is available")
            .values()
            .cloned()
            .collect())
    }

    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(self
            .connections
            .lock()
            .expect("connection lock is available")
            .get(id)
            .cloned())
    }

    async fn create(&self, connection: &ProviderConnection) -> Result<(), RepositoryError> {
        self.connections
            .lock()
            .expect("connection lock is available")
            .insert(connection.id, connection.clone());
        Ok(())
    }

    async fn update(
        &self,
        connection: &ProviderConnection,
        _: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        self.connections
            .lock()
            .expect("connection lock is available")
            .insert(connection.id, connection.clone());
        Ok(())
    }

    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
        self.connections
            .lock()
            .expect("connection lock is available")
            .remove(id);
        Ok(())
    }
}

#[derive(Default)]
struct EmptyOAuthRegistry;

impl ProviderRegistryPort for EmptyOAuthRegistry {
    fn providers(&self) -> Vec<ProviderId> {
        Vec::new()
    }

    fn get(&self, _: &ProviderId) -> Option<Arc<dyn ProviderPort>> {
        None
    }

    fn replace_all(&self, _: Vec<Arc<dyn ProviderPort>>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn upsert(&self, _: Arc<dyn ProviderPort>) -> Result<(), RegistryError> {
        Ok(())
    }

    fn remove(&self, _: &ProviderId) -> Result<(), RegistryError> {
        Ok(())
    }
}

struct TestOAuthKeyManager;

impl KeyManager for TestOAuthKeyManager {
    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(format!("test-encrypted:{plaintext}"))
    }

    fn decrypt(&self, ciphertext: &str) -> Result<String, CredentialEncryptionError> {
        ciphertext
            .strip_prefix("test-encrypted:")
            .map(str::to_owned)
            .ok_or_else(|| CredentialEncryptionError::Decrypt("invalid test blob".into()))
    }
}

struct InactiveOAuthProviderBuilder;

#[async_trait]
impl ProviderBuilderPort for InactiveOAuthProviderBuilder {
    async fn build(
        &self,
        _: ProviderBuildInput,
    ) -> Result<Arc<dyn ProviderPort>, ManageConnectionsError> {
        Err(ManageConnectionsError::RegistryUpdateFailed(
            "inactive OAuth connection must not build a provider".to_owned(),
        ))
    }
}

async fn start_server(
    application: laravel::Application,
) -> (String, JoinHandle<Result<(), std::io::Error>>) {
    application.boot().await.expect("Laravel application boots");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener binds");
    let address: SocketAddr = listener.local_addr().expect("listener address");
    let service = application
        .into_router()
        .into_make_service_with_connect_info::<SocketAddr>();
    let server = tokio::spawn(async move { laravel::axum::serve(listener, service).await });
    (format!("http://{address}"), server)
}

fn test_config(database_path: &std::path::Path) -> RookConfig {
    toml::from_str(&format!(
        r#"
[server]
host = "127.0.0.1"
port = 0
[routing]
strategy = "priority"
[cache]
enabled = false
ttl_secs = 60
[provider_crud]
enabled = true
[rate_limiting]
enabled = false
[database]
db_path = {:?}
"#,
        database_path.display().to_string()
    ))
    .expect("test config parses")
}

fn with_session(request: RequestBuilder, token: &str, csrf_token: &str) -> RequestBuilder {
    request
        .header(
            "cookie",
            format!("auth_token={token}; csrf_token={csrf_token}"),
        )
        .header("x-csrf-token", csrf_token)
}

async fn authenticate(container: &RookContainer) -> (String, String) {
    let password = format!("Fixture-9!{}", uuid::Uuid::new_v4());
    container
        .usecases
        .set_admin_password
        .execute(rook_usecases::SetAdminPasswordInput {
            new_password: password.clone(),
        })
        .await
        .expect("admin password is set");
    let session = container
        .usecases
        .login
        .execute(rook_usecases::LoginInput {
            username: "admin".to_owned(),
            password,
        })
        .await
        .expect("admin session is created");
    let csrf_token = container
        .laravel_csrf_guard
        .generate_token_for(Some(&session.token))
        .expect("CSRF token is generated");
    (session.token, csrf_token)
}

#[tokio::test]
async fn laravel_oauth_routes_preserve_state_pkce_and_admin_boundaries() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = reqwest::Client::new();
    let authorize_url = format!("{base_url}/api/oauth/gemini/authorize");
    let authorize_payload = json!({
        "flowType": "authorizationCode",
        "providerRuntimeId": "gemini-s05-test",
        "name": "S05 Gemini OAuth",
        "priority": 1,
        "isActive": false,
        "config": {
            "maxConcurrent": 4,
            "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
            "defaultModel": "gemini-2.0-flash",
            "baseUrl": null,
            "supportedModels": [],
            "apiFormat": "openai"
        },
        "clientId": "synthetic-s05-client-id",
        "clientSecret": "synthetic-s05-client-secret",
        "tenantId": null,
        "redirectUri": "http://localhost:3000/api/oauth/callback",
        "projectId": "synthetic-s05-project"
    });

    let unauthorized = client
        .post(&authorize_url)
        .header("host", "localhost")
        .json(&authorize_payload)
        .send()
        .await
        .expect("unauthorized OAuth request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let csrf_rejected = client
        .post(&authorize_url)
        .header("host", "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&authorize_payload)
        .send()
        .await
        .expect("OAuth request without CSRF reaches Laravel");
    assert_eq!(csrf_rejected.status(), StatusCode::FORBIDDEN);

    let refresh_without_session = client
        .post(format!("{base_url}/api/oauth/gemini/refresh"))
        .header("host", "localhost")
        .json(&json!({"connectionId": "00000000-0000-0000-0000-000000000001"}))
        .send()
        .await
        .expect("unauthorized OAuth refresh reaches Laravel");
    assert_eq!(refresh_without_session.status(), StatusCode::UNAUTHORIZED);

    let refresh_without_csrf = client
        .post(format!("{base_url}/api/oauth/gemini/refresh"))
        .header("host", "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({"connectionId": "00000000-0000-0000-0000-000000000001"}))
        .send()
        .await
        .expect("OAuth refresh without CSRF reaches Laravel");
    assert_eq!(refresh_without_csrf.status(), StatusCode::FORBIDDEN);

    let disconnect_without_csrf = client
        .delete(format!("{base_url}/api/oauth/gemini"))
        .header("host", "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({"connectionId": "00000000-0000-0000-0000-000000000001"}))
        .send()
        .await
        .expect("OAuth disconnect without CSRF reaches Laravel");
    assert_eq!(disconnect_without_csrf.status(), StatusCode::FORBIDDEN);

    let started = with_session(
        client.post(&authorize_url).header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&authorize_payload)
    .send()
    .await
    .expect("OAuth flow starts through Laravel");
    assert_eq!(started.status(), StatusCode::OK);
    assert_eq!(started.headers()["cache-control"], "no-store");
    let started: Value = started.json().await.expect("OAuth start is JSON");
    assert!(!started.to_string().contains("synthetic-s05-client-secret"));
    let flow_id = started["flowId"].as_str().expect("flow ID exists");
    let authorization_url = url::Url::parse(
        started["authorizationUrl"]
            .as_str()
            .expect("authorization URL exists"),
    )
    .expect("authorization URL is valid");
    let query = authorization_url
        .query_pairs()
        .into_owned()
        .collect::<std::collections::HashMap<_, _>>();
    let state = query.get("state").expect("OAuth state is present").clone();
    assert_eq!(
        query.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert!(query.contains_key("code_challenge"));
    assert!(!authorization_url
        .as_str()
        .contains("synthetic-s05-client-secret"));

    let unauthorized_status = client
        .get(format!(
            "{base_url}/api/oauth/gemini/status?flowId={flow_id}"
        ))
        .header("host", "localhost")
        .send()
        .await
        .expect("unauthorized OAuth status reaches Laravel");
    assert_eq!(unauthorized_status.status(), StatusCode::UNAUTHORIZED);

    let status = with_session(
        client
            .get(format!(
                "{base_url}/api/oauth/gemini/status?flowId={flow_id}"
            ))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("OAuth status reaches Laravel");
    assert_eq!(status.status(), StatusCode::OK);
    let status: Value = status.json().await.expect("OAuth status is JSON");
    assert_eq!(status["status"], "pending");
    assert_eq!(status["providerKind"], "gemini");

    let callback = client
        .get(format!(
            "{base_url}/api/oauth/callback?state={state}&error=access_denied"
        ))
        .header("host", "localhost")
        .header("accept-language", "es-ES,es;q=0.9")
        .send()
        .await
        .expect("public OAuth cancellation callback reaches Laravel");
    assert_eq!(callback.status(), StatusCode::OK);
    assert_eq!(callback.headers()["cache-control"], "no-store");
    assert_eq!(callback.headers()["x-content-type-options"], "nosniff");
    assert_eq!(callback.headers()["referrer-policy"], "no-referrer");
    assert!(callback.headers()["content-security-policy"]
        .to_str()
        .expect("callback CSP is ASCII")
        .contains("frame-ancestors 'none'"));
    let callback_html = callback.text().await.expect("callback page is HTML");
    assert!(callback_html.contains("Autorización cancelada"));
    assert!(!callback_html.contains(&state));
    assert!(!callback_html.contains("access_denied"));

    let cancelled = with_session(
        client
            .get(format!(
                "{base_url}/api/oauth/gemini/status?flowId={flow_id}"
            ))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cancelled OAuth flow status reaches Laravel");
    let cancelled: Value = cancelled.json().await.expect("cancelled flow is JSON");
    assert_eq!(cancelled["status"], "failed");
    assert_eq!(cancelled["message"], "Authorization was cancelled");

    let replayed_callback = client
        .get(format!(
            "{base_url}/api/oauth/callback?state={state}&code=unused"
        ))
        .header("host", "localhost")
        .header("accept-language", "es")
        .send()
        .await
        .expect("replayed OAuth callback reaches Laravel");
    assert_eq!(replayed_callback.status(), StatusCode::BAD_REQUEST);
    assert!(replayed_callback
        .text()
        .await
        .expect("error callback is readable")
        .contains("Autorización fallida"));

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_oauth_callback_persists_encrypted_azure_credentials_from_loopback() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let oauth_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(|request: &wiremock::Request| {
            let body = String::from_utf8_lossy(&request.body);
            assert!(body.contains("grant_type=authorization_code"));
            assert!(body.contains("code=synthetic-s05-code"));
            assert!(body.contains("code_verifier="));
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "access_token": "synthetic-s05-access-token",
                "refresh_token": "synthetic-s05-refresh-token",
                "expires_in": 3600,
                "scope": "openid email"
            }))
        })
        .expect(1)
        .mount(&oauth_server)
        .await;
    Mock::given(method("GET"))
        .and(path("/userinfo"))
        .respond_with(|request: &wiremock::Request| {
            assert!(request.headers.iter().any(|(name, value)| {
                name.as_str().eq_ignore_ascii_case("authorization")
                    && value.to_str().ok() == Some("Bearer synthetic-s05-access-token")
            }));
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "email": "s05-user@example.com"
            }))
        })
        .expect(1)
        .mount(&oauth_server)
        .await;
    let mut config = test_config(&data_dir.path().join("rook.db"));
    config.provider_crud.enabled = false;
    let mut container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let repository = Arc::new(FakeOAuthRepository::default());
    let endpoint = oauth_server.uri();
    let manage_connections = ManageConnections::with_oauth_endpoint_overrides(
        repository.clone(),
        Arc::new(EmptyOAuthRegistry),
        Arc::new(TestOAuthKeyManager),
        Arc::new(InactiveOAuthProviderBuilder),
        OAuthEndpointOverrides::default()
            .with_provider_endpoint("azure-openai", "token", format!("{endpoint}/token"))
            .with_provider_endpoint("azure-openai", "userinfo", format!("{endpoint}/userinfo")),
    );
    Arc::get_mut(&mut container.usecases)
        .expect("test container owns its use cases")
        .manage_connections = Some(manage_connections);
    let (session_token, csrf_token) = authenticate(&container).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = reqwest::Client::new();
    let started = with_session(
        client
            .post(format!("{base_url}/api/oauth/azure-openai/authorize"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "flowType": "authorizationCode",
        "providerRuntimeId": "azure-s05-local",
        "name": "Azure S05 loopback",
        "priority": 1,
        "isActive": false,
        "config": {
            "maxConcurrent": 4,
            "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
            "defaultModel": "s05-deployment",
            "baseUrl": "https://s05resource.openai.azure.com",
            "supportedModels": [],
            "apiFormat": "openai"
        },
        "clientId": "synthetic-s05-client-id",
        "clientSecret": "synthetic-s05-client-secret",
        "tenantId": "synthetic-s05-tenant",
        "redirectUri": "http://localhost:3000/api/oauth/callback",
        "projectId": null
    }))
    .send()
    .await
    .expect("OAuth authorization starts through Laravel");
    assert_eq!(started.status(), StatusCode::OK);
    let started: Value = started.json().await.expect("OAuth start is JSON");
    let authorization_url = url::Url::parse(
        started["authorizationUrl"]
            .as_str()
            .expect("authorization URL exists"),
    )
    .expect("authorization URL is valid");
    let state = authorization_url
        .query_pairs()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.into_owned())
        .expect("OAuth state is present");

    let callback = client
        .get(format!(
            "{base_url}/api/oauth/callback?state={state}&code=synthetic-s05-code"
        ))
        .header("host", "localhost")
        .send()
        .await
        .expect("OAuth callback exchanges the code through loopback");
    assert_eq!(callback.status(), StatusCode::OK);
    assert_eq!(callback.headers()["cache-control"], "no-store");
    assert!(callback
        .text()
        .await
        .expect("OAuth callback HTML is readable")
        .contains("Authorization received"));

    let connections = repository
        .list()
        .await
        .expect("connection list is readable");
    assert_eq!(connections.len(), 1);
    let connection = &connections[0];
    assert_eq!(connection.auth_type, rook_core::AuthType::OAuth);
    let connection_id = connection.id.to_string();
    match &connection.credentials {
        Credentials::OAuth {
            access_token,
            refresh_token,
            oauth_client_secret,
            email,
            ..
        } => {
            assert!(access_token.0.starts_with("test-encrypted:"));
            assert!(refresh_token.0.starts_with("test-encrypted:"));
            assert!(oauth_client_secret
                .as_ref()
                .is_some_and(|secret| secret.0.starts_with("test-encrypted:")));
            assert_eq!(
                TestOAuthKeyManager
                    .decrypt(&email.0)
                    .expect("stored email decrypts"),
                "s05-user@example.com"
            );
        }
        _ => panic!("callback did not persist OAuth credentials"),
    }

    let status = with_session(
        client
            .get(format!(
                "{base_url}/api/oauth/azure-openai/status?connectionId={connection_id}"
            ))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("connected OAuth status reaches Laravel");
    assert_eq!(status.status(), StatusCode::OK);
    let status: Value = status.json().await.expect("connected OAuth status is JSON");
    assert_eq!(status["status"], "connected");
    assert!(!status.to_string().contains("synthetic-s05-access-token"));

    let providers = with_session(
        client
            .get(format!("{base_url}/api/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider list is available after OAuth callback");
    assert_eq!(providers.status(), StatusCode::OK);
    let providers: Value = providers.json().await.expect("provider list is JSON");
    assert!(!providers.to_string().contains("synthetic-s05-access-token"));
    assert!(!providers
        .to_string()
        .contains("synthetic-s05-refresh-token"));
    assert!(!providers
        .to_string()
        .contains("synthetic-s05-client-secret"));

    let missing_refresh = with_session(
        client
            .post(format!("{base_url}/api/oauth/azure-openai/refresh"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"connectionId": "00000000-0000-0000-0000-000000000001"}))
    .send()
    .await
    .expect("refresh of an unknown OAuth connection reaches Laravel");
    assert_eq!(missing_refresh.status(), StatusCode::NOT_FOUND);

    let disconnected = with_session(
        client
            .delete(format!("{base_url}/api/oauth/azure-openai"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"connectionId": connection_id}))
    .send()
    .await
    .expect("OAuth connection disconnects through Laravel");
    assert_eq!(disconnected.status(), StatusCode::NO_CONTENT);
    assert!(repository
        .list()
        .await
        .expect("connection list is readable after disconnect")
        .is_empty());

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_oauth_refresh_route_serializes_concurrent_token_rotation() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let oauth_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(|request: &wiremock::Request| {
            let body = String::from_utf8_lossy(&request.body);
            assert!(body.contains("grant_type=refresh_token"));
            assert!(
                body.contains("refresh_token=synthetic-s05-refresh-before-refresh"),
                "refresh request has unexpected fields: {body}"
            );
            ResponseTemplate::new(StatusCode::OK.as_u16())
                .set_delay(Duration::from_millis(500))
                .set_body_json(json!({
                    "access_token": "synthetic-s05-access-after-refresh",
                    "refresh_token": "synthetic-s05-refresh-after-refresh",
                    "expires_in": 3600,
                    "scope": "openid email"
                }))
        })
        .expect(1)
        .mount(&oauth_server)
        .await;

    let mut config = test_config(&data_dir.path().join("rook.db"));
    config.provider_crud.enabled = false;
    let mut container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let repository = Arc::new(FakeOAuthRepository::default());
    let endpoint = oauth_server.uri().replace("127.0.0.1", "localhost");
    let connection_id = ConnectionId::new();
    let now = Utc::now();
    let connection = ProviderConnection {
        id: connection_id,
        provider: rook_core::descriptor_by_id("gemini").expect("Gemini descriptor exists"),
        provider_runtime_id: ProviderId::new("gemini-s05-refresh-test"),
        name: "Gemini refresh test".to_owned(),
        priority: 1,
        is_active: false,
        auth_type: AuthType::OAuth,
        credentials: Credentials::OAuth {
            email: EncryptedBlob("test-encrypted:refresh-s05-user@example.com".to_owned()),
            access_token: EncryptedBlob(
                "test-encrypted:synthetic-s05-access-before-refresh".to_owned(),
            ),
            refresh_token: EncryptedBlob(
                "test-encrypted:synthetic-s05-refresh-before-refresh".to_owned(),
            ),
            expires_at: now.timestamp() + 3600,
            scope: EncryptedBlob("test-encrypted:openid email".to_owned()),
            id_token: EncryptedBlob("test-encrypted:synthetic-s05-id-token".to_owned()),
            project_id: EncryptedBlob("test-encrypted:synthetic-s05-project".to_owned()),
            oauth_client_id: "synthetic-s05-refresh-client".to_owned(),
            oauth_client_secret: Some(EncryptedBlob(
                "test-encrypted:synthetic-s05-refresh-secret".to_owned(),
            )),
            oauth_tenant_id: None,
        },
        config: rook_core::ConnectionConfig {
            max_concurrent: 4,
            quota_window_thresholds: rook_core::QuotaWindowThresholds {
                warning: 0.8,
                error: 0.95,
            },
            default_model: Some(shared_kernel::ModelId::new("gemini-2.0-flash")),
            base_url: None,
            supported_models: Vec::new(),
            api_format: Some(rook_core::ApiFormat::OpenAI),
        },
        adapter_revision: 0,
        test_status: TestStatus::NeverTested,
        created_at: now,
        updated_at: now,
    };
    repository
        .create(&connection)
        .await
        .expect("synthetic OAuth connection is stored");
    let manage_connections = ManageConnections::with_oauth_endpoint_overrides(
        repository.clone(),
        Arc::new(EmptyOAuthRegistry),
        Arc::new(TestOAuthKeyManager),
        Arc::new(InactiveOAuthProviderBuilder),
        OAuthEndpointOverrides::default().with_provider_endpoint(
            "gemini",
            "token",
            format!("{endpoint}/token"),
        ),
    );
    Arc::get_mut(&mut container.usecases)
        .expect("test container owns its use cases")
        .manage_connections = Some(manage_connections);
    let (session_token, csrf_token) = authenticate(&container).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = reqwest::Client::new();
    let refresh_url = format!("{base_url}/api/oauth/gemini/refresh");
    let first_client = client.clone();
    let first_url = refresh_url.clone();
    let first_session = session_token.clone();
    let first_csrf = csrf_token.clone();
    let first_connection_id = connection_id.to_string();
    let first_refresh = tokio::spawn(async move {
        with_session(
            first_client.post(first_url).header("host", "localhost"),
            &first_session,
            &first_csrf,
        )
        .json(&json!({"connectionId": first_connection_id}))
        .send()
        .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let requests = oauth_server.received_requests().await.unwrap_or_default();
            if requests.iter().any(|request| {
                request.url.path() == "/token"
                    && String::from_utf8_lossy(&request.body).contains("grant_type=refresh_token")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("first refresh is waiting on the OAuth server");
    let second_client = client.clone();
    let second_url = refresh_url.clone();
    let second_session = session_token.clone();
    let second_csrf = csrf_token.clone();
    let second_connection_id = connection_id.to_string();
    let second_refresh = tokio::spawn(async move {
        with_session(
            second_client.post(second_url).header("host", "localhost"),
            &second_session,
            &second_csrf,
        )
        .json(&json!({"connectionId": second_connection_id}))
        .send()
        .await
    });
    tokio::task::yield_now().await;
    let (first_refresh, second_refresh) = tokio::join!(first_refresh, second_refresh);
    assert_eq!(
        first_refresh
            .expect("first refresh task succeeds")
            .expect("first refresh reaches Laravel")
            .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        second_refresh
            .expect("second refresh task succeeds")
            .expect("second refresh reaches Laravel")
            .status(),
        StatusCode::NO_CONTENT
    );

    let token_requests = oauth_server
        .received_requests()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|request| request.url.path() == "/token" && request.method.as_str() == "POST")
        .map(|request| String::from_utf8_lossy(&request.body).into_owned())
        .collect::<Vec<_>>();
    assert_eq!(token_requests.len(), 1);
    assert!(token_requests[0].contains("grant_type=refresh_token"));

    let connection = repository
        .find(&connection_id)
        .await
        .expect("connection lookup succeeds")
        .expect("refreshed connection is stored");
    match connection.credentials {
        Credentials::OAuth {
            access_token,
            refresh_token,
            ..
        } => {
            assert_eq!(
                TestOAuthKeyManager
                    .decrypt(&access_token.0)
                    .expect("refreshed access token decrypts"),
                "synthetic-s05-access-after-refresh"
            );
            assert_eq!(
                TestOAuthKeyManager
                    .decrypt(&refresh_token.0)
                    .expect("rotated refresh token decrypts"),
                "synthetic-s05-refresh-after-refresh"
            );
        }
        _ => panic!("refreshed credentials are not OAuth credentials"),
    }

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_codex_routes_preserve_auth_no_store_and_ignore_legacy_disable_flag() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let mut config = test_config(&data_dir.path().join("rook.db"));
    #[cfg(unix)]
    {
        config.server.codex_accounts = Some(rook::config::CodexAccountsConfig {
            enabled: false,
            client_id: rook::config::default_codex_client_id(),
            state_dir: None,
        });
    }
    #[cfg(not(unix))]
    {
        config.provider_crud.enabled = false;
        config.server.codex_accounts = None;
    }
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    #[cfg(not(unix))]
    let container = {
        let mut container = container;
        Arc::get_mut(&mut container.usecases)
            .expect("test container owns its use cases")
            .codex_accounts = Some(Arc::new(FakeCodexAccounts::default()));
        container
    };
    let (session_token, csrf_token) = authenticate(&container).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = reqwest::Client::new();

    let unauthorized = client
        .get(format!("{base_url}/api/codex/accounts"))
        .header("host", "localhost")
        .send()
        .await
        .expect("unauthorized Codex list reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let accounts = with_session(
        client
            .get(format!("{base_url}/api/codex/accounts"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("Codex list reaches Laravel");
    assert_eq!(accounts.status(), StatusCode::OK);
    assert_eq!(accounts.headers()["cache-control"], "no-store");
    let accounts: Value = accounts.json().await.expect("Codex list is JSON");
    assert_eq!(accounts["enabled"], true);
    assert_eq!(accounts["accounts"], json!([]));
    assert!(accounts["attempt"].is_null());

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_codex_routes_preserve_start_poll_cancel_and_disconnect() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let mut config = test_config(&data_dir.path().join("rook.db"));
    config.provider_crud.enabled = false;
    let mut container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    Arc::get_mut(&mut container.usecases)
        .expect("test container owns its use cases")
        .codex_accounts = Some(Arc::new(FakeCodexAccounts::default()));
    let (session_token, csrf_token) = authenticate(&container).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = reqwest::Client::new();

    let missing_csrf = client
        .post(format!("{base_url}/api/codex/login"))
        .header("host", "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .send()
        .await
        .expect("Codex login without CSRF reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    let started = with_session(
        client
            .post(format!("{base_url}/api/codex/login"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("Codex login reaches Laravel");
    assert_eq!(started.status(), StatusCode::OK);
    assert_eq!(started.headers()["cache-control"], "no-store");
    let started: Value = started.json().await.expect("Codex login is JSON");
    assert_eq!(started["id"], "attempt-s05");
    assert!(started["authUrl"]
        .as_str()
        .unwrap()
        .starts_with("https://auth.openai.com/"));

    let accounts = with_session(
        client
            .get(format!("{base_url}/api/codex/accounts"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("Codex polling reaches Laravel");
    let accounts: Value = accounts.json().await.expect("Codex polling is JSON");
    assert_eq!(accounts["attempt"]["id"], "attempt-s05");
    assert_eq!(accounts["attempt"]["status"], "pending");

    let cancelled = with_session(
        client
            .delete(format!("{base_url}/api/codex/login/attempt-s05"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("Codex login cancellation reaches Laravel");
    assert_eq!(cancelled.status(), StatusCode::NO_CONTENT);
    assert_eq!(cancelled.headers()["cache-control"], "no-store");

    let unauthorized_reauth = client
        .post(format!("{base_url}/api/codex/accounts/account-s05/reauth"))
        .header("host", "localhost")
        .send()
        .await
        .expect("unauthorized Codex reauthentication reaches Laravel");
    assert_eq!(unauthorized_reauth.status(), StatusCode::UNAUTHORIZED);

    let missing_csrf_reauth = client
        .post(format!("{base_url}/api/codex/accounts/account-s05/reauth"))
        .header("host", "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .send()
        .await
        .expect("Codex reauthentication without CSRF reaches Laravel");
    assert_eq!(missing_csrf_reauth.status(), StatusCode::FORBIDDEN);

    let reauthenticated = with_session(
        client
            .post(format!("{base_url}/api/codex/accounts/account-s05/reauth"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("Codex reauthentication reaches Laravel");
    assert_eq!(reauthenticated.status(), StatusCode::OK);
    assert_eq!(reauthenticated.headers()["cache-control"], "no-store");
    let reauthenticated: Value = reauthenticated.json().await.expect("reauth is JSON");
    assert_eq!(reauthenticated["id"], "reauth-account-s05");
    assert!(reauthenticated["authUrl"]
        .as_str()
        .unwrap()
        .starts_with("https://auth.openai.com/"));

    let disconnected = with_session(
        client
            .delete(format!("{base_url}/api/codex/accounts/account-s05"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("Codex account disconnect reaches Laravel");
    assert_eq!(disconnected.status(), StatusCode::NO_CONTENT);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}
