use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use audit_sqlite::{SqliteAudit, SqliteUsageRepository};
use auth_sqlite::SqliteApiKeyRepository;
use chrono::{TimeZone, Utc};
use rook_core::{
    ApiKeyId, ApiKeyRecord, ApiKeyRepositoryPort, ApiKeyScope, ApiKeyTier, AuditEntry, AuditPort,
    ModelId, Pagination, RequestStatus, SpendingBudgetLedgerPort, SpendingBudgetReservation,
    SpendingReservationOutcome, TokenUsage, UsageEntry, UsageFilters, UsageRecorderPort,
};
use shared_kernel::{ProviderId, RequestId};
use tokio::sync::Barrier;

struct ConcurrencyMetrics {
    total_requests: usize,
    elapsed: Duration,
    throughput_rps: f64,
    p50_ms: f64,
    p95_ms: f64,
    p99_ms: f64,
    max_timer_stall: Duration,
    timer_ticks: usize,
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = (((sorted.len() as f64) * p).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[idx]
}

fn run_concurrent_workload(callers: usize, iterations_per_caller: usize) -> ConcurrencyMetrics {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("rook-concurrency.db");
    let db_path_str = db_path.to_string_lossy().into_owned();
    db_migration::run_migrations(&db_path_str).expect("run migrations");

    let api_keys = Arc::new(SqliteApiKeyRepository::new(&db_path).expect("api key repo"));
    let audit = Arc::new(SqliteAudit::new(&db_path).expect("audit repo"));
    let usage = Arc::new(SqliteUsageRepository::new(&db_path).expect("usage repo"));

    let key_id = ApiKeyId::new("key-concurrency-bench");
    let key_hash = "hash-concurrency-bench";
    let key_record = ApiKeyRecord {
        id: key_id.clone(),
        label: "Concurrency Benchmark Key".to_string(),
        key_hash: key_hash.to_string(),
        key_prefix: "rk_bench".to_string(),
        scopes: vec![ApiKeyScope::parse("chat:write").expect("scope")],
        tier: ApiKeyTier::Pro,
        is_active: true,
        revoked_at: None,
        expires_at: None,
        created_at: Utc::now(),
        last_used_at: None,
        allowed_models: vec![],
        allowed_providers: vec![],
        spending_budget: None,
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("2-thread tokio runtime");

    rt.block_on(async move {
        api_keys.create(&key_record).await.expect("create api key");

        let stop = Arc::new(AtomicBool::new(false));
        let timer_stop = Arc::clone(&stop);
        let tick_interval = Duration::from_millis(5);

        let timer_handle = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(tick_interval);
            ticker.tick().await; // consume immediate first tick
            let mut last = Instant::now();
            let mut max_stall = Duration::ZERO;
            let mut ticks = 0usize;
            while !timer_stop.load(Ordering::Relaxed) {
                ticker.tick().await;
                let now = Instant::now();
                let stall = now
                    .saturating_duration_since(last)
                    .saturating_sub(tick_interval);
                if stall > max_stall {
                    max_stall = stall;
                }
                last = now;
                ticks += 1;
            }
            (max_stall, ticks)
        });

        let reader_stop = Arc::clone(&stop);
        let reader_usage = Arc::clone(&usage);
        let reader_handle = tokio::spawn(async move {
            while !reader_stop.load(Ordering::Relaxed) {
                let _ = reader_usage
                    .list(
                        UsageFilters::default(),
                        Pagination {
                            limit: 20,
                            offset: 0,
                        },
                    )
                    .await
                    .expect("concurrent usage list");
                let _ = reader_usage
                    .summary(UsageFilters::default())
                    .await
                    .expect("concurrent usage summary");
                tokio::task::yield_now().await;
            }
        });

        let barrier = Arc::new(Barrier::new(callers));
        let window_start = Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).single().unwrap();
        let window_end = Utc.with_ymd_and_hms(2026, 7, 1, 0, 0, 0).single().unwrap();

        let started = Instant::now();
        let mut handles = Vec::with_capacity(callers);
        for _ in 0..callers {
            let barrier = Arc::clone(&barrier);
            let api_keys = Arc::clone(&api_keys);
            let audit = Arc::clone(&audit);
            let usage = Arc::clone(&usage);
            let key_id = key_id.clone();

            handles.push(tokio::spawn(async move {
                barrier.wait().await;
                let mut latencies = Vec::with_capacity(iterations_per_caller);
                for _ in 0..iterations_per_caller {
                    let req_start = Instant::now();
                    let request_id = RequestId::new();

                    let subject = api_keys
                        .find_active_by_hash(key_hash)
                        .await
                        .expect("find_active_by_hash");
                    assert!(subject.is_some());

                    api_keys
                        .record_last_used(&key_id, Utc::now())
                        .await
                        .expect("record_last_used");

                    let reservation = SpendingBudgetReservation {
                        api_key_id: key_id.clone(),
                        request_id: request_id.clone(),
                        window_start,
                        window_end,
                        reserved_micros_usd: 1_000,
                        budget_micros_usd: 1_000_000_000,
                    };
                    let outcome = api_keys
                        .reserve_spending(&reservation)
                        .await
                        .expect("reserve_spending");
                    assert_eq!(outcome, SpendingReservationOutcome::Reserved);

                    api_keys
                        .settle_spending(&key_id, &request_id, Some(250))
                        .await
                        .expect("settle_spending");

                    let now = Utc::now();
                    audit
                        .record(AuditEntry {
                            request_id: request_id.clone(),
                            provider: ProviderId::new("openai"),
                            model: ModelId::new("gpt-4o"),
                            status: RequestStatus::Success,
                            usage: Some(TokenUsage {
                                prompt_tokens: 100,
                                completion_tokens: 50,
                                total_tokens: 150,
                                cache_read_tokens: None,
                                cache_creation_tokens: None,
                                reasoning_tokens: None,
                                estimated_cost_usd: Some(0.00025),
                            }),
                            latency_ms: 12,
                            timestamp: now,
                            combo_id: None,
                            combo_step_index: None,
                            connection_id: None,
                            provider_runtime_id: None,
                        })
                        .await
                        .expect("audit record");

                    usage
                        .record(UsageEntry {
                            request_id,
                            provider: ProviderId::new("openai"),
                            model: ModelId::new("gpt-4o"),
                            status: RequestStatus::Success,
                            requested_tier: Some("pro".to_string()),
                            api_key_id: Some(key_id.clone()),
                            connection_id: None,
                            tokens_prompt: Some(100),
                            tokens_completion: Some(50),
                            tokens_cache_read: None,
                            tokens_cache_creation: None,
                            tokens_reasoning: None,
                            ttft_ms: Some(5),
                            latency_ms: 12,
                            cost_usd: Some(0.00025),
                            timestamp: now,
                        })
                        .await
                        .expect("usage record");

                    latencies.push(req_start.elapsed());
                }
                latencies
            }));
        }

        let mut all_latencies = Vec::with_capacity(callers * iterations_per_caller);
        for handle in handles {
            all_latencies.extend(handle.await.expect("caller task"));
        }
        let elapsed = started.elapsed();

        stop.store(true, Ordering::Relaxed);
        let (max_timer_stall, timer_ticks) = timer_handle.await.expect("timer task");
        reader_handle.await.expect("reader task");

        let expected = (callers * iterations_per_caller) as u64;
        let persisted_usage = usage
            .count(UsageFilters::default())
            .await
            .expect("count usage");
        assert_eq!(persisted_usage, expected);

        usage.shutdown().await.expect("usage shutdown");

        all_latencies.sort_unstable();
        let total_requests = all_latencies.len();
        ConcurrencyMetrics {
            total_requests,
            elapsed,
            throughput_rps: total_requests as f64 / elapsed.as_secs_f64(),
            p50_ms: percentile(&all_latencies, 0.50).as_secs_f64() * 1000.0,
            p95_ms: percentile(&all_latencies, 0.95).as_secs_f64() * 1000.0,
            p99_ms: percentile(&all_latencies, 0.99).as_secs_f64() * 1000.0,
            max_timer_stall,
            timer_ticks,
        }
    })
}

#[test]
fn concurrent_sqlite_operations_do_not_stall_tokio_workers() {
    let metrics = run_concurrent_workload(32, 4);
    assert!(
        metrics.timer_ticks > 0,
        "expected timer task to tick while SQLite operations ran"
    );
    assert!(
        metrics.max_timer_stall < Duration::from_millis(100),
        "Tokio timer stalled for {:?} (ticks={}) during concurrent SQLite workload",
        metrics.max_timer_stall,
        metrics.timer_ticks
    );
}

#[test]
#[ignore = "manual concurrency benchmark"]
fn benchmark_32_concurrent_proxy_requests() {
    let metrics = run_concurrent_workload(32, 15);
    println!(
        "BENCHMARK_RESULT callers=32 total_requests={} elapsed_ms={:.2} throughput_rps={:.2} p50_ms={:.2} p95_ms={:.2} p99_ms={:.2} max_timer_stall_ms={:.2} timer_ticks={}",
        metrics.total_requests,
        metrics.elapsed.as_secs_f64() * 1000.0,
        metrics.throughput_rps,
        metrics.p50_ms,
        metrics.p95_ms,
        metrics.p99_ms,
        metrics.max_timer_stall.as_secs_f64() * 1000.0,
        metrics.timer_ticks,
    );
}
