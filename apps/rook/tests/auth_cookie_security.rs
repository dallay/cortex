// Dedicated integration test binary verifying Secure cookie flags when ROOK_ENV=production
// through apps/rook's build_application.

use laravel::axum::{
    body::Body,
    http::{
        header::{HOST, SET_COOKIE},
        Request, StatusCode,
    },
};
use rook_usecases::SetAdminPasswordInput;
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

struct EnvVarGuard(Option<std::ffi::OsString>);

impl EnvVarGuard {
    fn set_production() -> Self {
        let original = std::env::var_os("ROOK_ENV");
        std::env::set_var("ROOK_ENV", "production");
        Self(original)
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => std::env::set_var("ROOK_ENV", value),
            None => std::env::remove_var("ROOK_ENV"),
        }
    }
}

#[tokio::test]
async fn public_login_logout_and_csrf_handlers_set_secure_cookies_in_production() {
    // Dedicated integration-test process, so ROOK_ENV cannot race other test binaries.
    let _env = EnvVarGuard::set_production();

    let app = laravel_app::build_test_app_with_customizer(|_| {}).await;
    app.container
        .usecases
        .ensure_admin_user
        .execute()
        .await
        .expect("admin user exists");
    let password = format!("Aa1!ProdPass-{}", uuid::Uuid::new_v4());
    app.container
        .usecases
        .set_admin_password
        .execute(SetAdminPasswordInput {
            new_password: password.clone(),
        })
        .await
        .expect("admin password set");

    let initial = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/login")
                .header(HOST, "localhost")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(initial.status(), StatusCode::OK);
    let initial_cookie = initial.headers()[SET_COOKIE].to_str().unwrap().to_owned();
    assert!(
        initial_cookie.contains("; Secure"),
        "GET /login must set Secure CSRF cookie in production: {initial_cookie}"
    );
    let token = initial_cookie
        .split(';')
        .next()
        .unwrap()
        .strip_prefix("csrf_token=")
        .unwrap()
        .to_owned();

    let login_response = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/login")
                .header(HOST, "localhost")
                .header("content-type", "application/json")
                .header("cookie", format!("csrf_token={token}"))
                .header("x-csrf-token", &token)
                .body(Body::from(
                    serde_json::json!({"username": "admin", "password": password}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_response.status(), StatusCode::OK);
    let login_cookies: Vec<_> = login_response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    assert!(login_cookies
        .iter()
        .any(|cookie| cookie.starts_with("auth_token=") && cookie.contains("; Secure")));
    assert!(login_cookies
        .iter()
        .any(|cookie| cookie.starts_with("csrf_token=") && cookie.contains("; Secure")));

    let csrf_cookies: Vec<_> = login_cookies
        .iter()
        .filter(|cookie| cookie.starts_with("csrf_token="))
        .collect();
    assert_eq!(csrf_cookies.len(), 1);
    let header_token = login_response.headers()["x-csrf-token"]
        .to_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        csrf_cookies[0].split(';').next().unwrap(),
        format!("csrf_token={header_token}")
    );
    let auth_cookie = login_cookies
        .iter()
        .find(|cookie| cookie.starts_with("auth_token="))
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let body = laravel::axum::body::to_bytes(login_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(body["csrf_token"], header_token);

    // Authenticated mutation succeeds and rotates CSRF token
    let mutation = app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/cache")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("{auth_cookie}; csrf_token={header_token}"),
                )
                .header("x-csrf-token", &header_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(mutation.status().is_success());

    // Logout clears auth_token with Max-Age=0 and Secure flag
    let logout_response = app
        .router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/logout")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("{auth_cookie}; csrf_token={header_token}"),
                )
                .header("x-csrf-token", &header_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_response.status(), StatusCode::OK);
    let logout_cookies: Vec<_> = logout_response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    let cleared_cookie = logout_cookies
        .iter()
        .find(|cookie| cookie.starts_with("auth_token="))
        .expect("POST /logout clears the auth cookie");
    assert!(cleared_cookie.contains("Max-Age=0"));
    assert!(cleared_cookie.contains("; Secure"));
}
