//! Background entity enrichment (`enrichment/background.py`
//! `BackgroundEnrichmentService`).
//!
//! A bounded priority queue served by one worker task. Enqueueing never
//! blocks: a full queue rejects the task. Two deliberate deviations from the
//! reference keep one slow entity from stalling the rest:
//!
//! - a retry is a delayed re-insert scheduled outside the worker (upstream
//!   sleeps inside the worker, blocking every other task for `retry_delay`),
//!   and the entity stays pending until its final outcome (upstream drops the
//!   pending id while the task waits to be re-queued);
//! - equal priorities are served in insertion order (upstream compares the
//!   tasks themselves on a tie).
//!
//! `stop` does not drain the queue: it ends the worker within its timeout and
//! reports how many entities were left pending.

use std::cmp::{Ordering as CmpOrdering, Reverse};
use std::collections::{BinaryHeap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use muninn_core::enrichment::{
    EnrichmentConfig, EnrichmentFailure, EnrichmentProvider, EnrichmentResult, EnrichmentStatus,
    EntityEnrichmentStore,
};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Upstream `stop(timeout=30.0)`.
pub const DEFAULT_STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Called once per entity with its final outcome, including `not_found`,
/// errors and exhausted retries. A panicking callback is caught and logged;
/// it cannot stop the worker (with `panic = "abort"` nothing can be caught,
/// so callbacks should not panic).
pub type EnrichedCallback = Arc<dyn Fn(Uuid, &EnrichmentResult) + Send + Sync>;

/// `BackgroundEnrichmentService` constructor options. Defaults are upstream's.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundEnrichmentConfig {
    pub max_queue_size: usize,
    pub max_retries: u32,
    pub retry_delay: Duration,
    pub min_confidence: f64,
    /// Types to enrich, compared case-insensitively. `None` or an empty list
    /// enriches every type the provider supports.
    pub entity_types: Option<Vec<String>>,
}

impl Default for BackgroundEnrichmentConfig {
    fn default() -> Self {
        Self {
            max_queue_size: 1000,
            max_retries: 3,
            retry_delay: Duration::from_secs(60),
            min_confidence: 0.7,
            entity_types: None,
        }
    }
}

impl BackgroundEnrichmentConfig {
    /// The background options of an [`EnrichmentConfig`]
    /// (`create_enrichment_service` in the reference `MemoryClient`). Values
    /// are assumed validated by [`EnrichmentConfig::validate`].
    pub fn from_enrichment(config: &EnrichmentConfig) -> Self {
        Self {
            max_queue_size: usize::try_from(config.queue_max_size).unwrap_or(1).max(1),
            max_retries: u32::try_from(config.max_retries).unwrap_or(0),
            retry_delay: Duration::try_from_secs_f64(config.retry_delay_seconds)
                .unwrap_or(Duration::from_secs(60)),
            min_confidence: config.min_confidence,
            entity_types: (!config.entity_types.is_empty()).then(|| config.entity_types.clone()),
        }
    }
}

/// One entity to enrich (`enrichment.base.EnrichmentTask`).
#[derive(Debug, Clone, PartialEq)]
pub struct EnrichmentTask {
    pub entity_id: Uuid,
    pub entity_name: String,
    pub entity_type: String,
    pub context: Option<String>,
    /// Higher is more urgent.
    pub priority: i32,
    /// The entity's confidence, checked against `min_confidence`.
    pub confidence: f64,
}

impl EnrichmentTask {
    /// Priority 0 and confidence 1.0, as upstream `enqueue`.
    pub fn new(entity_id: Uuid, entity_name: &str, entity_type: &str) -> Self {
        Self {
            entity_id,
            entity_name: entity_name.to_owned(),
            entity_type: entity_type.to_owned(),
            context: None,
            priority: 0,
            confidence: 1.0,
        }
    }

    #[must_use]
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }

    #[must_use]
    pub const fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    #[must_use]
    pub const fn with_confidence(mut self, confidence: f64) -> Self {
        self.confidence = confidence;
        self
    }
}

/// A queued task: ordered by priority, then by insertion (FIFO).
struct Queued {
    priority: i32,
    seq: Reverse<u64>,
    retries: u32,
    task: EnrichmentTask,
}

impl PartialEq for Queued {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == CmpOrdering::Equal
    }
}

impl Eq for Queued {}

impl PartialOrd for Queued {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for Queued {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        (self.priority, self.seq).cmp(&(other.priority, other.seq))
    }
}

#[derive(Default)]
struct QueueState {
    heap: BinaryHeap<Queued>,
    pending: HashSet<Uuid>,
}

struct Shared {
    store: Arc<dyn EntityEnrichmentStore>,
    provider: Arc<dyn EnrichmentProvider>,
    config: BackgroundEnrichmentConfig,
    on_enriched: Option<EnrichedCallback>,
    state: Mutex<QueueState>,
    wake: Notify,
    running: AtomicBool,
    seq: AtomicU64,
}

impl Shared {
    fn push(&self, task: EnrichmentTask, retries: u32) {
        let queued = Queued {
            priority: task.priority,
            seq: Reverse(self.seq.fetch_add(1, Ordering::Relaxed)),
            retries,
            task,
        };
        self.state.lock().unwrap().heap.push(queued);
        self.wake.notify_one();
    }

    fn pop(&self) -> Option<Queued> {
        self.state.lock().unwrap().heap.pop()
    }

    fn finish(&self, entity_id: Uuid) {
        self.state.lock().unwrap().pending.remove(&entity_id);
    }
}

/// Background enrichment queue and worker.
pub struct BackgroundEnrichmentService {
    shared: Arc<Shared>,
    worker: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl BackgroundEnrichmentService {
    pub fn new(
        store: Arc<dyn EntityEnrichmentStore>,
        provider: Arc<dyn EnrichmentProvider>,
        config: BackgroundEnrichmentConfig,
        on_enriched: Option<EnrichedCallback>,
    ) -> Self {
        Self {
            shared: Arc::new(Shared {
                store,
                provider,
                config,
                on_enriched,
                state: Mutex::new(QueueState::default()),
                wake: Notify::new(),
                running: AtomicBool::new(false),
                seq: AtomicU64::new(0),
            }),
            worker: tokio::sync::Mutex::new(None),
        }
    }

    /// Start the worker. Calling it again while running does nothing.
    pub async fn start(&self) {
        let mut worker = self.worker.lock().await;
        if self.shared.running.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(previous) = worker.take() {
            previous.abort();
        }
        *worker = Some(tokio::spawn(worker_loop(self.shared.clone())));
        info!("background enrichment service started");
    }

    /// Stop the worker without draining the queue. The current task may
    /// finish within `timeout`; after it the worker is aborted. Returns the
    /// number of entities left pending (queued, waiting for a retry or
    /// interrupted).
    pub async fn stop(&self, timeout: Duration) -> usize {
        let mut worker = self.worker.lock().await;
        if self.shared.running.swap(false, Ordering::SeqCst) {
            self.shared.wake.notify_one();
            if let Some(mut handle) = worker.take() {
                if tokio::time::timeout(timeout, &mut handle).await.is_err() {
                    warn!("background enrichment stop timed out; aborting the worker");
                    handle.abort();
                    let _ = handle.await;
                }
            }
        }
        let abandoned = self.pending_count();
        info!(abandoned, "background enrichment service stopped");
        abandoned
    }

    /// Queue one entity. Returns false, without blocking, when the confidence
    /// is below `min_confidence`, the type is filtered out or unsupported, the
    /// entity is already pending, or the queue is full.
    pub fn enqueue(&self, task: EnrichmentTask) -> bool {
        let config = &self.shared.config;
        if task.confidence < config.min_confidence {
            debug!("enrichment skipped: confidence below the minimum");
            return false;
        }
        if let Some(types) = config
            .entity_types
            .as_ref()
            .filter(|types| !types.is_empty())
        {
            if !types
                .iter()
                .any(|kind| kind.eq_ignore_ascii_case(&task.entity_type))
            {
                debug!("enrichment skipped: type outside the filter");
                return false;
            }
        }
        if !self.shared.provider.supports_entity_type(&task.entity_type) {
            debug!("enrichment skipped: type not supported by the provider");
            return false;
        }
        {
            let mut state = self.shared.state.lock().unwrap();
            if state.pending.contains(&task.entity_id) {
                debug!("enrichment skipped: entity already pending");
                return false;
            }
            if state.heap.len() >= config.max_queue_size {
                warn!("enrichment queue full; dropping task");
                return false;
            }
            state.pending.insert(task.entity_id);
            state.heap.push(Queued {
                priority: task.priority,
                seq: Reverse(self.shared.seq.fetch_add(1, Ordering::Relaxed)),
                retries: 0,
                task,
            });
        }
        self.shared.wake.notify_one();
        true
    }

    /// Tasks waiting in the queue (not counting delayed retries).
    pub fn queue_size(&self) -> usize {
        self.shared.state.lock().unwrap().heap.len()
    }

    /// Entities queued, waiting for a retry or being enriched.
    pub fn pending_count(&self) -> usize {
        self.shared.state.lock().unwrap().pending.len()
    }

    pub fn is_running(&self) -> bool {
        self.shared.running.load(Ordering::SeqCst)
    }

    pub fn is_pending(&self, entity_id: Uuid) -> bool {
        self.shared
            .state
            .lock()
            .unwrap()
            .pending
            .contains(&entity_id)
    }
}

async fn worker_loop(shared: Arc<Shared>) {
    while shared.running.load(Ordering::SeqCst) {
        match shared.pop() {
            Some(queued) => process(&shared, queued).await,
            None => shared.wake.notified().await,
        }
    }
}

/// Why an attempt may be retried.
enum Attempt {
    Final(EnrichmentResult),
    Retry(EnrichmentResult),
}

async fn attempt(shared: &Arc<Shared>, task: &EnrichmentTask) -> Attempt {
    // The provider runs in its own task so a panic is contained and retried
    // like an error.
    let provider = shared.provider.clone();
    let (name, kind, context) = (
        task.entity_name.clone(),
        task.entity_type.clone(),
        task.context.clone(),
    );
    let mut call = AbortOnDrop(tokio::spawn(async move {
        provider.enrich(&name, &kind, context.as_deref(), "").await
    }));
    let result = match (&mut call.0).await {
        Ok(result) => result,
        Err(_) => {
            warn!(
                entity_id = %task.entity_id,
                "enrichment provider failed unexpectedly"
            );
            return Attempt::Retry(EnrichmentResult::failed(
                &task.entity_name,
                &task.entity_type,
                shared.provider.name(),
                EnrichmentFailure::Service,
            ));
        }
    };
    if result.status == EnrichmentStatus::RateLimited {
        return Attempt::Retry(result);
    }
    if result.has_data() {
        match shared
            .store
            .write_enrichment(task.entity_id, &result.attributes())
            .await
        {
            Ok(true) => info!(
                entity_id = %task.entity_id,
                provider = result.provider.as_str(),
                "entity enriched"
            ),
            Ok(false) => warn!(
                entity_id = %task.entity_id,
                "enriched entity no longer exists"
            ),
            Err(_) => {
                warn!(entity_id = %task.entity_id, "enrichment write failed");
                return Attempt::Retry(result);
            }
        }
    }
    Attempt::Final(result)
}

async fn process(shared: &Arc<Shared>, queued: Queued) {
    let Queued { retries, task, .. } = queued;
    let result = match attempt(shared, &task).await {
        Attempt::Retry(_) if retries < shared.config.max_retries => {
            let retries = retries + 1;
            info!(
                entity_id = %task.entity_id,
                retry = retries,
                max_retries = shared.config.max_retries,
                "enrichment retry scheduled"
            );
            let shared = shared.clone();
            tokio::spawn(async move {
                tokio::time::sleep(shared.config.retry_delay).await;
                // Bypasses the capacity check; the entity is still pending.
                shared.push(task, retries);
            });
            return;
        }
        Attempt::Retry(result) => {
            warn!(entity_id = %task.entity_id, "enrichment retries exhausted");
            result
        }
        Attempt::Final(result) => result,
    };
    // The entity is final: it is no longer pending when the callback runs.
    shared.finish(task.entity_id);
    if let Some(callback) = &shared.on_enriched {
        if std::panic::catch_unwind(AssertUnwindSafe(|| callback(task.entity_id, &result))).is_err()
        {
            warn!(entity_id = %task.entity_id, "enrichment callback failed");
        }
    }
}

/// Aborts the wrapped task when dropped, so an aborted worker never leaves a
/// provider call running behind it.
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}
