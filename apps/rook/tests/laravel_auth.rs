#[path = "support/inertia_version.rs"]
mod inertia_version;

use std::net::SocketAddr;
use tokio::task::JoinHandle;

use rook::{config::RookConfig, di::RookContainer, server};

async fn start_server(
    application: laravel::Application,
) -> (String, JoinHandle<Result<(), std::io::Error>>) {
    application.boot().await.expect("Laravel application boots");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test listener binds");
    let address: SocketAddr = listener.local_addr().expect("listener address");
    let router = application.into_router();
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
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
enabled = false
[rate_limiting]
enabled = false
[database]
db_path = {:?}
"#,
        database_path.display().to_string()
    ))
    .expect("test config parses")
}

#[tokio::test]
async fn laravel_application_reports_clean_bootstrap_status_over_tcp() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;

    let response = reqwest::Client::new()
        .get(format!("{base_url}/api/bootstrap/status"))
        .header("host", "localhost")
        .send()
        .await
        .expect("bootstrap status reaches Laravel over TCP");

    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response
            .json::<serde_json::Value>()
            .await
            .expect("JSON body"),
        serde_json::json!({"is_initialized": false, "admin_user_exists": true})
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_login_page_uses_inertia_for_browser_navigation() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .header(reqwest::header::ACCEPT, "text/html")
        .send()
        .await
        .expect("login page request reaches Laravel");

    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert!(response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with("text/html")));
    let body = response.text().await.expect("Inertia page body");
    assert!(body.contains("data-page"));
    assert!(body.contains("Login"));
    assert!(body.contains("/dashboard/assets/"));
    let version = inertia_version::from_initial_page(
        client
            .get(format!("{base_url}/login"))
            .header("host", "localhost"),
    )
    .await;

    let response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .header(reqwest::header::ACCEPT, "text/html")
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .send()
        .await
        .expect("Inertia login page request reaches Laravel");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let page = response
        .json::<serde_json::Value>()
        .await
        .expect("Inertia page response");
    assert_eq!(page["props"]["bootstrapRequired"], true);
    assert_eq!(page["props"]["errors"], serde_json::json!({}));
    for key in ["setupToken", "csrfToken", "apiKey", "credentials"] {
        assert!(page["props"].get(key).is_none(), "props omit {key}");
    }

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_inertia_login_redirects_to_the_dashboard_after_authentication() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let setup_token = container
        .usecases
        .setup_token
        .read()
        .await
        .clone()
        .expect("fresh database creates a setup token");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client builds without following redirects");
    let password = format!("Aa1!{}", uuid::Uuid::new_v4().simple());

    let csrf_response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request reaches Laravel");
    let csrf_token = csrf_response
        .json::<serde_json::Value>()
        .await
        .expect("CSRF token response JSON")["csrf_token"]
        .as_str()
        .expect("CSRF token exists")
        .to_owned();
    let setup_response = client
        .post(format!("{base_url}/api/bootstrap/setup"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"setup_token": setup_token, "password": &password}))
        .send()
        .await
        .expect("bootstrap setup reaches Laravel");
    assert_eq!(setup_response.status(), reqwest::StatusCode::OK);
    let csrf_token = response_cookie(&setup_response, "csrf_token");
    assert_eq!(
        setup_response
            .headers()
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok()),
        Some(csrf_token.as_str())
    );
    let setup_page = setup_response
        .json::<serde_json::Value>()
        .await
        .expect("Inertia bootstrap page response");
    assert_eq!(setup_page["component"], "Login");
    assert_eq!(setup_page["props"]["bootstrapRequired"], false);
    assert_eq!(setup_page["props"]["errors"], serde_json::json!({}));
    assert!(setup_page["props"].get("apiKey").is_none());

    let response = client
        .post(format!("{base_url}/login"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"username":"admin", "password":password}))
        .send()
        .await
        .expect("Inertia login request reaches Laravel");

    assert_eq!(response.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        response.headers().get("x-inertia-location"),
        Some(&"/dashboard/".parse().unwrap())
    );
    assert!(response_cookie(&response, "auth_token").len() > 20);
    let csrf_token = response_cookie(&response, "csrf_token");
    assert_eq!(
        response
            .headers()
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok()),
        Some(csrf_token.as_str())
    );
    let auth_token = response_cookie(&response, "auth_token");
    let version = inertia_version::from_initial_page(
        client
            .get(format!("{base_url}/dashboard/"))
            .header("host", "localhost")
            .header(
                "cookie",
                format!("auth_token={auth_token}; csrf_token={csrf_token}"),
            ),
    )
    .await;
    let response = client
        .get(format!("{base_url}/dashboard/"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .send()
        .await
        .expect("authenticated Home page request reaches Laravel");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let home = response
        .json::<serde_json::Value>()
        .await
        .expect("Inertia Home page response");
    assert_eq!(home["component"], "Home");
    assert!(home["props"].get("health").is_some());
    assert!(home["props"].get("apiKeyCount").is_some());
    assert!(home["props"].get("usage").is_some());
    assert!(home["props"].get("cost").is_some());
    for key in ["apiKey", "plaintextKey", "credentials", "accessToken"] {
        assert!(home["props"].get(key).is_none(), "props omit {key}");
    }
    for (path, component) in [
        ("/dashboard/settings", "Settings"),
        ("/dashboard/endpoints", "Endpoints"),
    ] {
        let response = client
            .get(format!("{base_url}{path}"))
            .header("host", "localhost")
            .header("accept", "text/html")
            .header("x-inertia", "true")
            .header("x-inertia-version", &version)
            .header(
                "cookie",
                format!("auth_token={auth_token}; csrf_token={csrf_token}"),
            )
            .send()
            .await
            .expect("authenticated page request reaches Laravel");
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        assert_eq!(
            response
                .json::<serde_json::Value>()
                .await
                .expect("page response")["component"],
            component
        );
    }
    let response = client
        .get(format!("{base_url}/dashboard/usage"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .send()
        .await
        .expect("authenticated Usage page request reaches Laravel");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let usage = response
        .json::<serde_json::Value>()
        .await
        .expect("Inertia Usage page response");
    assert_eq!(usage["component"], "Usage");
    assert!(usage["props"]["usage"]["entries"].is_array());
    assert!(usage["props"]["usage"]["summary"].is_object());
    assert!(usage["props"]["usage"]["cost"].is_object());

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_inertia_login_returns_invalid_credentials_as_a_field_error() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let setup_token = container
        .usecases
        .setup_token
        .read()
        .await
        .clone()
        .expect("fresh database creates a setup token");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client builds without following redirects");

    let csrf_response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request reaches Laravel");
    let csrf_token = csrf_response
        .json::<serde_json::Value>()
        .await
        .expect("CSRF token response JSON")["csrf_token"]
        .as_str()
        .expect("CSRF token exists")
        .to_owned();
    let password = format!("Aa1!{}", uuid::Uuid::new_v4().simple());
    let setup_response = client
        .post(format!("{base_url}/api/bootstrap/setup"))
        .header("host", "localhost")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"setup_token": setup_token, "password": &password}))
        .send()
        .await
        .expect("bootstrap setup reaches Laravel");
    assert_eq!(setup_response.status(), reqwest::StatusCode::OK);
    let csrf_token = response_cookie(&setup_response, "csrf_token");

    let response = client
        .post(format!("{base_url}/login"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({
            "username": "admin",
            "password": format!("wrong-{}", uuid::Uuid::new_v4().simple())
        }))
        .send()
        .await
        .expect("Inertia login request reaches Laravel");

    assert_eq!(response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        response.headers().get("x-inertia"),
        Some(&"true".parse().unwrap())
    );
    let page = response
        .json::<serde_json::Value>()
        .await
        .expect("Inertia page response");
    assert_eq!(page["props"]["errors"]["password"], "invalid_credentials");

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_inertia_logout_revokes_the_session_and_redirects_to_login() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let password = format!("Aa1!{}", uuid::Uuid::new_v4().simple());
    container
        .usecases
        .set_admin_password
        .execute(rook_usecases::SetAdminPasswordInput {
            new_password: password.clone(),
        })
        .await
        .expect("admin password is set");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client builds without following redirects");

    let csrf_response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request reaches Laravel");
    let csrf_token = csrf_response
        .json::<serde_json::Value>()
        .await
        .expect("CSRF token response JSON")["csrf_token"]
        .as_str()
        .expect("CSRF token exists")
        .to_owned();
    let login_response = client
        .post(format!("{base_url}/login"))
        .header("host", "localhost")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"username":"admin", "password":password}))
        .send()
        .await
        .expect("login request reaches Laravel");
    assert_eq!(login_response.status(), reqwest::StatusCode::OK);
    let auth_token = response_cookie(&login_response, "auth_token");
    let csrf_token = response_cookie(&login_response, "csrf_token");

    let logout_response = client
        .post(format!("{base_url}/logout"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .header("x-csrf-token", &csrf_token)
        .send()
        .await
        .expect("Inertia logout request reaches Laravel");
    assert_eq!(logout_response.status(), reqwest::StatusCode::CONFLICT);
    assert_eq!(
        logout_response.headers().get("x-inertia-location"),
        Some(&"/login".parse().unwrap())
    );
    assert!(response_cookie(&logout_response, "auth_token").is_empty());

    let me_response = client
        .get(format!("{base_url}/api/me"))
        .header("host", "localhost")
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .send()
        .await
        .expect("revoked session check reaches Laravel");
    assert_eq!(me_response.status(), reqwest::StatusCode::UNAUTHORIZED);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_csrf_cookie_is_double_submit_and_guards_setup_and_login() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::new();

    let csrf_response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request reaches Laravel");
    assert_eq!(csrf_response.status(), reqwest::StatusCode::OK);
    let csrf_cookie = response_cookie(&csrf_response, "csrf_token");
    let csrf_token = csrf_response
        .json::<serde_json::Value>()
        .await
        .expect("CSRF token JSON body")["csrf_token"]
        .as_str()
        .expect("CSRF token exists")
        .to_owned();
    assert_eq!(csrf_cookie, csrf_token);

    let setup_response = client
        .post(format!("{base_url}/api/bootstrap/setup"))
        .header("host", "localhost")
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("setup request reaches Laravel");
    assert_eq!(setup_response.status(), reqwest::StatusCode::FORBIDDEN);
    assert_eq!(
        setup_response
            .json::<serde_json::Value>()
            .await
            .expect("error JSON")["error"],
        "csrf_missing"
    );

    let login_response = client
        .post(format!("{base_url}/login"))
        .header("host", "localhost")
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("login request reaches Laravel");
    assert_eq!(login_response.status(), reqwest::StatusCode::FORBIDDEN);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_login_issues_csrf_cookie_and_setup_rejects_missing_csrf() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::new();

    let csrf_response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request reaches Laravel");
    assert_eq!(csrf_response.status(), reqwest::StatusCode::OK);
    let csrf_cookie = csrf_response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .find_map(|value| {
            value
                .to_str()
                .ok()
                .filter(|cookie| cookie.starts_with("csrf_token="))
                .map(str::to_owned)
        })
        .expect("CSRF response sets the double-submit cookie");
    let csrf_body = csrf_response
        .json::<serde_json::Value>()
        .await
        .expect("CSRF token JSON body");
    let csrf_token = csrf_body["csrf_token"]
        .as_str()
        .expect("response contains a CSRF token");
    assert_eq!(
        csrf_cookie.split(';').next(),
        Some(format!("csrf_token={csrf_token}").as_str())
    );

    let setup_response = client
        .post(format!("{base_url}/api/bootstrap/setup"))
        .header("host", "localhost")
        .json(&serde_json::json!({}))
        .send()
        .await
        .expect("setup request reaches Laravel");
    assert_eq!(setup_response.status(), reqwest::StatusCode::FORBIDDEN);
    assert_eq!(
        setup_response
            .json::<serde_json::Value>()
            .await
            .expect("error JSON")["error"],
        "csrf_missing"
    );

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_bootstrap_login_session_expiry_and_logout_work_over_tcp() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let database_path = data_dir.path().join("rook.db");
    let container = RookContainer::build(&test_config(&database_path))
        .await
        .expect("application container builds");
    let setup_token = container
        .usecases
        .setup_token
        .read()
        .await
        .clone()
        .expect("fresh database creates a setup token");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::new();
    let password = format!("Aa1!{}", uuid::Uuid::new_v4().simple());

    let csrf_response = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request reaches Laravel");
    let csrf_token = csrf_response
        .json::<serde_json::Value>()
        .await
        .expect("CSRF token response JSON")["csrf_token"]
        .as_str()
        .expect("CSRF token exists")
        .to_owned();

    let setup_body = serde_json::json!({"setup_token": setup_token, "password": &password});
    let (first_setup, second_setup) = tokio::join!(
        client
            .post(format!("{base_url}/api/bootstrap/setup"))
            .header("host", "localhost")
            .header("cookie", format!("csrf_token={csrf_token}"))
            .header("x-csrf-token", &csrf_token)
            .json(&setup_body)
            .send(),
        client
            .post(format!("{base_url}/api/bootstrap/setup"))
            .header("host", "localhost")
            .header("cookie", format!("csrf_token={csrf_token}"))
            .header("x-csrf-token", &csrf_token)
            .json(&setup_body)
            .send(),
    );
    let first_setup = first_setup.expect("first setup request reaches Laravel");
    let second_setup = second_setup.expect("second setup request reaches Laravel");
    assert_ne!(
        first_setup.status().is_success(),
        second_setup.status().is_success(),
        "only one concurrent setup request may initialize the installation"
    );
    let (setup_response, rejected_setup) = if first_setup.status().is_success() {
        (first_setup, second_setup)
    } else {
        (second_setup, first_setup)
    };
    assert_eq!(setup_response.status(), reqwest::StatusCode::OK);
    assert_eq!(rejected_setup.status(), reqwest::StatusCode::CONFLICT);
    let csrf_token = response_cookie(&setup_response, "csrf_token");
    let setup_body = setup_response
        .json::<serde_json::Value>()
        .await
        .expect("bootstrap setup response JSON");
    assert!(setup_body["api_key"].as_str().unwrap().starts_with("rk-"));

    let login_response = client
        .post(format!("{base_url}/login"))
        .header("host", "localhost")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"username":"admin", "password":&password}))
        .send()
        .await
        .expect("login reaches Laravel");
    assert_eq!(login_response.status(), reqwest::StatusCode::OK);
    let auth_token = response_cookie(&login_response, "auth_token");
    let login_body = login_response
        .json::<serde_json::Value>()
        .await
        .expect("login response JSON");
    let session_id = login_body["session_id"]
        .as_str()
        .expect("session id exists")
        .to_owned();
    let csrf_token = login_body["csrf_token"]
        .as_str()
        .expect("authenticated CSRF token exists")
        .to_owned();

    let me_response = client
        .get(format!("{base_url}/api/me"))
        .header("host", "localhost")
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .send()
        .await
        .expect("session request reaches Laravel");
    assert_eq!(me_response.status(), reqwest::StatusCode::OK);
    assert_eq!(
        me_response
            .json::<serde_json::Value>()
            .await
            .expect("user JSON"),
        serde_json::json!({"username":"admin", "displayName":"Rook Admin"})
    );

    let connection = rusqlite::Connection::open(&database_path).expect("open test database");
    connection
        .execute(
            "UPDATE sessions SET expires_at = ?1 WHERE id = ?2",
            rusqlite::params!["2000-01-01T00:00:00+00:00", session_id],
        )
        .expect("expire test session");
    drop(connection);

    let expired_response = client
        .get(format!("{base_url}/api/me"))
        .header("host", "localhost")
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .send()
        .await
        .expect("expired session request reaches Laravel");
    assert_eq!(expired_response.status(), reqwest::StatusCode::UNAUTHORIZED);

    let logout_response = client
        .post(format!("{base_url}/logout"))
        .header("host", "localhost")
        .header(
            "cookie",
            format!("auth_token={auth_token}; csrf_token={csrf_token}"),
        )
        .header("x-csrf-token", &csrf_token)
        .send()
        .await
        .expect("logout reaches Laravel");
    assert_eq!(logout_response.status(), reqwest::StatusCode::OK);
    assert!(response_cookie(&logout_response, "auth_token").is_empty());

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_dashboard_serves_deep_links_assets_and_preserves_api_404() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let container = RookContainer::build(&test_config(&data_dir.path().join("rook.db")))
        .await
        .expect("application container builds");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::new();

    let dashboard_root = client
        .get(format!("{base_url}/dashboard"))
        .header("host", "localhost")
        .send()
        .await
        .expect("dashboard root reaches Laravel");
    assert_eq!(dashboard_root.status(), reqwest::StatusCode::OK);
    assert_eq!(dashboard_root.url().path(), "/dashboard/");
    assert_eq!(dashboard_root.headers()["cache-control"], "no-cache");

    let deep_link = client
        .get(format!("{base_url}/dashboard/providers/details"))
        .header("host", "localhost")
        .send()
        .await
        .expect("dashboard deep link reaches Laravel");
    assert_eq!(deep_link.status(), reqwest::StatusCode::OK);
    assert_eq!(deep_link.headers()["cache-control"], "no-cache");
    assert_eq!(
        deep_link.headers()["content-type"],
        "text/html; charset=utf-8"
    );
    let dashboard_html = deep_link.text().await.expect("dashboard HTML");
    assert!(dashboard_html.contains("<html"));
    let script_path = dashboard_html
        .split("src=\"")
        .find_map(|part| {
            part.starts_with("/dashboard/assets/")
                .then(|| part.split('\"').next())
        })
        .flatten()
        .expect("dashboard HTML references a JavaScript asset");
    let asset = client
        .get(format!("{base_url}{script_path}"))
        .header("host", "localhost")
        .send()
        .await
        .expect("embedded JavaScript asset reaches Laravel");
    assert_eq!(asset.status(), reqwest::StatusCode::OK);
    assert!(asset
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("javascript")));
    assert_eq!(
        asset.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );

    let favicon = client
        .get(format!("{base_url}/dashboard/icons/favicon.ico"))
        .header("host", "localhost")
        .send()
        .await
        .expect("dashboard favicon reaches Laravel");
    assert_eq!(favicon.status(), reqwest::StatusCode::OK);
    assert_eq!(favicon.headers()["cache-control"], "public, max-age=3600");

    let missing_asset = client
        .get(format!("{base_url}/dashboard/assets/missing-s09.js"))
        .header("host", "localhost")
        .send()
        .await
        .expect("missing dashboard asset reaches Laravel");
    assert_eq!(missing_asset.status(), reqwest::StatusCode::NOT_FOUND);
    assert!(!missing_asset
        .text()
        .await
        .expect("missing asset response is readable")
        .contains("id=\"app\""));

    let unknown_api = client
        .get(format!("{base_url}/v1/unknown"))
        .header("host", "localhost")
        .send()
        .await
        .expect("unknown API request reaches Laravel");
    assert_eq!(unknown_api.status(), reqwest::StatusCode::NOT_FOUND);
    let unknown_api_body = unknown_api.text().await.expect("unknown API error body");
    assert!(!unknown_api_body.contains("<div id=\"app\"></div>"));
    assert_ne!(unknown_api_body, dashboard_html);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

#[tokio::test]
async fn laravel_settings_api_and_inertia_page_expose_sanitized_runtime_config() {
    let data_dir = tempfile::tempdir().expect("temporary data directory");
    let config: RookConfig = toml::from_str(&format!(
        r#"
[server]
host = "127.0.0.1"
port = 3773
[routing]
strategy = "round-robin"
[cache]
enabled = true
ttl_secs = 420
[telemetry]
enabled = true
[provider_crud]
enabled = false
[rate_limiting]
enabled = false
[auth.api_keys]
enabled = true
[database]
db_path = {:?}
"#,
        data_dir.path().join("rook.db").display().to_string()
    ))
    .expect("settings test config parses");

    let container = RookContainer::build(&config)
        .await
        .expect("application container builds");
    let setup_token = container
        .usecases
        .setup_token
        .read()
        .await
        .clone()
        .expect("fresh database creates a setup token");
    let application = server::build_application(&container);
    let (base_url, server) = start_server(application).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("HTTP client builds");
    let password = format!("Aa1!{}", uuid::Uuid::new_v4().simple());

    // Complete bootstrap setup
    let csrf_token = client
        .get(format!("{base_url}/login"))
        .header("host", "localhost")
        .send()
        .await
        .expect("CSRF token request")
        .json::<serde_json::Value>()
        .await
        .expect("CSRF JSON")["csrf_token"]
        .as_str()
        .expect("CSRF token string")
        .to_owned();
    let setup_response = client
        .post(format!("{base_url}/api/bootstrap/setup"))
        .header("host", "localhost")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"setup_token": setup_token, "password": &password}))
        .send()
        .await
        .expect("bootstrap setup reaches Laravel");
    assert_eq!(setup_response.status(), reqwest::StatusCode::OK);
    let csrf_token = response_cookie(&setup_response, "csrf_token");

    // Unauthenticated GET /api/settings returns 401
    let unauth_response = client
        .get(format!("{base_url}/api/settings"))
        .header("host", "localhost")
        .send()
        .await
        .expect("unauthenticated settings request");
    assert_eq!(unauth_response.status(), reqwest::StatusCode::UNAUTHORIZED);

    // Log in as admin
    let login_response = client
        .post(format!("{base_url}/login"))
        .header("host", "localhost")
        .header("cookie", format!("csrf_token={csrf_token}"))
        .header("x-csrf-token", &csrf_token)
        .json(&serde_json::json!({"username": "admin", "password": password}))
        .send()
        .await
        .expect("login reaches Laravel");
    assert_eq!(login_response.status(), reqwest::StatusCode::OK);
    let auth_token = response_cookie(&login_response, "auth_token");
    let csrf_token = response_cookie(&login_response, "csrf_token");

    // Authenticated GET /api/settings returns 200 with sanitized RookConfig fields
    let settings_response = client
        .get(format!("{base_url}/api/settings"))
        .header("host", "localhost")
        .header("cookie", format!("auth_token={auth_token}"))
        .send()
        .await
        .expect("authenticated settings request");
    assert_eq!(settings_response.status(), reqwest::StatusCode::OK);
    let snapshot = settings_response
        .json::<serde_json::Value>()
        .await
        .expect("settings JSON body");
    assert_eq!(
        snapshot,
        serde_json::json!({
            "server": { "host": "127.0.0.1", "port": 3773 },
            "routing": { "strategy": "round-robin" },
            "cache": { "enabled": true, "ttl_secs": 420 },
            "telemetry": { "enabled": true },
            "rate_limiting": { "enabled": false },
            "auth": { "api_keys": { "enabled": true } }
        })
    );
    for forbidden_key in [
        "database",
        "db_path",
        "siwc",
        "codex_accounts",
        "credentials",
    ] {
        assert!(
            snapshot.get(forbidden_key).is_none(),
            "settings snapshot must omit {forbidden_key}"
        );
    }

    // Authenticated /dashboard/settings Inertia request includes runtimeSettings alongside health
    let cookie_header = format!("auth_token={auth_token}; csrf_token={csrf_token}");
    let version = inertia_version::from_initial_page(
        client
            .get(format!("{base_url}/dashboard/settings"))
            .header("host", "localhost")
            .header("cookie", &cookie_header),
    )
    .await;
    let inertia_response = client
        .get(format!("{base_url}/dashboard/settings"))
        .header("host", "localhost")
        .header("accept", "text/html")
        .header("x-inertia", "true")
        .header("x-inertia-version", &version)
        .header("cookie", &cookie_header)
        .send()
        .await
        .expect("Inertia settings page request");
    assert_eq!(inertia_response.status(), reqwest::StatusCode::OK);
    let page = inertia_response
        .json::<serde_json::Value>()
        .await
        .expect("Inertia settings page JSON");
    assert_eq!(page["component"], "Settings");
    assert!(page["props"]["health"].is_object());
    assert_eq!(page["props"]["runtimeSettings"], snapshot);

    server.abort();
    let _ = server.await;
    container.shutdown().await.expect("container shuts down");
}

fn response_cookie(response: &reqwest::Response, name: &str) -> String {
    response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|cookie| {
            cookie
                .split(';')
                .next()
                .and_then(|pair| pair.strip_prefix(&format!("{name}=")))
                .map(str::to_owned)
        })
        .expect("response contains requested cookie")
}
