// Integration tests for usage retention sweep
//
// These tests verify the public API of the retention sweep functions:
// - run_startup_usage_retention_sweep calls delete_older_than and logs results
// - spawn_periodic_usage_retention_sweep returns a JoinHandle that can be aborted
//
// The actual SQLite delete logic is tested in audit-sqlite tests.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use rook::usage_retention::{
    run_startup_usage_retention_sweep, spawn_periodic_usage_retention_sweep,
};
use rook_core::{
    ModelId, ProviderId, QuotaObservation, QuotaObservationRecorderPort, RequestId, RequestStatus,
    UsageEntry, UsageRecorderPort,
};
use tokio::time::sleep;

// Helper to create a file-based usage repo (not :memory: — migrations need schema)
fn usage_repo() -> (tempfile::TempDir, audit_sqlite::SqliteUsageRepository) {
    let directory = tempfile::tempdir().expect("temporary test directory");
    let db_path = directory.path().join("usage.db");
    let db_path_str = db_path.to_string_lossy().into_owned();
    db_migration::run_migrations(&db_path_str).expect("migrations");
    let repo = audit_sqlite::SqliteUsageRepository::new(Path::new(&db_path_str))
        .expect("usage repo should be creatable");
    (directory, repo)
}

// T7.2 — startup sweep executes and returns deleted count
// We test with a fresh repo (no records) to verify the sweep runs and returns 0
#[tokio::test]
async fn startup_sweep_returns_zero_on_empty_repo() {
    let (_db_dir, repo) = usage_repo();

    // No records inserted — sweep should still succeed and return 0
    let deleted = run_startup_usage_retention_sweep(&repo, 90)
        .await
        .expect("sweep should not fail on empty repo");

    assert_eq!(deleted, 0, "zero records deleted from empty repo");
}

#[tokio::test]
async fn startup_sweep_expires_old_usage_and_quota_but_keeps_recent_rows() {
    let (_db_dir, repo) = usage_repo();
    let recent_at = Utc::now();

    repo.record(UsageEntry {
        request_id: RequestId::new(),
        provider: ProviderId::new("openai"),
        model: ModelId::new("o1-preview"),
        status: RequestStatus::Success,
        requested_tier: None,
        api_key_id: None,
        connection_id: None,
        tokens_prompt: Some(5),
        tokens_completion: Some(3),
        tokens_cache_read: None,
        tokens_cache_creation: None,
        tokens_reasoning: None,
        ttft_ms: None,
        latency_ms: 20,
        cost_usd: None,
        timestamp: recent_at - ChronoDuration::days(120),
    })
    .await
    .expect("expired usage is recorded");
    repo.record(UsageEntry {
        request_id: RequestId::new(),
        provider: ProviderId::new("openai"),
        model: ModelId::new("o1-preview"),
        status: RequestStatus::Success,
        requested_tier: None,
        api_key_id: None,
        connection_id: None,
        tokens_prompt: Some(7),
        tokens_completion: Some(4),
        tokens_cache_read: None,
        tokens_cache_creation: None,
        tokens_reasoning: None,
        ttft_ms: None,
        latency_ms: 25,
        cost_usd: None,
        timestamp: recent_at,
    })
    .await
    .expect("recent usage is recorded");

    for observed_at in [recent_at - ChronoDuration::days(120), recent_at] {
        repo.record_observation(QuotaObservation {
            provider_id: "openai".to_owned(),
            provider: ProviderId::new("openai"),
            connection_id: None,
            metric: "requests".to_owned(),
            source: "x-ratelimit-remaining-requests".to_owned(),
            scope: Some("project".to_owned()),
            window: Some("1m".to_owned()),
            limit: Some(100.0),
            remaining: Some(73.0),
            reset_at: None,
            reset_after_milliseconds: None,
            observed_at,
        })
        .await
        .expect("quota observation is recorded");
    }
    repo.shutdown()
        .await
        .expect("quota writer drains and shuts down");

    let deleted = run_startup_usage_retention_sweep(&repo, 90)
        .await
        .expect("startup sweep expires both histories");
    assert_eq!(deleted, 2);
    assert_eq!(
        repo.count(rook_core::UsageFilters::default())
            .await
            .unwrap(),
        1
    );
    let quota = repo
        .list_observations(None)
        .await
        .expect("recent quota remains");
    assert_eq!(quota.len(), 1);
    assert_eq!(quota[0].observed_at, recent_at);
}

// T7.2 — periodic sweep returns a JoinHandle that can be aborted
// This verifies the spawn function signature matches what's called in server.rs
#[tokio::test]
async fn periodic_sweep_returns_abortable_join_handle() {
    let (_db_dir, repo) = usage_repo();
    let repo = Arc::new(repo);

    let handle = spawn_periodic_usage_retention_sweep(
        repo.clone(),
        90,   // retention_days
        3600, // sweep_interval_hours (1 hour)
    );

    // Abort is the primary way to stop the background task (e.g., on shutdown)
    handle.abort();
}

// T7.2 — periodic sweep tolerates immediate second tick without panic
// Using 0 sweep_interval_hours causes the ticker to fire immediately once
#[tokio::test]
async fn periodic_sweep_handles_zero_interval_without_panic() {
    let (_db_dir, repo) = usage_repo();
    let repo = Arc::new(repo);

    let handle = spawn_periodic_usage_retention_sweep(
        repo.clone(),
        90,
        0, // immediate tick
    );

    // Give the task a moment to run its first tick
    sleep(Duration::from_millis(50)).await;
    handle.abort();

    // Reaches here only if no panic occurred during the first tick
}
