// bootstrap_routes — HTTP integration tests for bootstrap flow, login CSRF, health, and OpenAI SSE truncation
// through apps/rook's build_application.

use async_trait::async_trait;
use cache_memory::InMemoryCache;
use chrono::Utc;
use laravel::axum::body::to_bytes;
use laravel::axum::http::{Method, Request, StatusCode};
use providers_openai::{OpenAIProvider, OpenAIProviderConfig};
use ring::rand::SecureRandom;
use rook::csrf::{CsrfGuard, CsrfValidation};
use rook_core::{
    ApiKeyId, ApiKeyRecord, ApiKeyRepositoryError, ApiKeyRepositoryPort, ApiKeyScope,
    ApiKeySubject, ApiKeyTier, AuditEntry, AuditPort, CachePort, CortexResult, ModelAlias,
    ModelAliasRepositoryError, ModelAliasRepositoryPort, NewSession, NewUser, PasswordHash,
    PasswordHashError, PasswordHasher, ProviderPort, Session, SessionId, SessionRepositoryError,
    SessionRepositoryPort, User, UserId, UserRepositoryError, UserRepositoryPort,
};
use rook_usecases::{
    AuthenticateClientApi, BootstrapStatus, EnsureAdminUser, FallbackRouter, HealthCheck, Login,
    Logout, ManageProviders, RouteRequest, SetAdminPassword,
};
use serde_json::Value;
use shared_kernel::{ModelId, ProviderId};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::RwLock;
use tower::util::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn random_token() -> String {
    let mut token = [0; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut token)
        .expect("system random source");
    hex_encode(&token)
}

fn random_strong_password() -> String {
    let mut password = [0; 32];
    ring::rand::SystemRandom::new()
        .fill(&mut password)
        .expect("system random source");
    format!("Aa1!{}", hex_encode(&password))
}

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

struct FakePasswordHasher;

impl PasswordHasher for FakePasswordHasher {
    fn hash_password(&self, password: &str) -> Result<PasswordHash, PasswordHashError> {
        Ok(PasswordHash(format!("fake_hash_for_{password}")))
    }

    fn verify_password(
        &self,
        password: &str,
        hash: &PasswordHash,
    ) -> Result<bool, PasswordHashError> {
        Ok(hash.0 == format!("fake_hash_for_{password}"))
    }
}

struct FakeUserRepo {
    admin: Mutex<User>,
}

impl FakeUserRepo {
    fn fresh() -> Self {
        Self {
            admin: Mutex::new(User {
                id: UserId::new(),
                username: "admin".to_string(),
                password_hash: None,
                created_at: Utc::now(),
                updated_at: Utc::now(),
            }),
        }
    }

    fn initialized() -> Self {
        Self {
            admin: Mutex::new(User {
                id: UserId::new(),
                username: "admin".to_string(),
                password_hash: Some("$argon2id$already_set".to_string()),
                created_at: Utc::now(),
                updated_at: Utc::now(),
            }),
        }
    }
}

#[async_trait]
impl UserRepositoryPort for FakeUserRepo {
    async fn find_by_username(&self, _: &str) -> Result<Option<User>, UserRepositoryError> {
        Ok(Some(self.admin.lock().unwrap().clone()))
    }
    async fn find_by_id(&self, _: &UserId) -> Result<Option<User>, UserRepositoryError> {
        Ok(None)
    }
    async fn has_any_user(&self) -> Result<bool, UserRepositoryError> {
        Ok(true)
    }
    async fn create(&self, user: &NewUser) -> Result<User, UserRepositoryError> {
        Ok(User {
            id: UserId::new(),
            username: user.username.clone(),
            password_hash: user.password_hash.clone(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        })
    }
    async fn update_password_hash(
        &self,
        _: &UserId,
        hash: &PasswordHash,
    ) -> Result<(), UserRepositoryError> {
        self.admin.lock().unwrap().password_hash = Some(hash.0.clone());
        Ok(())
    }
    async fn set_password_hash_if_unset(
        &self,
        user_id: &UserId,
        hash: &PasswordHash,
    ) -> Result<bool, UserRepositoryError> {
        let mut admin = self.admin.lock().unwrap();
        if &admin.id != user_id {
            return Err(UserRepositoryError::NotFound(user_id.clone()));
        }
        if admin.password_hash.is_some() {
            return Ok(false);
        }
        admin.password_hash = Some(hash.0.clone());
        Ok(true)
    }
}

struct NoopAudit;
#[async_trait]
impl AuditPort for NoopAudit {
    async fn record(&self, _: AuditEntry) -> CortexResult<()> {
        Ok(())
    }
}

struct NoopAliasRepo;
#[async_trait]
impl ModelAliasRepositoryPort for NoopAliasRepo {
    async fn find_by_alias(
        &self,
        _: &ModelId,
        _: Option<&ProviderId>,
    ) -> Result<Option<ModelAlias>, ModelAliasRepositoryError> {
        Ok(None)
    }
    async fn list(&self) -> Result<Vec<ModelAlias>, ModelAliasRepositoryError> {
        Ok(vec![])
    }
    async fn create(&self, _: ModelAlias) -> Result<(), ModelAliasRepositoryError> {
        Ok(())
    }
    async fn delete(&self, _: &ModelId) -> Result<bool, ModelAliasRepositoryError> {
        Ok(false)
    }
    async fn seed(&self, _: Vec<ModelAlias>) -> Result<usize, ModelAliasRepositoryError> {
        Ok(0)
    }
}

struct FakeSessions;
#[async_trait]
impl SessionRepositoryPort for FakeSessions {
    async fn create(&self, _: &NewSession, _: &str) -> Result<Session, SessionRepositoryError> {
        unreachable!()
    }
    async fn find_by_token_hash(&self, _: &str) -> Result<Option<Session>, SessionRepositoryError> {
        Ok(None)
    }
    async fn revoke(&self, _: &SessionId) -> Result<(), SessionRepositoryError> {
        Ok(())
    }
    async fn delete_expired(&self) -> Result<u64, SessionRepositoryError> {
        Ok(0)
    }
}

struct FakeCatalog;
#[async_trait]
impl rook_core::ModelCatalogPort for FakeCatalog {
    async fn list(&self) -> Vec<rook_core::ModelCatalogEntry> {
        Vec::new()
    }
}

struct AllowClientKeyRepo;
#[async_trait]
impl ApiKeyRepositoryPort for AllowClientKeyRepo {
    async fn find_active_by_hash(
        &self,
        _: &str,
    ) -> Result<Option<ApiKeySubject>, ApiKeyRepositoryError> {
        Ok(Some(ApiKeySubject {
            id: ApiKeyId::new("test-client-key"),
            label: "test-client-key".to_string(),
            scopes: vec![ApiKeyScope::parse("chat:write").unwrap()],
            tier: ApiKeyTier::Enterprise,
            allowed_models: vec![],
            allowed_providers: vec![],
            spending_budget: None,
        }))
    }
    async fn record_last_used(
        &self,
        _: &ApiKeyId,
        _: chrono::DateTime<Utc>,
    ) -> Result<(), ApiKeyRepositoryError> {
        Ok(())
    }
    async fn create(&self, _: &ApiKeyRecord) -> Result<(), ApiKeyRepositoryError> {
        Ok(())
    }
    async fn find(&self, _: &ApiKeyId) -> Result<Option<ApiKeyRecord>, ApiKeyRepositoryError> {
        Ok(None)
    }
    async fn list(&self) -> Result<Vec<ApiKeyRecord>, ApiKeyRepositoryError> {
        Ok(vec![])
    }
    async fn update(&self, _: &ApiKeyRecord) -> Result<(), ApiKeyRepositoryError> {
        Ok(())
    }
    async fn revoke(
        &self,
        _: &ApiKeyId,
        _: chrono::DateTime<Utc>,
    ) -> Result<(), ApiKeyRepositoryError> {
        Ok(())
    }
    async fn delete(&self, _: &ApiKeyId) -> Result<(), ApiKeyRepositoryError> {
        Ok(())
    }
    async fn rotate_hash(
        &self,
        _: &ApiKeyId,
        _: &str,
        _: &str,
    ) -> Result<(), ApiKeyRepositoryError> {
        Ok(())
    }
    async fn list_paginated(
        &self,
        _: i64,
        _: i64,
    ) -> Result<Vec<ApiKeyRecord>, ApiKeyRepositoryError> {
        Ok(vec![])
    }
    async fn count(&self) -> Result<i64, ApiKeyRepositoryError> {
        Ok(0)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

async fn body_json(response: laravel::axum::response::Response) -> Value {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn make_usecases(
    user_repo: Arc<dyn UserRepositoryPort>,
    setup_token: Option<String>,
    providers: Vec<Arc<dyn ProviderPort>>,
    api_key_repo: Arc<dyn ApiKeyRepositoryPort>,
) -> Arc<rook_usecases::RookUsecases> {
    let router = Arc::new(FallbackRouter::new(
        providers,
        rook_core::PolicyKind::Priority,
    ));
    let cache: Arc<dyn CachePort> = Arc::new(InMemoryCache::new(Duration::from_secs(60), None));
    let route_request = RouteRequest::new(
        router.clone() as Arc<dyn rook_core::RouterPort>,
        cache,
        Arc::new(NoopAudit),
        None,
        None,
        None,
        Arc::new(rook_usecases::PricingConfig::default()),
        Arc::new(NoopAliasRepo),
        rook_usecases::route_request::ModelAliasesConfig {
            enabled: false,
            auto_seed: false,
        },
        None,
    );
    let hasher: Arc<dyn PasswordHasher> = Arc::new(FakePasswordHasher);
    let sessions: Arc<dyn SessionRepositoryPort> = Arc::new(FakeSessions);
    let mut usecases = rook_usecases::RookUsecases::new(
        route_request,
        ManageProviders::new(router.clone()),
        Arc::new(HealthCheck::new(router.clone())),
        Some(AuthenticateClientApi::new(
            api_key_repo,
            "bootstrap-test-secret",
        )),
        None,
        None,
        None,
        BootstrapStatus::new(user_repo.clone()),
        EnsureAdminUser::new(user_repo.clone()),
        SetAdminPassword::new(user_repo.clone(), hasher.clone()),
        Login::new(user_repo.clone(), sessions.clone(), hasher.clone()),
        Logout::new(sessions.clone()),
        Arc::new(RwLock::new(setup_token)),
        sessions,
        Arc::new(FakeCatalog),
        router,
    );
    usecases.manage_api_keys = None;
    Arc::new(usecases)
}

async fn build_bootstrap_app(
    user_repo: Arc<dyn UserRepositoryPort>,
    setup_token: Option<String>,
) -> laravel_app::TestApp {
    let api_key_repo: Arc<dyn ApiKeyRepositoryPort> =
        Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let mut usecases = make_usecases(user_repo, setup_token, vec![], api_key_repo);
    laravel_app::build_test_app_with_customizer(move |container| {
        Arc::get_mut(&mut usecases)
            .expect("unique usecases")
            .manage_api_keys = container.usecases.manage_api_keys.clone();
        container.usecases = usecases;
    })
    .await
}

async fn make_openai_stream_app(provider: OpenAIProvider) -> laravel_app::TestApp {
    let mut capabilities = rook_core::ModelCapabilities::default();
    capabilities.apply(
        &rook_core::CapabilityOverrides {
            tools: Some(rook_core::CapabilityState::Supported),
            streaming: Some(rook_core::CapabilityState::Supported),
            ..Default::default()
        },
        "test_fixture",
    );
    let metadata = provider
        .supported_models()
        .iter()
        .map(|model| (model.clone(), capabilities.clone()))
        .collect();
    let provider = rook_usecases::catalogued_provider::CataloguedProvider::new(
        Arc::new(provider),
        metadata,
        capabilities,
    );
    let user_repo: Arc<dyn UserRepositoryPort> = Arc::new(FakeUserRepo::initialized());
    let api_key_repo: Arc<dyn ApiKeyRepositoryPort> = Arc::new(AllowClientKeyRepo);
    let usecases = make_usecases(
        user_repo,
        None,
        vec![Arc::new(provider) as Arc<dyn ProviderPort>],
        api_key_repo,
    );
    laravel_app::build_test_app_with_usecases(usecases, None, None, None).await
}

async fn post_openai_stream(
    app: laravel::axum::Router,
    model: &str,
) -> (StatusCode, String, String) {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/v1/chat/completions")
        .header("content-type", "application/json")
        .header("authorization", "Bearer test-client-key")
        .body(laravel::axum::body::Body::from(
            serde_json::json!({
                "model": model,
                "messages": [{"role": "user", "content": "Look up the key"}],
                "stream": true,
                "tools": [{"type": "function", "function": {"name": "lookup"}}]
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(laravel::axum::http::header::CONTENT_TYPE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        content_type,
        String::from_utf8(bytes.to_vec()).unwrap(),
    )
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openai_chat_completions_http_sse_preserves_tools_and_propagates_truncation() {
    let valid_server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(concat!(
        r#"data: {"id":"chatcmpl-http","model":"gpt-4o","choices":[{"delta":{"content":"Looking up.","tool_calls":[{"index":0,"id":"call-http","type":"function","function":{"name":"lookup","arguments":"{\"key\":"}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"id":"chatcmpl-http","model":"gpt-4o","choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"value\"}"}}]},"finish_reason":null}]}"#,
        "\n\n",
        r#"data: {"id":"chatcmpl-http","model":"gpt-4o","choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        "\n\n",
        "data: [DONE]\n\n"
        )))
        .mount(&valid_server)
        .await;
    let valid_provider = OpenAIProvider::new(OpenAIProviderConfig {
        provider_id: "openai",
        id: ProviderId::new("openai-http-test"),
        api_key: "upstream-test-key".to_string(),
        base_url: valid_server.uri(),
        models: vec![ModelId::new("gpt-4o")],
        timeout_secs: 10,
    })
    .unwrap();
    let valid_app = make_openai_stream_app(valid_provider).await;
    let (status, content_type, body) = post_openai_stream(valid_app.router, "gpt-4o").await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );
    assert!(body.contains("Looking up."));
    assert!(body.contains("call-http"));
    assert!(body.contains(r#""arguments":"{\"key\":"#));
    assert!(body.contains(r#""arguments":"\"value\"}"#));
    assert!(body.contains(r#""finish_reason":"tool_calls""#), "{body}");
    assert!(body.contains("data: [DONE]"));

    let truncated_server = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_string(
            r#"data: {"id":"chatcmpl-truncated","model":"gpt-4o-truncated","choices":[{"delta":{"tool_calls":[{"index":0,"id":"call-truncated","function":{"name":"lookup","arguments":"{}"}}]},"finish_reason":null}]}"#,
        ))
        .mount(&truncated_server)
        .await;
    let truncated_provider = OpenAIProvider::new(OpenAIProviderConfig {
        provider_id: "openai",
        id: ProviderId::new("openai-truncated-test"),
        api_key: "upstream-test-key".to_string(),
        base_url: truncated_server.uri(),
        models: vec![ModelId::new("gpt-4o-truncated")],
        timeout_secs: 10,
    })
    .unwrap();
    let truncated_app = make_openai_stream_app(truncated_provider).await;
    let (status, content_type, body) =
        post_openai_stream(truncated_app.router, "gpt-4o-truncated").await;

    assert_eq!(status, StatusCode::OK);
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );
    assert!(
        body.contains("\"error\""),
        "truncated stream must emit an SSE error frame: {body}"
    );
    assert!(body.contains("data: [DONE]"));
    assert!(!body.contains("call-truncated"));
}

#[tokio::test]
async fn status_returns_not_initialized_on_fresh_system() {
    let app = build_bootstrap_app(Arc::new(FakeUserRepo::fresh()), Some(random_token())).await;

    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/bootstrap/status")
        .body(laravel::axum::body::Body::empty())
        .unwrap();

    let response = app.router.oneshot(req).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(
        json["is_initialized"], false,
        "fresh system must not be initialized"
    );
    assert_eq!(json["admin_user_exists"], true, "admin user must exist");
}

#[tokio::test]
async fn status_returns_initialized_on_ready_system() {
    let app = build_bootstrap_app(Arc::new(FakeUserRepo::initialized()), None).await;

    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/bootstrap/status")
        .body(laravel::axum::body::Body::empty())
        .unwrap();

    let response = app.router.oneshot(req).await.unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let json = body_json(response).await;
    assert_eq!(
        json["is_initialized"], true,
        "initialized system must report true"
    );
}

#[tokio::test]
async fn status_never_exposes_setup_token_in_response_body() {
    for (label, user_repo, setup_token) in [
        (
            "fresh system with active token",
            Arc::new(FakeUserRepo::fresh()) as Arc<dyn UserRepositoryPort>,
            Some(random_token()),
        ),
        (
            "initialized system",
            Arc::new(FakeUserRepo::initialized()) as Arc<dyn UserRepositoryPort>,
            None::<String>,
        ),
        (
            "fresh system with no token in memory",
            Arc::new(FakeUserRepo::fresh()),
            None,
        ),
    ] {
        let app = build_bootstrap_app(user_repo, setup_token).await;

        let req = Request::builder()
            .method(Method::GET)
            .uri("/api/bootstrap/status")
            .body(laravel::axum::body::Body::empty())
            .unwrap();

        let response = app.router.oneshot(req).await.unwrap();
        let json = body_json(response).await;

        assert!(
            !json.as_object().unwrap().contains_key("setup_token"),
            "setup_token must not appear in status response for case: {label}"
        );
    }
}

fn post_setup_request(
    app: &laravel_app::TestApp,
    body: &Value,
) -> Request<laravel::axum::body::Body> {
    let csrf = app
        .container
        .laravel_csrf_guard
        .generate_token_for(None)
        .expect("anonymous csrf token");
    Request::builder()
        .method(Method::POST)
        .uri("/api/bootstrap/setup")
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("cookie", format!("csrf_token={csrf}"))
        .header("x-csrf-token", &csrf)
        .body(laravel::axum::body::Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn setup_rejects_wrong_token_with_401() {
    let expected_token = random_token();
    let app = build_bootstrap_app(Arc::new(FakeUserRepo::fresh()), Some(expected_token)).await;

    let body = serde_json::json!({
        "setup_token": random_token(),
        "password": random_strong_password()
    });

    let req = post_setup_request(&app, &body);
    let response = app.router.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let json = body_json(response).await;
    assert_eq!(json["error"], "invalid_setup_token");
}

#[tokio::test]
async fn setup_rejects_already_initialized_system_with_409() {
    let setup_token = random_token();
    let app = build_bootstrap_app(
        Arc::new(FakeUserRepo::initialized()),
        Some(setup_token.clone()),
    )
    .await;

    let body = serde_json::json!({
        "setup_token": setup_token,
        "password": random_strong_password()
    });

    let req = post_setup_request(&app, &body);
    let response = app.router.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);

    let json = body_json(response).await;
    assert_eq!(json["error"], "already_initialized");
}

#[tokio::test]
async fn setup_rejects_missing_token_in_memory_with_503() {
    let app = build_bootstrap_app(Arc::new(FakeUserRepo::fresh()), None).await;

    let body = serde_json::json!({
        "setup_token": random_token(),
        "password": random_strong_password()
    });

    let req = post_setup_request(&app, &body);
    let response = app.router.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    let json = body_json(response).await;
    assert_eq!(json["error"], "setup_token_missing");
}

#[tokio::test]
async fn setup_succeeds_with_correct_token_and_returns_api_key() {
    let setup_token = random_token();
    let app = build_bootstrap_app(Arc::new(FakeUserRepo::fresh()), Some(setup_token.clone())).await;

    let body = serde_json::json!({
        "setup_token": setup_token,
        "password": random_strong_password()
    });

    let req = post_setup_request(&app, &body);
    let response = app.router.oneshot(req).await.unwrap();
    let status = response.status();
    let json = body_json(response).await;
    assert_eq!(status, StatusCode::OK, "setup failed: {json}");
    let api_key = json["api_key"].as_str().expect("api_key must be present");
    assert!(
        api_key.starts_with("rk-"),
        "api_key should start with 'rk-'"
    );
}

#[tokio::test]
async fn get_login_replaces_an_invalid_csrf_cookie_with_a_fresh_token() {
    let guard = Arc::new(CsrfGuard::from_persistent_secret(
        b"bootstrap-test-csrf-secret-key",
    ));
    let api_key_repo: Arc<dyn ApiKeyRepositoryPort> =
        Arc::new(cortex_test_support::FakeApiKeyRepository::default());
    let usecases = make_usecases(Arc::new(FakeUserRepo::fresh()), None, vec![], api_key_repo);
    let app =
        laravel_app::build_test_app_with_usecases(usecases, None, Some(guard.clone()), None).await;

    let incoming_token = "A".repeat(43);
    let request = Request::builder()
        .method(Method::GET)
        .uri("/login")
        .header("cookie", format!("csrf_token={incoming_token}"))
        .body(laravel::axum::body::Body::empty())
        .unwrap();
    let response = app.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let set_cookie = response
        .headers()
        .get(laravel::axum::http::header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let json = body_json(response).await;
    let new_token = json["csrf_token"].as_str().unwrap();
    assert_ne!(new_token, &incoming_token);
    assert_eq!(
        guard.validate_for(Some(new_token), Some(new_token), None),
        CsrfValidation::Valid
    );
    assert!(set_cookie.contains(new_token));

    // Without any incoming cookie, GET /login also generates a fresh token
    let request = Request::builder()
        .method(Method::GET)
        .uri("/login")
        .body(laravel::axum::body::Body::empty())
        .unwrap();
    let response = app.router.oneshot(request).await.unwrap();
    let json = body_json(response).await;
    let token = json["csrf_token"].as_str().unwrap();
    assert_eq!(
        guard.validate_for(Some(token), Some(token), None),
        CsrfValidation::Valid
    );
}

#[tokio::test]
async fn health_check_http_get_returns_app_name_and_version() {
    let app = build_bootstrap_app(Arc::new(FakeUserRepo::fresh()), None).await;

    let request = Request::builder()
        .method(Method::GET)
        .uri("/health")
        .body(laravel::axum::body::Body::empty())
        .unwrap();

    let response = app.router.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let json = body_json(response).await;
    assert_eq!(json["app_name"], "Rook");
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(json["status"], "no_providers_configured");
}
