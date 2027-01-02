//! Token usage ledger (`llm/usage.py`).
//!
//! Upstream keeps one process-wide table. Muninn keeps one ledger per
//! `MemoryClient` (shared as `Arc<UsageLedger>` with the adapters that
//! record), so two clients in one process never mix counters.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

/// Counters of one model (upstream `FIELDS`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageTotals {
    pub requests: u64,
    pub input_tokens: u64,
    pub cached_tokens: u64,
    /// Includes reasoning tokens.
    pub output_tokens: u64,
    /// Also counted inside `output_tokens`.
    pub reasoning_tokens: u64,
}

impl UsageTotals {
    /// One request with the given token counts.
    pub const fn request(input: u64, cached: u64, output: u64, reasoning: u64) -> Self {
        Self {
            requests: 1,
            input_tokens: input,
            cached_tokens: cached,
            output_tokens: output,
            reasoning_tokens: reasoning,
        }
    }

    fn add(&mut self, other: &Self) {
        self.requests = self.requests.saturating_add(other.requests);
        self.input_tokens = self.input_tokens.saturating_add(other.input_tokens);
        self.cached_tokens = self.cached_tokens.saturating_add(other.cached_tokens);
        self.output_tokens = self.output_tokens.saturating_add(other.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(other.reasoning_tokens);
    }

    /// Per-field difference. Counters only grow between `reset` calls, so a
    /// negative difference (upstream's value after a reset) saturates at 0.
    fn minus(&self, before: &Self) -> Self {
        Self {
            requests: self.requests.saturating_sub(before.requests),
            input_tokens: self.input_tokens.saturating_sub(before.input_tokens),
            cached_tokens: self.cached_tokens.saturating_sub(before.cached_tokens),
            output_tokens: self.output_tokens.saturating_sub(before.output_tokens),
            reasoning_tokens: self
                .reasoning_tokens
                .saturating_sub(before.reasoning_tokens),
        }
    }

    fn is_zero(&self) -> bool {
        *self == Self::default()
    }
}

/// A copy of the ledger, keyed by provider-reported model.
pub type UsageSnapshot = BTreeMap<String, UsageTotals>;

/// OpenAI-shaped usage object; every field is optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ReportedUsage {
    #[serde(default)]
    pub prompt_tokens: Option<u64>,
    #[serde(default)]
    pub completion_tokens: Option<u64>,
    #[serde(default)]
    pub total_tokens: Option<u64>,
    #[serde(default)]
    pub prompt_tokens_details: Option<PromptTokensDetails>,
    #[serde(default)]
    pub completion_tokens_details: Option<CompletionTokensDetails>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct PromptTokensDetails {
    #[serde(default)]
    pub cached_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct CompletionTokensDetails {
    #[serde(default)]
    pub reasoning_tokens: Option<u64>,
}

impl ReportedUsage {
    /// One request with the counts this usage reports (missing values 0).
    pub fn totals(&self) -> UsageTotals {
        UsageTotals::request(
            self.prompt_tokens.unwrap_or(0),
            self.prompt_tokens_details
                .as_ref()
                .and_then(|details| details.cached_tokens)
                .unwrap_or(0),
            self.completion_tokens.unwrap_or(0),
            self.completion_tokens_details
                .as_ref()
                .and_then(|details| details.reasoning_tokens)
                .unwrap_or(0),
        )
    }
}

/// Per-model token counters, safe to share across tasks.
#[derive(Debug, Default)]
pub struct UsageLedger {
    totals: Mutex<UsageSnapshot>,
}

impl UsageLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// The lock is held only for a map update. A poisoned lock recovers the
    /// map: a lost counter update must not fail a provider call.
    fn lock(&self) -> MutexGuard<'_, UsageSnapshot> {
        self.totals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Add `delta` to `model`'s row (`record`).
    pub fn record(&self, model: &str, delta: UsageTotals) {
        self.lock().entry(model.to_owned()).or_default().add(&delta);
    }

    /// Record an OpenAI-shaped usage; `None` counts one request with no
    /// tokens (`record_response`).
    pub fn record_response(&self, model: &str, usage: Option<&ReportedUsage>) {
        let delta = usage.map_or_else(|| UsageTotals::request(0, 0, 0, 0), ReportedUsage::totals);
        self.record(model, delta);
    }

    /// A copy of every row (`snapshot`).
    pub fn snapshot(&self) -> UsageSnapshot {
        self.lock().clone()
    }

    /// For each model recorded now, the difference against `before`; only
    /// models with a non-zero difference (`since`).
    pub fn since(&self, before: &UsageSnapshot) -> UsageSnapshot {
        self.lock()
            .iter()
            .filter_map(|(model, now)| {
                let delta = now.minus(&before.get(model).copied().unwrap_or_default());
                (!delta.is_zero()).then(|| (model.clone(), delta))
            })
            .collect()
    }

    /// Clear every row (`reset`).
    pub fn reset(&self) {
        self.lock().clear();
    }
}
