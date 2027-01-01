// Integration tests for resilience endpoints through apps/rook's build_application.

use laravel::axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

#[tokio::test]
async fn test_get_resilience_and_reset_provider() {
    let app = laravel_app::build_test_app_with_customizer(|_| {}).await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;

    let res = app
        .router
        .clone()
        .oneshot(
            laravel_app::with_admin_auth(
                Request::builder()
                    .method(Method::GET)
                    .uri("/api/resilience"),
                &session,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let reset_res = app
        .router
        .oneshot(
            laravel_app::with_admin_auth(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/resilience/openai/reset"),
                &session,
            )
            .body(Body::empty())
            .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset_res.status(), StatusCode::OK);
}
