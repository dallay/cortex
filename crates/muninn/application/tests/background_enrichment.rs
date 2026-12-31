//! Background enrichment (`enrichment/background.py`
//! `BackgroundEnrichmentService`).
//!
//! Waits are bounded by `tokio::time::timeout`, and ordering assertions use the
//! `on_enriched` events, so no test depends on sleep-based timing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use muninn_application::background::{
    BackgroundEnrichmentConfig, BackgroundEnrichmentService, EnrichedCallback, EnrichmentTask,
};
use muninn_core::enrichment::{
    EnrichmentAttributes, EnrichmentConfig, EnrichmentFailure, EnrichmentProvider,
    EnrichmentResult, EnrichmentStatus, EntityEnrichmentStore,
};
use muninn_core::{MemoryError, MemoryResult};
use tokio::sync::{mpsc, Notify};
use uuid::Uuid;

/// What the scripted provider answers for one call of one entity name.
#[derive(Clone, Copy)]
enum Step {
    Data,
    Absent,
    RateLimited,
    Panic,
    /// Block until the test releases the gate.
    Wait,
}

struct Scripted {
    /// Per-name script; the last step repeats.
    script: HashMap<&'static str, Vec<Step>>,
    calls: Mutex<Vec<String>>,
    gate: Notify,
}

impl Scripted {
    fn new(script: &[(&'static str, &[Step])]) -> Arc<Self> {
        Arc::new(Self {
            script: script
                .iter()
                .map(|(name, steps)| (*name, steps.to_vec()))
                .collect(),
            calls: Mutex::new(Vec::new()),
            gate: Notify::new(),
        })
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn count(&self, name: &str) -> usize {
        self.calls().iter().filter(|call| *call == name).count()
    }
}

#[async_trait]
impl EnrichmentProvider for Scripted {
    fn name(&self) -> &'static str {
        "wikimedia"
    }

    fn supported_entity_types(&self) -> Vec<String> {
        vec!["PERSON".into(), "LOCATION".into()]
    }

    fn supports_entity_type(&self, entity_type: &str) -> bool {
        self.supported_entity_types()
            .iter()
            .any(|kind| kind.eq_ignore_ascii_case(entity_type))
    }

    async fn enrich(
        &self,
        entity_name: &str,
        entity_type: &str,
        _context: Option<&str>,
        _language: &str,
    ) -> EnrichmentResult {
        let attempt = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(entity_name.to_owned());
            calls.iter().filter(|call| *call == entity_name).count() - 1
        };
        let steps = self
            .script
            .get(entity_name)
            .map_or(&[Step::Data][..], Vec::as_slice);
        let step = steps[attempt.min(steps.len() - 1)];
        match step {
            Step::Data => EnrichmentResult {
                description: Some(format!("{entity_name} description")),
                ..EnrichmentResult::success(entity_name, entity_type, "wikimedia")
            },
            Step::Absent => EnrichmentResult::absent(entity_name, entity_type, "wikimedia"),
            Step::RateLimited => EnrichmentResult::failed(
                entity_name,
                entity_type,
                "wikimedia",
                EnrichmentFailure::RateLimited,
            ),
            Step::Panic => panic!("scripted provider failure"),
            Step::Wait => {
                self.gate.notified().await;
                EnrichmentResult::absent(entity_name, entity_type, "wikimedia")
            }
        }
    }
}

#[derive(Default)]
struct RecordingStore {
    writes: Mutex<Vec<(Uuid, EnrichmentAttributes)>>,
    failures_left: AtomicUsize,
}

#[async_trait]
impl EntityEnrichmentStore for RecordingStore {
    async fn write_enrichment(
        &self,
        entity_id: Uuid,
        attributes: &EnrichmentAttributes,
    ) -> MemoryResult<bool> {
        if self
            .failures_left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            return Err(MemoryError::storage("synthetic write failure"));
        }
        self.writes
            .lock()
            .unwrap()
            .push((entity_id, attributes.clone()));
        Ok(true)
    }
}

type Events = mpsc::UnboundedReceiver<(Uuid, EnrichmentStatus)>;

fn recorder() -> (EnrichedCallback, Events) {
    let (sender, receiver) = mpsc::unbounded_channel();
    let callback: EnrichedCallback = Arc::new(move |id, result: &EnrichmentResult| {
        let _ = sender.send((id, result.status));
    });
    (callback, receiver)
}

async fn next(events: &mut Events) -> (Uuid, EnrichmentStatus) {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("an enrichment outcome within 5 s")
        .expect("the callback sender is alive")
}

fn fast() -> BackgroundEnrichmentConfig {
    BackgroundEnrichmentConfig {
        retry_delay: Duration::from_millis(10),
        ..BackgroundEnrichmentConfig::default()
    }
}

fn task(id: Uuid, name: &str) -> EnrichmentTask {
    EnrichmentTask::new(id, name, "PERSON")
}

fn service(
    provider: Arc<Scripted>,
    store: Arc<RecordingStore>,
    config: BackgroundEnrichmentConfig,
    callback: Option<EnrichedCallback>,
) -> BackgroundEnrichmentService {
    BackgroundEnrichmentService::new(store, provider, config, callback)
}

#[test]
fn defaults_match_upstream_and_map_from_the_configuration() {
    let config = BackgroundEnrichmentConfig::default();
    assert_eq!(config.max_queue_size, 1000);
    assert_eq!(config.max_retries, 3);
    assert_eq!(config.retry_delay, Duration::from_secs(60));
    assert_eq!(config.min_confidence, 0.7);
    assert_eq!(config.entity_types, None);

    let mapped = BackgroundEnrichmentConfig::from_enrichment(&EnrichmentConfig {
        queue_max_size: 5,
        max_retries: 1,
        retry_delay_seconds: 2.5,
        min_confidence: 0.4,
        ..EnrichmentConfig::default()
    });
    assert_eq!(mapped.max_queue_size, 5);
    assert_eq!(mapped.max_retries, 1);
    assert_eq!(mapped.retry_delay, Duration::from_millis(2500));
    assert_eq!(mapped.min_confidence, 0.4);
    assert_eq!(
        mapped.entity_types.as_deref(),
        Some(&["PERSON", "ORGANIZATION", "LOCATION", "EVENT"].map(str::to_owned)[..])
    );
    let unfiltered = BackgroundEnrichmentConfig::from_enrichment(&EnrichmentConfig {
        entity_types: Vec::new(),
        ..EnrichmentConfig::default()
    });
    assert_eq!(
        unfiltered.entity_types, None,
        "an empty filter means all types"
    );
}

#[tokio::test]
async fn enqueue_rejects_low_confidence_filtered_unsupported_pending_and_overflow() {
    let config = BackgroundEnrichmentConfig {
        max_queue_size: 2,
        entity_types: Some(vec!["person".into(), "EVENT".into()]),
        ..fast()
    };
    let service = service(
        Scripted::new(&[]),
        Arc::new(RecordingStore::default()),
        config,
        None,
    );
    let ada = Uuid::new_v4();
    assert!(!service.enqueue(task(ada, "Ada").with_confidence(0.69)));
    assert!(
        !service.enqueue(EnrichmentTask::new(ada, "Paris", "LOCATION")),
        "outside the configured filter"
    );
    assert!(
        !service.enqueue(EnrichmentTask::new(ada, "Big Bang", "event")),
        "in the filter, but the provider does not support it"
    );
    assert!(service.enqueue(task(ada, "Ada").with_confidence(0.7)));
    assert!(service.is_pending(ada));
    assert!(!service.enqueue(task(ada, "Ada")), "already pending");
    assert!(service.enqueue(EnrichmentTask::new(Uuid::new_v4(), "Grace", "Person")));
    assert_eq!(service.queue_size(), 2);
    let overflow = Uuid::new_v4();
    assert!(!service.enqueue(task(overflow, "Alan")), "queue full");
    assert!(!service.is_pending(overflow));
    assert_eq!(service.pending_count(), 2);
    assert!(!service.is_running());
}

/// Spec scenario: a full queue rejects without blocking.
#[tokio::test]
async fn a_full_queue_rejects_immediately() {
    let service = service(
        Scripted::new(&[]),
        Arc::new(RecordingStore::default()),
        BackgroundEnrichmentConfig {
            max_queue_size: 1,
            ..fast()
        },
        None,
    );
    assert!(service.enqueue(task(Uuid::new_v4(), "Ada")));
    let rejected = tokio::time::timeout(Duration::from_millis(100), async {
        service.enqueue(task(Uuid::new_v4(), "Grace"))
    })
    .await
    .expect("enqueue never blocks");
    assert!(!rejected);
}

#[tokio::test]
async fn higher_priority_runs_first_and_equal_priorities_keep_their_order() {
    let provider = Scripted::new(&[]);
    let (callback, mut events) = recorder();
    let service = service(
        provider.clone(),
        Arc::new(RecordingStore::default()),
        fast(),
        Some(callback),
    );
    for (name, priority) in [("a", 0), ("b", 5), ("c", 0), ("d", 5), ("e", -1)] {
        assert!(service.enqueue(task(Uuid::new_v4(), name).with_priority(priority)));
    }
    service.start().await;
    for _ in 0..5 {
        next(&mut events).await;
    }
    assert_eq!(provider.calls(), ["b", "d", "a", "c", "e"]);
    service.stop(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn results_with_data_are_written_and_every_outcome_reaches_the_callback() {
    let provider = Scripted::new(&[("Nobody", &[Step::Absent])]);
    let store = Arc::new(RecordingStore::default());
    let (callback, mut events) = recorder();
    let service = service(provider, store.clone(), fast(), Some(callback));
    let ada = Uuid::new_v4();
    let nobody = Uuid::new_v4();
    service.start().await;
    service.start().await; // idempotent
    assert!(service.is_running());
    assert!(service.enqueue(task(ada, "Ada").with_context("mathematician")));
    assert!(service.enqueue(task(nobody, "Nobody")));
    let mut outcomes = vec![next(&mut events).await, next(&mut events).await];
    outcomes.sort_by_key(|(id, _)| *id != ada);
    assert_eq!(
        outcomes,
        [
            (ada, EnrichmentStatus::Success),
            (nobody, EnrichmentStatus::NotFound)
        ]
    );
    let writes = store.writes.lock().unwrap().clone();
    assert_eq!(writes.len(), 1, "not_found writes nothing");
    assert_eq!(writes[0].0, ada);
    assert_eq!(
        writes[0].1.enriched_description.as_deref(),
        Some("Ada description")
    );
    assert!(!service.is_pending(ada) && !service.is_pending(nobody));
    assert_eq!(service.pending_count(), 0);
    assert_eq!(service.stop(Duration::from_secs(5)).await, 0);
    assert!(!service.is_running());
}

/// Spec scenario: a rate limit retries without blocking the queue.
#[tokio::test]
async fn a_rate_limit_retries_later_without_blocking_other_tasks() {
    let provider = Scripted::new(&[("A", &[Step::RateLimited, Step::Data])]);
    let store = Arc::new(RecordingStore::default());
    let (callback, mut events) = recorder();
    let config = BackgroundEnrichmentConfig {
        retry_delay: Duration::from_millis(300),
        ..fast()
    };
    let service = service(provider.clone(), store.clone(), config, Some(callback));
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    service.start().await;
    assert!(service.enqueue(task(a, "A")));
    assert!(service.enqueue(task(b, "B")));
    assert_eq!(next(&mut events).await, (b, EnrichmentStatus::Success));
    assert!(service.is_pending(a), "A stays pending while it waits");
    assert!(!service.enqueue(task(a, "A")), "and cannot be queued twice");
    assert_eq!(next(&mut events).await, (a, EnrichmentStatus::Success));
    assert!(!service.is_pending(a));
    assert_eq!(provider.count("A"), 2);
    assert_eq!(store.writes.lock().unwrap().len(), 2);
    service.stop(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn retries_stop_after_max_retries_and_report_the_final_outcome() {
    let provider = Scripted::new(&[("A", &[Step::RateLimited])]);
    let (callback, mut events) = recorder();
    let config = BackgroundEnrichmentConfig {
        max_retries: 2,
        ..fast()
    };
    let service = service(
        provider.clone(),
        Arc::new(RecordingStore::default()),
        config,
        Some(callback),
    );
    let a = Uuid::new_v4();
    service.start().await;
    assert!(service.enqueue(task(a, "A")));
    assert_eq!(next(&mut events).await, (a, EnrichmentStatus::RateLimited));
    assert_eq!(provider.count("A"), 3, "one attempt and two retries");
    assert!(!service.is_pending(a));
    service.stop(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_failed_write_is_retried() {
    let store = Arc::new(RecordingStore {
        failures_left: AtomicUsize::new(1),
        ..RecordingStore::default()
    });
    let provider = Scripted::new(&[]);
    let (callback, mut events) = recorder();
    let service = service(provider.clone(), store.clone(), fast(), Some(callback));
    let a = Uuid::new_v4();
    service.start().await;
    assert!(service.enqueue(task(a, "A")));
    assert_eq!(next(&mut events).await, (a, EnrichmentStatus::Success));
    assert_eq!(provider.count("A"), 2);
    assert_eq!(store.writes.lock().unwrap().len(), 1);
    service.stop(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn provider_and_callback_panics_are_isolated() {
    let provider = Scripted::new(&[("Boom", &[Step::Panic])]);
    let (sender, mut events) = mpsc::unbounded_channel();
    let callback: EnrichedCallback = Arc::new(move |id, result: &EnrichmentResult| {
        let _ = sender.send((id, result.status));
        assert!(result.entity_name != "Grace", "scripted callback failure");
    });
    let config = BackgroundEnrichmentConfig {
        max_retries: 1,
        ..fast()
    };
    let service = service(
        provider.clone(),
        Arc::new(RecordingStore::default()),
        config,
        Some(callback),
    );
    let boom = Uuid::new_v4();
    let grace = Uuid::new_v4();
    let ada = Uuid::new_v4();
    service.start().await;
    assert!(service.enqueue(task(boom, "Boom")));
    assert_eq!(next(&mut events).await, (boom, EnrichmentStatus::Error));
    assert_eq!(provider.count("Boom"), 2, "a provider panic is retried");
    assert!(service.enqueue(task(grace, "Grace")));
    assert_eq!(next(&mut events).await, (grace, EnrichmentStatus::Success));
    assert!(service.enqueue(task(ada, "Ada")));
    assert_eq!(
        next(&mut events).await,
        (ada, EnrichmentStatus::Success),
        "the worker survives a panicking callback"
    );
    assert!(service.is_running());
    service.stop(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn stop_ends_the_worker_within_its_timeout_without_draining() {
    let provider = Scripted::new(&[("Slow", &[Step::Wait])]);
    let service = service(
        provider.clone(),
        Arc::new(RecordingStore::default()),
        fast(),
        None,
    );
    service.start().await;
    assert!(service.enqueue(task(Uuid::new_v4(), "Slow")));
    while provider.count("Slow") == 0 {
        tokio::task::yield_now().await;
    }
    for name in ["a", "b", "c"] {
        assert!(service.enqueue(task(Uuid::new_v4(), name)));
    }
    let abandoned = tokio::time::timeout(
        Duration::from_secs(2),
        service.stop(Duration::from_millis(50)),
    )
    .await
    .expect("stop honours its timeout");
    assert_eq!(abandoned, 4, "the in-flight task and three queued tasks");
    assert!(!service.is_running());
    assert_eq!(provider.calls(), ["Slow"], "the queue was not drained");
    assert_eq!(service.queue_size(), 3);
    assert_eq!(service.stop(Duration::from_millis(50)).await, 4);
}

#[tokio::test]
async fn a_graceful_stop_lets_the_current_task_finish() {
    let provider = Scripted::new(&[("Slow", &[Step::Wait])]);
    let (callback, mut events) = recorder();
    let service = Arc::new(service(
        provider.clone(),
        Arc::new(RecordingStore::default()),
        fast(),
        Some(callback),
    ));
    let slow = Uuid::new_v4();
    service.start().await;
    assert!(service.enqueue(task(slow, "Slow")));
    assert!(service.enqueue(task(Uuid::new_v4(), "queued")));
    while provider.count("Slow") == 0 {
        tokio::task::yield_now().await;
    }
    let stopping = tokio::spawn({
        let service = service.clone();
        async move { service.stop(Duration::from_secs(5)).await }
    });
    while service.is_running() {
        tokio::task::yield_now().await;
    }
    provider.gate.notify_one();
    assert_eq!(next(&mut events).await, (slow, EnrichmentStatus::NotFound));
    assert_eq!(
        stopping.await.unwrap(),
        1,
        "only the queued task is abandoned"
    );
    assert_eq!(provider.calls(), ["Slow"]);
}
