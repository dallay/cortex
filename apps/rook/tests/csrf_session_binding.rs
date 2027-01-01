//! Session binding for stateless CSRF tokens through apps/rook's build_application.

use laravel::axum::{
    body::Body,
    http::{
        header::{HOST, SET_COOKIE},
        Request, StatusCode,
    },
};
use rook::csrf::{CsrfGuard, CsrfValidation};
use rook_usecases::SetAdminPasswordInput;
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

struct CsrfTestApp {
    app: laravel_app::TestApp,
    password: String,
}

async fn build_app() -> CsrfTestApp {
    let app = laravel_app::build_test_app_with_customizer(|_| {}).await;
    app.container
        .usecases
        .ensure_admin_user
        .execute()
        .await
        .expect("admin user exists");
    let password = format!("Aa1!CsrfPass-{}", uuid::Uuid::new_v4());
    app.container
        .usecases
        .set_admin_password
        .execute(SetAdminPasswordInput {
            new_password: password.clone(),
        })
        .await
        .expect("admin password set");
    CsrfTestApp { app, password }
}

fn cookie_value(set_cookie: &str) -> &str {
    set_cookie.split(';').next().unwrap()
}

fn find_set_cookie<'a>(response: &'a laravel::axum::response::Response, name: &str) -> &'a str {
    response
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find(|value| value.starts_with(&format!("{name}=")))
        .unwrap_or_else(|| panic!("missing {name} cookie in response"))
}

async fn response_json(response: laravel::axum::response::Response) -> serde_json::Value {
    let body = laravel::axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

async fn fetch_pre_login_token(harness: &CsrfTestApp) -> String {
    let response = harness
        .app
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
    assert_eq!(response.status(), StatusCode::OK);
    let token = response_json(response).await["csrf_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!token.is_empty());
    token
}

async fn login_for_session(harness: &CsrfTestApp) -> (String, String) {
    let pre_login_token = fetch_pre_login_token(harness).await;
    let login = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/login")
                .header(HOST, "localhost")
                .header("content-type", "application/json")
                .header("cookie", format!("csrf_token={pre_login_token}"))
                .header("x-csrf-token", &pre_login_token)
                .body(Body::from(
                    serde_json::json!({"username": "admin", "password": harness.password})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);

    let auth_cookie = find_set_cookie(&login, "auth_token")
        .strip_prefix("auth_token=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let csrf_cookie = find_set_cookie(&login, "csrf_token")
        .strip_prefix("csrf_token=")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    (auth_cookie, csrf_cookie)
}

async fn fetch_login_token(harness: &CsrfTestApp, cookies: &str) -> (String, String) {
    let response = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/login")
                .header(HOST, "localhost")
                .header("cookie", cookies)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let set_cookie = find_set_cookie(&response, "csrf_token").to_string();
    let body = response_json(response).await;
    let token = body["csrf_token"].as_str().unwrap().to_string();
    (token, set_cookie)
}

#[tokio::test]
async fn login_token_is_bound_to_the_new_session() {
    let harness = build_app().await;

    let pre_login_token = fetch_pre_login_token(&harness).await;
    let login = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/login")
                .header(HOST, "localhost")
                .header("content-type", "application/json")
                .header("cookie", format!("csrf_token={pre_login_token}"))
                .header("x-csrf-token", &pre_login_token)
                .body(Body::from(
                    serde_json::json!({"username": "admin", "password": harness.password})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login.status(), StatusCode::OK);

    let auth_cookie = cookie_value(find_set_cookie(&login, "auth_token")).to_string();
    let session_token = auth_cookie.strip_prefix("auth_token=").unwrap().to_string();
    let session_csrf_token = cookie_value(find_set_cookie(&login, "csrf_token"))
        .strip_prefix("csrf_token=")
        .unwrap()
        .to_string();
    let body = response_json(login).await;
    assert_eq!(body["csrf_token"], session_csrf_token);

    // The login token works for the session that created it.
    let accepted = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/cache")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("{auth_cookie}; csrf_token={session_csrf_token}"),
                )
                .header("x-csrf-token", &session_csrf_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::NO_CONTENT);

    // A second valid session cannot use the first session's CSRF token.
    let (other_auth, _) = login_for_session(&harness).await;
    let rejected = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/cache")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("auth_token={other_auth}; csrf_token={session_csrf_token}"),
                )
                .header("x-csrf-token", &session_csrf_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    assert_eq!(response_json(rejected).await["error"], "csrf_mismatch");

    // The session token is not accepted in the anonymous context (POST /login).
    let rejected = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/login")
                .header(HOST, "localhost")
                .header("content-type", "application/json")
                .header("cookie", format!("csrf_token={session_csrf_token}"))
                .header("x-csrf-token", &session_csrf_token)
                .body(Body::from(
                    serde_json::json!({"username": "admin", "password": harness.password})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    assert_eq!(response_json(rejected).await["error"], "csrf_mismatch");

    // The pre-login token does not unlock a session-bound request either.
    let rejected = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/cache")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("{auth_cookie}; csrf_token={pre_login_token}"),
                )
                .header("x-csrf-token", &pre_login_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    assert_eq!(response_json(rejected).await["error"], "csrf_mismatch");

    assert!(!session_token.is_empty());
}

#[tokio::test]
async fn signed_csrf_tokens_validate_across_guards_with_the_same_persistent_secret() {
    let secret = b"shared-secret-for-csrf-replicas-with-at-least-32-bytes";
    let issuing_replica = CsrfGuard::from_persistent_secret(secret);
    let receiving_replica = CsrfGuard::from_persistent_secret(secret);
    let token = issuing_replica.generate_token_for(None).unwrap();

    assert_eq!(
        receiving_replica.validate_for(Some(&token), Some(&token), None),
        CsrfValidation::Valid
    );

    let isolated_replica =
        CsrfGuard::from_persistent_secret(b"different-secret-for-other-replica-with-32-bytes");
    assert_eq!(
        isolated_replica.validate_for(Some(&token), Some(&token), None),
        CsrfValidation::Mismatch
    );
}

#[tokio::test]
async fn logout_leaves_an_anonymous_token() {
    let harness = build_app().await;
    let (auth_token, session_csrf_token) = login_for_session(&harness).await;

    let logout = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/logout")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("auth_token={auth_token}; csrf_token={session_csrf_token}"),
                )
                .header("x-csrf-token", &session_csrf_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout.status(), StatusCode::OK);

    let cleared = find_set_cookie(&logout, "auth_token");
    assert!(cleared.contains("Max-Age=0"));
    let logout_csrf_token = cookie_value(find_set_cookie(&logout, "csrf_token"))
        .strip_prefix("csrf_token=")
        .unwrap()
        .to_string();
    assert_eq!(
        logout
            .headers()
            .get("x-csrf-token")
            .and_then(|value| value.to_str().ok()),
        Some(logout_csrf_token.as_str())
    );

    // The anonymous token is accepted for anonymous POST /login once session cookie is gone.
    let accepted = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/login")
                .header(HOST, "localhost")
                .header("content-type", "application/json")
                .header("cookie", format!("csrf_token={logout_csrf_token}"))
                .header("x-csrf-token", &logout_csrf_token)
                .body(Body::from(
                    serde_json::json!({"username": "admin", "password": harness.password})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::OK);

    // An anonymous logout token is rejected while a valid session cookie is present.
    let (fresh_auth, _) = login_for_session(&harness).await;
    let rejected = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/cache")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("auth_token={fresh_auth}; csrf_token={logout_csrf_token}"),
                )
                .header("x-csrf-token", &logout_csrf_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    assert_eq!(response_json(rejected).await["error"], "csrf_mismatch");
}

#[tokio::test]
async fn login_reuses_a_valid_incoming_csrf_token() {
    let harness = build_app().await;
    let token = fetch_pre_login_token(&harness).await;

    let (issued, set_cookie) = fetch_login_token(&harness, &format!("csrf_token={token}")).await;
    assert_eq!(
        issued, token,
        "GET /login must reuse a valid incoming token"
    );
    assert_eq!(cookie_value(&set_cookie), format!("csrf_token={token}"));
}

#[tokio::test]
async fn login_reuses_a_session_bound_token_for_the_same_session() {
    let harness = build_app().await;
    let (auth_cookie, csrf_token) = login_for_session(&harness).await;

    let (issued, _) = fetch_login_token(
        &harness,
        &format!("auth_token={auth_cookie}; csrf_token={csrf_token}"),
    )
    .await;
    assert_eq!(
        issued, csrf_token,
        "GET /login must reuse a token bound to the current session"
    );
}

#[tokio::test]
async fn login_issues_a_new_token_when_the_incoming_token_is_bound_to_another_session() {
    let harness = build_app().await;
    let (_auth_a, csrf_a) = login_for_session(&harness).await;
    let (auth_b, _csrf_b) = login_for_session(&harness).await;

    let (issued, _) = fetch_login_token(
        &harness,
        &format!("auth_token={auth_b}; csrf_token={csrf_a}"),
    )
    .await;
    assert_ne!(
        issued, csrf_a,
        "a token bound to another session must not be reused"
    );

    let accepted = harness
        .app
        .router
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/cache")
                .header(HOST, "localhost")
                .header(
                    "cookie",
                    format!("auth_token={auth_b}; csrf_token={issued}"),
                )
                .header("x-csrf-token", &issued)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn login_issues_a_new_token_when_the_incoming_token_is_tampered() {
    let harness = build_app().await;
    let token = fetch_pre_login_token(&harness).await;
    let tampered = format!(
        "{}{}",
        &token[..token.len() - 1],
        if token.ends_with('A') { 'B' } else { 'A' }
    );

    let (issued, _) = fetch_login_token(&harness, &format!("csrf_token={tampered}")).await;
    assert_ne!(issued, tampered, "a tampered token must not be reused");
    assert!(!issued.is_empty());
}
