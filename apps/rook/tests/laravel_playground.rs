#[path = "support/laravel_fixture.rs"]
mod fixture;

use std::net::SocketAddr;

use fixture::build_fixture_container;
use reqwest::{header::HOST, RequestBuilder, StatusCode};
use rook::{config::RookConfig, di::RookContainer, server};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

const TEST_ADMIN_USERNAME: &str = "admin";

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

fn test_config(database_path: &std::path::Path, grant: Option<(&str, &str)>) -> RookConfig {
    let endpoint_policy = match grant {
        Some((connection_id, origin)) => format!(
            "[provider_endpoint_policy]\ngrants = [{{ connection_id = {connection_id:?}, allowed_origins = [{origin:?}] }}]"
        ),
        None => String::new(),
    };
    let config: RookConfig = toml::from_str(&format!(
        r#"
[server]
host = "127.0.0.1"
port = 0
[routing]
strategy = "priority"
[cache]
enabled = false
ttl_secs = 60
[auth.api_keys]
enabled = true
allow_env_fallback = false
[rate_limiting]
enabled = false
[provider_crud]
enabled = true
[database]
db_path = {:?}
{endpoint_policy}
"#,
        database_path.display().to_string()
    ))
    .expect("test config parses");
    #[cfg(unix)]
    let config = {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let mut config = config;
        static NEXT_CODEX_STATE_DIR: AtomicUsize = AtomicUsize::new(0);
        let state_dir = database_path
            .parent()
            .expect("database path has a parent")
            .join(format!(
                "codex-state-test-{}",
                NEXT_CODEX_STATE_DIR.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&state_dir)
            .expect("Codex state directory is private and unique");
        config.server.codex_accounts = Some(rook::config::CodexAccountsConfig {
            enabled: true,
            client_id: rook::config::default_codex_client_id(),
            state_dir: Some(state_dir),
        });
        config
    };
    config
}

fn with_host(request: RequestBuilder) -> RequestBuilder {
    request.header(HOST, "localhost")
}

fn with_session(request: RequestBuilder, token: &str, csrf_token: &str) -> RequestBuilder {
    request
        .header(
            "cookie",
            format!("auth_token={token}; csrf_token={csrf_token}"),
        )
        .header("x-csrf-token", csrf_token)
}

fn fixture_password() -> String {
    let mut password = uuid::Uuid::new_v4().simple().to_string();
    password.push_str("A!1");
    password
}

fn loopback_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("build loopback test client")
}

async fn login(container: &RookContainer, password: &str) -> (String, String) {
    let session = container
        .usecases
        .login
        .execute(rook_usecases::LoginInput {
            username: TEST_ADMIN_USERNAME.to_owned(),
            password: password.to_owned(),
        })
        .await
        .expect("admin session is created");
    let csrf_token = container
        .laravel_csrf_guard
        .generate_token_for(Some(&session.token))
        .expect("CSRF token is generated");
    (session.token, csrf_token)
}

async fn authenticate(container: &RookContainer, password: &str) -> (String, String) {
    container
        .usecases
        .set_admin_password
        .execute(rook_usecases::SetAdminPasswordInput {
            new_password: password.to_owned(),
        })
        .await
        .expect("admin password is set");
    login(container, password).await
}

async fn setup_granted_provider(
    database_path: &std::path::Path,
    upstream_uri: &str,
) -> (
    RookContainer,
    String,
    JoinHandle<Result<(), std::io::Error>>,
    reqwest::Client,
    String,
    String,
) {
    let config = test_config(database_path, None);
    let container = build_fixture_container(&config)
        .await
        .expect("container builds");
    let password = fixture_password();
    let (session_token, csrf_token) = authenticate(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let response = with_session(
        with_host(client.post(format!("{base_url}/api/providers"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-playground",
        "authType": "apiKey",
        "name": "Playground OpenAI",
        "priority": 1,
        "isActive": false,
        "credentials": {"apiKey": "synthetic-playground-key"},
        "config": {
            "maxConcurrent": 4,
            "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
            "defaultModel": "o1-preview",
            "baseUrl": format!("{upstream_uri}/v1"),
            "apiFormat": "openai"
        }
    }))
    .send()
    .await
    .expect("provider creation reaches Rook");
    assert_eq!(response.status(), StatusCode::CREATED);
    let created: Value = response.json().await.expect("created provider JSON");
    let connection_id = created["id"].as_str().expect("connection id");
    let updated_at = created["updatedAt"].as_str().expect("updatedAt");

    server.abort();
    let _ = server.await;
    container
        .shutdown()
        .await
        .expect("initial container shuts down");
    drop(container);

    let granted_config = test_config(database_path, Some((connection_id, upstream_uri)));
    let container = build_fixture_container(&granted_config)
        .await
        .expect("granted container builds");
    let (session_token, csrf_token) = login(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;

    let activate = with_session(
        with_host(client.put(format!("{base_url}/api/providers/{connection_id}"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "expectedUpdatedAt": updated_at,
        "isActive": true
    }))
    .send()
    .await
    .expect("provider activation reaches Rook");
    assert_eq!(activate.status(), StatusCode::OK);

    (
        container,
        base_url,
        server,
        client,
        session_token,
        csrf_token,
    )
}

#[tokio::test]
async fn playground_chat_requires_session_and_csrf() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"), None);
    let container = build_fixture_container(&config)
        .await
        .expect("container builds");
    let password = fixture_password();
    let (session_token, csrf_token) = authenticate(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let payload = json!({
        "model": "o1-preview",
        "messages": [{"role": "user", "content": "Hello"}]
    });

    // 1. Unauthenticated request -> 401
    let unauth = with_host(client.post(format!("{base_url}/api/playground/chat")))
        .json(&payload)
        .send()
        .await
        .expect("unauthenticated request reaches Rook");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // 2. Authenticated without CSRF header -> 403
    let missing_csrf = with_host(client.post(format!("{base_url}/api/playground/chat")))
        .header(
            "cookie",
            format!("auth_token={session_token}; csrf_token={csrf_token}"),
        )
        .json(&payload)
        .send()
        .await
        .expect("missing CSRF request reaches Rook");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    // 3. Authenticated with mismatched CSRF header -> 403
    let bad_csrf = with_host(client.post(format!("{base_url}/api/playground/chat")))
        .header(
            "cookie",
            format!("auth_token={session_token}; csrf_token={csrf_token}"),
        )
        .header("x-csrf-token", "wrong-token")
        .json(&payload)
        .send()
        .await
        .expect("bad CSRF request reaches Rook");
    assert_eq!(bad_csrf.status(), StatusCode::FORBIDDEN);

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn playground_chat_routes_non_streaming_and_streaming_completions() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let upstream = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "object": "list",
                "data": [{"id": "o1-preview", "object": "model", "owned_by": "openai"}]
            })),
        )
        .mount(&upstream)
        .await;

    let sse_body = concat!(
        "data: {\"id\":\"chatcmpl-stream-1\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hello \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-stream-1\",\"object\":\"chat.completion.chunk\",\"created\":1700000000,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"playground!\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n"
    );

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(move |req: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
            if body.get("stream").and_then(Value::as_bool) == Some(true) {
                ResponseTemplate::new(StatusCode::OK.as_u16())
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body)
            } else {
                ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                    "id": "chatcmpl-json-1",
                    "object": "chat.completion",
                    "created": 1700000000,
                    "model": "o1-preview",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "Hello from Rook!"},
                        "finish_reason": "stop"
                    }],
                    "usage": {
                        "prompt_tokens": 8,
                        "completion_tokens": 4,
                        "total_tokens": 12
                    }
                }))
            }
        })
        .mount(&upstream)
        .await;

    let (_container, base_url, server, client, session_token, csrf_token) =
        setup_granted_provider(&data_dir.path().join("rook.db"), &upstream.uri()).await;

    // Non-streaming request
    let json_resp = with_session(
        with_host(client.post(format!("{base_url}/api/playground/chat"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "model": "o1-preview",
        "stream": false,
        "messages": [{"role": "user", "content": "Say hello"}]
    }))
    .send()
    .await
    .expect("non-streaming playground request succeeds");
    assert_eq!(json_resp.status(), StatusCode::OK);
    let body: Value = json_resp.json().await.expect("JSON response");
    assert_eq!(body["choices"][0]["message"]["content"], "Hello from Rook!");
    assert_eq!(body["usage"]["total_tokens"], 12);

    // Streaming request
    let stream_resp = with_session(
        with_host(client.post(format!("{base_url}/api/playground/chat"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "model": "o1-preview",
        "stream": true,
        "messages": [{"role": "user", "content": "Stream hello"}]
    }))
    .send()
    .await
    .expect("streaming playground request succeeds");
    assert_eq!(stream_resp.status(), StatusCode::OK);
    assert!(stream_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/event-stream")));
    let sse_text = stream_resp.text().await.expect("SSE text");
    assert!(sse_text.contains("Hello "));
    assert!(sse_text.contains("playground!"));
    assert!(sse_text.contains("data: [DONE]"));

    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn playground_chat_enforces_api_key_restrictions() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let upstream = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "object": "list",
                "data": [{"id": "o1-preview", "object": "model", "owned_by": "openai"}]
            })),
        )
        .mount(&upstream)
        .await;

    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "id": "chatcmpl-scoped-1",
                "object": "chat.completion",
                "created": 1700000000,
                "model": "o1-preview",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "Allowed!"},
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 5,
                    "completion_tokens": 2,
                    "total_tokens": 7
                }
            })),
        )
        .mount(&upstream)
        .await;

    let (_container, base_url, server, client, session_token, csrf_token) =
        setup_granted_provider(&data_dir.path().join("rook.db"), &upstream.uri()).await;

    // Create a restricted API key allowing only "gpt-4o-mini"
    let key_resp = with_session(
        with_host(client.post(format!("{base_url}/api/api-keys"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "Restricted Key",
        "scopes": ["chat:write"],
        "tier": "enterprise",
        "allowedModels": ["gpt-4o-mini"],
        "allowedProviders": []
    }))
    .send()
    .await
    .expect("create API key succeeds");
    assert_eq!(key_resp.status(), StatusCode::CREATED);
    let key_json: Value = key_resp.json().await.expect("key JSON");
    let key_id = key_json["key"]["id"].as_str().expect("key ID exists");

    // 1. Disallowed model is blocked with 403 model_not_allowed
    let blocked = with_session(
        with_host(client.post(format!("{base_url}/api/playground/chat"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "apiKeyId": key_id,
        "model": "o1-preview",
        "stream": false,
        "messages": [{"role": "user", "content": "Should be denied"}]
    }))
    .send()
    .await
    .expect("scoped request reaches Rook");
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    let blocked_json: Value = blocked.json().await.expect("error JSON");
    assert_eq!(blocked_json["error"]["code"], "model_not_allowed");

    // 2. Nonexistent API key returns 404 api_key_not_found
    let missing_key = with_session(
        with_host(client.post(format!("{base_url}/api/playground/chat"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "apiKeyId": "nonexistent-key-id",
        "model": "o1-preview",
        "stream": false,
        "messages": [{"role": "user", "content": "Hello"}]
    }))
    .send()
    .await
    .expect("missing key request reaches Rook");
    assert_eq!(missing_key.status(), StatusCode::NOT_FOUND);
    let missing_json: Value = missing_key.json().await.expect("error JSON");
    assert_eq!(missing_json["error"]["code"], "api_key_not_found");

    // 3. Revoked API key returns 403 api_key_inactive
    let revoke_resp = with_session(
        with_host(client.delete(format!("{base_url}/api/api-keys/{key_id}"))),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("revoke API key succeeds");
    assert!(revoke_resp.status().is_success());

    let revoked_call = with_session(
        with_host(client.post(format!("{base_url}/api/playground/chat"))),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "apiKeyId": key_id,
        "model": "gpt-4o-mini",
        "stream": false,
        "messages": [{"role": "user", "content": "Hello"}]
    }))
    .send()
    .await
    .expect("revoked key request reaches Rook");
    assert_eq!(revoked_call.status(), StatusCode::FORBIDDEN);
    let revoked_json: Value = revoked_call.json().await.expect("error JSON");
    assert_eq!(revoked_json["error"]["code"], "api_key_inactive");

    server.abort();
    let _ = server.await;
}
