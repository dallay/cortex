// Integration tests for cache management HTTP endpoints through apps/rook's build_application.

use std::sync::Arc;
use std::time::Duration;

use cache_memory::InMemoryCache;
use laravel::axum::{
    body::Body,
    http::{Method, Request, StatusCode},
};
use rook_core::{
    CachePort, CacheStats, CompletionResponse, MessageContent, ModelId, ProviderId, SignatureEntry,
    TokenUsage,
};
use shared_kernel::{CacheKey, RequestId};
use tower::ServiceExt;

#[path = "support/laravel_app.rs"]
mod laravel_app;

fn make_response(content: &str) -> CompletionResponse {
    CompletionResponse {
        id: RequestId::new(),
        model: ModelId::new("gpt-4o"),
        provider: ProviderId::new("openai"),
        content: content.to_string(),
        content_blocks: vec![MessageContent::Text(content.to_string())],
        thinking: None,
        tool_calls: vec![],
        finish_reason: None,
        usage: TokenUsage {
            prompt_tokens: 10,
            completion_tokens: 20,
            total_tokens: 30,
            cache_read_tokens: None,
            cache_creation_tokens: None,
            reasoning_tokens: None,
            estimated_cost_usd: None,
        },
        latency_ms: 100,
        cache_hit: None,
    }
}

struct CacheHarness {
    app: laravel_app::TestApp,
    session: laravel_app::AdminSession,
    cache: Arc<dyn CachePort>,
}

async fn build_cache_harness() -> CacheHarness {
    let temp_dir = tempfile::tempdir().expect("tempdir");
    let mut config = laravel_app::default_test_config(&temp_dir.path().join("rook.db"));
    config.cache.enabled = true;
    config.cache.ttl_secs = 300;
    let app = laravel_app::build_test_app_with_config(&config).await;
    let session = laravel_app::bootstrap_admin_session(&app.container).await;
    let cache = app.container.usecases.route_request.cache();
    CacheHarness {
        app,
        session,
        cache,
    }
}

async fn authed_request(
    harness: &CacheHarness,
    method: Method,
    uri: &str,
) -> laravel::axum::response::Response {
    let req =
        laravel_app::with_admin_auth(Request::builder().method(method).uri(uri), &harness.session)
            .body(Body::empty())
            .unwrap();
    harness.app.router.clone().oneshot(req).await.unwrap()
}

async fn get_signature_entries(harness: &CacheHarness) -> Vec<SignatureEntry> {
    let response = authed_request(harness, Method::GET, "/api/cache/signatures").await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = laravel::axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn get_cache_stats_returns_200_with_json() {
    let harness = build_cache_harness().await;

    let key1 = CacheKey {
        request_id: RequestId::new(),
        signature: "a".repeat(64),
    };
    let key2 = CacheKey {
        request_id: RequestId::new(),
        signature: "b".repeat(64),
    };
    harness
        .cache
        .set(&key1, &make_response("test1"), Duration::from_secs(300))
        .await
        .unwrap();
    harness
        .cache
        .set(&key2, &make_response("test2"), Duration::from_secs(300))
        .await
        .unwrap();
    let _ = harness.cache.get(&key1).await;

    let response = authed_request(&harness, Method::GET, "/api/cache/stats").await;
    assert_eq!(response.status(), StatusCode::OK);

    let body = laravel::axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let stats: CacheStats = serde_json::from_slice(&body).unwrap();
    assert_eq!(stats.entries, 2);
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 0);
}

#[tokio::test]
async fn clear_cache_returns_204_and_clears_all_entries() {
    let harness = build_cache_harness().await;
    let key = CacheKey {
        request_id: RequestId::new(),
        signature: "c".repeat(64),
    };
    harness
        .cache
        .set(&key, &make_response("test"), Duration::from_secs(300))
        .await
        .unwrap();

    let response = authed_request(&harness, Method::DELETE, "/api/cache").await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let stats = harness.cache.stats().await.unwrap();
    assert_eq!(stats.entries, 0);
}

#[tokio::test]
async fn delete_cache_entry_returns_204_for_valid_signature() {
    let harness = build_cache_harness().await;
    let signature = "d".repeat(64);
    let key = CacheKey {
        request_id: RequestId::new(),
        signature: signature.clone(),
    };
    harness
        .cache
        .set(&key, &make_response("test"), Duration::from_secs(300))
        .await
        .unwrap();

    let response =
        authed_request(&harness, Method::DELETE, &format!("/api/cache/{signature}")).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);

    let deleted_count = harness.cache.delete_by_signature(&signature).await.unwrap();
    assert_eq!(deleted_count, 0);
}

#[tokio::test]
async fn delete_cache_entry_returns_204_for_missing_signature() {
    let harness = build_cache_harness().await;
    let signature = "e".repeat(64);
    let response =
        authed_request(&harness, Method::DELETE, &format!("/api/cache/{signature}")).await;
    assert_eq!(response.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn delete_cache_entry_returns_400_for_malformed_signature() {
    let harness = build_cache_harness().await;

    let response = authed_request(&harness, Method::DELETE, "/api/cache/short").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = authed_request(
        &harness,
        Method::DELETE,
        &format!("/api/cache/{}", "z".repeat(64)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn cache_stats_reflect_hits_and_misses() {
    let cache: Arc<dyn CachePort> = Arc::new(InMemoryCache::new(Duration::from_secs(300), None));
    let key = CacheKey {
        request_id: RequestId::new(),
        signature: "f".repeat(64),
    };
    cache
        .set(&key, &make_response("test"), Duration::from_secs(300))
        .await
        .unwrap();
    let _ = cache.get(&key).await;
    let missing_key = CacheKey {
        request_id: RequestId::new(),
        signature: "g".repeat(64),
    };
    let _ = cache.get(&missing_key).await;

    let stats = cache.stats().await.unwrap();
    assert_eq!(stats.hits, 1);
    assert_eq!(stats.misses, 1);
    assert_eq!(stats.hit_rate(), 0.5);
}

#[tokio::test]
async fn cache_routes_require_management_auth() {
    let harness = build_cache_harness().await;
    for (method, uri) in [
        (Method::GET, "/api/cache/stats"),
        (Method::DELETE, "/api/cache"),
        (
            Method::DELETE,
            "/api/cache/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
        (Method::GET, "/api/cache/signatures"),
        (
            Method::GET,
            "/api/cache/signature/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ),
    ] {
        let response = harness
            .app
            .router
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.clone())
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::UNAUTHORIZED,
            "{method} {uri} must require management session auth"
        );
    }
}

#[tokio::test]
async fn list_signatures_returns_200_with_empty_list_when_cache_empty() {
    let harness = build_cache_harness().await;
    let entries = get_signature_entries(&harness).await;
    assert_eq!(entries.len(), 0);
}

#[tokio::test]
async fn list_signatures_returns_200_with_signature_entries() {
    let harness = build_cache_harness().await;
    let sig1 = "a".repeat(64);
    let sig2 = "b".repeat(64);
    harness
        .cache
        .set(
            &CacheKey {
                request_id: RequestId::new(),
                signature: sig1.clone(),
            },
            &make_response("response1"),
            Duration::from_secs(300),
        )
        .await
        .unwrap();
    harness
        .cache
        .set(
            &CacheKey {
                request_id: RequestId::new(),
                signature: sig2.clone(),
            },
            &make_response("response2"),
            Duration::from_secs(300),
        )
        .await
        .unwrap();

    let entries = get_signature_entries(&harness).await;
    assert_eq!(entries.len(), 2);
    let signatures: Vec<&str> = entries.iter().map(|e| e.signature.as_str()).collect();
    assert!(signatures.contains(&sig1.as_str()));
    assert!(signatures.contains(&sig2.as_str()));
}

#[tokio::test]
async fn get_signature_returns_200_with_cached_response() {
    let harness = build_cache_harness().await;
    let signature = "c".repeat(64);
    let expected_response = make_response("cached content");
    harness
        .cache
        .set(
            &CacheKey {
                request_id: RequestId::new(),
                signature: signature.clone(),
            },
            &expected_response,
            Duration::from_secs(300),
        )
        .await
        .unwrap();

    let response = authed_request(
        &harness,
        Method::GET,
        &format!("/api/cache/signature/{signature}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);

    let body = laravel::axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let cached_response: CompletionResponse = serde_json::from_slice(&body).unwrap();
    assert_eq!(cached_response.content, "cached content");
    assert_eq!(cached_response.model, expected_response.model);
}

#[tokio::test]
async fn get_signature_returns_404_when_signature_not_found() {
    let harness = build_cache_harness().await;
    let signature = "d".repeat(64);
    let response = authed_request(
        &harness,
        Method::GET,
        &format!("/api/cache/signature/{signature}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn get_signature_returns_400_for_invalid_signature_format() {
    let harness = build_cache_harness().await;

    let response = authed_request(&harness, Method::GET, "/api/cache/signature/short").await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let response = authed_request(
        &harness,
        Method::GET,
        &format!("/api/cache/signature/{}", "z".repeat(64)),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);

    let invalid_sig = format!("{}xyz", "a".repeat(61));
    let response = authed_request(
        &harness,
        Method::GET,
        &format!("/api/cache/signature/{invalid_sig}"),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}
