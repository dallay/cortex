//! Integration tests for `/api/oauth/{provider}/authorize`, `/status`, `/refresh`,
//! `DELETE /api/oauth/{provider}`, and `/api/oauth/callback` through `apps/rook`'s
//! production `build_application` (`laravel::Application`).
//!
//! Covers all unique assertions migrated from `transport-axum`'s `oauth_routes.rs`.

#[path = "support/laravel_app.rs"]
mod laravel_app;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use laravel::axum::body::{to_bytes, Body};
use laravel::axum::http::{header, Method, Request, StatusCode};
use rook_core::{
    AuthType, ConnectionConfig, ConnectionId, CredentialEncryptionError, Credentials,
    EncryptedBlob, KeyManager, ProviderConnection, ProviderDescriptor, ProviderPort,
    ProviderRegistryPort, ProviderRepositoryPort, QuotaWindowThresholds, RegistryError,
    RepositoryError, TestStatus,
};
use rook_usecases::manage_connections::{
    ManageConnections, ManageConnectionsError, OAuthEndpointOverrides, ProviderBuildInput,
    ProviderBuilderPort,
};
use serde_json::{json, Value};
use shared_kernel::ProviderId;
use tower::ServiceExt;

struct PassThroughKm;

impl KeyManager for PassThroughKm {
    fn encrypt(&self, plaintext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(plaintext.to_string())
    }
    fn decrypt(&self, ciphertext: &str) -> Result<String, CredentialEncryptionError> {
        Ok(ciphertext.to_string())
    }
}

struct MemoryRepo {
    inner: tokio::sync::RwLock<HashMap<ConnectionId, ProviderConnection>>,
}

impl MemoryRepo {
    fn new(connections: Vec<ProviderConnection>) -> Self {
        Self {
            inner: tokio::sync::RwLock::new(connections.into_iter().map(|c| (c.id, c)).collect()),
        }
    }
}

#[async_trait]
impl ProviderRepositoryPort for MemoryRepo {
    async fn list(&self) -> Result<Vec<ProviderConnection>, RepositoryError> {
        Ok(self.inner.read().await.values().cloned().collect())
    }
    async fn find(&self, id: &ConnectionId) -> Result<Option<ProviderConnection>, RepositoryError> {
        Ok(self.inner.read().await.get(id).cloned())
    }
    async fn create(&self, conn: &ProviderConnection) -> Result<(), RepositoryError> {
        self.inner.write().await.insert(conn.id, conn.clone());
        Ok(())
    }
    async fn update(
        &self,
        conn: &ProviderConnection,
        _: DateTime<Utc>,
    ) -> Result<(), RepositoryError> {
        self.inner.write().await.insert(conn.id, conn.clone());
        Ok(())
    }
    async fn delete(&self, id: &ConnectionId) -> Result<(), RepositoryError> {
        self.inner.write().await.remove(id);
        Ok(())
    }
}

struct EmptyRegistry;

impl ProviderRegistryPort for EmptyRegistry {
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

struct FailingBuilder;

#[async_trait]
impl ProviderBuilderPort for FailingBuilder {
    async fn build(
        &self,
        _: ProviderBuildInput,
    ) -> Result<Arc<dyn ProviderPort>, ManageConnectionsError> {
        Err(ManageConnectionsError::OAuth("builder unused".to_string()))
    }
}

fn desc(id: &'static str) -> &'static ProviderDescriptor {
    rook_core::descriptor_for(id).expect("descriptor")
}

fn oauth_conn(
    kind: &'static ProviderDescriptor,
    expires_at: i64,
    status: TestStatus,
) -> ProviderConnection {
    let now = Utc::now();
    ProviderConnection {
        id: ConnectionId::new(),
        provider: kind,
        provider_runtime_id: ProviderId::new("runtime-1"),
        name: "oauth-conn".to_string(),
        priority: 10,
        is_active: true,
        auth_type: AuthType::OAuth,
        credentials: Credentials::OAuth {
            email: EncryptedBlob("user@example.com".to_string()),
            access_token: EncryptedBlob("old-access".to_string()),
            refresh_token: EncryptedBlob("old-refresh".to_string()),
            expires_at,
            scope: EncryptedBlob("scope-a".to_string()),
            id_token: EncryptedBlob("old-id".to_string()),
            project_id: EncryptedBlob("project-1".to_string()),
            oauth_client_id: "client-id".to_string(),
            oauth_client_secret: Some(EncryptedBlob("secret".to_string())),
            oauth_tenant_id: Some("tenant-1".to_string()),
        },
        config: ConnectionConfig {
            max_concurrent: 10,
            quota_window_thresholds: QuotaWindowThresholds {
                warning: 0.8,
                error: 0.95,
            },
            default_model: None,
            base_url: None,
            api_format: None,
            supported_models: Vec::new(),
        },
        adapter_revision: 1,
        test_status: status,
        created_at: now,
        updated_at: now,
    }
}

fn api_key_conn() -> ProviderConnection {
    let now = Utc::now();
    ProviderConnection {
        id: ConnectionId::new(),
        provider: desc("openai"),
        provider_runtime_id: ProviderId::new("runtime-1"),
        name: "api-key".to_string(),
        priority: 10,
        is_active: true,
        auth_type: AuthType::ApiKey,
        credentials: Credentials::ApiKey {
            api_key: EncryptedBlob("key".to_string()),
        },
        config: ConnectionConfig {
            max_concurrent: 10,
            quota_window_thresholds: QuotaWindowThresholds {
                warning: 0.8,
                error: 0.95,
            },
            default_model: None,
            base_url: None,
            api_format: None,
            supported_models: Vec::new(),
        },
        adapter_revision: 1,
        test_status: TestStatus::NeverTested,
        created_at: now,
        updated_at: now,
    }
}

fn authorize_body() -> Value {
    json!({
        "flowType": "authorizationCode",
        "providerRuntimeId": "azure-prod",
        "name": "Azure prod",
        "priority": 10,
        "isActive": true,
        "config": {
            "maxConcurrent": 10,
            "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
            "defaultModel": "gpt-prod",
            "baseUrl": "https://resource.openai.azure.com",
        },
        "clientId": "client-id",
        "redirectUri": "http://localhost:3000/api/oauth/callback",
    })
}

fn token_mock_server() -> wiremock::Mock {
    wiremock::Mock::given(wiremock::matchers::method("POST")).respond_with(
        wiremock::ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "fresh-access",
            "expires_in": 3600,
            "refresh_token": "fresh-refresh",
            "scope": "fresh-scope",
            "id_token": "fresh-id",
        })),
    )
}

async fn wired_app(
    connections: Vec<ProviderConnection>,
    token_url: Option<String>,
    devicecode_url: Option<String>,
) -> (
    laravel_app::TestApp,
    laravel_app::AdminSession,
    Arc<MemoryRepo>,
) {
    let repo = Arc::new(MemoryRepo::new(connections));
    let manager = ManageConnections::with_oauth_endpoint_overrides(
        repo.clone() as Arc<dyn ProviderRepositoryPort>,
        Arc::new(EmptyRegistry) as Arc<dyn ProviderRegistryPort>,
        Arc::new(PassThroughKm) as Arc<dyn KeyManager>,
        Arc::new(FailingBuilder) as Arc<dyn ProviderBuilderPort>,
        OAuthEndpointOverrides {
            endpoints: token_url
                .clone()
                .into_iter()
                .map(|url| (("azure-openai", "token"), url))
                .chain(token_url.into_iter().map(|url| (("gemini", "token"), url)))
                .chain(
                    devicecode_url
                        .into_iter()
                        .map(|url| (("azure-openai", "device_code"), url)),
                )
                .collect(),
        },
    );
    let app = laravel_app::build_test_app_with_customizer(move |container| {
        Arc::get_mut(&mut container.usecases)
            .expect("unique usecases")
            .manage_connections = Some(manager);
    })
    .await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    (app, session, repo)
}

fn authed_json(
    session: &laravel_app::AdminSession,
    method: Method,
    uri: &str,
    body: Value,
) -> Request<Body> {
    laravel_app::with_admin_auth(Request::builder().method(method).uri(uri), session)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn authed_get(session: &laravel_app::AdminSession, uri: &str) -> Request<Body> {
    laravel_app::with_admin_auth(Request::builder().method(Method::GET).uri(uri), session)
        .body(Body::empty())
        .unwrap()
}

async fn body_text(response: laravel::axum::response::Response) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8(bytes.to_vec()).unwrap()
}

async fn response_json(response: laravel::axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn oauth_routes_disabled_without_manage_connections_return_not_found() {
    let app = laravel_app::build_test_app_with_customizer(|container| {
        Arc::get_mut(&mut container.usecases)
            .expect("unique usecases")
            .manage_connections = None;
    })
    .await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;

    let response = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/authorize",
            authorize_body(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn authorize_starts_flow_and_validates_provider_flow_type_and_connection_id() {
    let (app, session, _) = wired_app(vec![], None, None).await;

    // Unknown provider -> 404
    let response = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/bogus-provider/authorize",
            authorize_body(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Invalid flowType -> 400
    let mut bad_flow = authorize_body();
    bad_flow["flowType"] = json!("magic");
    let response = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/authorize",
            bad_flow,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Malformed connectionId -> 400
    let mut bad_conn = authorize_body();
    bad_conn["connectionId"] = json!("nope");
    let response = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/authorize",
            bad_conn,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Valid authorization code start -> 200 with flowId + Microsoft login URL
    let response = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/authorize",
            authorize_body(),
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response_json(response).await;
    assert!(body.get("flowId").is_some());
    assert!(body["authorizationUrl"]
        .as_str()
        .unwrap()
        .contains("login.microsoftonline.com"));
}

#[tokio::test]
async fn status_covers_flow_states_validation_and_provider_mismatch() {
    let (app, session, _) = wired_app(vec![], None, None).await;

    // Unknown provider -> 404
    let response = app
        .router
        .clone()
        .oneshot(authed_get(&session, "/api/oauth/nope/status?flowId=abc"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    // Missing both flowId and connectionId -> 400
    let response = app
        .router
        .clone()
        .oneshot(authed_get(&session, "/api/oauth/azure-openai/status"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Malformed connectionId -> 400
    let response = app
        .router
        .clone()
        .oneshot(authed_get(
            &session,
            "/api/oauth/azure-openai/status?connectionId=nope",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Unknown flowId -> 400 (ManageConnectionsError::OAuth)
    let response = app
        .router
        .clone()
        .oneshot(authed_get(
            &session,
            "/api/oauth/azure-openai/status?flowId=missing",
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    // Start flow -> pending on matching provider, 404 on mismatched provider
    let started = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/authorize",
            authorize_body(),
        ))
        .await
        .unwrap();
    let flow_id = response_json(started).await["flowId"]
        .as_str()
        .unwrap()
        .to_string();

    let pending = app
        .router
        .clone()
        .oneshot(authed_get(
            &session,
            &format!("/api/oauth/azure-openai/status?flowId={flow_id}"),
        ))
        .await
        .unwrap();
    assert_eq!(pending.status(), StatusCode::OK);
    let pending_json = response_json(pending).await;
    assert_eq!(pending_json["status"], json!("pending"));
    assert_eq!(pending_json["flowId"], json!(flow_id));

    let mismatch = app
        .router
        .clone()
        .oneshot(authed_get(
            &session,
            &format!("/api/oauth/gemini/status?flowId={flow_id}"),
        ))
        .await
        .unwrap();
    assert_eq!(mismatch.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn status_reports_connected_expired_reauth_and_rejects_non_oauth() {
    let connected = oauth_conn(
        desc("azure-openai"),
        Utc::now().timestamp() + 3600,
        TestStatus::NeverTested,
    );
    let expired = oauth_conn(desc("azure-openai"), 0, TestStatus::NeverTested);
    let reauth = oauth_conn(
        desc("azure-openai"),
        Utc::now().timestamp() + 3600,
        TestStatus::Unhealthy {
            last_test_at: Utc::now(),
            error: "OAuth token refresh failed; reauthorize".to_string(),
        },
    );
    let expired_reauth = oauth_conn(
        desc("azure-openai"),
        0,
        TestStatus::Unhealthy {
            last_test_at: Utc::now(),
            error: "OAuth token refresh failed; reauthorize".to_string(),
        },
    );
    let api_key = api_key_conn();

    let connected_id = connected.id;
    let expired_id = expired.id;
    let reauth_id = reauth.id;
    let expired_reauth_id = expired_reauth.id;
    let api_key_id = api_key.id;

    let (app, session, _) = wired_app(
        vec![connected, expired, reauth, expired_reauth, api_key],
        None,
        None,
    )
    .await;

    for (id, expected) in [
        (connected_id, "connected"),
        (expired_id, "expired"),
        (reauth_id, "reauthentication_required"),
        (expired_reauth_id, "reauthentication_required"),
    ] {
        let resp = app
            .router
            .clone()
            .oneshot(authed_get(
                &session,
                &format!("/api/oauth/azure-openai/status?connectionId={id}"),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "expected {expected}");
        assert_eq!(response_json(resp).await["status"], json!(expected));
    }

    let non_oauth = app
        .router
        .clone()
        .oneshot(authed_get(
            &session,
            &format!("/api/oauth/openai/status?connectionId={api_key_id}"),
        ))
        .await
        .unwrap();
    assert_eq!(non_oauth.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn refresh_and_disconnect_enforce_validation_ownership_and_update_store() {
    let server = wiremock::MockServer::start().await;
    token_mock_server().mount(&server).await;

    let expired = oauth_conn(desc("azure-openai"), 0, TestStatus::NeverTested);
    let api_key = api_key_conn();
    let expired_id = expired.id.to_string();
    let api_key_id = api_key.id.to_string();

    let (app, session, repo) = wired_app(vec![expired, api_key], Some(server.uri()), None).await;

    // Malformed id -> 400
    let bad = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/refresh",
            json!({"connectionId": "nope"}),
        ))
        .await
        .unwrap();
    assert_eq!(bad.status(), StatusCode::BAD_REQUEST);

    // Unknown connection -> 404
    let missing = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/refresh",
            json!({"connectionId": "00000000-0000-0000-0000-000000000000"}),
        ))
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);

    // Provider mismatch -> 404
    let mismatch = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/gemini/refresh",
            json!({"connectionId": expired_id}),
        ))
        .await
        .unwrap();
    assert_eq!(mismatch.status(), StatusCode::NOT_FOUND);

    // Refresh expired connection -> 204 and status becomes Active
    let refreshed = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/refresh",
            json!({"connectionId": expired_id}),
        ))
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::NO_CONTENT);
    let stored = repo
        .inner
        .read()
        .await
        .get(&ConnectionId::parse_str(&expired_id).unwrap())
        .cloned()
        .expect("stored");
    assert!(matches!(stored.test_status, TestStatus::Active { .. }));

    // Disconnect unknown provider / non-oauth / unknown id -> 404
    for (path, id) in [
        ("/api/oauth/nope", "00000000-0000-0000-0000-000000000000"),
        ("/api/oauth/gemini", "00000000-0000-0000-0000-000000000000"),
        ("/api/oauth/openai", api_key_id.as_str()),
    ] {
        let resp = app
            .router
            .clone()
            .oneshot(authed_json(
                &session,
                Method::DELETE,
                path,
                json!({"connectionId": id}),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "path={path}");
    }

    // Disconnect valid azure OAuth connection -> 204 and removed from repo
    let disconnected = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::DELETE,
            "/api/oauth/azure-openai",
            json!({"connectionId": expired_id}),
        ))
        .await
        .unwrap();
    assert_eq!(disconnected.status(), StatusCode::NO_CONTENT);
    assert!(repo
        .inner
        .read()
        .await
        .get(&ConnectionId::parse_str(&expired_id).unwrap())
        .is_none());

    let gone = app
        .router
        .clone()
        .oneshot(authed_get(
            &session,
            &format!("/api/oauth/azure-openai/status?connectionId={expired_id}"),
        ))
        .await
        .unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn callback_html_rendering_localization_xss_protection_and_flow_completion() {
    let server = wiremock::MockServer::start().await;
    token_mock_server().mount(&server).await;
    let (app, session, _) = wired_app(vec![], Some(server.uri()), None).await;

    // Cancel page (English)
    let resp = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/oauth/callback?error=access_denied")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert!(resp.headers()[header::CACHE_CONTROL]
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert_eq!(resp.headers()[header::REFERRER_POLICY], "no-referrer");
    let body = body_text(resp).await;
    assert!(body.contains("Authorization cancelled"));
    assert!(body.contains("Account linking"));
    assert!(!body.contains("\"error\""));

    // Spanish locale negotiation
    let resp = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/oauth/callback?error=access_denied")
                .header(header::ACCEPT_LANGUAGE, "es-ES,es;q=0.9,en;q=0.8")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_text(resp).await;
    assert!(body.contains(r#"<html lang="es">"#));
    assert!(body.contains("Autorización cancelada"));

    // Does not reflect query values (XSS protection)
    let resp = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/oauth/callback?error=%3Cscript%3Ealert(1)%3C/script%3E&state=%3Cb%3Ex%3C/b%3E")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = body_text(resp).await;
    assert!(!body.contains("alert(1)"));
    assert!(!body.contains("<script>alert"));
    assert!(!body.contains("<b>x</b>"));

    // Missing state, missing code, repeated param, unknown state -> 400
    for uri in [
        "/api/oauth/callback?code=abc",
        "/api/oauth/callback?state=abc",
        "/api/oauth/callback?state=a&state=b&code=c",
        "/api/oauth/callback?state=unknown&code=code",
    ] {
        let resp = app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "uri={uri}");
        let body = body_text(resp).await;
        assert!(body.contains("Authorization failed"), "uri={uri}");
    }

    // Complete pending flow -> 200 with CSP + no-store + branded success HTML
    let started = app
        .router
        .clone()
        .oneshot(authed_json(
            &session,
            Method::POST,
            "/api/oauth/azure-openai/authorize",
            authorize_body(),
        ))
        .await
        .unwrap();
    let auth_url = response_json(started).await["authorizationUrl"]
        .as_str()
        .unwrap()
        .to_string();
    let url = reqwest::Url::parse(&auth_url).unwrap();
    let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let state = query.get("state").cloned().unwrap();

    let resp = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/oauth/callback?state={state}&code=auth-code"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        resp.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    assert!(resp.headers()[header::CACHE_CONTROL]
        .to_str()
        .unwrap()
        .contains("no-store"));
    assert_eq!(
        resp.headers()[header::CONTENT_SECURITY_POLICY],
        "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
    );
    let body = body_text(resp).await;
    assert!(body.contains("Authorization received"));
    assert!(body.contains("Account linked"));
    assert!(body.contains("AI Gateway"));
}
