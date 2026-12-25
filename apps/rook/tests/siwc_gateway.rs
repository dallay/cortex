//! Gateway E2E for Sign in with ChatGPT (ADR-0002, VS-1), fixture-only.
//!
//! A real Rook HTTP application talks to a mocked loopback upstream through
//! the compile-time SIWC test seam. Nothing contacts OpenAI.
#![cfg(unix)]

use std::os::unix::fs::DirBuilderExt;
use std::sync::Arc;

use encryption_inmemory::AesGcmKeyManager;
use providers_openai::siwc::oauth::SiwcEndpoints;
use providers_openai::siwc::store::SiwcStore;
use reqwest::{header::HOST, RequestBuilder, StatusCode};
use rook::{config::RookConfig, di::RookContainer, server};
use rook_core::siwc::{HostId, RegistrationId, SiwcCredentials, SiwcModel, SIWC_REQUESTED_SCOPES};
use serde_json::{json, Value};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const CANARY_ACCESS: &str = "synthetic-siwc-access-canary";
const CANARY_REFRESH: &str = "synthetic-siwc-refresh-canary";
const CANARY_ID_TOKEN: &str = "synthetic-siwc-idtoken-canary.x.y";
const MODEL: &str = "siwc-fixture-model";

fn assert_no_canary(text: &str) {
    // Failure messages name the canary kind only: never the value or the
    // rendered payload, so a failing assertion cannot echo secrets.
    for (kind, canary) in [
        ("access token", CANARY_ACCESS),
        ("refresh token", CANARY_REFRESH),
        ("ID token", CANARY_ID_TOKEN),
    ] {
        assert!(!text.contains(canary), "{kind} canary leaked");
    }
}

fn key() -> Arc<AesGcmKeyManager> {
    let passphrase = uuid::Uuid::new_v4().to_string();
    let salt = {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        URL_SAFE_NO_PAD.encode(uuid::Uuid::new_v4().as_bytes())
    };
    Arc::new(AesGcmKeyManager::from_passphrase_and_salt(&passphrase, &salt).unwrap())
}

fn credentials(issuer: &str) -> SiwcCredentials {
    SiwcCredentials {
        client_id: "synthetic-issued-client".into(),
        access_token: CANARY_ACCESS.into(),
        refresh_token: CANARY_REFRESH.into(),
        id_token: Some(CANARY_ID_TOKEN.into()),
        expires_at: chrono::Utc::now().timestamp() + 3600,
        granted_scopes: SIWC_REQUESTED_SCOPES
            .split_whitespace()
            .map(str::to_owned)
            .collect(),
        issuer: issuer.into(),
        account_sub: "synthetic-subject".into(),
        email: None,
        authorized_host_id: HostId::generate(),
    }
}

fn config(root: &std::path::Path, state_dir: &std::path::Path) -> RookConfig {
    toml::from_str(&format!(
        r#"
[server]
host = "127.0.0.1"
port = 0
[server.siwc]
state_dir = {state_dir:?}
[routing]
strategy = "priority"
[cache]
enabled = true
ttl_secs = 60
[auth.api_keys]
enabled = true
allow_env_fallback = false
[rate_limiting]
enabled = false
[provider_crud]
enabled = true
[database]
db_path = {db:?}
"#,
        state_dir = state_dir.display().to_string(),
        db = root.join("rook.db").display().to_string(),
    ))
    .expect("test config parses")
}

fn with_session(request: RequestBuilder, token: &str, csrf: &str) -> RequestBuilder {
    request
        .header(HOST, "localhost")
        .header("cookie", format!("auth_token={token}; csrf_token={csrf}"))
        .header("x-csrf-token", csrf)
}

struct Env {
    _root: tempfile::TempDir,
    upstream: MockServer,
    base: String,
    client: reqwest::Client,
    session: (String, String),
    registration: RegistrationId,
    _server: tokio::task::JoinHandle<Result<(), std::io::Error>>,
    _container: RookContainer,
}

impl Env {
    async fn start() -> Self {
        let root = tempfile::tempdir().unwrap();
        let state_dir = root.path().join("siwc");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&state_dir)
            .unwrap();
        let upstream = MockServer::start().await;
        let sse = [
            json!({"type": "response.output_text.delta", "delta": "Hello from SIWC"}),
            json!({"type": "response.completed", "response": {"status": "completed",
                "usage": {"input_tokens": 5, "output_tokens": 3, "total_tokens": 8}}}),
        ]
        .iter()
        .map(|e| format!("event: {}\ndata: {e}\n\n", e["type"].as_str().unwrap()))
        .collect::<String>();
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse),
            )
            .mount(&upstream)
            .await;

        // Seed a registration offline, then release the single-owner lock.
        let key = key();
        let registration = RegistrationId::generate();
        {
            let store = SiwcStore::open(&state_dir, key.clone()).unwrap();
            store.ensure_host_id().unwrap();
            store
                .insert(&registration, "Fixture", credentials(&upstream.uri()))
                .unwrap();
            store
                .set_models(
                    &registration,
                    vec![SiwcModel {
                        slug: MODEL.into(),
                        display_name: None,
                    }],
                )
                .unwrap();
        }

        let config = config(root.path(), &state_dir);
        let endpoints = SiwcEndpoints::loopback(&upstream.uri()).unwrap();
        let container =
            RookContainer::build_with_siwc_test_endpoints(&config, Some(key), endpoints)
                .await
                .expect("container builds with SIWC");
        container
            .usecases
            .ensure_admin_user
            .execute()
            .await
            .unwrap();
        let password = format!("Fake-Test-Pass-{}!", uuid::Uuid::new_v4().simple());
        container
            .usecases
            .set_admin_password
            .execute(rook_usecases::SetAdminPasswordInput {
                new_password: password.clone(),
            })
            .await
            .unwrap();
        let session = container
            .usecases
            .login
            .execute(rook_usecases::LoginInput {
                username: "admin".into(),
                password,
            })
            .await
            .unwrap();
        let csrf = container
            .laravel_csrf_guard
            .generate_token_for(Some(&session.token))
            .unwrap();

        let application = server::build_application(&container);
        application.boot().await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let service = application
            .into_router()
            .into_make_service_with_connect_info::<std::net::SocketAddr>();
        let server = tokio::spawn(async move { laravel::axum::serve(listener, service).await });
        Self {
            _root: root,
            upstream,
            base: format!("http://{address}"),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            session: (session.token, csrf),
            registration,
            _server: server,
            _container: container,
        }
    }

    fn provider_id(&self) -> String {
        format!("chatgpt-siwc:{}", self.registration.as_str())
    }

    async fn api_key(&self, allowed_providers: &[&str]) -> String {
        let response = self.create_key(allowed_providers).await;
        assert_eq!(response.status(), StatusCode::CREATED);
        let body: Value = response.json().await.unwrap();
        body["plaintextKey"].as_str().unwrap().to_owned()
    }

    async fn create_key(&self, allowed_providers: &[&str]) -> reqwest::Response {
        with_session(
            self.client.post(format!("{}/api/api-keys", self.base)),
            &self.session.0,
            &self.session.1,
        )
        .json(&json!({
            "label": "SIWC fixture key",
            "scopes": ["chat:read", "chat:write"],
            "tier": "free",
            "allowedProviders": allowed_providers,
        }))
        .send()
        .await
        .unwrap()
    }

    async fn responses(&self, key: &str, stream: bool) -> reqwest::Response {
        self.client
            .post(format!("{}/v1/responses", self.base))
            .header(HOST, "localhost")
            .bearer_auth(key)
            .json(&json!({"model": MODEL, "input": "Hello", "stream": stream}))
            .send()
            .await
            .unwrap()
    }

    async fn upstream_calls(&self) -> usize {
        self.upstream
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .filter(|r| r.url.path() == "/v1/responses")
            .count()
    }

    async fn models(&self, key: &str) -> String {
        self.client
            .get(format!("{}/v1/models", self.base))
            .header(HOST, "localhost")
            .bearer_auth(key)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn only_an_exclusively_pinned_key_reaches_siwc_through_responses() {
    let env = Env::start().await;
    let pinned = env.api_key(&[&env.provider_id()]).await;
    let unrestricted = env.api_key(&[]).await;

    // Mixed allowlists are rejected outright, never narrowed into a pin, and an
    // unregistered pin never becomes an unrestricted key.
    for providers in [
        vec![env.provider_id(), "openai".to_owned()],
        vec![format!(
            "chatgpt-siwc:{}",
            RegistrationId::generate().as_str()
        )],
    ] {
        let providers: Vec<&str> = providers.iter().map(String::as_str).collect();
        let response = env.create_key(&providers).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{providers:?}");
    }

    // Discovery is pinned too.
    assert!(env.models(&pinned).await.contains(MODEL));
    assert!(!env.models(&unrestricted).await.contains(MODEL));

    // Unrestricted keys never dispatch.
    let response = env.responses(&unrestricted, false).await;
    assert!(!response.status().is_success(), "{}", response.status());
    assert_no_canary(&response.text().await.unwrap());
    // Chat Completions is not a SIWC surface, even for the pinned key.
    let chat = env
        .client
        .post(format!("{}/v1/chat/completions", env.base))
        .header(HOST, "localhost")
        .bearer_auth(&pinned)
        .json(&json!({"model": MODEL, "messages": [{"role": "user", "content": "Hello"}]}))
        .send()
        .await
        .unwrap();
    assert!(!chat.status().is_success(), "{}", chat.status());
    assert_eq!(
        env.upstream_calls().await,
        0,
        "no upstream call for denied requests"
    );

    // The pinned key succeeds, non-streaming and streaming.
    let response = env.responses(&pinned, false).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    assert!(body.contains("Hello from SIWC"), "{body}");
    assert_no_canary(&body);
    let stream = env.responses(&pinned, true).await;
    assert_eq!(stream.status(), StatusCode::OK);
    let stream = stream.text().await.unwrap();
    assert!(stream.contains("Hello from SIWC"), "{stream}");
    assert_no_canary(&stream);
    // Pinned requests bypass the response cache: each reaches the upstream.
    let _ = env.responses(&pinned, false).await;
    assert_eq!(env.upstream_calls().await, 3);

    // Only the documented payload, with the registration's own token.
    for request in env.upstream.received_requests().await.unwrap() {
        assert_eq!(
            request.headers["authorization"],
            format!("Bearer {CANARY_ACCESS}").as_str()
        );
        let payload: Value = serde_json::from_slice(&request.body).unwrap();
        assert_eq!(payload["store"], false);
        assert_eq!(payload["model"], MODEL);
    }
}

#[tokio::test]
async fn management_requires_an_admin_session_and_csrf_before_any_effect() {
    let env = Env::start().await;
    let (token, csrf) = env.session.clone();
    let accounts = format!("{}/api/siwc/accounts", env.base);
    let disable = format!("{accounts}/{}/disable", env.registration.as_str());
    let enable = format!("{accounts}/{}/enable", env.registration.as_str());
    let delete = format!("{accounts}/{}", env.registration.as_str());
    let pinned = env.api_key(&[&env.provider_id()]).await;

    // No session.
    for request in [
        env.client.get(&accounts),
        env.client.post(&disable),
        env.client.delete(&delete),
    ] {
        let response = request.header(HOST, "localhost").send().await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    // A client API key is not a management credential.
    let response = env
        .client
        .get(&accounts)
        .header(HOST, "localhost")
        .bearer_auth(&pinned)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    // Session without CSRF cannot change state.
    for request in [env.client.post(&disable), env.client.delete(&delete)] {
        let response = request
            .header(HOST, "localhost")
            .header("cookie", format!("auth_token={token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
    // Wrong CSRF token.
    let response = with_session(env.client.post(&disable), &token, "not-the-token")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // Still ready: the denied requests had no effect.
    let listing = with_session(env.client.get(&accounts), &token, &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(listing.status(), StatusCode::OK);
    assert_eq!(listing.headers()["cache-control"], "no-store");
    let listing = listing.text().await.unwrap();
    assert_no_canary(&listing);
    let listing: Value = serde_json::from_str(&listing).unwrap();
    assert_eq!(listing["accounts"][0]["state"], "ready");
    assert!(listing["hostId"].is_string());

    // Disable stops dispatch without any upstream call.
    let response = with_session(env.client.post(&disable), &token, &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    let denied = env.responses(&pinned, false).await;
    assert!(!denied.status().is_success());
    assert_eq!(env.upstream_calls().await, 0);
    let response = with_session(env.client.post(&enable), &token, &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
    assert_eq!(env.responses(&pinned, false).await.status(), StatusCode::OK);

    // Unknown or malformed registration IDs are not found.
    for id in ["not-a-uuid", "00000000-0000-4000-8000-000000000000"] {
        let response = with_session(
            env.client.post(format!("{accounts}/{id}/disable")),
            &token,
            &csrf,
        )
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    // Disconnect: revocation cannot be confirmed by this fixture, so the
    // outcome is reported honestly and credentials are cleared anyway.
    let response = with_session(env.client.delete(&delete), &token, &csrf)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let outcome: Value = response.json().await.unwrap();
    assert_eq!(outcome["outcome"], "revocation_unconfirmed");
    let calls = env.upstream_calls().await;
    let after = env.responses(&pinned, false).await;
    assert!(!after.status().is_success());
    assert_eq!(
        env.upstream_calls().await,
        calls,
        "no request after disconnect"
    );
    assert!(!env.models(&pinned).await.contains(MODEL));
}
