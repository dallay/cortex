#[path = "support/inertia_version.rs"]
mod inertia_version;

#[path = "support/laravel_fixture.rs"]
mod fixture;

use fixture::build_fixture_container;

use std::net::SocketAddr;

#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt;

use reqwest::{RequestBuilder, StatusCode};
use rook::{config::RookConfig, di::RookContainer, server};
use serde_json::{json, Value};
use tokio::task::JoinHandle;
use wiremock::{
    matchers::{header, method, path},
    Mock, MockServer, ResponseTemplate,
};

const VALID_API_KEY: &str = "synthetic-provider-key-valid";
const INVALID_API_KEY: &str = "synthetic-provider-key-invalid";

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
    test_config_with_grant(database_path, None)
}

fn test_config_with_grant(
    database_path: &std::path::Path,
    grant: Option<(&str, &str)>,
) -> RookConfig {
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
[provider_crud]
enabled = true
[rate_limiting]
enabled = false
[database]
db_path = {:?}
{endpoint_policy}
"#,
        database_path.display().to_string()
    ))
    .expect("test config parses");
    #[cfg(unix)]
    let config = if grant.is_some() {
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
    } else {
        config
    };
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

async fn login(container: &RookContainer, password: &str) -> (String, String) {
    let session = container
        .usecases
        .login
        .execute(rook_usecases::LoginInput {
            username: "admin".to_string(),
            password: password.to_string(),
        })
        .await
        .expect("admin session is created");
    let csrf_token = container
        .laravel_csrf_guard
        .generate_token_for(Some(&session.token))
        .expect("CSRF token is generated");
    (session.token, csrf_token)
}

async fn authenticate_with_password(container: &RookContainer) -> (String, String, String) {
    let password = format!("{}Aa!1", uuid::Uuid::new_v4().simple());
    container
        .usecases
        .set_admin_password
        .execute(rook_usecases::SetAdminPasswordInput {
            new_password: password.clone(),
        })
        .await
        .expect("admin password is set");
    let (token, csrf) = login(container, &password).await;
    (token, csrf, password)
}

async fn authenticate(container: &RookContainer) -> (String, String) {
    let (token, csrf, _) = authenticate_with_password(container).await;
    (token, csrf)
}

#[tokio::test]
async fn laravel_inertia_providers_page_requires_a_session_and_shares_safe_catalog_data() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = build_fixture_container(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let (session_token, csrf_token) = authenticate(&container).await;
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client builds without following redirects");

    let anonymous = client
        .get(format!("{base_url}/dashboard/providers"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .send()
        .await
        .expect("anonymous provider page request reaches Laravel");
    assert_eq!(anonymous.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        anonymous.headers().get("location"),
        Some(&"/login".parse().unwrap())
    );

    let version = inertia_version::from_initial_page(with_session(
        client
            .get(format!("{base_url}/dashboard/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    ))
    .await;

    let response = with_session(
        client
            .get(format!("{base_url}/dashboard/providers"))
            .header("host", "localhost")
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .header("x-inertia-version", &version),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated provider page request reaches Laravel");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("x-inertia"),
        Some(&"true".parse().unwrap())
    );
    let page = response
        .json::<Value>()
        .await
        .expect("Inertia provider page response");
    assert_eq!(page["component"], "Providers");
    assert_eq!(page["props"]["providers"], json!([]));
    assert!(!page["props"]["providerDescriptors"]
        .as_array()
        .unwrap()
        .is_empty());

    let provider_kind = page["props"]["providerDescriptors"][0]["id"]
        .as_str()
        .expect("provider descriptor has an id")
        .to_owned();
    let response = with_session(
        client
            .get(format!("{base_url}/dashboard/providers/{provider_kind}"))
            .header("host", "localhost")
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .header("x-inertia-version", &version),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated provider details request reaches Laravel");
    assert_eq!(response.status(), StatusCode::OK);
    let details = response
        .json::<Value>()
        .await
        .expect("Inertia provider details response");
    assert_eq!(details["component"], "ProviderDetails");
    assert_eq!(details["props"]["providerKind"], provider_kind);
    assert_eq!(details["props"]["providers"], json!([]));

    let response = with_session(
        client
            .get(format!("{base_url}/dashboard/providers/quota"))
            .header("host", "localhost")
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .header("x-inertia-version", &version),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("authenticated provider quota request reaches Laravel");
    assert_eq!(response.status(), StatusCode::OK);
    let quota = response
        .json::<Value>()
        .await
        .expect("Inertia provider quota response");
    assert_eq!(quota["component"], "ProvidersQuota");
    assert!(quota["props"]["quota"]["items"].is_array());

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_provider_management_preserves_the_dashboard_contract_and_encrypted_data() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let database_path = data_dir.path().join("rook.db");
    let config = test_config(&database_path);
    let upstream = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {INVALID_API_KEY}")))
        .respond_with(
            ResponseTemplate::new(StatusCode::UNAUTHORIZED.as_u16())
                .set_body_json(json!({"error": {"message": "invalid API key"}})),
        )
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("authorization", format!("Bearer {VALID_API_KEY}")))
        .respond_with(
            ResponseTemplate::new(StatusCode::OK.as_u16()).set_body_json(json!({
                "data": [{"id": "gpt-4o-mini", "object": "model"}]
            })),
        )
        .mount(&upstream)
        .await;

    let container = build_fixture_container(&config)
        .await
        .expect("application container builds with synthetic encryption config");
    let (session_token, csrf_token, admin_password) = authenticate_with_password(&container).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let client = reqwest::Client::new();

    let unauthorized = client
        .get(format!("{base_url}/api/providers"))
        .header("host", "localhost")
        .send()
        .await
        .expect("unauthorized provider request reaches Laravel");
    assert_eq!(unauthorized.status(), StatusCode::UNAUTHORIZED);

    let missing_csrf = client
        .post(format!("{base_url}/api/providers"))
        .header("host", "localhost")
        .header("cookie", format!("auth_token={session_token}"))
        .json(&json!({}))
        .send()
        .await
        .expect("provider request without CSRF reaches Laravel");
    assert_eq!(missing_csrf.status(), StatusCode::FORBIDDEN);

    let descriptors = with_session(
        client
            .get(format!("{base_url}/api/provider-descriptors"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider descriptors reach Laravel");
    assert_eq!(descriptors.status(), StatusCode::OK);
    let descriptors: Vec<Value> = descriptors.json().await.expect("descriptor list is JSON");
    let openai_descriptor = descriptors
        .iter()
        .find(|entry| entry["id"] == "openai")
        .expect("OpenAI descriptor is visible in the catalog");
    assert!(openai_descriptor["supportsOAuth"].is_boolean());
    assert!(openai_descriptor.get("supportsOauth").is_none());

    let provider_config = json!({
        "maxConcurrent": 10,
        "quotaWindowThresholds": {"warning": 0.8, "error": 0.95},
        "defaultModel": "gpt-4o-mini",
        "baseUrl": format!("{}/v1", upstream.uri()),
        "supportedModels": []
    });
    // Ephemeral test-credentials must reject ungranted custom loopback URLs on built-in providers.
    let ungranted_test = with_session(
        client
            .post(format!("{base_url}/api/providers/test-credentials"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-s02-test-invalid",
        "authType": "apiKey",
        "credentials": {"apiKey": INVALID_API_KEY},
        "config": provider_config
    }))
    .send()
    .await
    .expect("ungranted custom test-credentials reaches Laravel");
    assert_eq!(ungranted_test.status(), StatusCode::BAD_REQUEST);
    let ungranted_body = ungranted_test.text().await.expect("error body is readable");
    assert!(!ungranted_body.contains(INVALID_API_KEY));
    assert!(
        upstream.received_requests().await.unwrap().is_empty(),
        "blocked test-credentials must not contact loopback upstream"
    );

    // Active create with an ungranted custom loopback URL must also be rejected.
    let ungranted_create = with_session(
        client
            .post(format!("{base_url}/api/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-s02-active-blocked",
        "authType": "apiKey",
        "name": "S02 Active Blocked Provider",
        "priority": 1,
        "isActive": true,
        "credentials": {"apiKey": VALID_API_KEY},
        "config": provider_config
    }))
    .send()
    .await
    .expect("ungranted active create reaches Laravel");
    assert_eq!(ungranted_create.status(), StatusCode::BAD_REQUEST);

    let before_create = with_session(
        client
            .get(format!("{base_url}/api/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider list reaches Laravel before creation");
    assert_eq!(before_create.status(), StatusCode::OK);
    assert!(before_create
        .json::<Vec<Value>>()
        .await
        .expect("provider list is JSON")
        .is_empty());

    let created = with_session(
        client
            .post(format!("{base_url}/api/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "providerKind": "openai",
        "providerRuntimeId": "openai-s02-primary",
        "authType": "apiKey",
        "name": "S02 Synthetic Provider",
        "priority": 1,
        "isActive": false,
        "credentials": {"apiKey": VALID_API_KEY},
        "config": provider_config
    }))
    .send()
    .await
    .expect("provider creation reaches Laravel");
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: Value = created.json().await.expect("created provider is JSON");
    let connection_id = created["id"]
        .as_str()
        .expect("provider ID exists")
        .to_string();
    assert_eq!(created["credentials"], json!({}));
    assert!(created.get("oauthStatus").is_none());
    assert!(created.get("oauthExpiresAt").is_none());
    assert!(created.get("oauthClientId").is_none());
    assert!(created.get("oauthTenantId").is_none());
    assert!(!created.to_string().contains(VALID_API_KEY));

    // Restart with a connection-scoped endpoint policy grant and activate the connection.
    server.abort();
    let _ = server.await;
    container
        .shutdown()
        .await
        .expect("initial container shuts down");
    drop(container);
    let granted_config =
        test_config_with_grant(&database_path, Some((&connection_id, &upstream.uri())));
    let container = build_fixture_container(&granted_config)
        .await
        .expect("granted container builds");
    let (session_token, csrf_token) = login(&container, &admin_password).await;
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let connection_url = format!("{base_url}/api/providers/{connection_id}");

    let activated = with_session(
        client.put(&connection_url).header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "expectedUpdatedAt": created["updatedAt"],
        "isActive": true
    }))
    .send()
    .await
    .expect("granted provider activation reaches Laravel");
    assert_eq!(activated.status(), StatusCode::OK);
    let created: Value = activated.json().await.expect("activated provider is JSON");

    rusqlite::Connection::open(&database_path)
        .expect("database opens for a legacy timestamp fixture")
        .execute(
            "UPDATE provider_connections SET updated_at = ?1 WHERE id = ?2",
            rusqlite::params!["2026-12-16T12:34:56.123456789Z", connection_id],
        )
        .expect("store legacy UTC timestamp spelling");

    let tested = with_session(
        client
            .post(format!("{connection_url}/test"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("saved provider health check reaches Laravel");
    let tested_status = tested.status();
    let tested_body = tested.text().await.expect("test response body is readable");
    assert_eq!(tested_status, StatusCode::OK, "{tested_body}");
    assert_eq!(
        serde_json::from_str::<Value>(&tested_body).expect("test result is JSON")["valid"],
        true
    );

    let stale_update = with_session(
        client.put(&connection_url).header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "expectedUpdatedAt": created["updatedAt"],
        "name": "Stale S02 Update",
        "isActive": false
    }))
    .send()
    .await
    .expect("stale provider update reaches Laravel");
    assert_eq!(stale_update.status(), StatusCode::CONFLICT);

    let latest = with_session(
        client.get(&connection_url).header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("refreshed provider data reaches Laravel");
    assert_eq!(latest.status(), StatusCode::OK);
    let latest: Value = latest.json().await.expect("latest provider is JSON");

    let updated = with_session(
        client.put(&connection_url).header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .json(&json!({
        "expectedUpdatedAt": latest["updatedAt"],
        "name": "S02 Edited Provider",
        "isActive": false
    }))
    .send()
    .await
    .expect("provider update reaches Laravel");
    assert_eq!(updated.status(), StatusCode::OK);
    let updated: Value = updated.json().await.expect("updated provider is JSON");
    assert_eq!(updated["name"], "S02 Edited Provider");
    assert_eq!(updated["isActive"], false);
    assert_eq!(updated["credentials"], json!({}));

    let saved_id = connection_id.to_string();
    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
    drop(container);

    let database = rusqlite::Connection::open(&database_path).expect("SQLite database opens");
    let encrypted_api_key: String = database
        .query_row(
            "SELECT api_key_ct FROM provider_connections WHERE id = ?1",
            rusqlite::params![saved_id],
            |row| row.get(0),
        )
        .expect("provider API key is persisted");
    assert_ne!(encrypted_api_key, VALID_API_KEY);
    assert!(!encrypted_api_key.contains(VALID_API_KEY));
    drop(database);

    let restarted_config = config.clone();
    #[cfg(unix)]
    let restarted_config = {
        let mut restarted_config = restarted_config;
        let state_dir = data_dir.path().join("codex-state-restarted");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&state_dir)
            .expect("restarted Codex state directory is private");
        restarted_config.server.codex_accounts = Some(rook::config::CodexAccountsConfig {
            enabled: true,
            client_id: rook::config::default_codex_client_id(),
            state_dir: Some(state_dir),
        });
        restarted_config
    };
    let restarted = build_fixture_container(&restarted_config)
        .await
        .expect("application container restarts with the same encryption config");
    let (restarted_url, restarted_server) =
        start_server(server::build_application(&restarted)).await;
    let providers = with_session(
        client
            .get(format!("{restarted_url}/api/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("persisted providers are listed after restart");
    assert_eq!(providers.status(), StatusCode::OK);
    let providers: Vec<Value> = providers.json().await.expect("provider list is JSON");
    let persisted = providers
        .iter()
        .find(|provider| provider["id"] == saved_id)
        .expect("edited provider remains visible in the catalog after restart");
    assert_eq!(persisted["name"], "S02 Edited Provider");
    assert_eq!(persisted["isActive"], false);
    assert_eq!(persisted["credentials"], json!({}));
    assert!(!persisted.to_string().contains(VALID_API_KEY));

    let deleted = with_session(
        client
            .delete(format!("{restarted_url}/api/providers/{saved_id}"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider deletion reaches Laravel");
    assert_eq!(deleted.status(), StatusCode::NO_CONTENT);

    let after_delete = with_session(
        client
            .get(format!("{restarted_url}/api/providers"))
            .header("host", "localhost"),
        &session_token,
        &csrf_token,
    )
    .send()
    .await
    .expect("provider list reaches Laravel after deletion");
    assert_eq!(after_delete.status(), StatusCode::OK);
    assert!(after_delete
        .json::<Vec<Value>>()
        .await
        .expect("provider list is JSON after deletion")
        .is_empty());

    restarted_server.abort();
    let _ = restarted_server.await;
    restarted
        .shutdown()
        .await
        .expect("restarted container shuts down");
}

#[tokio::test]
async fn provider_crud_routes_are_not_mounted_when_disabled() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let database_path = data_dir.path().join("rook.db");
    let mut config = test_config(&database_path);
    config.provider_crud.enabled = false;

    let container = build_fixture_container(&config)
        .await
        .expect("application container builds without provider CRUD");
    let (base_url, server) = start_server(server::build_application(&container)).await;
    let response = reqwest::Client::new()
        .get(format!("{base_url}/api/providers"))
        .header("host", "localhost")
        .send()
        .await
        .expect("disabled provider route reaches Laravel");
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}
