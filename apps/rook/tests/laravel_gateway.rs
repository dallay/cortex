#[path = "support/laravel_fixture.rs"]
mod fixture;

use fixture::build_fixture_container;

use std::{net::SocketAddr, time::Duration};

#[cfg(unix)]
use std::{
    os::unix::fs::DirBuilderExt,
    sync::atomic::{AtomicUsize, Ordering},
};

use reqwest::{header::HOST, RequestBuilder, StatusCode};
use rook::{config::RookConfig, di::RookContainer, server};
use rook_core::{ModelId, ProviderRegistryPort};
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

fn test_config(database_path: &std::path::Path) -> RookConfig {
    test_config_with_endpoint_grant(database_path, None)
}

fn test_config_for_auth_boundary(database_path: &std::path::Path) -> RookConfig {
    let mut config = test_config(database_path);
    config.provider_crud.enabled = false;
    config.server.codex_accounts = None;
    config
}

fn test_config_with_endpoint_grant(
    database_path: &std::path::Path,
    endpoint_grant: Option<(&str, &str)>,
) -> RookConfig {
    let grants = endpoint_grant.into_iter().collect::<Vec<_>>();
    test_config_with_endpoint_grants(database_path, &grants)
}

fn test_config_with_endpoint_grants(
    database_path: &std::path::Path,
    endpoint_grants: &[(&str, &str)],
) -> RookConfig {
    let endpoint_policy = if endpoint_grants.is_empty() {
        String::new()
    } else {
        let grants = endpoint_grants
            .iter()
            .map(|(connection_id, origin)| {
                format!("{{ connection_id = {connection_id:?}, allowed_origins = [{origin:?}] }}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("[provider_endpoint_policy]\ngrants = [{grants}]")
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

fn test_config_with_rate_limit_rules(database_path: &std::path::Path) -> RookConfig {
    let mut config = test_config(database_path);
    config.rate_limiting.enabled = true;
    config
}

fn with_host(request: RequestBuilder) -> RequestBuilder {
    request.header(HOST, "localhost")
}

async fn upstream_chat_calls(upstream: &MockServer, prompt: &str) -> usize {
    upstream
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .filter(|request| {
            request.url.path() == "/v1/chat/completions"
                && serde_json::from_slice::<Value>(&request.body)
                    .is_ok_and(|body| body["messages"][0]["content"] == prompt)
        })
        .count()
}

async fn chat_completion(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    prompt: &str,
) -> reqwest::Response {
    with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .bearer_auth(api_key)
        .json(&json!({
            "model": "o1-preview",
            "messages": [{"role": "user", "content": prompt}]
        }))
        .send()
        .await
        .expect("cache probe chat request reaches Laravel")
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
    password.push('A');
    password.push('!');
    password.push('1');
    password
}

fn loopback_client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("build loopback test client")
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

#[tokio::test]
async fn health_returns_documented_snapshot_without_authentication() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let response = with_host(client.get(format!("{base_url}/health")))
        .send()
        .await
        .expect("health request reaches Laravel");

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .json::<Value>()
            .await
            .expect("health response is JSON"),
        json!({
            "status": "no_providers_configured",
            "app_name": "Rook",
            "version": env!("CARGO_PKG_VERSION"),
            "providers": [],
            "cache_stats": {
                "entries": 0,
                "evictions": 0,
                "hit_rate": 0.0,
                "hits": 0,
                "max_entries": 0,
                "misses": 0,
                "utilization": null
            }
        })
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn bootstrap_mode_rejects_management_and_client_api_before_authentication() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config_for_auth_boundary(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();
    let expected_error = json!({
        "error": "bootstrap_required",
        "message": "Rook is in bootstrap mode. Set the admin password before using this endpoint."
    });

    let management = with_host(client.get(format!("{base_url}/api/me")))
        .send()
        .await
        .expect("management request reaches Laravel");
    assert_eq!(management.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        management.json::<Value>().await.expect("error is JSON"),
        expected_error
    );

    let telemetry = with_host(client.get(format!("{base_url}/api/telemetry/summary")))
        .send()
        .await
        .expect("telemetry request reaches Laravel");
    assert_eq!(telemetry.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        telemetry.json::<Value>().await.expect("error is JSON"),
        expected_error
    );

    let chat = with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .json(&json!({}))
        .send()
        .await
        .expect("client API request reaches Laravel");
    assert_eq!(chat.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        chat.json::<Value>().await.expect("error is JSON"),
        expected_error
    );

    let responses = with_host(client.post(format!("{base_url}/v1/responses")))
        .json(&json!({"model": "gpt-4o-mini", "input": "hello"}))
        .send()
        .await
        .expect("Responses request reaches Laravel");
    assert_eq!(responses.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        responses.json::<Value>().await.expect("error is JSON"),
        expected_error
    );

    let messages = with_host(client.post(format!("{base_url}/v1/messages")))
        .json(&json!({"model": "gpt-4o-mini", "max_tokens": 32, "messages": []}))
        .send()
        .await
        .expect("Messages request reaches Laravel");
    assert_eq!(messages.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        messages.json::<Value>().await.expect("error is JSON"),
        expected_error
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn chat_rejects_missing_api_key_before_provider_execution() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config_for_auth_boundary(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let response = with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .json(&json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .expect("chat request reaches Laravel");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let body: Value = response.json().await.expect("error response is JSON");
    assert_eq!(
        body,
        json!({
            "error": {
                "code": "MISSING_API_KEY",
                "message": "Missing API key",
                "retry_after": null
            }
        })
    );

    let responses = with_host(client.post(format!("{base_url}/v1/responses")))
        .json(&json!({"model": "gpt-4o-mini", "input": "hello"}))
        .send()
        .await
        .expect("unauthenticated Responses request reaches Laravel");
    assert_eq!(responses.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        responses
            .json::<Value>()
            .await
            .expect("error response is JSON"),
        body
    );

    let messages = with_host(client.post(format!("{base_url}/v1/messages")))
        .header("anthropic-version", "2023-06-01")
        .json(&json!({"model": "gpt-4o-mini", "max_tokens": 32, "messages": []}))
        .send()
        .await
        .expect("unauthenticated Messages request reaches Laravel");
    assert_eq!(messages.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        messages
            .json::<Value>()
            .await
            .expect("error response is JSON"),
        body
    );

    server.abort();
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn me_returns_legacy_missing_auth_error_after_bootstrap() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let response = with_host(loopback_client().get(format!("{base_url}/api/me")))
        .send()
        .await
        .expect("unauthorized current-user request reaches Laravel");

    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        response
            .json::<Value>()
            .await
            .expect("error response is JSON"),
        json!({
            "error": {
                "code": "MISSING_AUTH_TOKEN",
                "message": "Missing auth token",
                "retry_after": null
            }
        })
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn usage_history_requires_admin_session_and_returns_empty_accounting() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let unauthorized = with_host(client.get(format!("{base_url}/api/usage")))
        .send()
        .await
        .expect("unauthorized usage request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let response = client
        .get(format!("{base_url}/api/usage"))
        .header(HOST, "localhost")
        .header(
            "cookie",
            format!("auth_token={session_token}; csrf_token={csrf_token}"),
        )
        .send()
        .await
        .expect("authenticated usage request reaches Laravel");
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.expect("usage list is JSON");
    assert_eq!(body["entries"], json!([]));
    assert_eq!(body["total"], 0);

    let quota_unauthorized = with_host(client.get(format!("{base_url}/api/providers/quota")))
        .send()
        .await
        .expect("unauthorized quota request reaches Laravel");
    assert_eq!(quota_unauthorized.status(), StatusCode::UNAUTHORIZED);
    let quota = with_session(
        client
            .get(format!("{base_url}/api/providers/quota"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("empty provider quota reaches Laravel");
    assert_eq!(quota.status(), StatusCode::OK);
    let quota: Value = quota.json().await.expect("empty quota is JSON");
    let quota_items = quota["items"].as_array().expect("quota items are an array");
    assert!(!quota_items.is_empty());
    assert!(quota_items
        .iter()
        .all(|item| item["connectionCount"] == 0 && item["allTime"]["availability"] == "no_data"));

    let telemetry = with_session(
        client
            .get(format!("{base_url}/api/telemetry/summary"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("empty telemetry summary is admin-only");
    assert_eq!(telemetry.status(), StatusCode::OK);
    assert_eq!(
        telemetry.json::<Value>().await.expect("telemetry is JSON")["providers"],
        json!([])
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_gateway_routes_json_and_sse_and_records_usage() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            if body["messages"][0]["content"] == "disconnect before upstream headers" {
                ResponseTemplate::new(StatusCode::OK.as_u16())
                    .set_delay(Duration::from_secs(2))
                    .set_body_raw("data: [DONE]\n\n", "text/event-stream")
            } else if body["messages"][0]["content"] == "simulate upstream failure" {
                ResponseTemplate::new(StatusCode::BAD_GATEWAY.as_u16()).set_body_json(json!({
                    "error": {"message": "synthetic upstream failure", "type": "server_error"}
                }))
            } else if body["stream"] == true {
                ResponseTemplate::new(StatusCode::OK.as_u16())
                    .set_body_raw(
                        concat!(
                            "data: {\"id\":\"chatcmpl-s04\",\"object\":\"chat.completion.chunk\",\"created\":1735689600,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"chatcmpl-s04\",\"object\":\"chat.completion.chunk\",\"created\":1735689600,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"streamed answer\"},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"chatcmpl-s04\",\"object\":\"chat.completion.chunk\",\"created\":1735689600,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":3,\"total_tokens\":10}}\n\n",
                            "data: [DONE]\n\n"
                        ),
                        "text/event-stream",
                    )
            } else {
                ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                    "id": "chatcmpl-s04-json",
                    "object": "chat.completion",
                    "created": 1735689600,
                    "model": "o1-preview",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "synthetic answer"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16}
                }))
            }
        })
        .mount(&upstream)
        .await;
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

    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds with synthetic encryption config");
    let password = fixture_password();
    let (session_token, csrf_token) = authenticate(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();
    let provider_config = json!({
        "maxConcurrent": 4,
        "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
        "defaultModel": "o1-preview",
        "baseUrl": format!("{}/v1", upstream.uri()),
        "apiFormat": "openai"
    });

    let provider = with_session(
        client
            .post(format!("{base_url}/api/providers"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-s04-loopback",
        "authType": "apiKey",
        "name": "S04 loopback provider",
        "priority": 1,
        "isActive": false,
        "credentials": {"apiKey": "synthetic-s04-upstream-key"},
        "config": provider_config
    }))
    .send()
    .await
    .expect("provider connection is created over Laravel");
    assert_eq!(provider.status(), StatusCode::CREATED);
    let provider: Value = provider.json().await.expect("provider connection is JSON");
    let connection_id = provider["id"].as_str().expect("connection ID exists");
    let updated_at = provider["updatedAt"]
        .as_str()
        .expect("update timestamp exists");

    server.abort();
    let _ = server.await;
    container
        .shutdown()
        .await
        .expect("initial container shuts down");

    let mut config = test_config_with_endpoint_grant(
        &data_dir.path().join("rook.db"),
        Some((connection_id, &upstream.uri())),
    );
    config.cache.enabled = true;
    config.cache.ttl_secs = 5;
    let container = build_fixture_container(&config)
        .await
        .expect("container builds with a connection-scoped loopback grant");
    let (session_token, csrf_token) = login(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;

    let activated_provider = with_session(
        client
            .put(format!("{base_url}/api/providers/{connection_id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"expectedUpdatedAt": updated_at, "isActive": true}))
    .send()
    .await
    .expect("provider is activated under its scoped endpoint grant");
    assert_eq!(activated_provider.status(), StatusCode::OK);
    let registry_details = container
        .usecases
        .fallback_router
        .providers()
        .iter()
        .filter_map(|id| {
            container.usecases.fallback_router.get(id).map(|provider| {
                format!(
                    "{}: available={}, models={:?}, o1-preview capabilities={:?}",
                    id,
                    provider.is_available(),
                    provider.supported_models(),
                    provider.model_capabilities(&ModelId::new("o1-preview"))
                )
            })
        })
        .collect::<Vec<_>>();

    let created_key = with_session(
        client
            .post(format!("{base_url}/api/api-keys"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "S04 loopback client",
        "scopes": ["chat:read", "chat:write"],
        "tier": "free"
    }))
    .send()
    .await
    .expect("client key is created over Laravel");
    assert_eq!(created_key.status(), StatusCode::CREATED);
    let created_key: Value = created_key.json().await.expect("created key is JSON");
    let api_key = created_key["plaintextKey"]
        .as_str()
        .expect("plaintext key is returned once")
        .to_owned();
    let api_key_id = created_key["key"]["id"].as_str().expect("key ID exists");

    let catalog = client
        .get(format!("{base_url}/v1/models"))
        .header(HOST, "localhost")
        .bearer_auth(&api_key)
        .send()
        .await
        .expect("client model catalog reaches Laravel");
    assert_eq!(catalog.status(), StatusCode::OK);
    let catalog: Value = catalog.json().await.expect("model catalog is JSON");
    assert!(
        catalog.to_string().contains("o1-preview"),
        "expected the connected model in catalog, received {catalog}"
    );

    let json_response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header(HOST, "localhost")
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "o1-preview",
            "messages": [{"role": "user", "content": "reply with a short answer"}]
        }))
        .send()
        .await
        .expect("JSON chat request reaches Laravel");
    let json_status = json_response.status();
    let json_headers = json_response.headers().clone();
    let json_body_text = json_response.text().await.expect("chat body is readable");
    let upstream_paths = upstream
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        json_status,
        StatusCode::OK,
        "chat failed with headers {json_headers:?}, body {json_body_text}, upstream paths {upstream_paths:?}, and registry {registry_details:?}"
    );
    assert_eq!(json_headers["x-ratelimit-limit"], "60");
    let json_body: Value = serde_json::from_str(&json_body_text).expect("chat response is JSON");
    assert_eq!(
        json_body["choices"][0]["message"]["content"],
        "synthetic answer"
    );
    assert_eq!(json_body["usage"]["total_tokens"], 16);

    let responses_json = client
        .post(format!("{base_url}/v1/responses"))
        .header(HOST, "localhost")
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "o1-preview",
            "input": "reply with a short answer",
            "max_output_tokens": 256
        }))
        .send()
        .await
        .expect("JSON Responses request reaches Laravel");
    assert_eq!(responses_json.status(), StatusCode::OK);
    let responses_json: Value = responses_json.json().await.expect("Responses body is JSON");
    assert_eq!(responses_json["object"], "response");
    assert_eq!(responses_json["status"], "completed");
    assert_eq!(
        responses_json["output"][0]["content"][0]["text"],
        "synthetic answer"
    );
    assert_eq!(responses_json["usage"]["total_tokens"], 16);

    let sse_response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header(HOST, "localhost")
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "o1-preview",
            "messages": [{"role": "user", "content": "stream a short answer"}],
            "stream": true
        }))
        .send()
        .await
        .expect("SSE chat request reaches Laravel");
    let sse_status = sse_response.status();
    let sse_headers = sse_response.headers().clone();
    let sse_body = sse_response.text().await.expect("SSE body is readable");
    let upstream_paths = upstream
        .received_requests()
        .await
        .unwrap_or_default()
        .iter()
        .map(|request| request.url.path().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        sse_status,
        StatusCode::OK,
        "stream failed with headers {sse_headers:?}, body {sse_body}, upstream paths {upstream_paths:?}, and registry {registry_details:?}"
    );
    assert_eq!(sse_headers["content-type"], "text/event-stream");
    assert!(sse_body.contains("streamed answer"));
    assert!(sse_body.ends_with("data: [DONE]\n\n"));

    let responses_sse = client
        .post(format!("{base_url}/v1/responses"))
        .header(HOST, "localhost")
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "o1-preview",
            "input": "stream a short answer",
            "stream": true
        }))
        .send()
        .await
        .expect("streaming Responses request reaches Laravel");
    assert_eq!(responses_sse.status(), StatusCode::OK);
    assert_eq!(responses_sse.headers()["content-type"], "text/event-stream");
    let responses_sse = responses_sse
        .text()
        .await
        .expect("Responses stream is readable");
    assert!(responses_sse.contains("event: response.created"));
    assert!(responses_sse.contains("event: response.output_text.delta"));
    assert!(responses_sse.contains("streamed answer"));
    assert!(responses_sse.contains("event: response.completed"));

    let messages_json = client
        .post(format!("{base_url}/v1/messages"))
        .header(HOST, "localhost")
        .header("anthropic-version", "2023-06-01")
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "o1-preview",
            "max_tokens": 256,
            "messages": [{"role": "user", "content": "reply with a short answer"}]
        }))
        .send()
        .await
        .expect("Anthropic Messages request reaches Laravel");
    assert_eq!(messages_json.status(), StatusCode::OK);
    let messages_json: Value = messages_json
        .json()
        .await
        .expect("Messages response is JSON");
    assert_eq!(messages_json["type"], "message");
    assert_eq!(messages_json["content"][0]["text"], "synthetic answer");
    assert_eq!(messages_json["stop_reason"], "end_turn");
    assert_eq!(messages_json["usage"]["input_tokens"], 12);
    assert_eq!(messages_json["usage"]["output_tokens"], 4);

    let messages_sse = client
        .post(format!("{base_url}/v1/messages"))
        .header(HOST, "localhost")
        .header("anthropic-version", "2023-06-01")
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "o1-preview",
            "max_tokens": 256,
            "messages": [{"role": "user", "content": "stream a short answer"}],
            "stream": true
        }))
        .send()
        .await
        .expect("streaming Messages request reaches Laravel");
    assert_eq!(messages_sse.status(), StatusCode::OK);
    assert_eq!(messages_sse.headers()["content-type"], "text/event-stream");
    let messages_sse = messages_sse
        .text()
        .await
        .expect("Messages stream is readable");
    assert!(messages_sse.contains("content_block_start"));
    assert!(messages_sse.contains("streamed"));
    assert!(messages_sse.contains("answer"));
    assert!(messages_sse.ends_with("data: [DONE]\n\n"));

    let failure_response = client
        .post(format!("{base_url}/v1/chat/completions"))
        .header(HOST, "localhost")
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "o1-preview",
            "messages": [{"role": "user", "content": "simulate upstream failure"}]
        }))
        .send()
        .await
        .expect("provider failure reaches Laravel");
    assert_eq!(failure_response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let failure_body: Value = failure_response
        .json()
        .await
        .expect("provider failure is OpenAI JSON");
    assert_eq!(
        failure_body,
        json!({
            "error": {
                "type": "internal_error",
                "code": "all_providers_exhausted",
                "message": "All providers failed or are unavailable",
                "param": null
            }
        })
    );
    assert!(!failure_body
        .to_string()
        .contains("synthetic upstream failure"));

    let messages_failure = client
        .post(format!("{base_url}/v1/messages"))
        .header(HOST, "localhost")
        .header("anthropic-version", "2023-06-01")
        .header("x-api-key", &api_key)
        .json(&json!({
            "model": "o1-preview",
            "max_tokens": 256,
            "messages": [{"role": "user", "content": "simulate upstream failure"}]
        }))
        .send()
        .await
        .expect("Anthropic provider failure reaches Laravel");
    assert_eq!(messages_failure.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        messages_failure
            .text()
            .await
            .expect("failure body is readable"),
        "All providers unavailable"
    );

    let usage = with_session(
        client
            .get(format!("{base_url}/api/usage?limit=10"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("usage history is readable");
    assert_eq!(usage.status(), StatusCode::OK);
    let usage: Value = usage.json().await.expect("usage history is JSON");
    assert_eq!(usage["total"], 8);
    let usage_entries = usage["entries"].as_array().expect("entries is an array");
    assert!(usage_entries
        .iter()
        .all(|entry| entry["api_key_id"] == api_key_id));
    assert_eq!(
        usage_entries
            .iter()
            .filter(|entry| entry["status"] == "success")
            .count(),
        6
    );
    assert_eq!(
        usage_entries
            .iter()
            .filter(|entry| entry["status"] == "failure")
            .count(),
        2
    );
    assert!(usage_entries
        .iter()
        .any(|entry| { entry["tokens_prompt"] == 7 && entry["tokens_completion"] == 3 }));

    let invalid_range = with_session(
        client
            .get(format!(
                "{base_url}/api/usage?start=2026-06-02T00:00:00Z&end=2026-06-01T00:00:00Z"
            ))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("inverted usage range reaches Laravel");
    assert_eq!(invalid_range.status(), StatusCode::BAD_REQUEST);
    let invalid_range: Value = invalid_range.json().await.expect("range error is JSON");
    assert_eq!(invalid_range["code"], "INVALID_DATE_RANGE");
    assert_eq!(
        invalid_range["error"],
        "start must be before or equal to end"
    );

    let summary = with_session(
        client
            .get(format!("{base_url}/api/usage/summary"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("usage summary is readable");
    assert_eq!(summary.status(), StatusCode::OK);
    let summary: Value = summary.json().await.expect("usage summary is JSON");
    assert_eq!(summary["total_requests"], 8);

    let filtered_usage = with_session(
        client
            .get(format!(
                "{base_url}/api/usage?apiKeyId={api_key_id}&status=success&limit=1"
            ))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("filtered usage history is readable");
    let filtered_status = filtered_usage.status();
    let filtered_body = filtered_usage
        .text()
        .await
        .expect("filtered usage response is readable");
    assert_eq!(
        filtered_status,
        StatusCode::OK,
        "filtered usage failed with body {filtered_body}"
    );
    let filtered_usage: Value =
        serde_json::from_str(&filtered_body).expect("filtered usage is JSON");
    assert_eq!(filtered_usage["total"], 6);
    assert_eq!(filtered_usage["entries"].as_array().unwrap().len(), 1);

    let cost = with_session(
        client
            .get(format!("{base_url}/api/usage/cost"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("usage cost is readable");
    assert_eq!(cost.status(), StatusCode::OK);
    let cost: Value = cost.json().await.expect("usage cost is JSON");
    assert_eq!(cost["known_cost_entries"], 0);
    assert_eq!(cost["unknown_cost_entries"], 8);

    let quota = with_session(
        client
            .get(format!("{base_url}/api/providers/quota"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider quota report reaches Laravel");
    assert_eq!(quota.status(), StatusCode::OK);
    let quota: Value = quota.json().await.expect("provider quota is JSON");
    let openai_quota = quota["items"]
        .as_array()
        .expect("provider quota items are an array")
        .iter()
        .find(|item| item["providerKind"] == "openai")
        .expect("OpenAI quota summary exists");
    assert_eq!(openai_quota["allTime"]["requests"], 8);
    assert_eq!(openai_quota["last7d"]["requests"], 8);
    assert_eq!(openai_quota["allTime"]["costAvailability"], "unknown");

    let telemetry = with_session(
        client
            .get(format!("{base_url}/api/telemetry/summary"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("telemetry summary reaches Laravel");
    assert_eq!(telemetry.status(), StatusCode::OK);
    let telemetry: Value = telemetry.json().await.expect("telemetry is JSON");
    let provider_id = telemetry["providers"]
        .as_array()
        .expect("telemetry providers are an array")
        .iter()
        .find(|provider| provider["total_requests"].as_u64().unwrap_or_default() > 0)
        .expect("traffic generated a telemetry provider")["provider_id"]
        .as_str()
        .expect("provider ID exists")
        .to_owned();
    let provider_telemetry = with_session(
        client
            .get(format!("{base_url}/api/telemetry/{provider_id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider telemetry reaches Laravel");
    assert_eq!(provider_telemetry.status(), StatusCode::OK);
    assert!(
        provider_telemetry
            .json::<Value>()
            .await
            .expect("provider telemetry is JSON")["total_requests"]
            .as_u64()
            .unwrap_or_default()
            > 0
    );

    let latency = with_session(
        client
            .get(format!("{base_url}/api/telemetry/{provider_id}/latency"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider latency telemetry reaches Laravel");
    assert_eq!(latency.status(), StatusCode::OK);
    assert!(
        latency
            .json::<Value>()
            .await
            .expect("latency statistics are JSON")["count"]
            .as_u64()
            .unwrap_or_default()
            > 0
    );

    let missing_telemetry = with_session(
        client
            .get(format!(
                "{base_url}/api/telemetry/provider-without-observations"
            ))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("missing provider telemetry reaches Laravel");
    assert_eq!(missing_telemetry.status(), StatusCode::NOT_FOUND);

    let audit = rusqlite::Connection::open(data_dir.path().join("rook.db"))
        .expect("audit database opens for verification");
    let audit_rows: i64 = audit
        .query_row("SELECT COUNT(*) FROM audit", [], |row| row.get(0))
        .expect("audit row count is readable");
    assert_eq!(audit_rows, 8);

    let clear_before_cancel = with_session(
        client
            .delete(format!("{base_url}/api/cache"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cache clear before cancellation reaches Laravel");
    assert_eq!(clear_before_cancel.status(), StatusCode::NO_CONTENT);

    let cancellation_client = client.clone();
    let cancellation_api_key = api_key.clone();
    let cancellation_url = format!("{base_url}/v1/chat/completions");
    let cancellation_task = tokio::spawn(async move {
        cancellation_client
            .post(cancellation_url)
            .header(HOST, "localhost")
            .bearer_auth(cancellation_api_key)
            .json(&json!({
                "model": "o1-preview",
                "messages": [{"role": "user", "content": "disconnect before upstream headers"}],
                "stream": true
            }))
            .send()
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let received = upstream.received_requests().await.unwrap_or_default();
            if received.iter().any(|request| {
                request.url.path() == "/v1/chat/completions"
                    && String::from_utf8_lossy(&request.body)
                        .contains("disconnect before upstream headers")
            }) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cancelled request reaches the upstream");
    cancellation_task.abort();
    assert!(cancellation_task
        .await
        .expect_err("request task is aborted")
        .is_cancelled());
    tokio::time::sleep(Duration::from_secs(2)).await;

    let usage_after_cancel = with_session(
        client
            .get(format!("{base_url}/api/usage?limit=10"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("usage remains readable after client cancellation");
    let usage_after_cancel: Value = usage_after_cancel
        .json()
        .await
        .expect("usage history is JSON after cancellation");
    assert_eq!(usage_after_cancel["total"], 8);

    let cache_after_cancel = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("post-cancellation cache stats reach Laravel");
    let cache_after_cancel: Value = cache_after_cancel
        .json()
        .await
        .expect("post-cancellation cache stats are JSON");
    assert_eq!(cache_after_cancel["hits"], 0);
    assert_eq!(cache_after_cancel["misses"], 0);
    assert_eq!(cache_after_cancel["entries"], 0);

    let clear_before_cache = with_session(
        client
            .delete(format!("{base_url}/api/cache"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("initial cache clear reaches Laravel");
    assert_eq!(clear_before_cache.status(), StatusCode::NO_CONTENT);

    let cache_prompt = "S08 cache hit, isolation, and TTL";
    let stream_bypass = with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .bearer_auth(&api_key)
        .json(&json!({
            "model": "o1-preview",
            "messages": [{"role": "user", "content": cache_prompt}],
            "stream": true
        }))
        .send()
        .await
        .expect("stream cache-bypass request reaches Laravel");
    assert_eq!(stream_bypass.status(), StatusCode::OK);
    assert!(stream_bypass
        .text()
        .await
        .expect("stream response is readable")
        .contains("streamed answer"));
    assert_eq!(upstream_chat_calls(&upstream, cache_prompt).await, 1);

    let empty_stats = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("stream bypass cache statistics reach Laravel");
    let empty_stats: Value = empty_stats.json().await.expect("cache stats are JSON");
    assert_eq!(empty_stats["hits"], 0);
    assert_eq!(empty_stats["misses"], 0);
    assert_eq!(empty_stats["entries"], 0);

    let first_failure =
        chat_completion(&client, &base_url, &api_key, "simulate upstream failure").await;
    assert_eq!(first_failure.status(), StatusCode::SERVICE_UNAVAILABLE);
    let second_failure =
        chat_completion(&client, &base_url, &api_key, "simulate upstream failure").await;
    assert_eq!(second_failure.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        upstream_chat_calls(&upstream, "simulate upstream failure").await,
        4
    );

    let failure_stats = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("failure cache statistics reach Laravel");
    let failure_stats: Value = failure_stats.json().await.expect("cache stats are JSON");
    assert_eq!(failure_stats["hits"], 0);
    assert_eq!(failure_stats["misses"], 2);
    assert_eq!(failure_stats["entries"], 0);

    let first_cached_request = chat_completion(&client, &base_url, &api_key, cache_prompt).await;
    assert_eq!(first_cached_request.status(), StatusCode::OK);
    let first_cached_response: Value = first_cached_request
        .json()
        .await
        .expect("first cached response is JSON");
    assert_eq!(upstream_chat_calls(&upstream, cache_prompt).await, 2);

    let cache_hit = chat_completion(&client, &base_url, &api_key, cache_prompt).await;
    assert_eq!(cache_hit.status(), StatusCode::OK);
    let cache_hit: Value = cache_hit.json().await.expect("cache hit response is JSON");
    assert_eq!(
        cache_hit["choices"][0]["message"]["content"],
        first_cached_response["choices"][0]["message"]["content"]
    );
    assert_ne!(
        cache_hit["id"], first_cached_response["id"],
        "every request must receive its own response ID"
    );
    assert_eq!(upstream_chat_calls(&upstream, cache_prompt).await, 2);

    let cache_stats = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cache statistics reach Laravel");
    assert_eq!(cache_stats.status(), StatusCode::OK);
    let cache_stats: Value = cache_stats.json().await.expect("cache stats are JSON");
    assert_eq!(cache_stats["hits"], 1);
    assert_eq!(cache_stats["misses"], 3);
    assert_eq!(cache_stats["entries"], 1);

    let signatures = with_session(
        client
            .get(format!("{base_url}/api/cache/signatures"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cache signatures reach Laravel");
    assert_eq!(signatures.status(), StatusCode::OK);
    let signatures: Vec<Value> = signatures.json().await.expect("signatures are JSON");
    assert_eq!(signatures.len(), 1);
    let signature = signatures[0]["signature"]
        .as_str()
        .expect("cache signature exists");

    let inspected = with_session(
        client
            .get(format!("{base_url}/api/cache/signature/{signature}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cache entry inspection reaches Laravel");
    assert_eq!(inspected.status(), StatusCode::OK);
    assert_eq!(
        inspected
            .json::<Value>()
            .await
            .expect("cached response is JSON")["content"],
        "synthetic answer"
    );

    let second_key = with_session(
        client
            .post(format!("{base_url}/api/api-keys"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "S08 isolated cache client",
        "scopes": ["chat:read", "chat:write"],
        "tier": "free"
    }))
    .send()
    .await
    .expect("second cache client key is created");
    assert_eq!(second_key.status(), StatusCode::CREATED);
    let second_key: Value = second_key.json().await.expect("second key is JSON");
    let second_api_key = second_key["plaintextKey"]
        .as_str()
        .expect("second key is returned once");

    let isolated = chat_completion(&client, &base_url, second_api_key, cache_prompt).await;
    assert_eq!(isolated.status(), StatusCode::OK);
    assert_eq!(upstream_chat_calls(&upstream, cache_prompt).await, 3);

    let signatures = with_session(
        client
            .get(format!("{base_url}/api/cache/signatures"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cache signature isolation reaches Laravel");
    let signatures: Vec<Value> = signatures.json().await.expect("signatures are JSON");
    assert_eq!(signatures.len(), 2);

    tokio::time::sleep(Duration::from_millis(5100)).await;
    let expired = chat_completion(&client, &base_url, &api_key, cache_prompt).await;
    assert_eq!(expired.status(), StatusCode::OK);
    assert_eq!(upstream_chat_calls(&upstream, cache_prompt).await, 4);

    let deleted = with_session(
        client
            .delete(format!("{base_url}/api/cache/{signature}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("individual cache invalidation reaches Laravel");
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    let delete_missing = with_session(
        client
            .delete(format!("{base_url}/api/cache/{signature}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("repeated individual invalidation reaches Laravel");
    assert_eq!(delete_missing.status(), StatusCode::NO_CONTENT);

    let inspect_missing = with_session(
        client
            .get(format!("{base_url}/api/cache/signature/{signature}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("missing cache inspection reaches Laravel");
    assert_eq!(inspect_missing.status(), StatusCode::NOT_FOUND);

    let invalid_signature = with_session(
        client
            .get(format!("{base_url}/api/cache/signature/not-a-signature"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("invalid cache signature reaches Laravel");
    assert_eq!(invalid_signature.status(), StatusCode::BAD_REQUEST);

    let clear_cache = with_session(
        client
            .delete(format!("{base_url}/api/cache"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("full cache invalidation reaches Laravel");
    assert_eq!(clear_cache.status(), StatusCode::NO_CONTENT);

    let final_stats = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("cleared cache statistics reach Laravel");
    let final_stats: Value = final_stats.json().await.expect("cache stats are JSON");
    assert_eq!(final_stats["hits"], 0);
    assert_eq!(final_stats["misses"], 0);
    assert_eq!(final_stats["entries"], 0);

    let usage_after_cache = with_session(
        client
            .get(format!("{base_url}/api/usage?limit=20"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("post-cache usage reaches Laravel");
    let usage_after_cache: Value = usage_after_cache
        .json()
        .await
        .expect("post-cache usage is JSON");
    assert_eq!(usage_after_cache["total"], 14);

    let audit = rusqlite::Connection::open(data_dir.path().join("rook.db"))
        .expect("audit database opens after cache traffic");
    let audit_rows: i64 = audit
        .query_row("SELECT COUNT(*) FROM audit", [], |row| row.get(0))
        .expect("audit rows are readable after cache traffic");
    assert_eq!(audit_rows, 14);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_cache_management_requires_admin_session_and_csrf() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let mut config = test_config(&data_dir.path().join("rook.db"));
    config.cache.enabled = true;
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let unauthorized = with_host(client.get(format!("{base_url}/api/cache/stats")))
        .send()
        .await
        .expect("unauthorized cache request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let stats = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated cache request reaches Laravel");
    assert_eq!(stats.status(), StatusCode::OK);

    let missing_csrf = client
        .delete(format!("{base_url}/api/cache"))
        .header(HOST, "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .send()
        .await
        .expect("cache mutation reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_cache_management_returns_empty_state_when_cache_is_disabled() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    assert!(!config.cache.enabled);
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let stats = with_session(
        client
            .get(format!("{base_url}/api/cache/stats"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("disabled cache statistics reach Laravel");
    assert_eq!(stats.status(), StatusCode::OK);
    let stats: Value = stats.json().await.expect("cache stats are JSON");
    assert_eq!(stats["hits"], 0);
    assert_eq!(stats["misses"], 0);
    assert_eq!(stats["entries"], 0);

    let signatures = with_session(
        client
            .get(format!("{base_url}/api/cache/signatures"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("disabled cache signatures reach Laravel");
    assert_eq!(signatures.status(), StatusCode::OK);
    assert!(signatures
        .json::<Vec<Value>>()
        .await
        .expect("cache signatures are JSON")
        .is_empty());

    let cleared = with_session(
        client
            .delete(format!("{base_url}/api/cache"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("disabled cache clear reaches Laravel");
    assert_eq!(cleared.status(), StatusCode::NO_CONTENT);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_model_alias_management_requires_session_and_csrf() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let unauthorized = with_host(client.get(format!("{base_url}/api/models/aliases")))
        .send()
        .await
        .expect("unauthorized alias request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let listed = with_session(
        client
            .get(format!("{base_url}/api/models/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated alias request reaches Laravel");
    assert_eq!(listed.status(), StatusCode::OK);

    let reserved_alias = with_session(
        client
            .post(format!("{base_url}/api/models/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"alias": "rook/not-a-model", "canonical": "o1-preview"}))
    .send()
    .await
    .expect("reserved model alias reaches Laravel");
    assert_eq!(reserved_alias.status(), StatusCode::BAD_REQUEST);

    let missing_csrf = client
        .post(format!("{base_url}/api/models/aliases"))
        .header(HOST, "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({
            "alias": "chat-balanced",
            "canonical": "gpt-4o-2024-05-13"
        }))
        .send()
        .await
        .expect("alias mutation reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    let created = with_session(
        client
            .post(format!("{base_url}/api/models/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "alias": "chat-balanced",
        "canonical": "gpt-4o-2024-05-13"
    }))
    .send()
    .await
    .expect("alias is created over Laravel");
    assert_eq!(created.status(), StatusCode::CREATED);

    let listed = with_session(
        client
            .get(format!("{base_url}/api/models/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("updated alias list reaches Laravel");
    let aliases: Value = listed.json().await.expect("aliases are JSON");
    assert!(aliases
        .as_array()
        .expect("alias list is an array")
        .iter()
        .any(|alias| alias["alias"] == "chat-balanced"));

    for (body, expected_code) in [
        (
            json!({"alias": 3, "canonical": "gpt-4o"}),
            "INVALID_REQUEST",
        ),
        (
            json!({"alias": "  ", "canonical": "gpt-4o"}),
            "INVALID_REQUEST",
        ),
        (
            json!({"alias": "missing-target", "canonical": "  "}),
            "INVALID_REQUEST",
        ),
        (
            json!({"alias": "another-alias", "canonical": "chat-balanced"}),
            "ALIAS_CYCLE",
        ),
    ] {
        let response = with_session(
            client
                .post(format!("{base_url}/api/models/aliases"))
                .header(HOST, "localhost"),
            &session_token,
            &csrf_token,
        )
        .json(&body)
        .send()
        .await
        .expect("alias validation request reaches Laravel");
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{body}");
        let error: Value = response.json().await.expect("alias error is JSON");
        assert_eq!(error["error"], expected_code, "{body}: {error}");
    }

    let duplicate = with_session(
        client
            .post(format!("{base_url}/api/models/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"alias": "chat-balanced", "canonical": "o1-preview"}))
    .send()
    .await
    .expect("duplicate alias reaches Laravel");
    assert_eq!(duplicate.status(), StatusCode::BAD_REQUEST);

    let deleted = with_session(
        client
            .delete(format!("{base_url}/api/models/aliases/chat-balanced"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("model alias is deleted over Laravel");
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    let missing = with_session(
        client
            .delete(format!("{base_url}/api/models/aliases/chat-balanced"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("repeat delete reaches Laravel");
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    let error: Value = missing.json().await.expect("alias error is JSON");
    assert_eq!(error["error"], "ALIAS_NOT_FOUND");

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_combo_and_resilience_management_requires_session_and_csrf() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let unauthorized = with_host(client.get(format!("{base_url}/api/combos")))
        .send()
        .await
        .expect("unauthorized combo request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let missing_csrf = client
        .post(format!("{base_url}/api/combos"))
        .header(HOST, "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({
            "name": "S06 fallback",
            "strategy": "priority",
            "steps": [{
                "providerId": "openai",
                "model": "o1-preview",
                "connectionId": null,
                "priority": 1
            }]
        }))
        .send()
        .await
        .expect("combo mutation reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    let combos = with_session(
        client
            .get(format!("{base_url}/api/combos"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("combo list reaches Laravel");
    assert_eq!(combos.status(), StatusCode::OK);

    let created = with_session(
        client
            .post(format!("{base_url}/api/combos"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "name": "S06 fallback",
        "strategy": "priority",
        "steps": [{
            "providerId": "openai",
            "model": "o1-preview",
            "connectionId": null,
            "priority": 1
        }]
    }))
    .send()
    .await
    .expect("combo is created over Laravel");
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.expect("created combo is JSON");
    let combo_id = created["id"].as_str().expect("combo ID exists");
    assert_eq!(created["steps"][0]["providerId"], "openai");

    let updated = with_session(
        client
            .put(format!("{base_url}/api/combos/{combo_id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "name": "S06 updated fallback",
        "strategy": "PRIORITY",
        "steps": [{
            "providerId": "openai",
            "model": "o1-preview",
            "connectionId": null,
            "priority": 1
        }]
    }))
    .send()
    .await
    .expect("combo is updated over Laravel");
    assert_eq!(updated.status(), StatusCode::OK);
    assert_eq!(
        updated
            .json::<Value>()
            .await
            .expect("updated combo is JSON")["name"],
        "S06 updated fallback"
    );

    let alias = with_session(
        client
            .post(format!("{base_url}/api/combos/{combo_id}/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"alias": "rook/s06-fallback"}))
    .send()
    .await
    .expect("combo alias is created over Laravel");
    assert_eq!(alias.status(), StatusCode::CREATED);
    let alias: Value = alias.json().await.expect("combo alias is JSON");
    assert_eq!(alias["alias"], "rook/s06-fallback");
    assert_eq!(alias["combo_id"], combo_id);

    let deleted_alias = with_session(
        client
            .delete(format!(
                "{base_url}/api/combos/{combo_id}/aliases/rook%2Fs06-fallback"
            ))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("combo alias is deleted over Laravel");
    assert_eq!(deleted_alias.status(), StatusCode::NO_CONTENT);

    let deleted_combo = with_session(
        client
            .delete(format!("{base_url}/api/combos/{combo_id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("combo is deleted over Laravel");
    assert_eq!(deleted_combo.status(), StatusCode::NO_CONTENT);

    let resilience_unauthorized = with_host(client.get(format!("{base_url}/api/resilience")))
        .send()
        .await
        .expect("unauthorized resilience request reaches Laravel");
    assert_eq!(resilience_unauthorized.status(), StatusCode::UNAUTHORIZED);
    let resilience = with_session(
        client
            .get(format!("{base_url}/api/resilience"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("resilience state reaches Laravel");
    assert_eq!(resilience.status(), StatusCode::OK);
    let resilience: Value = resilience.json().await.expect("resilience is JSON");
    assert!(resilience["circuit_states"].is_array());

    let reset_without_csrf = client
        .post(format!("{base_url}/api/resilience/openai/reset"))
        .header(HOST, "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .send()
        .await
        .expect("resilience reset reaches Laravel");
    assert_eq!(reset_without_csrf.status(), StatusCode::FORBIDDEN);
    let reset = with_session(
        client
            .post(format!("{base_url}/api/resilience/openai/reset"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("resilience reset succeeds");
    assert_eq!(reset.status(), StatusCode::OK);
    assert_eq!(
        reset.json::<Value>().await.expect("reset is JSON")["reset"],
        true
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_combo_falls_back_to_secondary_and_resilience_can_be_reset() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let primary = MockServer::start().await;
    let secondary = MockServer::start().await;
    for upstream in [&primary, &secondary] {
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                    "object": "list",
                    "data": [{"id": "o1-preview", "object": "model", "owned_by": "openai"}]
                })),
            )
            .mount(upstream)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(StatusCode::BAD_GATEWAY.as_u16())
                .set_body_json(json!({"error": {"message": "synthetic primary failure"}})),
        )
        .mount(&primary)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "id": "chatcmpl-s06-secondary",
                "object": "chat.completion",
                "created": 1735689600,
                "model": "o1-preview",
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "secondary synthetic answer"},
                    "finish_reason": "stop"
                }],
                "usage": {"prompt_tokens": 5, "completion_tokens": 4, "total_tokens": 9}
            })),
        )
        .mount(&secondary)
        .await;

    let database_path = data_dir.path().join("rook.db");
    let config = test_config(&database_path);
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let password = fixture_password();
    let (session_token, csrf_token) = authenticate(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let create_connection = |name: String, runtime_id: String, upstream_url: String| {
        let client = client.clone();
        let base_url = base_url.clone();
        let session_token = session_token.clone();
        let csrf_token = csrf_token.clone();
        async move {
            with_session(
                client
                    .post(format!("{base_url}/api/providers"))
                    .header(HOST, "localhost"),
                &session_token,
                &csrf_token,
            )
            .json(&json!({
                "providerKind": "openai",
                "providerRuntimeId": runtime_id,
                "authType": "apiKey",
                "name": name,
                "priority": 1,
                "isActive": false,
                "credentials": {"apiKey": "synthetic-s06-upstream-key"},
                "config": {
                    "maxConcurrent": 4,
                    "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
                    "defaultModel": "o1-preview",
                    "baseUrl": format!("{upstream_url}/v1"),
                    "apiFormat": "openai"
                }
            }))
            .send()
            .await
            .expect("provider connection is created over Laravel")
        }
    };

    let primary_connection = create_connection(
        "S06 primary".to_owned(),
        "openai-s06-primary".to_owned(),
        primary.uri(),
    )
    .await;
    assert_eq!(primary_connection.status(), StatusCode::CREATED);
    let primary_connection: Value = primary_connection
        .json()
        .await
        .expect("primary connection is JSON");
    let primary_id = primary_connection["id"]
        .as_str()
        .expect("primary connection ID exists")
        .to_owned();
    let primary_updated_at = primary_connection["updatedAt"]
        .as_str()
        .expect("primary update timestamp exists")
        .to_owned();

    let secondary_connection = create_connection(
        "S06 secondary".to_owned(),
        "openai-s06-secondary".to_owned(),
        secondary.uri(),
    )
    .await;
    assert_eq!(secondary_connection.status(), StatusCode::CREATED);
    let secondary_connection: Value = secondary_connection
        .json()
        .await
        .expect("secondary connection is JSON");
    let secondary_id = secondary_connection["id"]
        .as_str()
        .expect("secondary connection ID exists")
        .to_owned();
    let secondary_updated_at = secondary_connection["updatedAt"]
        .as_str()
        .expect("secondary update timestamp exists")
        .to_owned();

    server.abort();
    let _ = server.await;
    container
        .shutdown()
        .await
        .expect("initial container shuts down");

    let config = test_config_with_endpoint_grants(
        &database_path,
        &[
            (&primary_id, &primary.uri()),
            (&secondary_id, &secondary.uri()),
        ],
    );
    let container = build_fixture_container(&config)
        .await
        .expect("container builds with two scoped loopback grants");
    let (session_token, csrf_token) = login(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;

    for (connection_id, updated_at) in [
        (primary_id.as_str(), primary_updated_at.as_str()),
        (secondary_id.as_str(), secondary_updated_at.as_str()),
    ] {
        let activated = with_session(
            client
                .put(format!("{base_url}/api/providers/{connection_id}"))
                .header(HOST, "localhost"),
            &session_token,
            &csrf_token,
        )
        .json(&json!({"expectedUpdatedAt": updated_at, "isActive": true}))
        .send()
        .await
        .expect("provider activates under its scoped endpoint grant");
        assert_eq!(activated.status(), StatusCode::OK);
    }

    let combo = with_session(
        client
            .post(format!("{base_url}/api/combos"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "name": "S06 primary then secondary",
        "strategy": "priority",
        "steps": [
            {"providerId": primary_id, "model": "o1-preview", "priority": 1},
            {"providerId": secondary_id, "model": "o1-preview", "priority": 2}
        ]
    }))
    .send()
    .await
    .expect("fallback combo is created");
    assert_eq!(combo.status(), StatusCode::CREATED);
    let combo: Value = combo.json().await.expect("combo is JSON");
    let combo_id = combo["id"].as_str().expect("combo ID exists");

    let alias = with_session(
        client
            .post(format!("{base_url}/api/combos/{combo_id}/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"alias": "rook/s06-fallback"}))
    .send()
    .await
    .expect("fallback alias is created");
    assert_eq!(alias.status(), StatusCode::CREATED);

    let model_alias = with_session(
        client
            .post(format!("{base_url}/api/models/aliases"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "alias": "s06-openai-model",
        "canonical": "o1-preview",
        "providerId": "openai-s06-primary"
    }))
    .send()
    .await
    .expect("provider-labelled model alias is created");
    assert_eq!(model_alias.status(), StatusCode::CREATED);

    let created_key = with_session(
        client
            .post(format!("{base_url}/api/api-keys"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "S06 fallback client",
        "scopes": ["chat:read", "chat:write"],
        "tier": "free"
    }))
    .send()
    .await
    .expect("client key is created");
    assert_eq!(created_key.status(), StatusCode::CREATED);
    let created_key: Value = created_key.json().await.expect("created key is JSON");
    let api_key = created_key["plaintextKey"]
        .as_str()
        .expect("client key is returned once");

    let response = with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .bearer_auth(api_key)
        .json(&json!({
            "model": "rook/s06-fallback",
            "messages": [{"role": "user", "content": "exercise the fallback"}]
        }))
        .send()
        .await
        .expect("chat completion reaches Laravel");
    assert_eq!(response.status(), StatusCode::OK);
    let response: Value = response.json().await.expect("chat completion is JSON");
    assert_eq!(
        response["choices"][0]["message"]["content"],
        "secondary synthetic answer"
    );

    let aliased_response = with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .bearer_auth(api_key)
        .json(&json!({
            "model": "s06-openai-model",
            "messages": [{"role": "user", "content": "exercise provider-labelled alias"}]
        }))
        .send()
        .await
        .expect("provider-labelled model alias reaches Laravel");
    assert_eq!(aliased_response.status(), StatusCode::OK);
    assert_eq!(
        aliased_response
            .json::<Value>()
            .await
            .expect("aliased completion is JSON")["choices"][0]["message"]["content"],
        "secondary synthetic answer"
    );

    let audit = rusqlite::Connection::open(data_dir.path().join("rook.db"))
        .expect("audit database opens after combo traffic");
    let combo_audit_rows: i64 = audit
        .query_row(
            "SELECT COUNT(*) FROM audit WHERE combo_id = ?1",
            [combo_id],
            |row| row.get(0),
        )
        .expect("combo audit count is readable");
    assert_eq!(combo_audit_rows, 2);
    let combo_step_indexes = audit
        .prepare("SELECT combo_step_index FROM audit WHERE combo_id = ?1 ORDER BY combo_step_index")
        .expect("combo audit query prepares")
        .query_map([combo_id], |row| row.get::<_, Option<i64>>(0))
        .expect("combo audit rows are queryable")
        .collect::<Result<Vec<_>, _>>()
        .expect("combo step indexes are readable");
    assert_eq!(combo_step_indexes, vec![Some(0), Some(1)]);

    let telemetry = with_session(
        client
            .get(format!("{base_url}/api/telemetry/summary"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("combo telemetry is readable");
    assert_eq!(telemetry.status(), StatusCode::OK);
    let telemetry: Value = telemetry.json().await.expect("telemetry is JSON");
    let primary_metrics = telemetry["providers"]
        .as_array()
        .expect("provider metrics are an array")
        .iter()
        .find(|provider| provider["provider_id"] == primary_id)
        .expect("failed primary attempt appears in telemetry");
    assert_eq!(primary_metrics["total_requests"], 1);
    assert_eq!(primary_metrics["failure_count"], 1);
    let secondary_metrics = telemetry["providers"]
        .as_array()
        .expect("provider metrics are an array")
        .iter()
        .find(|provider| provider["provider_id"] == secondary_id)
        .expect("successful secondary attempts appear in telemetry");
    assert_eq!(secondary_metrics["total_requests"], 2);
    assert_eq!(secondary_metrics["success_count"], 2);

    assert_eq!(
        primary
            .received_requests()
            .await
            .expect("primary requests")
            .iter()
            .filter(|request| request.url.path() == "/v1/chat/completions")
            .count(),
        1
    );
    let secondary_chat_requests = secondary
        .received_requests()
        .await
        .expect("secondary requests")
        .into_iter()
        .filter(|request| request.url.path() == "/v1/chat/completions")
        .collect::<Vec<_>>();
    assert_eq!(secondary_chat_requests.len(), 2);
    assert!(secondary_chat_requests.iter().all(|request| {
        serde_json::from_slice::<Value>(&request.body)
            .is_ok_and(|body| body["model"] == "o1-preview")
    }));

    let resilience = with_session(
        client
            .get(format!("{base_url}/api/resilience"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("resilience state is readable");
    assert_eq!(resilience.status(), StatusCode::OK);
    let resilience: Value = resilience.json().await.expect("resilience is JSON");
    let primary_state = resilience["circuit_states"]
        .as_array()
        .expect("circuit states are an array")
        .iter()
        .find(|state| state["provider"] == primary_id)
        .expect("primary circuit state exists");
    assert!(primary_state["failures"].as_u64().unwrap_or_default() > 0);

    let reset = with_session(
        client
            .post(format!("{base_url}/api/resilience/{primary_id}/reset"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("primary circuit is reset");
    assert_eq!(reset.status(), StatusCode::OK);
    assert_eq!(
        reset.json::<Value>().await.expect("reset is JSON")["reset"],
        true
    );

    let resilience = with_session(
        client
            .get(format!("{base_url}/api/resilience"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("resilience state is readable after reset");
    let resilience: Value = resilience.json().await.expect("resilience is JSON");
    let primary_state = resilience["circuit_states"]
        .as_array()
        .expect("circuit states are an array")
        .iter()
        .find(|state| state["provider"] == primary_id)
        .expect("primary circuit state remains observable");
    assert_eq!(primary_state["failures"], 0);
    assert_eq!(primary_state["state"], "closed");

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_rate_limit_rules_preserve_admin_crud_and_status_contract() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config_with_rate_limit_rules(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let api_key = with_session(
        client
            .post(format!("{base_url}/api/api-keys"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "S07 rate-limit client",
        "scopes": ["chat:read", "chat:write"],
        "tier": "free"
    }))
    .send()
    .await
    .expect("API key is created for the rule");
    assert_eq!(api_key.status(), StatusCode::CREATED);
    let api_key: Value = api_key.json().await.expect("API key is JSON");
    let api_key_id = api_key["key"]["id"].as_str().expect("API key ID exists");
    let api_key_secret = api_key["plaintextKey"]
        .as_str()
        .expect("API key secret is returned once");

    let unauthorized = with_host(client.get(format!("{base_url}/api/rate-limits")))
        .send()
        .await
        .expect("unauthorized rule list reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let missing_csrf = client
        .post(format!("{base_url}/api/rate-limits"))
        .header(HOST, "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({
            "scope": "api-key",
            "target": api_key_id,
            "requests_per_minute": 20,
            "requests_per_day": 200
        }))
        .send()
        .await
        .expect("rule creation reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    let created = with_session(
        client
            .post(format!("{base_url}/api/rate-limits"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "scope": "api-key",
        "target": api_key_id,
        "requests_per_minute": 20,
        "requests_per_day": 200
    }))
    .send()
    .await
    .expect("rule is created over Laravel");
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.expect("created rule is JSON");
    let id = created["id"].as_str().expect("rule ID exists");
    assert_eq!(created["scope"], "api-key");

    let duplicate = with_session(
        client
            .post(format!("{base_url}/api/rate-limits"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "scope": "api-key",
        "target": api_key_id,
        "requests_per_minute": 20
    }))
    .send()
    .await
    .expect("duplicate rule reaches Laravel");
    assert_eq!(duplicate.status(), StatusCode::CONFLICT);

    let updated = with_session(
        client
            .put(format!("{base_url}/api/rate-limits/{id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({"requests_per_minute": 1, "requests_per_day": 120}))
    .send()
    .await
    .expect("rule is updated over Laravel");
    assert_eq!(updated.status(), StatusCode::OK);
    let updated: Value = updated.json().await.expect("updated rule is JSON");
    assert_eq!(updated["requests_per_minute"], 1);
    assert_eq!(updated["requests_per_day"], 120);

    let first_request = with_host(client.get(format!("{base_url}/v1/models")))
        .bearer_auth(api_key_secret)
        .send()
        .await
        .expect("first client request passes the admin rule");
    assert_eq!(first_request.status(), StatusCode::OK);
    assert_eq!(first_request.headers()["x-admin-ratelimit-limit"], "1");
    assert_eq!(first_request.headers()["x-admin-ratelimit-remaining"], "0");
    assert!(first_request.headers().contains_key("x-ratelimit-limit"));

    let limited_request = with_host(client.get(format!("{base_url}/v1/models")))
        .bearer_auth(api_key_secret)
        .send()
        .await
        .expect("second client request reaches the admin rule");
    assert_eq!(limited_request.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited_request.headers()["x-admin-ratelimit-limit"], "1");
    assert!(limited_request.headers().contains_key("retry-after"));
    assert!(limited_request.headers().contains_key("x-ratelimit-limit"));
    let limited_body: Value = limited_request
        .json()
        .await
        .expect("rate-limit response is JSON");
    assert_eq!(limited_body["code"], "RATE_LIMITED");

    let chat_limited = with_host(client.post(format!("{base_url}/v1/chat/completions")))
        .bearer_auth(api_key_secret)
        .json(&json!({
            "model": "o1-preview",
            "messages": [{"role": "user", "content": "this must be rate limited"}]
        }))
        .send()
        .await
        .expect("chat request shares the admin rule counter");
    assert_eq!(chat_limited.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(chat_limited.headers()["x-admin-ratelimit-limit"], "1");

    let status = with_session(
        client
            .get(format!(
                "{base_url}/api/rate-limits/api_key/{api_key_id}/status"
            ))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("rule status reaches Laravel");
    assert_eq!(status.status(), StatusCode::OK);
    let status: Value = status.json().await.expect("rule status is JSON");
    assert_eq!(status["scope"], "api-key");
    assert_eq!(status["active_requests_per_minute"], 1);
    assert_eq!(status["current_minute_count"], 1);

    let listed = with_session(
        client
            .get(format!("{base_url}/api/rate-limits"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("rule list reaches Laravel");
    assert_eq!(listed.status(), StatusCode::OK);
    assert_eq!(
        listed
            .json::<Value>()
            .await
            .expect("rules are JSON")
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let deleted = with_session(
        client
            .delete(format!("{base_url}/api/rate-limits/{id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("rule is deleted over Laravel");
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_telemetry_returns_not_implemented_when_disabled() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let mut config = test_config(&data_dir.path().join("rook.db"));
    config.telemetry.enabled = false;
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let unauthorized = with_host(client.get(format!("{base_url}/api/telemetry/summary")))
        .send()
        .await
        .expect("unauthorized telemetry request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    for path in [
        "/api/telemetry/summary",
        "/api/telemetry/openai",
        "/api/telemetry/openai/latency",
    ] {
        let response = with_session(
            client
                .get(format!("{base_url}{path}"))
                .header(HOST, "localhost"),
            &session_token,
            &csrf_token,
        )
        .send()
        .await
        .expect("admin telemetry request reaches Laravel");
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        assert_eq!(
            response.json::<Value>().await.expect("error is JSON")["error"],
            "Telemetry not enabled"
        );
    }

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_playground_chat_enforces_bootstrap_session_and_csrf() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    // Before bootstrap, BootstrapGate returns 503.
    let bootstrap_blocked = with_host(client.post(format!("{base_url}/api/playground/chat")))
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .expect("bootstrap-blocked request reaches Laravel");
    assert_eq!(bootstrap_blocked.status(), StatusCode::SERVICE_UNAVAILABLE);

    // Complete bootstrap and sign in.
    let (session_token, csrf_token) = authenticate(&container, &fixture_password()).await;

    // Unauthenticated request returns 401.
    let unauthenticated = with_host(client.post(format!("{base_url}/api/playground/chat")))
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .expect("unauthenticated request reaches Laravel");
    assert_eq!(unauthenticated.status(), StatusCode::UNAUTHORIZED);

    // Authenticated request without CSRF header/cookie returns 403.
    let missing_csrf = with_host(client.post(format!("{base_url}/api/playground/chat")))
        .header(
            reqwest::header::COOKIE,
            format!("auth_token={session_token}"),
        )
        .json(&json!({
            "model": "gpt-4o",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .expect("missing-csrf request reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    // Validation: empty model returns 400.
    let empty_model = with_session(
        client
            .post(format!("{base_url}/api/playground/chat"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "model": "   ",
        "messages": [{"role": "user", "content": "hello"}]
    }))
    .send()
    .await
    .expect("empty-model request reaches Laravel");
    assert_eq!(empty_model.status(), StatusCode::BAD_REQUEST);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_playground_chat_streams_and_enforces_api_key_restrictions() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(|request: &wiremock::Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
            if body["stream"] == true {
                ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_raw(
                    concat!(
                        "data: {\"id\":\"chatcmpl-pg-stream\",\"object\":\"chat.completion.chunk\",\"created\":1735689600,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"chatcmpl-pg-stream\",\"object\":\"chat.completion.chunk\",\"created\":1735689600,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello from playground\"},\"finish_reason\":null}]}\n\n",
                        "data: {\"id\":\"chatcmpl-pg-stream\",\"object\":\"chat.completion.chunk\",\"created\":1735689600,\"model\":\"o1-preview\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n",
                        "data: [DONE]\n\n"
                    ),
                    "text/event-stream",
                )
            } else {
                ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                    "id": "chatcmpl-pg-json",
                    "object": "chat.completion",
                    "created": 1735689600,
                    "model": "o1-preview",
                    "choices": [{
                        "index": 0,
                        "message": {"role": "assistant", "content": "Hello JSON playground"},
                        "finish_reason": "stop"
                    }],
                    "usage": {"prompt_tokens": 6, "completion_tokens": 4, "total_tokens": 10}
                }))
            }
        })
        .mount(&upstream)
        .await;

    let config = test_config(&data_dir.path().join("rook.db"));
    let container = build_fixture_container(&config)
        .await
        .expect("application container builds");
    let password = fixture_password();
    let (session_token, csrf_token) = authenticate(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = loopback_client();

    let provider = with_session(
        client
            .post(format!("{base_url}/api/providers"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-playground-test",
        "authType": "apiKey",
        "name": "Playground loopback provider",
        "priority": 1,
        "isActive": false,
        "credentials": {"apiKey": "synthetic-playground-key"},
        "config": {
            "maxConcurrent": 4,
            "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
            "defaultModel": "o1-preview",
            "baseUrl": format!("{}/v1", upstream.uri()),
            "apiFormat": "openai"
        }
    }))
    .send()
    .await
    .expect("provider created");
    assert_eq!(provider.status(), StatusCode::CREATED);
    let provider: Value = provider.json().await.expect("provider JSON");
    let connection_id = provider["id"].as_str().expect("connection ID");
    let updated_at = provider["updatedAt"].as_str().expect("updatedAt");

    server.abort();
    let _ = server.await;
    container
        .shutdown()
        .await
        .expect("initial container shuts down");

    let config = test_config_with_endpoint_grant(
        &data_dir.path().join("rook.db"),
        Some((connection_id, &upstream.uri())),
    );
    let container = build_fixture_container(&config)
        .await
        .expect("container rebuilds with endpoint grant");
    let (session_token, csrf_token) = login(&container, &password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;

    let activated = with_session(
        client
            .put(format!("{base_url}/api/providers/{connection_id}"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "expectedUpdatedAt": updated_at,
        "isActive": true
    }))
    .send()
    .await
    .expect("provider activated");
    assert_eq!(activated.status(), StatusCode::OK);

    // 1. Non-streaming completion succeeds with admin session + CSRF.
    let json_resp = with_session(
        client
            .post(format!("{base_url}/api/playground/chat"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "model": "o1-preview",
        "messages": [{"role": "user", "content": "Say hello"}],
        "stream": false
    }))
    .send()
    .await
    .expect("non-streaming playground chat succeeds");
    assert_eq!(json_resp.status(), StatusCode::OK);
    let json_body: Value = json_resp.json().await.expect("playground JSON body");
    assert_eq!(
        json_body["choices"][0]["message"]["content"],
        "Hello JSON playground"
    );

    // 2. Streaming SSE completion succeeds with admin session + CSRF.
    let sse_resp = with_session(
        client
            .post(format!("{base_url}/api/playground/chat"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "model": "o1-preview",
        "messages": [{"role": "user", "content": "Stream hello"}],
        "stream": true
    }))
    .send()
    .await
    .expect("streaming playground chat succeeds");
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert!(sse_resp.headers()[reqwest::header::CONTENT_TYPE]
        .to_str()
        .unwrap_or("")
        .contains("text/event-stream"));
    let sse_text = sse_resp.text().await.expect("SSE body text");
    assert!(sse_text.contains("Hello from playground"));
    assert!(sse_text.contains("data: [DONE]"));

    // 3. Create restricted API key that only allows "other-model".
    let restricted_key = with_session(
        client
            .post(format!("{base_url}/api/api-keys"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "Restricted Playground Key",
        "scopes": ["chat:write"],
        "tier": "free",
        "allowedModels": ["other-model"]
    }))
    .send()
    .await
    .expect("restricted API key created");
    assert_eq!(restricted_key.status(), StatusCode::CREATED);
    let restricted_key_body: Value = restricted_key.json().await.expect("key JSON");
    let restricted_key_id = restricted_key_body["key"]["id"].as_str().expect("key id");

    // Playground request with restricted key ID is denied with 403.
    let denied = with_session(
        client
            .post(format!("{base_url}/api/playground/chat"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "apiKeyId": restricted_key_id,
        "model": "o1-preview",
        "messages": [{"role": "user", "content": "Should be denied"}],
        "stream": false
    }))
    .send()
    .await
    .expect("restricted playground request reaches Laravel");
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    let denied_body: Value = denied.json().await.expect("denied JSON");
    assert_eq!(denied_body["error"]["code"], "model_not_allowed");

    // 4. Unknown API key ID returns 404.
    let unknown_key = with_session(
        client
            .post(format!("{base_url}/api/playground/chat"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "apiKeyId": "non-existent-key-id",
        "model": "o1-preview",
        "messages": [{"role": "user", "content": "Unknown key"}],
        "stream": false
    }))
    .send()
    .await
    .expect("unknown key request reaches Laravel");
    assert_eq!(unknown_key.status(), StatusCode::NOT_FOUND);

    // 5. Key without chat:write scope is denied with 403.
    let read_only_key = with_session(
        client
            .post(format!("{base_url}/api/api-keys"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "Read-only Key",
        "scopes": ["chat:read"],
        "tier": "free"
    }))
    .send()
    .await
    .expect("read-only key created");
    assert_eq!(read_only_key.status(), StatusCode::CREATED);
    let read_only_id = read_only_key.json::<Value>().await.expect("key JSON")["key"]["id"]
        .as_str()
        .expect("read-only key id")
        .to_owned();

    let scope_denied = with_session(
        client
            .post(format!("{base_url}/api/playground/chat"))
            .header(HOST, "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "apiKeyId": read_only_id,
        "model": "o1-preview",
        "messages": [{"role": "user", "content": "No write scope"}],
        "stream": false
    }))
    .send()
    .await
    .expect("scope denied request reaches Laravel");
    assert_eq!(scope_denied.status(), StatusCode::FORBIDDEN);
    let scope_denied_body: Value = scope_denied.json().await.expect("scope denied JSON");
    assert_eq!(scope_denied_body["error"]["code"], "insufficient_scope");

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}
