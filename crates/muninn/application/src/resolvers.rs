//! In-memory entity resolvers (agent-memory 0.9.0 `resolution/base.py`,
//! `exact.py`, `fuzzy.py`, `semantic.py` and `composite.py`).
//!
//! Each resolver maps a name onto one of a list of existing names. They hold
//! no graph access; [`crate::ontology_resolver::OntologyResolver`] is the
//! graph-backed resolver.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use muninn_core::ports::Embedder;
use muninn_core::MemoryResult;

use crate::fuzzy::Scorer;

/// Result of resolving one name (upstream `ResolvedEntity`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedEntity {
    pub original_name: String,
    pub canonical_name: String,
    pub entity_type: String,
    pub cluster_id: Option<String>,
    /// Resolution confidence in `[0, 1]`.
    pub confidence: f64,
    /// Names merged into the canonical one.
    pub merged_from: Vec<String>,
    /// `exact`, `fuzzy`, `semantic`, `batch`, `none`, or an ontology match type.
    pub match_type: Option<String>,
}

impl ResolvedEntity {
    /// The canonical name, lowercased and trimmed.
    pub fn normalized_name(&self) -> String {
        self.canonical_name.trim().to_lowercase()
    }

    /// The input is its own canonical form, with full confidence.
    pub fn unresolved(name: &str, entity_type: &str, match_type: &str) -> Self {
        Self {
            original_name: name.to_owned(),
            canonical_name: name.to_owned(),
            entity_type: entity_type.to_owned(),
            cluster_id: None,
            confidence: 1.0,
            merged_from: Vec::new(),
            match_type: Some(match_type.to_owned()),
        }
    }

    /// The input resolved onto `canonical`; `merged_from` records the input
    /// when the strings differ.
    pub fn matched(
        name: &str,
        canonical: &str,
        entity_type: &str,
        confidence: f64,
        match_type: &str,
    ) -> Self {
        Self {
            original_name: name.to_owned(),
            canonical_name: canonical.to_owned(),
            entity_type: entity_type.to_owned(),
            cluster_id: None,
            confidence,
            merged_from: if name == canonical {
                Vec::new()
            } else {
                vec![name.to_owned()]
            },
            match_type: Some(match_type.to_owned()),
        }
    }

    fn changed(&self) -> bool {
        self.original_name != self.canonical_name
    }
}

/// A scored pair (upstream `ResolutionMatch`).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolutionMatch {
    pub entity1_name: String,
    pub entity2_name: String,
    /// Similarity in `[0, 1]`.
    pub similarity_score: f64,
    pub match_type: String,
}

impl ResolutionMatch {
    fn new(left: &str, right: &str, score: f64, match_type: &str) -> Self {
        Self {
            entity1_name: left.to_owned(),
            entity2_name: right.to_owned(),
            similarity_score: score,
            match_type: match_type.to_owned(),
        }
    }
}

/// Upstream `EntityResolver` protocol.
#[async_trait]
pub trait EntityResolver: Send + Sync {
    /// Resolve `name` against `existing` names (none means no candidates).
    async fn resolve(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
    ) -> MemoryResult<ResolvedEntity>;

    /// Upstream `BaseResolver.resolve_batch`: each item resolved on its own,
    /// with no existing names.
    async fn resolve_batch(
        &self,
        entities: &[(String, String)],
    ) -> MemoryResult<Vec<ResolvedEntity>> {
        let mut results = Vec::with_capacity(entities.len());
        for (name, entity_type) in entities {
            results.push(self.resolve(name, entity_type, None).await?);
        }
        Ok(results)
    }

    /// Candidates at or above the resolver's threshold, best first.
    async fn find_matches(
        &self,
        _name: &str,
        _entity_type: &str,
        _candidates: &[String],
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        Ok(Vec::new())
    }
}

/// Upstream `BaseResolver._normalize`: lowercase, trim, collapse whitespace.
pub fn normalize_text(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Stable descending sort: ties keep insertion order, as Python's
/// `list.sort(reverse=True)` does.
fn sort_matches(matches: &mut [ResolutionMatch]) {
    matches.sort_by(|a, b| b.similarity_score.total_cmp(&a.similarity_score));
}

fn non_empty(existing: Option<&[String]>) -> Option<&[String]> {
    existing.filter(|names| !names.is_empty())
}

// ---------------------------------------------------------------- exact

/// Matches identical names after whitespace and case normalization.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExactMatchResolver {
    case_sensitive: bool,
}

impl ExactMatchResolver {
    pub const fn new(case_sensitive: bool) -> Self {
        Self { case_sensitive }
    }

    fn key(&self, text: &str) -> String {
        if self.case_sensitive {
            text.to_owned()
        } else {
            normalize_text(text)
        }
    }
}

#[async_trait]
impl EntityResolver for ExactMatchResolver {
    async fn resolve(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
    ) -> MemoryResult<ResolvedEntity> {
        let Some(existing) = non_empty(existing) else {
            return Ok(ResolvedEntity::unresolved(name, entity_type, "none"));
        };
        let wanted = self.key(name);
        Ok(existing
            .iter()
            .find(|candidate| self.key(candidate) == wanted)
            .map_or_else(
                || ResolvedEntity::unresolved(name, entity_type, "none"),
                |candidate| ResolvedEntity::matched(name, candidate, entity_type, 1.0, "exact"),
            ))
    }

    async fn find_matches(
        &self,
        name: &str,
        _entity_type: &str,
        candidates: &[String],
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        let wanted = self.key(name);
        Ok(candidates
            .iter()
            .filter(|candidate| self.key(candidate) == wanted)
            .map(|candidate| ResolutionMatch::new(name, candidate, 1.0, "exact"))
            .collect())
    }
}

// ---------------------------------------------------------------- fuzzy

/// Default fuzzy threshold.
pub const DEFAULT_FUZZY_THRESHOLD: f64 = 0.85;
/// Default semantic threshold.
pub const DEFAULT_SEMANTIC_THRESHOLD: f64 = 0.8;

/// Token-based fuzzy matching over normalized names.
#[derive(Debug, Clone, Copy)]
pub struct FuzzyMatchResolver {
    threshold: f64,
    scorer: Scorer,
}

impl Default for FuzzyMatchResolver {
    fn default() -> Self {
        Self::new(DEFAULT_FUZZY_THRESHOLD, Scorer::TokenSortRatio)
    }
}

impl FuzzyMatchResolver {
    pub const fn new(threshold: f64, scorer: Scorer) -> Self {
        Self { threshold, scorer }
    }

    /// Upstream constructor: an unknown scorer name falls back to
    /// `token_sort_ratio`.
    pub fn with_scorer_name(threshold: f64, scorer: &str) -> Self {
        Self::new(threshold, Scorer::from_name(scorer))
    }

    pub const fn scorer(&self) -> Scorer {
        self.scorer
    }

    pub const fn threshold(&self) -> f64 {
        self.threshold
    }

    /// The scorers are compiled in, so this is always true (upstream checks
    /// for the optional `rapidfuzz` extra).
    pub const fn is_available(&self) -> bool {
        true
    }

    fn score(&self, left: &str, right: &str) -> f64 {
        self.scorer.score(left, right)
    }
}

#[async_trait]
impl EntityResolver for FuzzyMatchResolver {
    async fn resolve(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
    ) -> MemoryResult<ResolvedEntity> {
        let Some(existing) = non_empty(existing) else {
            return Ok(ResolvedEntity::unresolved(name, entity_type, "fuzzy"));
        };
        let normalized = normalize_text(name);
        let mut best: Option<(&str, f64)> = None;
        let mut best_score = 0.0;
        for candidate in existing {
            let score = self.score(&normalized, &normalize_text(candidate));
            if score >= self.threshold && score > best_score {
                best = Some((candidate, score));
                best_score = score;
            }
        }
        Ok(best.map_or_else(
            || ResolvedEntity::unresolved(name, entity_type, "fuzzy"),
            |(candidate, score)| {
                ResolvedEntity::matched(name, candidate, entity_type, score, "fuzzy")
            },
        ))
    }

    async fn find_matches(
        &self,
        name: &str,
        _entity_type: &str,
        candidates: &[String],
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        let normalized = normalize_text(name);
        let mut matches: Vec<ResolutionMatch> = candidates
            .iter()
            .filter_map(|candidate| {
                let score = self.score(&normalized, &normalize_text(candidate));
                (score >= self.threshold)
                    .then(|| ResolutionMatch::new(name, candidate, score, "fuzzy"))
            })
            .collect();
        sort_matches(&mut matches);
        Ok(matches)
    }
}

// ---------------------------------------------------------------- semantic

/// Cosine similarity clamped to `[0, 1]`; 0 when either vector has no norm.
fn clamped_cosine(left: &[f64], right: &[f64]) -> f64 {
    let dot: f64 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    let norm_left = left.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_right = right.iter().map(|x| x * x).sum::<f64>().sqrt();
    if norm_left == 0.0 || norm_right == 0.0 {
        return 0.0;
    }
    (dot / (norm_left * norm_right)).clamp(0.0, 1.0)
}

/// Embedding similarity, with an embedding cache keyed by normalized text.
pub struct SemanticMatchResolver {
    embedder: Arc<dyn Embedder>,
    threshold: f64,
    cache: Mutex<HashMap<String, Vec<f64>>>,
}

impl SemanticMatchResolver {
    pub fn new(embedder: Arc<dyn Embedder>, threshold: f64) -> Self {
        Self {
            embedder,
            threshold,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub const fn threshold(&self) -> f64 {
        self.threshold
    }

    /// Drop every cached embedding.
    pub fn clear_cache(&self) {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Embeds the raw text; caches under the normalized text.
    async fn embedding(&self, text: &str) -> MemoryResult<Vec<f64>> {
        let key = normalize_text(text);
        if let Some(cached) = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
        {
            return Ok(cached.clone());
        }
        let vector = self.embedder.embed(text).await?;
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key)
            .or_insert_with(|| vector.clone());
        Ok(vector)
    }
}

#[async_trait]
impl EntityResolver for SemanticMatchResolver {
    async fn resolve(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
    ) -> MemoryResult<ResolvedEntity> {
        let Some(existing) = non_empty(existing) else {
            return Ok(ResolvedEntity::unresolved(name, entity_type, "semantic"));
        };
        let wanted = self.embedding(name).await?;
        let mut best: Option<(&str, f64)> = None;
        let mut best_score = 0.0;
        for candidate in existing {
            let score = clamped_cosine(&wanted, &self.embedding(candidate).await?);
            if score >= self.threshold && score > best_score {
                best = Some((candidate, score));
                best_score = score;
            }
        }
        Ok(best.map_or_else(
            || ResolvedEntity::unresolved(name, entity_type, "semantic"),
            |(candidate, score)| {
                ResolvedEntity::matched(name, candidate, entity_type, score, "semantic")
            },
        ))
    }

    async fn find_matches(
        &self,
        name: &str,
        _entity_type: &str,
        candidates: &[String],
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        let wanted = self.embedding(name).await?;
        let mut matches = Vec::new();
        for candidate in candidates {
            let score = clamped_cosine(&wanted, &self.embedding(candidate).await?);
            if score >= self.threshold {
                matches.push(ResolutionMatch::new(name, candidate, score, "semantic"));
            }
        }
        sort_matches(&mut matches);
        Ok(matches)
    }
}

// ---------------------------------------------------------------- composite

/// `CompositeResolver` settings, defaulting to upstream's.
#[derive(Clone)]
pub struct CompositeResolverOptions {
    /// Enables the semantic stage.
    pub embedder: Option<Arc<dyn Embedder>>,
    /// Accepted for signature parity; upstream never reads it either.
    pub exact_threshold: f64,
    pub fuzzy_threshold: f64,
    pub semantic_threshold: f64,
    /// Only match candidates of the same type when a type map is given.
    pub type_strict: bool,
}

impl Default for CompositeResolverOptions {
    fn default() -> Self {
        Self {
            embedder: None,
            exact_threshold: 1.0,
            fuzzy_threshold: DEFAULT_FUZZY_THRESHOLD,
            semantic_threshold: DEFAULT_SEMANTIC_THRESHOLD,
            type_strict: true,
        }
    }
}

/// Exact, then fuzzy, then semantic; the first stage that changes the name
/// wins.
pub struct CompositeResolver {
    exact: ExactMatchResolver,
    fuzzy: FuzzyMatchResolver,
    semantic: Option<SemanticMatchResolver>,
    type_strict: bool,
}

impl Default for CompositeResolver {
    fn default() -> Self {
        Self::new(CompositeResolverOptions::default())
    }
}

impl CompositeResolver {
    pub fn new(options: CompositeResolverOptions) -> Self {
        Self {
            exact: ExactMatchResolver::default(),
            fuzzy: FuzzyMatchResolver::new(options.fuzzy_threshold, Scorer::TokenSortRatio),
            semantic: options
                .embedder
                .map(|embedder| SemanticMatchResolver::new(embedder, options.semantic_threshold)),
            type_strict: options.type_strict,
        }
    }

    fn filter_by_type<'a>(
        &self,
        entity_type: &str,
        candidates: &'a [String],
        types: Option<&HashMap<String, String>>,
    ) -> Vec<&'a String> {
        match types.filter(|types| self.type_strict && !types.is_empty()) {
            Some(types) => candidates
                .iter()
                .filter(|name| types.get(*name).map_or(entity_type, String::as_str) == entity_type)
                .collect(),
            None => candidates.iter().collect(),
        }
    }

    /// Upstream `resolve(..., existing_entity_types=...)`.
    pub async fn resolve_typed(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
        existing_types: Option<&HashMap<String, String>>,
    ) -> MemoryResult<ResolvedEntity> {
        let Some(existing) = non_empty(existing) else {
            return Ok(ResolvedEntity::unresolved(name, entity_type, "none"));
        };
        let candidates: Vec<String> = self
            .filter_by_type(entity_type, existing, existing_types)
            .into_iter()
            .cloned()
            .collect();
        if candidates.is_empty() {
            return Ok(ResolvedEntity::unresolved(name, entity_type, "none"));
        }
        let result = self
            .exact
            .resolve(name, entity_type, Some(&candidates))
            .await?;
        if result.changed() {
            return Ok(result);
        }
        let result = self
            .fuzzy
            .resolve(name, entity_type, Some(&candidates))
            .await?;
        if result.changed() {
            return Ok(result);
        }
        if let Some(semantic) = &self.semantic {
            let result = semantic
                .resolve(name, entity_type, Some(&candidates))
                .await?;
            if result.changed() {
                return Ok(result);
            }
        }
        Ok(ResolvedEntity::unresolved(name, entity_type, "none"))
    }

    /// Upstream `find_matches(..., candidate_types=...)`: the union of every
    /// stage's matches, keyed by candidate name with the earliest stage
    /// winning, best first.
    pub async fn find_matches_typed(
        &self,
        name: &str,
        entity_type: &str,
        candidates: &[String],
        candidate_types: Option<&HashMap<String, String>>,
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        let filtered: Vec<String> = self
            .filter_by_type(entity_type, candidates, candidate_types)
            .into_iter()
            .cloned()
            .collect();
        if filtered.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = HashSet::new();
        let mut all = Vec::new();
        let mut collect = |matches: Vec<ResolutionMatch>| {
            for found in matches {
                if seen.insert(found.entity2_name.clone()) {
                    all.push(found);
                }
            }
        };
        collect(
            self.exact
                .find_matches(name, entity_type, &filtered)
                .await?,
        );
        collect(
            self.fuzzy
                .find_matches(name, entity_type, &filtered)
                .await?,
        );
        if let Some(semantic) = &self.semantic {
            collect(semantic.find_matches(name, entity_type, &filtered).await?);
        }
        sort_matches(&mut all);
        Ok(all)
    }

    /// Upstream `resolve_with_types`: each entity resolves against the
    /// existing names of its type, and each new canonical joins its type's
    /// bucket for the entities that follow.
    pub async fn resolve_with_types(
        &self,
        entities: &[(String, String)],
        existing: Option<&[(String, String)]>,
    ) -> MemoryResult<Vec<ResolvedEntity>> {
        let mut by_type: HashMap<String, Vec<String>> = HashMap::new();
        let mut types: HashMap<String, String> = HashMap::new();
        for (name, entity_type) in existing.unwrap_or_default() {
            by_type
                .entry(entity_type.clone())
                .or_default()
                .push(name.clone());
            types.insert(name.clone(), entity_type.clone());
        }
        let mut results = Vec::with_capacity(entities.len());
        for (name, entity_type) in entities {
            let candidates = by_type.get(entity_type).cloned().unwrap_or_default();
            let result = if candidates.is_empty() {
                ResolvedEntity::unresolved(name, entity_type, "none")
            } else {
                self.resolve_typed(name, entity_type, Some(&candidates), Some(&types))
                    .await?
            };
            if !types.contains_key(&result.canonical_name) {
                by_type
                    .entry(entity_type.clone())
                    .or_default()
                    .push(result.canonical_name.clone());
                types.insert(result.canonical_name.clone(), entity_type.clone());
            }
            results.push(result);
        }
        Ok(results)
    }
}

#[async_trait]
impl EntityResolver for CompositeResolver {
    async fn resolve(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
    ) -> MemoryResult<ResolvedEntity> {
        self.resolve_typed(name, entity_type, existing, None).await
    }

    /// Cross-entity folding: a repeat of a normalized name of the same type
    /// is a `batch` match; anything else resolves against the canonicals
    /// already seen for its type.
    async fn resolve_batch(
        &self,
        entities: &[(String, String)],
    ) -> MemoryResult<Vec<ResolvedEntity>> {
        // Insertion-ordered `normalized -> (canonical, type)`, as upstream's
        // two dicts; re-assignment keeps the original position.
        let mut slots: Vec<(String, String, String)> = Vec::new();
        let mut results = Vec::with_capacity(entities.len());
        for (name, entity_type) in entities {
            let normalized = normalize_text(name);
            let slot = slots.iter().position(|(key, _, _)| *key == normalized);
            if let Some(index) = slot {
                let (_, canonical, seen_type) = &slots[index];
                if seen_type == entity_type {
                    let mut folded =
                        ResolvedEntity::matched(name, canonical, entity_type, 1.0, "batch");
                    // Upstream builds the batch result with an empty `merged_from`.
                    folded.merged_from.clear();
                    results.push(folded);
                    continue;
                }
            }
            let same_type: Vec<String> = slots
                .iter()
                .filter(|(_, _, seen_type)| seen_type == entity_type)
                .map(|(_, canonical, _)| canonical.clone())
                .collect();
            let result = if same_type.is_empty() {
                ResolvedEntity::unresolved(name, entity_type, "none")
            } else {
                self.resolve(name, entity_type, Some(&same_type)).await?
            };
            let canonical = if result.changed() {
                result.canonical_name.clone()
            } else {
                name.clone()
            };
            match slot {
                Some(index) => slots[index] = (normalized, canonical, entity_type.clone()),
                None => slots.push((normalized, canonical, entity_type.clone())),
            }
            results.push(result);
        }
        Ok(results)
    }

    async fn find_matches(
        &self,
        name: &str,
        entity_type: &str,
        candidates: &[String],
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        self.find_matches_typed(name, entity_type, candidates, None)
            .await
    }
}
