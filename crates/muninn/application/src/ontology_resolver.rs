//! Ontology-aware, type-constrained entity resolution (agent-memory 0.9.0
//! `resolution/ontology.py`).
//!
//! Five separable stages: normalize, block, score, band, cluster. Scoring,
//! banding and the second clustering pass are pure and live here. Blocking
//! goes through the [`ResolutionCandidates`] port, which the persistence
//! adapter implements, so no query language leaks into the application.
//!
//! Every decision is reported as an [`EntityResolution`]; the caller (message
//! ingest or `add_entity`) decides what to write.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use icu_normalizer::ComposingNormalizerBorrowed;
use muninn_core::config::{ResolutionConfig, ResolutionScope};
use muninn_core::ontology::OntologyView;
use muninn_core::ports::{Embedder, OwnerScope};
use muninn_core::{MemoryError, MemoryResult};
use uuid::Uuid;

use crate::fuzzy::{token_set_ratio, token_sort_ratio, wratio};
use crate::resolvers::{EntityResolver, ResolutionMatch, ResolvedEntity};

// =============================================================================
// Vocabulary and scoring constants
// =============================================================================

/// Types treated as organizations (legal suffixes, acronym expansion).
pub const ORG_TYPES: &[&str] = &["ORGANIZATION", "ORG", "COMPANY"];
/// Types treated as people (titles and generational suffixes).
pub const PERSON_TYPES: &[&str] = &["PERSON", "USER"];
/// Legal-form suffixes stripped from organization names.
pub const LEGAL_SUFFIXES: &[&str] = &[
    "inc",
    "corp",
    "corporation",
    "llc",
    "ltd",
    "limited",
    "plc",
    "gmbh",
    "co",
    "company",
    "ag",
    "sa",
    "srl",
    "pty",
    "nv",
    "bv",
    "oy",
    "ab",
];
/// Honorifics stripped from the front of person names.
pub const PERSON_TITLES: &[&str] = &["mr", "mrs", "ms", "miss", "dr", "prof", "sir"];
/// Generational suffixes stripped from the end of person names.
pub const PERSON_SUFFIXES: &[&str] = &["jr", "sr", "ii", "iii", "iv"];
/// Leading determiners stripped from every type.
pub const DETERMINERS: &[&str] = &["the", "a", "an"];

pub const WEIGHT_FUZZY: f64 = 0.45;
pub const WEIGHT_EMBED: f64 = 0.40;
pub const WEIGHT_CONTEXT: f64 = 0.15;
pub const EXACT_SCORE: f64 = 1.0;
pub const ALIAS_SCORE: f64 = 1.0;
pub const ACRONYM_SCORE: f64 = 0.97;
pub const PREFIX_RULE_CORROBORATED: f64 = 0.92;
pub const PREFIX_RULE_BARE: f64 = 0.88;
pub const PREFIX_CORROBORATION_MIN: f64 = 0.60;
pub const LOW_ENTROPY_BITS: f64 = 2.5;
pub const LOW_ENTROPY_PENALTY: f64 = 0.25;
/// Shortest acronym the expansion rule accepts ("IT" matches far too much).
pub const MIN_ACRONYM_LETTERS: usize = 3;
/// Longest acronym the expansion rule accepts.
pub const MAX_ACRONYM_LETTERS: usize = 6;
/// Token-prefix buckets larger than this are discarded. Adapters return up to
/// one row more so an oversized bucket is detectable.
pub const PREFIX_BUCKET_LIMIT: usize = 60;
/// Upper bound on the batched exact-key fetch for one (episode, type) pair.
pub const MAX_EPISODE_CANDIDATES: i64 = 200;
/// How much of a mention's context window ingest persists with the node.
pub const MAX_STORED_CONTEXT_CHARS: usize = 300;
/// Trailing punctuation stripped when deriving a raw blocking key.
pub const TRAILING_PUNCTUATION: &[char] = &[' ', '.', ',', ';', ':', '!', '?'];

// =============================================================================
// Normalization
// =============================================================================

/// A name reduced to its comparable form, plus the signals scoring needs.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedName {
    /// The surface form exactly as extracted.
    pub raw: String,
    /// NFC, case folded, punctuation and type-specific affixes removed,
    /// whitespace collapsed. Empty only when the input has no visible text.
    pub key: String,
    pub tokens: Vec<String>,
    pub head: Option<String>,
    pub tail: Option<String>,
    /// First character of each token.
    pub initials: String,
    /// Whether the raw form looks like an acronym ("IBM", "N.W.L.").
    pub is_acronym: bool,
    /// Shannon entropy of the key's characters, in bits.
    pub entropy: f64,
}

/// Python `str.casefold`: full case folding. `char::to_lowercase` covers the
/// simple folds; the full (multi-character or non-lowercase) folds that
/// names realistically contain are listed here.
fn casefold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            'ß' | 'ẞ' => folded.push_str("ss"),
            'ς' => folded.push('σ'),
            'ſ' => folded.push('s'),
            'µ' => folded.push('μ'),
            'ϐ' => folded.push('β'),
            'ϑ' => folded.push('θ'),
            'ϕ' => folded.push('φ'),
            'ϖ' => folded.push('π'),
            'ϰ' => folded.push('κ'),
            'ϱ' => folded.push('ρ'),
            'ϵ' => folded.push('ε'),
            'ŉ' => folded.push_str("ʼn"),
            'ﬀ' => folded.push_str("ff"),
            'ﬁ' => folded.push_str("fi"),
            'ﬂ' => folded.push_str("fl"),
            'ﬃ' => folded.push_str("ffi"),
            'ﬄ' => folded.push_str("ffl"),
            'ﬅ' | 'ﬆ' => folded.push_str("st"),
            _ => folded.extend(ch.to_lowercase()),
        }
    }
    folded
}

fn strip_punctuation(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_alphanumeric() || ch.is_whitespace() || ch == '&' {
                ch
            } else {
                ' '
            }
        })
        .collect()
}

#[allow(clippy::cast_precision_loss)]
fn shannon_entropy(text: &str) -> f64 {
    let mut counts: HashMap<char, usize> = HashMap::new();
    let mut total = 0_usize;
    for ch in text.chars().filter(|ch| *ch != ' ') {
        *counts.entry(ch).or_default() += 1;
        total += 1;
    }
    if total == 0 {
        return 0.0;
    }
    let total = total as f64;
    -counts
        .values()
        .map(|count| {
            let p = *count as f64 / total;
            p * p.log2()
        })
        .sum::<f64>()
}

fn is_acronym(name: &str) -> bool {
    let bare = name.trim();
    let letters: Vec<char> = bare.chars().filter(|ch| *ch != '.').collect();
    (MIN_ACRONYM_LETTERS..=MAX_ACRONYM_LETTERS).contains(&letters.len())
        && !bare.contains(' ')
        && letters.iter().all(|ch| ch.is_alphabetic())
        && letters.iter().any(|ch| ch.is_uppercase())
        && !letters.iter().any(|ch| ch.is_lowercase())
}

fn pop_front_while(tokens: &mut Vec<String>, words: &[&str]) {
    while tokens.len() > 1 && words.contains(&tokens[0].as_str()) {
        tokens.remove(0);
    }
}

fn pop_back_while(tokens: &mut Vec<String>, words: &[&str]) {
    while tokens.len() > 1
        && tokens
            .last()
            .is_some_and(|last| words.contains(&last.as_str()))
    {
        tokens.pop();
    }
}

/// Reduce a surface form to its comparable key (upstream `normalize_name`).
///
/// Deterministic and model-free. `entity_type` drives the type rules:
/// organizations lose legal suffixes, people lose titles and generational
/// suffixes; `None` applies only the type-agnostic rules.
pub fn normalize_name(name: &str, entity_type: Option<&str>) -> NormalizedName {
    let composed = ComposingNormalizerBorrowed::new_nfc().normalize(name);
    let folded = casefold(&composed);
    let mut tokens: Vec<String> = strip_punctuation(&folded)
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    pop_front_while(&mut tokens, DETERMINERS);
    let entity_type = entity_type.unwrap_or_default().to_uppercase();
    if ORG_TYPES.contains(&entity_type.as_str()) {
        pop_back_while(&mut tokens, LEGAL_SUFFIXES);
    } else if PERSON_TYPES.contains(&entity_type.as_str()) {
        pop_front_while(&mut tokens, PERSON_TITLES);
        pop_back_while(&mut tokens, PERSON_SUFFIXES);
    }
    let mut key = tokens.join(" ");
    if key.is_empty() {
        // Everything was stripped: fall back to the folded text, so fully
        // stripped names do not all collide on one empty key.
        key = folded.split_whitespace().collect::<Vec<_>>().join(" ");
        tokens = if key.is_empty() {
            Vec::new()
        } else {
            vec![key.clone()]
        };
    }
    NormalizedName {
        raw: name.to_owned(),
        head: tokens.first().cloned(),
        tail: tokens.last().cloned(),
        initials: tokens
            .iter()
            .filter_map(|token| token.chars().next())
            .collect(),
        is_acronym: is_acronym(name),
        entropy: shannon_entropy(&key),
        key,
        tokens,
    }
}

// =============================================================================
// Similarity primitives
// =============================================================================

/// `max(WRatio, token_sort_ratio)` in `[0, 1]`; 0 when either side is empty.
pub fn fuzzy_similarity(left: &str, right: &str) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    wratio(left, right).max(token_sort_ratio(left, right))
}

/// Token-set similarity of two lowercased context windows, or `None` when
/// either is missing (the caller then renormalizes the other weights).
pub fn context_similarity(left: Option<&str>, right: Option<&str>) -> Option<f64> {
    match (left, right) {
        (Some(left), Some(right)) if !left.is_empty() && !right.is_empty() => {
            Some(token_set_ratio(&left.to_lowercase(), &right.to_lowercase()))
        }
        _ => None,
    }
}

/// Cosine similarity clamped to `[0, 1]`, or `None` when either vector is
/// missing, empty, of a different length or has no norm.
pub fn cosine_similarity(left: Option<&[f64]>, right: Option<&[f64]>) -> Option<f64> {
    let (left, right) = (left?, right?);
    if left.is_empty() || right.is_empty() || left.len() != right.len() {
        return None;
    }
    let dot: f64 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    let norm_left = left.iter().map(|x| x * x).sum::<f64>().sqrt();
    let norm_right = right.iter().map(|x| x * x).sum::<f64>().sqrt();
    if norm_left == 0.0 || norm_right == 0.0 {
        return None;
    }
    Some((dot / (norm_left * norm_right)).clamp(0.0, 1.0))
}

fn is_token_prefix(left: &NormalizedName, right: &NormalizedName) -> bool {
    if left.tokens.is_empty() || right.tokens.is_empty() || left.key == right.key {
        return false;
    }
    let (short, long) = if left.tokens.len() <= right.tokens.len() {
        (left, right)
    } else {
        (right, left)
    };
    long.tokens.starts_with(&short.tokens)
}

fn is_token_superstring(left: &NormalizedName, right: &NormalizedName) -> bool {
    if left.tokens.is_empty() || right.tokens.is_empty() || left.key == right.key {
        return false;
    }
    let (short, long) = if left.tokens.len() <= right.tokens.len() {
        (left, right)
    } else {
        (right, left)
    };
    long.tokens
        .windows(short.tokens.len())
        .any(|window| window == short.tokens.as_slice())
}

fn is_acronym_expansion(left: &NormalizedName, right: &NormalizedName) -> bool {
    [(left, right), (right, left)]
        .into_iter()
        .any(|(acronym, expansion)| {
            if !acronym.is_acronym || expansion.tokens.len() < 2 {
                return false;
            }
            let letters: String = acronym.key.chars().filter(|ch| *ch != ' ').collect();
            !letters.is_empty() && letters == expansion.initials
        })
}

// =============================================================================
// Results, port and inputs
// =============================================================================

/// What the resolver decided about one mention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolutionAction {
    /// No match: store a new node.
    Created,
    /// Store nothing new; link (and alias) onto the matched entity.
    Merged,
    /// Store a new node plus a pending `SAME_AS` to the matched entity.
    Review,
}

impl ResolutionAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Merged => "merged",
            Self::Review => "review",
        }
    }
}

/// Upstream `EntityResolution`.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityResolution {
    pub action: ResolutionAction,
    /// Stored node the mention resolved onto, when already known.
    pub entity_id: Option<Uuid>,
    /// The matched name for `Merged`, the mention's own name otherwise.
    pub canonical_name: String,
    /// Best score observed, capped at 1.0 (0.0 when nothing was proposed).
    pub score: f64,
    /// `exact`, `alias`, `acronym`, `prefix`, `fuzzy`, `embedding` or `both`.
    pub match_type: Option<String>,
    /// Matched stored entity; `None` for an intra-episode match.
    pub matched_entity_id: Option<Uuid>,
    /// Matched entity name, stored or intra-episode. For an intra-episode
    /// match this is the name the caller looks its fresh node up by.
    pub matched_entity_name: Option<String>,
}

impl EntityResolution {
    fn created(name: &str, score: f64) -> Self {
        Self {
            action: ResolutionAction::Created,
            entity_id: None,
            canonical_name: name.to_owned(),
            score,
            match_type: None,
            matched_entity_id: None,
            matched_entity_name: None,
        }
    }
}

/// One stored entity a mention could resolve onto, as the port returns it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Candidate {
    pub id: Option<Uuid>,
    pub name: String,
    pub canonical_name: Option<String>,
    pub entity_type: String,
    pub subtype: Option<String>,
    pub aliases: Vec<String>,
    pub embedding: Option<Vec<f64>>,
    /// Similarity reported by the vector index (vector bucket only).
    pub vector_score: Option<f64>,
    /// Stored context window (`metadata.context`), else the description.
    pub context: Option<String>,
}

impl Candidate {
    pub fn new(id: Option<Uuid>, name: &str, entity_type: &str) -> Self {
        Self {
            id,
            name: name.to_owned(),
            entity_type: entity_type.to_owned(),
            ..Self::default()
        }
    }
}

/// The namespace a blocking query must stay inside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateScope {
    /// Always enforced: another owner's entity is never a candidate.
    pub owner_scope: OwnerScope,
    /// With `scope = "user"`, restricts candidates to this user's
    /// conversations. The resolver clears it under global scope.
    pub user_identifier: Option<String>,
}

impl CandidateScope {
    pub const fn new(owner_scope: OwnerScope, user_identifier: Option<String>) -> Self {
        Self {
            owner_scope,
            user_identifier,
        }
    }
}

/// Graph blocking for [`OntologyResolver`]. Every bucket is type-constrained
/// and must stay within `scope`; entities merged away are excluded.
#[async_trait]
pub trait ResolutionCandidates: Send + Sync {
    /// Entities whose stored surface keys contain any of `keys`.
    async fn exact(
        &self,
        keys: &[String],
        entity_type: &str,
        limit: i64,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>>;

    /// Entities whose name key starts with `head` or ends with `tail`, at
    /// most [`PREFIX_BUCKET_LIMIT`] + 1 rows.
    async fn token_prefix(
        &self,
        head: Option<&str>,
        tail: Option<&str>,
        entity_type: &str,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>>;

    /// Nearest neighbours of `embedding` in the entity vector index, with
    /// `Candidate::vector_score` set.
    async fn vector(
        &self,
        embedding: &[f64],
        entity_type: &str,
        limit: i64,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>>;
}

/// One extracted mention to resolve.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResolutionMention {
    pub name: String,
    pub entity_type: String,
    pub subtype: Option<String>,
    /// Text around the mention, compared against candidate context.
    pub context: Option<String>,
}

impl ResolutionMention {
    pub fn new(name: &str, entity_type: &str) -> Self {
        Self {
            name: name.to_owned(),
            entity_type: entity_type.to_owned(),
            ..Self::default()
        }
    }
}

/// Optional inputs of [`OntologyResolver::resolve_one`].
#[derive(Debug, Clone, PartialEq)]
pub struct ResolveOneOptions {
    pub subtype: Option<String>,
    /// Precomputed embedding of the name.
    pub embedding: Option<Vec<f64>>,
    /// Context window, used as given (not trimmed).
    pub context: Option<String>,
    /// Embed the name when no embedding is given.
    pub embed: bool,
}

impl Default for ResolveOneOptions {
    fn default() -> Self {
        Self {
            subtype: None,
            embedding: None,
            context: None,
            embed: true,
        }
    }
}

// =============================================================================
// Internal records
// =============================================================================

/// Index of one declared alias group.
type GroupId = usize;

struct Mention {
    index: usize,
    name: String,
    entity_type: String,
    subtype: Option<String>,
    context: Option<String>,
    normalized: NormalizedName,
    embedding: Option<Vec<f64>>,
    keys: BTreeSet<String>,
    /// Declared alias groups this mention unambiguously belongs to.
    alias_groups: BTreeSet<GroupId>,
}

struct ScoredCandidate {
    id: Option<Uuid>,
    name: String,
    canonical_name: Option<String>,
    aliases: Vec<String>,
    embedding: Option<Vec<f64>>,
    vector_score: Option<f64>,
    context: Option<String>,
    normalized: NormalizedName,
    /// An earlier mention of the same episode: its context window is the
    /// same text, so it is not independent evidence.
    same_source: bool,
}

impl ScoredCandidate {
    fn from_port(candidate: Candidate, entity_type: &str) -> Self {
        let normalized = normalize_name(&candidate.name, Some(entity_type));
        Self {
            id: candidate.id,
            name: candidate.name,
            canonical_name: candidate.canonical_name,
            aliases: candidate.aliases,
            embedding: candidate.embedding,
            vector_score: candidate.vector_score,
            context: candidate.context,
            normalized,
            same_source: false,
        }
    }

    fn from_name(name: &str, entity_type: &str) -> Self {
        Self::from_port(Candidate::new(None, name, entity_type), entity_type)
    }

    fn from_mention(mention: &Mention) -> Self {
        Self {
            id: None,
            name: mention.name.clone(),
            canonical_name: None,
            aliases: Vec::new(),
            embedding: mention.embedding.clone(),
            vector_score: None,
            context: mention.context.clone(),
            normalized: mention.normalized.clone(),
            same_source: true,
        }
    }

    fn dedup_key(&self) -> String {
        self.id.map_or_else(
            || format!("name:{}", self.name.to_lowercase()),
            |id| id.to_string(),
        )
    }

    fn surface_forms(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.name)
            .chain(self.canonical_name.iter().filter(|name| !name.is_empty()))
            .chain(self.aliases.iter())
    }
}

/// Declared alias groups, indexed by every lookup key of every member.
#[derive(Default)]
struct AliasIndex {
    groups: Vec<BTreeSet<String>>,
    by_key: HashMap<String, BTreeSet<GroupId>>,
}

impl AliasIndex {
    fn build(ontology: Option<&dyn OntologyView>) -> Self {
        let mut index = Self::default();
        let Some(ontology) = ontology else {
            return index;
        };
        for entity_type in ontology.entity_types() {
            for (canonical, surfaces) in &entity_type.aliases {
                let members: Vec<&str> = std::iter::once(canonical.as_str())
                    .chain(surfaces.iter().map(String::as_str))
                    .filter(|member| !member.trim().is_empty())
                    .collect();
                let group: BTreeSet<String> = members
                    .iter()
                    .map(|member| member.trim().to_lowercase())
                    .collect();
                if group.len() < 2 {
                    continue;
                }
                let id = index.intern(group);
                for member in members {
                    for lookup in [
                        member.trim().to_lowercase(),
                        normalize_name(member, None).key,
                        normalize_name(member, Some(&entity_type.pole_type)).key,
                    ] {
                        index.by_key.entry(lookup).or_default().insert(id);
                    }
                }
            }
        }
        index
    }

    fn intern(&mut self, group: BTreeSet<String>) -> GroupId {
        if let Some(id) = self.groups.iter().position(|known| *known == group) {
            return id;
        }
        self.groups.push(group);
        self.groups.len() - 1
    }

    fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}

// =============================================================================
// Resolver
// =============================================================================

/// Type-constrained resolver: blocks through [`ResolutionCandidates`] and
/// scores in process.
pub struct OntologyResolver {
    candidates: Arc<dyn ResolutionCandidates>,
    ontology: Option<Arc<dyn OntologyView>>,
    embedder: Option<Arc<dyn Embedder>>,
    config: ResolutionConfig,
    alias_index: AliasIndex,
}

impl OntologyResolver {
    /// `ontology` supplies the alias gazetteer and per-type thresholds;
    /// `embedder` enables the embedding component and vector blocking.
    pub fn new(
        candidates: Arc<dyn ResolutionCandidates>,
        ontology: Option<Arc<dyn OntologyView>>,
        embedder: Option<Arc<dyn Embedder>>,
        config: ResolutionConfig,
    ) -> Self {
        let alias_index = AliasIndex::build(ontology.as_deref());
        Self {
            candidates,
            ontology,
            embedder,
            config,
            alias_index,
        }
    }

    pub const fn config(&self) -> &ResolutionConfig {
        &self.config
    }

    /// The ontology supplying aliases and per-type thresholds, if any.
    pub fn ontology(&self) -> Option<&Arc<dyn OntologyView>> {
        self.ontology.as_ref()
    }

    /// `(auto_merge, review)` thresholds for a type, with the ontology's
    /// per-type overrides applied.
    pub fn thresholds(&self, entity_type: &str, subtype: Option<&str>) -> (f64, f64) {
        let mut auto = self.config.auto_merge_threshold;
        let mut review = self.config.review_threshold;
        if let Some(declared) = self.ontology.as_ref().and_then(|ontology| {
            ontology
                .label_for(entity_type, subtype)
                .and_then(|label| ontology.entity_type(&label))
        }) {
            if let Some(threshold) = declared.resolution_threshold {
                auto = threshold;
            }
            if let Some(threshold) = declared.review_threshold {
                review = threshold;
            }
        }
        (auto, review)
    }

    /// Score one mention against one candidate, as the resolver does in
    /// pass 1 (the mention's context is trimmed to the configured window).
    pub fn score(
        &self,
        mention: &ResolutionMention,
        candidate: &Candidate,
    ) -> (f64, Option<String>) {
        let mention = self.to_mention(0, mention);
        let candidate = ScoredCandidate::from_port(candidate.clone(), &mention.entity_type);
        self.score_pair(&mention, &candidate)
    }

    // -- public API --------------------------------------------------------

    /// Resolve every mention of one message: pass 1 against the graph,
    /// pass 2 clustering what stayed `created` among themselves.
    ///
    /// `embeddings`, when given, are the caller's vectors in input order and
    /// the embedder is not called; otherwise names are embedded in one batch.
    /// Port failures propagate so the caller can fall back to storing the
    /// mentions unresolved.
    pub async fn resolve_episode(
        &self,
        mentions: &[ResolutionMention],
        scope: &CandidateScope,
        embeddings: Option<&[Option<Vec<f64>>]>,
    ) -> MemoryResult<Vec<EntityResolution>> {
        if mentions.is_empty() {
            return Ok(Vec::new());
        }
        let mut prepared: Vec<Mention> = mentions
            .iter()
            .enumerate()
            .map(|(index, mention)| self.to_mention(index, mention))
            .collect();
        match embeddings {
            Some(vectors) => {
                if vectors.len() != prepared.len() {
                    return Err(MemoryError::invalid(
                        "resolution embeddings must match the mentions one to one",
                    ));
                }
                for (mention, vector) in prepared.iter_mut().zip(vectors) {
                    mention.embedding.clone_from(vector);
                }
            }
            None => self.attach_embeddings(&mut prepared).await,
        }

        let scope = self.blocking_scope(scope);
        let mut by_type: Vec<(String, Vec<usize>)> = Vec::new();
        for mention in &prepared {
            match by_type.iter_mut().find(|(t, _)| *t == mention.entity_type) {
                Some((_, group)) => group.push(mention.index),
                None => by_type.push((mention.entity_type.clone(), vec![mention.index])),
            }
        }
        let mut results: Vec<Option<EntityResolution>> = vec![None; prepared.len()];
        for (entity_type, group) in &by_type {
            let members: Vec<&Mention> = group.iter().map(|index| &prepared[*index]).collect();
            let pool = self
                .fetch_key_candidates(entity_type, &members, &scope)
                .await?;
            for mention in members {
                results[mention.index] = Some(self.resolve_mention(mention, &pool, &scope).await?);
            }
        }
        let mut resolved: Vec<EntityResolution> = results.into_iter().flatten().collect();
        self.cluster_unmatched(&prepared, &mut resolved);
        Ok(resolved)
    }

    /// Resolve a single name against the graph (no second pass).
    pub async fn resolve_one(
        &self,
        name: &str,
        entity_type: &str,
        options: ResolveOneOptions,
        scope: &CandidateScope,
    ) -> MemoryResult<EntityResolution> {
        let entity_type = entity_type.to_uppercase();
        let mut mention = Mention {
            index: 0,
            name: name.to_owned(),
            normalized: normalize_name(name, Some(&entity_type)),
            entity_type,
            subtype: options.subtype,
            context: options.context,
            embedding: options.embedding,
            keys: BTreeSet::new(),
            alias_groups: BTreeSet::new(),
        };
        self.prepare(&mut mention);
        if mention.embedding.is_none() && options.embed {
            self.attach_embeddings(std::slice::from_mut(&mut mention))
                .await;
        }
        let scope = self.blocking_scope(scope);
        let pool = self
            .fetch_key_candidates(&mention.entity_type, &[&mention], &scope)
            .await?;
        self.resolve_mention(&mention, &pool, &scope).await
    }

    /// Upstream `resolve`: with `existing` names, score them in memory and
    /// resolve only at or above the auto-merge line; without, resolve
    /// against the graph within `scope`.
    pub async fn resolve_in_scope(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
        scope: &CandidateScope,
    ) -> MemoryResult<ResolvedEntity> {
        if let Some(existing) = existing {
            let mention = self.to_mention(0, &ResolutionMention::new(name, entity_type));
            let candidates: Vec<ScoredCandidate> = existing
                .iter()
                .map(|candidate| ScoredCandidate::from_name(candidate, entity_type))
                .collect();
            let refs: Vec<&ScoredCandidate> = candidates.iter().collect();
            let (auto, _) = self.thresholds(&mention.entity_type, None);
            return Ok(match self.best_of(&mention, &refs) {
                Some((index, score, match_type)) if score >= auto => ResolvedEntity {
                    match_type,
                    ..ResolvedEntity::matched(
                        name,
                        &candidates[index].name,
                        entity_type,
                        score.min(1.0),
                        "none",
                    )
                },
                _ => ResolvedEntity::unresolved(name, entity_type, "none"),
            });
        }
        let resolution = self
            .resolve_one(name, entity_type, ResolveOneOptions::default(), scope)
            .await?;
        let match_type = resolution.match_type.as_deref().unwrap_or("none");
        Ok(if resolution.action == ResolutionAction::Merged {
            ResolvedEntity::matched(
                name,
                &resolution.canonical_name,
                entity_type,
                resolution.score.min(1.0),
                match_type,
            )
        } else {
            ResolvedEntity::unresolved(name, entity_type, match_type)
        })
    }

    /// Score `candidates` in memory; matches at or above the review line,
    /// best first.
    pub fn find_matches_in_memory(
        &self,
        name: &str,
        entity_type: &str,
        candidates: &[String],
    ) -> Vec<ResolutionMatch> {
        let mention = self.to_mention(0, &ResolutionMention::new(name, entity_type));
        let (_, review) = self.thresholds(&mention.entity_type, None);
        let mut matches: Vec<ResolutionMatch> = candidates
            .iter()
            .filter_map(|candidate| {
                let scored = ScoredCandidate::from_name(candidate, entity_type);
                let (score, match_type) = self.score_pair(&mention, &scored);
                (score >= review).then(|| ResolutionMatch {
                    entity1_name: name.to_owned(),
                    entity2_name: candidate.clone(),
                    similarity_score: score.min(1.0),
                    match_type: match_type.unwrap_or_else(|| "fuzzy".to_owned()),
                })
            })
            .collect();
        matches.sort_by(|a, b| b.similarity_score.total_cmp(&a.similarity_score));
        matches
    }

    // -- mention preparation ----------------------------------------------

    /// The port scope: the owner scope always, the user only under
    /// `scope = "user"`.
    fn blocking_scope(&self, scope: &CandidateScope) -> CandidateScope {
        CandidateScope {
            owner_scope: scope.owner_scope.clone(),
            user_identifier: match self.config.scope {
                ResolutionScope::User => scope.user_identifier.clone(),
                ResolutionScope::Global => None,
            },
        }
    }

    fn to_mention(&self, index: usize, mention: &ResolutionMention) -> Mention {
        let entity_type = mention.entity_type.to_uppercase();
        let mut prepared = Mention {
            index,
            name: mention.name.clone(),
            normalized: normalize_name(&mention.name, Some(&entity_type)),
            entity_type,
            subtype: mention.subtype.clone(),
            context: self.trim_context(mention.context.as_deref()),
            embedding: None,
            keys: BTreeSet::new(),
            alias_groups: BTreeSet::new(),
        };
        self.prepare(&mut prepared);
        prepared
    }

    /// Alias groups and blocking keys: the normalized key, the raw form with
    /// and without trailing punctuation, the type-agnostic key, and every
    /// member of a matched alias group.
    fn prepare(&self, mention: &mut Mention) {
        let raw = mention.name.trim();
        let lookups = [
            mention.normalized.key.clone(),
            raw.to_lowercase(),
            raw.trim_end_matches(TRAILING_PUNCTUATION).to_lowercase(),
            normalize_name(&mention.name, None).key,
        ];
        mention.alias_groups = self.alias_groups(lookups.iter().map(String::as_str));
        let mut keys: BTreeSet<String> =
            lookups.into_iter().filter(|key| !key.is_empty()).collect();
        for group in &mention.alias_groups {
            keys.extend(self.alias_index.groups[*group].iter().cloned());
        }
        keys.retain(|key| !key.is_empty());
        mention.keys = keys;
    }

    /// Groups the lookups identify unambiguously: a key naming more than one
    /// group proves nothing and is dropped.
    fn alias_groups<'a>(&self, lookups: impl Iterator<Item = &'a str>) -> BTreeSet<GroupId> {
        let mut groups = BTreeSet::new();
        if !self.config.use_alias_gazetteer || self.alias_index.is_empty() {
            return groups;
        }
        for key in lookups {
            if let Some(hits) = self.alias_index.by_key.get(key) {
                if hits.len() == 1 {
                    groups.extend(hits.iter().copied());
                }
            }
        }
        groups
    }

    /// A centred window of `2 * context_window_chars` characters.
    fn trim_context(&self, context: Option<&str>) -> Option<String> {
        let context = context.filter(|context| !context.is_empty())?;
        let width = self.config.context_window_chars;
        if width == 0 {
            return None;
        }
        let span = width.saturating_mul(2);
        let length = context.chars().count();
        if length <= span {
            return Some(context.to_owned());
        }
        let start = (length - span) / 2;
        Some(context.chars().skip(start).take(span).collect())
    }

    /// Embed every pending mention name in one batch. A failure must not
    /// block ingest: resolution continues without vectors.
    async fn attach_embeddings(&self, mentions: &mut [Mention]) {
        let Some(embedder) = &self.embedder else {
            return;
        };
        let pending: Vec<usize> = mentions
            .iter()
            .enumerate()
            .filter(|(_, mention)| mention.embedding.is_none())
            .map(|(position, _)| position)
            .collect();
        if pending.is_empty() {
            return;
        }
        let names: Vec<String> = pending
            .iter()
            .map(|position| mentions[*position].name.clone())
            .collect();
        match embedder.embed_batch(&names).await {
            Ok(vectors) => {
                for (position, vector) in pending.into_iter().zip(vectors) {
                    mentions[position].embedding = Some(vector);
                }
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "embedding mentions for resolution failed; continuing without vectors"
                );
            }
        }
    }

    // -- blocking ----------------------------------------------------------

    async fn fetch_key_candidates(
        &self,
        entity_type: &str,
        mentions: &[&Mention],
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<ScoredCandidate>> {
        // `|` delimits stored surface keys; the write side folds it to a space.
        let keys: Vec<String> = mentions
            .iter()
            .flat_map(|mention| mention.keys.iter().map(|key| key.replace('|', " ")))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if keys.is_empty() {
            return Ok(Vec::new());
        }
        let per_mention = i64::try_from(self.config.candidate_limit).unwrap_or(i64::MAX);
        let mention_count = i64::try_from(mentions.len().max(1)).unwrap_or(i64::MAX);
        let limit = MAX_EPISODE_CANDIDATES.min(per_mention.saturating_mul(mention_count));
        Ok(self
            .candidates
            .exact(&keys, entity_type, limit, scope)
            .await?
            .into_iter()
            .map(|candidate| ScoredCandidate::from_port(candidate, entity_type))
            .collect())
    }

    async fn fetch_prefix_candidates(
        &self,
        mention: &Mention,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<ScoredCandidate>> {
        let head = mention.normalized.head.as_deref();
        let tail = mention.normalized.tail.as_deref();
        if head.is_none() && tail.is_none() {
            return Ok(Vec::new());
        }
        let rows = self
            .candidates
            .token_prefix(head, tail, &mention.entity_type, scope)
            .await?;
        if rows.len() > PREFIX_BUCKET_LIMIT {
            tracing::debug!(
                candidates = rows.len(),
                "skipping oversized token-prefix bucket"
            );
            return Ok(Vec::new());
        }
        Ok(rows
            .into_iter()
            .map(|candidate| ScoredCandidate::from_port(candidate, &mention.entity_type))
            .collect())
    }

    async fn fetch_embedding_candidates(
        &self,
        mention: &Mention,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<ScoredCandidate>> {
        let Some(embedding) = mention
            .embedding
            .as_deref()
            .filter(|_| self.config.use_embedding_blocking)
        else {
            return Ok(Vec::new());
        };
        let limit = i64::try_from(self.config.candidate_limit).unwrap_or(i64::MAX);
        Ok(self
            .candidates
            .vector(embedding, &mention.entity_type, limit, scope)
            .await?
            .into_iter()
            .map(|candidate| ScoredCandidate::from_port(candidate, &mention.entity_type))
            .collect())
    }

    // -- scoring -----------------------------------------------------------

    fn score_pair(&self, mention: &Mention, candidate: &ScoredCandidate) -> (f64, Option<String>) {
        let normalized = &candidate.normalized;

        // 1. Exact normalized match.
        if !normalized.key.is_empty() && normalized.key == mention.normalized.key {
            return (EXACT_SCORE, Some("exact".to_owned()));
        }

        // 2. Declared alias gazetteer: both sides in the same group.
        if !mention.alias_groups.is_empty() {
            let forms: BTreeSet<String> = candidate
                .surface_forms()
                .map(|form| form.trim().to_lowercase())
                .chain(std::iter::once(normalized.key.clone()))
                .collect();
            let candidate_groups = self.alias_groups(forms.iter().map(String::as_str));
            if !mention.alias_groups.is_disjoint(&candidate_groups) {
                return (ALIAS_SCORE, Some("alias".to_owned()));
            }
        }

        // 3. Acronym expansion, organizations only.
        if ORG_TYPES.contains(&mention.entity_type.as_str())
            && is_acronym_expansion(&mention.normalized, normalized)
        {
            return (ACRONYM_SCORE, Some("acronym".to_owned()));
        }

        // 4. Weighted blend, renormalized over the available components.
        let fuzzy = fuzzy_similarity(&mention.normalized.key, &normalized.key);
        let embed = cosine_similarity(mention.embedding.as_deref(), candidate.embedding.as_deref())
            .or(candidate.vector_score);
        let context = Self::context_component(mention, candidate);
        let mut weighted = WEIGHT_FUZZY * fuzzy;
        let mut total_weight = WEIGHT_FUZZY;
        for (value, weight) in [(embed, WEIGHT_EMBED), (context, WEIGHT_CONTEXT)] {
            if let Some(value) = value {
                weighted += weight * value;
                total_weight += weight;
            }
        }
        let base = weighted / total_weight;

        // 5. Whole-token prefix rule: replaces the blend.
        let rule = Self::prefix_rule(mention, normalized, context);
        let mut score = if rule > 0.0 { rule } else { base };
        let match_type = if rule > 0.0 {
            "prefix"
        } else if embed.is_some() {
            "both"
        } else {
            "fuzzy"
        };

        // 6. Low-entropy penalty over the lower entropy of the pair.
        let pair_entropy = mention.normalized.entropy.min(normalized.entropy);
        if rule <= 0.0 && pair_entropy < LOW_ENTROPY_BITS {
            score = (score - LOW_ENTROPY_PENALTY).max(0.0);
        }

        // 7. Containment alone never clears the review line.
        if rule <= 0.0
            && embed.is_none()
            && context.is_none()
            && is_token_superstring(&mention.normalized, normalized)
        {
            let (_, review) = self.thresholds(&mention.entity_type, mention.subtype.as_deref());
            score = score.min(review);
        }

        (score, Some(match_type.to_owned()))
    }

    /// Context similarity, or `None` when it is not independent evidence (an
    /// episode sibling, or one context containing the other).
    fn context_component(mention: &Mention, candidate: &ScoredCandidate) -> Option<f64> {
        if candidate.same_source {
            return None;
        }
        let left = mention.context.as_deref().filter(|c| !c.is_empty())?;
        let right = candidate.context.as_deref().filter(|c| !c.is_empty())?;
        let flatten = |text: &str| {
            text.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        let (left_flat, right_flat) = (flatten(left), flatten(right));
        if left_flat.contains(&right_flat) || right_flat.contains(&left_flat) {
            return None;
        }
        context_similarity(Some(left), Some(right))
    }

    fn prefix_rule(mention: &Mention, candidate: &NormalizedName, context: Option<f64>) -> f64 {
        if !is_token_prefix(&mention.normalized, candidate) {
            return 0.0;
        }
        if context.unwrap_or(0.0) >= PREFIX_CORROBORATION_MIN {
            PREFIX_RULE_CORROBORATED
        } else {
            PREFIX_RULE_BARE
        }
    }

    // -- bands -------------------------------------------------------------

    async fn resolve_mention(
        &self,
        mention: &Mention,
        pool: &[ScoredCandidate],
        scope: &CandidateScope,
    ) -> MemoryResult<EntityResolution> {
        let wider: Vec<ScoredCandidate>;
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut ordered: Vec<&ScoredCandidate> = Vec::new();
        for candidate in pool {
            if seen.insert(candidate.dedup_key()) {
                ordered.push(candidate);
            }
        }
        let mut best = self.best_of(mention, &ordered);
        if best
            .as_ref()
            .is_none_or(|(_, score, _)| *score < EXACT_SCORE)
        {
            let mut fetched = self.fetch_prefix_candidates(mention, scope).await?;
            fetched.extend(self.fetch_embedding_candidates(mention, scope).await?);
            wider = fetched;
            for candidate in &wider {
                if seen.insert(candidate.dedup_key()) {
                    ordered.push(candidate);
                }
            }
            best = self.best_of(mention, &ordered);
        }
        let (auto, review) = self.thresholds(&mention.entity_type, mention.subtype.as_deref());
        let Some((index, score, match_type)) = best else {
            return Ok(EntityResolution::created(&mention.name, 0.0));
        };
        let candidate = ordered[index];
        Ok(if score >= auto {
            EntityResolution {
                action: ResolutionAction::Merged,
                entity_id: candidate.id,
                canonical_name: candidate.name.clone(),
                score: score.min(1.0),
                match_type,
                matched_entity_id: candidate.id,
                matched_entity_name: Some(candidate.name.clone()),
            }
        } else if score >= review {
            EntityResolution {
                action: ResolutionAction::Review,
                entity_id: None,
                canonical_name: mention.name.clone(),
                score: score.min(1.0),
                match_type,
                matched_entity_id: candidate.id,
                matched_entity_name: Some(candidate.name.clone()),
            }
        } else {
            EntityResolution::created(&mention.name, score.min(1.0))
        })
    }

    /// Highest-scoring candidate; the first seen wins ties.
    fn best_of(
        &self,
        mention: &Mention,
        candidates: &[&ScoredCandidate],
    ) -> Option<(usize, f64, Option<String>)> {
        let mut best: Option<(usize, f64, Option<String>)> = None;
        for (index, candidate) in candidates.iter().enumerate() {
            let (score, match_type) = self.score_pair(mention, candidate);
            if best.as_ref().is_none_or(|(_, top, _)| score > *top) {
                best = Some((index, score, match_type));
            }
        }
        best
    }

    // -- second pass -------------------------------------------------------

    /// Cluster the mentions that matched nothing stored among themselves.
    /// Merges target the mention seen first, whose node becomes the anchor;
    /// `created` and `review` mentions become anchors, merged ones do not.
    fn cluster_unmatched(&self, mentions: &[Mention], results: &mut [EntityResolution]) {
        let mut anchors: HashMap<&str, Vec<&Mention>> = HashMap::new();
        for mention in mentions {
            let action = results[mention.index].action;
            if action == ResolutionAction::Merged {
                continue;
            }
            if action == ResolutionAction::Created {
                let bucket = anchors.get(mention.entity_type.as_str());
                let mut best: Option<(&Mention, f64, Option<String>)> = None;
                for anchor in bucket.into_iter().flatten() {
                    let (score, match_type) =
                        self.score_pair(mention, &ScoredCandidate::from_mention(anchor));
                    if best.as_ref().is_none_or(|(_, top, _)| score > *top) {
                        best = Some((anchor, score, match_type));
                    }
                }
                if let Some((anchor, score, match_type)) = best {
                    let (auto, review) =
                        self.thresholds(&mention.entity_type, mention.subtype.as_deref());
                    if score >= auto {
                        results[mention.index] = EntityResolution {
                            action: ResolutionAction::Merged,
                            entity_id: None,
                            canonical_name: anchor.name.clone(),
                            score: score.min(1.0),
                            match_type,
                            matched_entity_id: None,
                            matched_entity_name: Some(anchor.name.clone()),
                        };
                        continue;
                    }
                    if score >= review {
                        results[mention.index] = EntityResolution {
                            action: ResolutionAction::Review,
                            entity_id: None,
                            canonical_name: mention.name.clone(),
                            score: score.min(1.0),
                            match_type,
                            matched_entity_id: None,
                            matched_entity_name: Some(anchor.name.clone()),
                        };
                    }
                }
            }
            anchors
                .entry(mention.entity_type.as_str())
                .or_default()
                .push(mention);
        }
    }
}

/// The protocol surface. Graph lookups (`existing = None`) run in the
/// unowned namespace; owner-scoped callers use
/// [`OntologyResolver::resolve_in_scope`].
#[async_trait]
impl EntityResolver for OntologyResolver {
    async fn resolve(
        &self,
        name: &str,
        entity_type: &str,
        existing: Option<&[String]>,
    ) -> MemoryResult<ResolvedEntity> {
        let scope = CandidateScope::new(OwnerScope::unowned(), None);
        self.resolve_in_scope(name, entity_type, existing, &scope)
            .await
    }

    async fn find_matches(
        &self,
        name: &str,
        entity_type: &str,
        candidates: &[String],
    ) -> MemoryResult<Vec<ResolutionMatch>> {
        Ok(self.find_matches_in_memory(name, entity_type, candidates))
    }
}
