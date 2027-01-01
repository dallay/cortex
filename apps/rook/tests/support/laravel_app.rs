#![allow(dead_code)]

use std::sync::Arc;

use laravel::axum::http::header::{COOKIE, HOST};
use laravel::axum::Router;
use rook::config::RookConfig;
use rook::csrf::CsrfGuard;
use rook::di::RookContainer;
use rook::login_rate_limiter::LoginRateLimiter;
use rook::server;
use rook_usecases::{LoginInput, RookUsecases, SetAdminPasswordInput, ValidateSession};
use tempfile::TempDir;

pub struct TestApp {
    pub router: Router,
    pub container: RookContainer,
    pub _temp_dir: TempDir,
}

pub struct AdminSession {
    pub auth_token: String,
    pub csrf_token: String,
}

impl AdminSession {
    pub fn cookie_header(&self) -> String {
        format!(
            "auth_token={}; csrf_token={}",
            self.auth_token, self.csrf_token
        )
    }

    pub fn auth_only_cookie(&self) -> String {
        format!("auth_token={}", self.auth_token)
    }
}

pub fn default_test_config(database_path: &std::path::Path) -> RookConfig {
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

pub async fn build_test_app_with_config(config: &RookConfig) -> TestApp {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let mut config = config.clone();
    if config.database.db_path.is_empty() {
        config.database.db_path = temp_dir.path().join("rook.db").display().to_string();
    }
    let container = RookContainer::build(&config)
        .await
        .expect("test container builds");
    let application = server::build_application(&container);
    application.boot().await.expect("Laravel application boots");
    let router = application.into_router();
    TestApp {
        router,
        container,
        _temp_dir: temp_dir,
    }
}

pub async fn build_test_app_with_usecases(
    usecases: Arc<RookUsecases>,
    session_validator: Option<Arc<ValidateSession>>,
    csrf_guard: Option<Arc<CsrfGuard>>,
    login_rate_limiter: Option<Arc<LoginRateLimiter>>,
) -> TestApp {
    build_test_app_with_customizer(move |container| {
        container.usecases = usecases;
        if let Some(validator) = session_validator {
            container.session_validator = validator;
        }
        if let Some(guard) = csrf_guard {
            container.laravel_csrf_guard = guard;
        }
        if let Some(limiter) = login_rate_limiter {
            container.laravel_login_rate_limiter = limiter;
        }
    })
    .await
}

pub async fn build_test_app_with_customizer<F>(customize: F) -> TestApp
where
    F: FnOnce(&mut RookContainer),
{
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let config = default_test_config(&temp_dir.path().join("rook.db"));
    let mut container = RookContainer::build(&config)
        .await
        .expect("test container builds");
    customize(&mut container);
    let application = server::build_application(&container);
    application.boot().await.expect("Laravel application boots");
    let router = application.into_router();
    TestApp {
        router,
        container,
        _temp_dir: temp_dir,
    }
}

pub async fn bootstrap_admin_session(container: &RookContainer) -> AdminSession {
    container
        .usecases
        .ensure_admin_user
        .execute()
        .await
        .expect("admin user exists");
    let password = format!("Aa1!TestPass-{}", uuid::Uuid::new_v4());
    let _ = container
        .usecases
        .set_admin_password
        .execute(SetAdminPasswordInput {
            new_password: password.clone(),
        })
        .await;
    let session = container
        .usecases
        .login
        .execute(LoginInput {
            username: "admin".to_string(),
            password,
        })
        .await
        .expect("admin login succeeds");
    let csrf_token = container
        .laravel_csrf_guard
        .generate_token_for(Some(&session.token))
        .expect("csrf token generated");
    AdminSession {
        auth_token: session.token,
        csrf_token,
    }
}

pub fn with_admin_auth(
    builder: laravel::axum::http::request::Builder,
    session: &AdminSession,
) -> laravel::axum::http::request::Builder {
    builder
        .header(HOST, "localhost")
        .header(COOKIE, session.cookie_header())
        .header("x-csrf-token", &session.csrf_token)
}
