#[path = "support/inertia_version.rs"]
mod inertia_version;

use std::net::SocketAddr;

use reqwest::{
    header::{HeaderMap, HeaderValue, HOST},
    RequestBuilder, StatusCode,
};
use rook::{config::RookConfig, di::RookContainer, server};
use rook_core::ApiKeyTier;
use serde_json::{json, Value};
use tokio::task::JoinHandle;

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
    let mut config: RookConfig = toml::from_str(&format!(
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
enabled = false
[rate_limiting]
enabled = true
default_tier = "Free"
[database]
db_path = {:?}
"#,
        database_path.display().to_string()
    ))
    .expect("test config parses");
    config.rate_limiting.tiers.insert(
        ApiKeyTier::Free,
        rook::config::TierConfig {
            requests_per_minute: 1,
            requests_per_day: None,
        },
    );
    config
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
            username: "admin".to_string(),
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
async fn laravel_api_key_lifecycle_enforces_session_scope_rotation_and_tier_limits() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = RookContainer::build(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container).await;
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let mut default_headers = HeaderMap::new();
    default_headers.insert(HOST, HeaderValue::from_static("localhost"));
    let client = reqwest::Client::builder()
        .default_headers(default_headers)
        .build()
        .expect("test client builds");

    let unauthorized = client
        .get(format!("{base_url}/api/api-keys"))
        .send()
        .await
        .expect("unauthenticated key list reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);
    let unauthorized: Value = unauthorized.json().await.expect("error is JSON");
    assert_eq!(unauthorized["error"], "missing_token");

    let csrf_rejected = client
        .post(format!("{base_url}/api/api-keys"))
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({
            "label": "S03 test key",
            "scopes": ["chat:read"],
            "tier": "free",
            "expiresAt": null
        }))
        .send()
        .await
        .expect("key creation reaches Laravel");
    assert_eq!(csrf_rejected.status(), StatusCode::FORBIDDEN);

    let create = with_session(
        client.post(format!("{base_url}/api/api-keys")),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "S03 test key",
        "scopes": ["chat:write"],
        "tier": "free",
        "expiresAt": null,
        "allowedModels": [],
        "allowedProviders": [],
        "spendingBudget": null
    }))
    .send()
    .await
    .expect("admin creates an API key over TCP");
    assert_eq!(create.status(), StatusCode::CREATED);
    let created: Value = create.json().await.expect("create response is JSON");
    let key_id = created["key"]["id"]
        .as_str()
        .expect("created key has an ID")
        .to_owned();
    let original_key = created["plaintextKey"]
        .as_str()
        .expect("plaintext key is returned once")
        .to_owned();
    assert!(original_key.starts_with("rk-"));
    assert_eq!(created["key"]["scopes"], json!(["chat:write"]));

    let list = with_session(
        client.get(format!("{base_url}/api/api-keys?limit=500&offset=-1")),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("admin lists API keys");
    assert_eq!(list.status(), StatusCode::OK);
    let listed: Value = list.json().await.expect("list response is JSON");
    assert_eq!(listed["pagination"]["limit"], 100);
    assert_eq!(listed["pagination"]["offset"], 0);
    assert_eq!(listed["keys"][0]["id"], key_id);
    assert!(listed["keys"][0].get("plaintextKey").is_none());
    assert!(listed["keys"][0].get("keyHash").is_none());

    let detail = with_session(
        client.get(format!("{base_url}/api/api-keys/{key_id}")),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("admin reads API key details");
    assert_eq!(detail.status(), StatusCode::OK);
    let detail: Value = detail.json().await.expect("detail response is JSON");
    assert!(detail.get("plaintextKey").is_none());
    assert!(detail.get("keyHash").is_none());

    let scope_rejected = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(&original_key)
        .send()
        .await
        .expect("client model request reaches Laravel");
    assert_eq!(scope_rejected.status(), StatusCode::FORBIDDEN);
    let scope_rejected: Value = scope_rejected.json().await.expect("error is JSON");
    assert_eq!(scope_rejected["error"]["code"], "INSUFFICIENT_SCOPE");

    let update = with_session(
        client.put(format!("{base_url}/api/api-keys/{key_id}")),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "label": "S03 updated key",
        "scopes": ["chat:read"],
        "tier": "free"
    }))
    .send()
    .await
    .expect("admin updates the key scope and tier");
    assert_eq!(update.status(), StatusCode::OK);
    let updated: Value = update.json().await.expect("update response is JSON");
    assert_eq!(updated["label"], "S03 updated key");
    assert_eq!(updated["scopes"], json!(["chat:read"]));
    assert_eq!(updated["tier"], "free");
    assert!(updated.get("plaintextKey").is_none());

    let rotate = with_session(
        client.post(format!("{base_url}/api/api-keys/{key_id}/rotate")),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("admin rotates the key over TCP");
    assert_eq!(rotate.status(), StatusCode::OK);
    let rotated: Value = rotate.json().await.expect("rotate response is JSON");
    let replacement_key = rotated["plaintextKey"]
        .as_str()
        .expect("rotated plaintext key is returned once")
        .to_owned();
    assert_ne!(replacement_key, original_key);
    assert_eq!(rotated["key"]["id"], key_id);

    let old_key_rejected = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(&original_key)
        .send()
        .await
        .expect("old key request reaches Laravel after rotation");
    assert_eq!(old_key_rejected.status(), StatusCode::UNAUTHORIZED);
    let old_key_rejected: Value = old_key_rejected.json().await.expect("error is JSON");
    assert_eq!(old_key_rejected["error"]["code"], "INVALID_API_KEY");

    let limited_request = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(&replacement_key)
        .send()
        .await
        .expect("replacement key reaches the model endpoint");
    assert_eq!(limited_request.status(), StatusCode::OK);
    assert_eq!(limited_request.headers()["x-ratelimit-limit"], "1");
    assert_eq!(limited_request.headers()["x-ratelimit-remaining"], "0");
    let models: Value = limited_request
        .json()
        .await
        .expect("OpenAI-compatible model list is JSON");
    assert_eq!(models["object"], "list");
    assert!(models["data"].is_array());

    let exhausted = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(&replacement_key)
        .send()
        .await
        .expect("rate-limited request reaches Laravel");
    assert_eq!(exhausted.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(exhausted.headers()["x-ratelimit-limit"], "1");
    assert_eq!(exhausted.headers()["x-ratelimit-remaining"], "0");
    assert!(exhausted.headers().contains_key("retry-after"));
    let exhausted: Value = exhausted.json().await.expect("rate limit error is JSON");
    assert_eq!(exhausted["error"], "rate_limit_exceeded");
    assert_eq!(
        exhausted["message"],
        "API key rate limit exceeded. Please try again later."
    );
    assert_eq!(exhausted["code"], "RATE_LIMITED");
    assert!(exhausted["retry_after"]
        .as_u64()
        .is_some_and(|retry_after| retry_after > 0));

    let revoke = with_session(
        client.delete(format!("{base_url}/api/api-keys/{key_id}")),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("admin revokes the API key");
    assert_eq!(revoke.status(), StatusCode::NO_CONTENT);

    let revoked_key_rejected = client
        .get(format!("{base_url}/v1/models"))
        .bearer_auth(&replacement_key)
        .send()
        .await
        .expect("revoked key request reaches Laravel");
    assert_eq!(revoked_key_rejected.status(), StatusCode::UNAUTHORIZED);
    let revoked_key_rejected: Value = revoked_key_rejected.json().await.expect("error is JSON");
    assert_eq!(revoked_key_rejected["error"]["code"], "INVALID_API_KEY");

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_inertia_api_keys_page_requires_a_session_and_omits_plaintext() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config = test_config(&data_dir.path().join("rook.db"));
    let container = RookContainer::build(&config)
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container).await;
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let mut default_headers = HeaderMap::new();
    default_headers.insert(HOST, HeaderValue::from_static("localhost"));
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .default_headers(default_headers)
        .build()
        .expect("test client builds without following redirects");

    let anonymous = client
        .get(format!("{base_url}/dashboard/api-keys"))
        .header("accept", "text/html")
        .send()
        .await
        .expect("anonymous API keys page request reaches Laravel");
    assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        anonymous.headers().get("location"),
        Some(&"/login".parse().unwrap())
    );

    let version = inertia_version::from_initial_page(with_session(
        client
            .get(format!("{base_url}/dashboard/api-keys"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    ))
    .await;

    let response = with_session(
        client
            .get(format!("{base_url}/dashboard/api-keys"))
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .header("x-inertia-version", &version),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated API keys page request reaches Laravel");
    assert_eq!(response.status(), StatusCode::OK);
    let page = response
        .json::<Value>()
        .await
        .expect("Inertia API keys page response");
    assert_eq!(page["component"], "ApiKeys");
    assert_eq!(page["props"]["apiKeys"], json!([]));
    assert_eq!(page["props"]["pagination"]["total"], 0);
    assert_eq!(page["props"]["openCreateModal"], json!(false));
    for key in ["plaintextKey", "apiKey", "credentials"] {
        assert!(page["props"].get(key).is_none(), "props omit {key}");
    }

    let create_response = with_session(
        client
            .get(format!("{base_url}/dashboard/api-keys/new"))
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .header("x-inertia-version", &version),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated API keys create page request reaches Laravel");
    assert_eq!(create_response.status(), StatusCode::OK);
    let create_page = create_response
        .json::<Value>()
        .await
        .expect("Inertia API keys create page response");
    assert_eq!(create_page["component"], "ApiKeys");
    assert_eq!(create_page["props"]["openCreateModal"], json!(true));

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}
