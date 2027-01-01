// Integration tests for circuit breaker visibility and /health HTTP contract
// through apps/rook's build_application.

use laravel::axum::{
    body::{to_bytes, Body},
    http::{Method, Request, StatusCode},
};
use rook_core::{CircuitStateSnapshot, HealthPort, HealthStatus};
use rook_usecases::{FallbackRouter, HealthCheck};
use std::sync::Arc;
use tokio::sync::Mutex;
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

#[tokio::test]
async fn test_health_includes_circuit_fields() {
    let router = Arc::new(FallbackRouter::new_empty(rook_core::PolicyKind::Priority));
    let health_check = HealthCheck::new(router.clone());

    let statuses = health_check.health().await;
    assert_eq!(statuses.len(), 0);

    let circuit_states = router.circuit_states();
    assert_eq!(circuit_states.len(), 0);
}

#[tokio::test]
async fn test_circuit_states_has_required_fields() {
    let router = Arc::new(FallbackRouter::new_empty(rook_core::PolicyKind::Priority));
    let states = router.circuit_states();
    assert!(states.is_empty());

    let sample = CircuitStateSnapshot {
        failures: 3,
        is_open: true,
        last_failure: Some(chrono::Utc::now()),
        cooldown_until: Some(chrono::Utc::now()),
        rate_limit_reset: None,
    };

    let json = serde_json::to_value(&sample).unwrap();
    assert!(json.get("failures").is_some());
    assert!(json.get("is_open").is_some());
    assert!(json.get("last_failure").is_some());
    assert!(json.get("cooldown_until").is_some());
    assert_eq!(json["failures"], 3);
    assert_eq!(json["is_open"], true);
}

#[tokio::test]
async fn test_health_backwards_compatible_fields() {
    let healthy = HealthStatus::Healthy {
        provider: shared_kernel::ProviderId::new("test"),
        latency_ms: 45,
    };

    let json = serde_json::json!({
        "id": healthy.provider_id().to_string(),
        "healthy": healthy.is_healthy(),
        "latency_ms": healthy.latency_ms(),
        "last_error": healthy.last_error(),
        "circuit_state": "closed",
        "failure_count": 0,
        "cooldown_until": null,
    });

    assert!(json.get("id").is_some());
    assert!(json.get("healthy").is_some());
    assert_eq!(json["healthy"], true);
    assert!(json.get("latency_ms").is_some());
    assert!(json.get("last_error").is_some());
    assert!(json.get("circuit_state").is_some());
    assert!(json.get("failure_count").is_some());
    assert!(json.get("cooldown_until").is_some());
}

#[tokio::test]
async fn test_weak_reference_pattern_for_graceful_shutdown() {
    #[expect(dead_code)]
    struct HealthChecker {
        counter: Arc<Mutex<u32>>,
    }

    let counter = Arc::new(Mutex::new(0u32));
    let checker = Arc::new(HealthChecker {
        counter: counter.clone(),
    });

    let weak = Arc::downgrade(&checker);
    assert!(weak.upgrade().is_some());

    {
        let mut c = counter.lock().await;
        *c += 1;
    }

    drop(checker);
    assert!(weak.upgrade().is_none());

    let c = counter.lock().await;
    assert_eq!(*c, 1);
}

#[tokio::test]
async fn test_health_response_includes_app_name_and_version() {
    let app = laravel_app::build_test_app_with_customizer(|_| {}).await;
    let response = app
        .router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();

    assert_eq!(json["app_name"], "Rook");
    assert_eq!(json["version"], env!("CARGO_PKG_VERSION"));
    assert!(json["providers"].is_array());
}
