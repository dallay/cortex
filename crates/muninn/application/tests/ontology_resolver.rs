//! Ontology-aware resolver (agent-memory 0.9.0 `resolution/ontology.py`).
//!
//! Ported from upstream `tests/unit/test_ontology_resolver.py`. The graph is a
//! recording fake of the `ResolutionCandidates` port, so every assertion is
//! about the buckets the resolver asks for and the bands it lands in.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muninn_application::ontology_resolver::{
    context_similarity, cosine_similarity, fuzzy_similarity, normalize_name, Candidate,
    CandidateScope, EntityResolution, OntologyResolver, ResolutionAction, ResolutionCandidates,
    ResolutionMention, ResolveOneOptions, LOW_ENTROPY_PENALTY, PREFIX_RULE_BARE,
    PREFIX_RULE_CORROBORATED,
};
use muninn_application::resolvers::EntityResolver;
use muninn_core::config::{ResolutionConfig, ResolutionScope};
use muninn_core::ontology::{OntologyEntityType, OntologyView};
use muninn_core::ports::{Embedder, OwnerScope};
use muninn_core::{MemoryError, MemoryResult};
use uuid::Uuid;

const EPSILON: f64 = 1e-9;

// =============================================================================
// Fakes
// =============================================================================

#[derive(Debug, Clone, PartialEq)]
enum Call {
    Exact {
        keys: Vec<String>,
        entity_type: String,
        limit: i64,
        scope: CandidateScope,
    },
    Prefix {
        head: Option<String>,
        tail: Option<String>,
        entity_type: String,
        scope: CandidateScope,
    },
    Vector {
        entity_type: String,
        limit: i64,
        scope: CandidateScope,
    },
}

/// Replays canned rows per bucket, filtered by owner scope like the adapter.
#[derive(Default)]
struct FakeCandidates {
    exact: Vec<(OwnerScope, Candidate)>,
    prefix: Vec<(OwnerScope, Candidate)>,
    vector: Vec<(OwnerScope, Candidate)>,
    calls: Mutex<Vec<Call>>,
}

impl FakeCandidates {
    fn with_exact(rows: Vec<Candidate>) -> Self {
        Self {
            exact: unowned(rows),
            ..Self::default()
        }
    }

    fn with_prefix(rows: Vec<Candidate>) -> Self {
        Self {
            prefix: unowned(rows),
            ..Self::default()
        }
    }

    fn with_vector(rows: Vec<Candidate>) -> Self {
        Self {
            vector: unowned(rows),
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn exact_calls(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Exact { .. }))
            .collect()
    }

    fn count(&self, kind: &str) -> usize {
        self.calls()
            .iter()
            .filter(|call| match call {
                Call::Exact { .. } => kind == "exact",
                Call::Prefix { .. } => kind == "prefix",
                Call::Vector { .. } => kind == "vector",
            })
            .count()
    }

    fn first_keys(&self) -> Vec<String> {
        match self.exact_calls().first() {
            Some(Call::Exact { keys, .. }) => keys.clone(),
            _ => panic!("the exact-key blocking query must run"),
        }
    }

    fn rows(rows: &[(OwnerScope, Candidate)], scope: &CandidateScope) -> Vec<Candidate> {
        rows.iter()
            .filter(|(owner, _)| *owner == scope.owner_scope)
            .map(|(_, candidate)| candidate.clone())
            .collect()
    }
}

fn unowned(rows: Vec<Candidate>) -> Vec<(OwnerScope, Candidate)> {
    rows.into_iter()
        .map(|row| (OwnerScope::unowned(), row))
        .collect()
}

#[async_trait]
impl ResolutionCandidates for FakeCandidates {
    async fn exact(
        &self,
        keys: &[String],
        entity_type: &str,
        limit: i64,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        self.calls.lock().unwrap().push(Call::Exact {
            keys: keys.to_vec(),
            entity_type: entity_type.to_owned(),
            limit,
            scope: scope.clone(),
        });
        Ok(Self::rows(&self.exact, scope))
    }

    async fn token_prefix(
        &self,
        head: Option<&str>,
        tail: Option<&str>,
        entity_type: &str,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        self.calls.lock().unwrap().push(Call::Prefix {
            head: head.map(str::to_owned),
            tail: tail.map(str::to_owned),
            entity_type: entity_type.to_owned(),
            scope: scope.clone(),
        });
        Ok(Self::rows(&self.prefix, scope))
    }

    async fn vector(
        &self,
        _embedding: &[f64],
        entity_type: &str,
        limit: i64,
        scope: &CandidateScope,
    ) -> MemoryResult<Vec<Candidate>> {
        self.calls.lock().unwrap().push(Call::Vector {
            entity_type: entity_type.to_owned(),
            limit,
            scope: scope.clone(),
        });
        Ok(Self::rows(&self.vector, scope))
    }
}

/// Deterministic token-bag embedder (upstream `MockEmbedder`): texts sharing
/// tokens are close.
#[derive(Default)]
struct BagEmbedder {
    batch_calls: AtomicUsize,
    fail: bool,
}

const DIMENSIONS: usize = 64;

fn bag(text: &str) -> Vec<f64> {
    let mut vector = vec![0.0; DIMENSIONS];
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| word.len() >= 3)
    {
        let hash = word.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |acc, byte| {
            (acc ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        vector[usize::try_from(hash % DIMENSIONS as u64).unwrap()] += 1.0;
    }
    if vector.iter().all(|x| *x == 0.0) {
        vector[0] = 1.0;
    }
    vector
}

#[async_trait]
impl Embedder for BagEmbedder {
    fn dimensions(&self) -> usize {
        DIMENSIONS
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        Ok(bag(text))
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        self.batch_calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(MemoryError::provider("embedder down"));
        }
        Ok(texts.iter().map(|text| bag(text)).collect())
    }
}

/// One-label ontology (upstream `vendor_ontology` / `shared_surface_ontology`).
struct FakeOntology {
    types: Vec<OntologyEntityType>,
}

impl FakeOntology {
    fn vendor(resolution: Option<f64>, review: Option<f64>) -> Self {
        Self {
            types: vec![OntologyEntityType {
                label: "Vendor".to_owned(),
                pole_type: "ORGANIZATION".to_owned(),
                subtype: None,
                aliases: vec![(
                    "Acme Corporation".to_owned(),
                    vec!["ACME".to_owned(), "Acme Co.".to_owned()],
                )],
                resolution_threshold: resolution,
                review_threshold: review,
            }],
        }
    }

    fn shared_surface() -> Self {
        Self {
            types: vec![OntologyEntityType {
                label: "Label".to_owned(),
                pole_type: "ORGANIZATION".to_owned(),
                subtype: None,
                aliases: vec![
                    ("Apple Inc".to_owned(), vec!["Apple".to_owned()]),
                    ("Apple Records".to_owned(), vec!["Apple".to_owned()]),
                ],
                resolution_threshold: None,
                review_threshold: None,
            }],
        }
    }
}

impl OntologyView for FakeOntology {
    fn label_for(&self, pole_type: &str, subtype: Option<&str>) -> Option<String> {
        self.types
            .iter()
            .find(|t| t.pole_type == pole_type.to_uppercase() && t.subtype.as_deref() == subtype)
            .map(|t| t.label.clone())
    }

    fn entity_types(&self) -> Vec<OntologyEntityType> {
        self.types.clone()
    }

    fn patterns(&self) -> Vec<(String, String, String)> {
        Vec::new()
    }
}

fn row(name: &str, id: Uuid) -> Candidate {
    Candidate::new(Some(id), name, "ORGANIZATION")
}

fn with_description(mut candidate: Candidate, context: &str) -> Candidate {
    candidate.context = Some(context.to_owned());
    candidate
}

struct Builder {
    candidates: Arc<FakeCandidates>,
    ontology: Option<Arc<dyn OntologyView>>,
    embedder: Option<Arc<dyn Embedder>>,
    config: ResolutionConfig,
}

impl Builder {
    fn new(candidates: FakeCandidates) -> Self {
        Self {
            candidates: Arc::new(candidates),
            ontology: None,
            embedder: None,
            config: ResolutionConfig::default(),
        }
    }

    fn ontology(mut self, ontology: FakeOntology) -> Self {
        self.ontology = Some(Arc::new(ontology));
        self
    }

    fn embedder(mut self, embedder: Arc<dyn Embedder>) -> Self {
        self.embedder = Some(embedder);
        self
    }

    fn config(mut self, edit: impl FnOnce(&mut ResolutionConfig)) -> Self {
        edit(&mut self.config);
        self
    }

    fn build(self) -> (OntologyResolver, Arc<FakeCandidates>) {
        let resolver = OntologyResolver::new(
            self.candidates.clone(),
            self.ontology,
            self.embedder,
            self.config,
        );
        (resolver, self.candidates)
    }
}

fn unowned_scope() -> CandidateScope {
    CandidateScope::new(OwnerScope::unowned(), None)
}

async fn resolve_one(
    resolver: &OntologyResolver,
    name: &str,
    entity_type: &str,
) -> EntityResolution {
    resolver
        .resolve_one(
            name,
            entity_type,
            ResolveOneOptions::default(),
            &unowned_scope(),
        )
        .await
        .unwrap()
}

fn mention(name: &str, entity_type: &str) -> ResolutionMention {
    ResolutionMention::new(name, entity_type)
}

fn approx(left: f64, right: f64) -> bool {
    (left - right).abs() < EPSILON
}

// =============================================================================
// Normalization
// =============================================================================

#[test]
fn normalize_keys_match_upstream_vectors() {
    let cases = [
        ("Acme Corp", Some("ORGANIZATION"), "acme"),
        ("ACME Corporation", Some("ORGANIZATION"), "acme"),
        ("Acme, Inc.", Some("ORGANIZATION"), "acme"),
        (
            "Northwind Logistics Ltd",
            Some("ORGANIZATION"),
            "northwind logistics",
        ),
        ("Acme Corp", Some("PERSON"), "acme corp"),
        ("Dr. Ada Lovelace Jr.", Some("PERSON"), "ada lovelace"),
        ("Prof. Ada Lovelace III", Some("PERSON"), "ada lovelace"),
        ("The Beatles", Some("ORGANIZATION"), "beatles"),
        ("  Multiple   Spaces ", None, "multiple spaces"),
        // Spec scenario: legal suffixes and articles are removed.
        ("The Acme Corp.", Some("ORGANIZATION"), "acme"),
        // Lowercase types are uppercased before the type rules apply.
        ("Acme GmbH", Some("organization"), "acme"),
        ("AT&T Inc", Some("ORGANIZATION"), "at&t"),
    ];
    for (name, entity_type, expected) in cases {
        assert_eq!(normalize_name(name, entity_type).key, expected, "{name:?}");
    }
}

#[test]
fn a_fully_stripped_name_keeps_a_key() {
    assert_eq!(normalize_name("The", Some("ORGANIZATION")).key, "the");
    let punctuation = normalize_name("...", None);
    assert_eq!(punctuation.key, "...");
    assert_eq!(punctuation.tokens, vec!["...".to_owned()]);
    let empty = normalize_name("   ", None);
    assert_eq!(empty.key, "");
    assert!(empty.tokens.is_empty());
    assert_eq!(empty.head, None);
}

#[test]
fn tokens_head_tail_and_initials() {
    let normalized = normalize_name("Northwind Logistics Ltd", Some("ORGANIZATION"));
    assert_eq!(normalized.tokens, vec!["northwind", "logistics"]);
    assert_eq!(normalized.head.as_deref(), Some("northwind"));
    assert_eq!(normalized.tail.as_deref(), Some("logistics"));
    assert_eq!(normalized.initials, "nl");
    assert_eq!(normalized.raw, "Northwind Logistics Ltd");
}

#[test]
fn acronym_flag() {
    for (name, expected) in [
        ("IBM", true),
        ("NWL", true),
        ("N.W.L.", true),
        ("Acme", false),
        ("ACME CORP", false),
        ("IT", false),
        ("I.T.", false),
        ("ABCDEFG", false),
        ("IB3", false),
    ] {
        assert_eq!(normalize_name(name, None).is_acronym, expected, "{name:?}");
    }
}

#[test]
fn entropy_is_low_for_short_repetitive_names() {
    assert!(normalize_name("N600", None).entropy < 2.5);
    assert!(normalize_name("Northwind Logistics", None).entropy > 2.5);
    assert!(approx(normalize_name("aaaa", None).entropy, 0.0));
    assert!(approx(normalize_name("ab", None).entropy, 1.0));
}

#[test]
fn nfc_and_casefold_apply_before_matching() {
    let composed = normalize_name("José", Some("PERSON"));
    let decomposed = normalize_name("Jose\u{301}", Some("PERSON"));
    assert_eq!(composed.key, "josé");
    assert_eq!(decomposed.key, composed.key);
    assert_eq!(normalize_name("Straße", None).key, "strasse");
    assert_eq!(normalize_name("ΣΊΣΥΦΟΣ", None).key, "σίσυφοσ");
    // Vectors from upstream `normalize_name` under CPython 3.14.
    assert_eq!(
        normalize_name("Ünïcödé Größe GmbH", Some("ORG")).key,
        "ünïcödé grösse"
    );
    assert_eq!(normalize_name("İstanbul", None).key, "i stanbul");
    assert!(approx(
        normalize_name("Straße", None).entropy,
        2.128_085_278_891_394
    ));
}

// =============================================================================
// Similarity primitives
// =============================================================================

#[test]
fn fuzzy_similarity_is_word_order_insensitive_and_rates_containment_high() {
    assert!(approx(
        fuzzy_similarity("ada lovelace", "lovelace ada"),
        1.0
    ));
    assert!(fuzzy_similarity("northwind", "northwind logistics") >= 0.85);
    assert!(approx(fuzzy_similarity("apple", "apple bank"), 0.9));
    assert_eq!(fuzzy_similarity("", "acme"), 0.0);
}

#[test]
fn context_similarity_is_token_set_based() {
    let score = context_similarity(
        Some("Freight out of the Rotterdam depot is handled by Northwind."),
        Some("Northwind Logistics ships freight out of the Rotterdam depot."),
    )
    .unwrap();
    assert!(approx(score, 0.8), "{score}");
    assert_eq!(context_similarity(None, Some("x")), None);
    assert_eq!(context_similarity(Some(""), Some("x")), None);
}

#[test]
fn cosine_similarity_handles_degenerate_vectors() {
    assert_eq!(cosine_similarity(None, Some(&[1.0])), None);
    assert_eq!(cosine_similarity(Some(&[1.0, 0.0]), Some(&[1.0])), None);
    assert_eq!(
        cosine_similarity(Some(&[0.0, 0.0]), Some(&[1.0, 0.0])),
        None
    );
    assert_eq!(cosine_similarity(Some(&[]), Some(&[])), None);
    assert_eq!(
        cosine_similarity(Some(&[1.0, 0.0]), Some(&[-1.0, 0.0])),
        Some(0.0)
    );
    assert!(approx(
        cosine_similarity(Some(&[1.0, 1.0]), Some(&[2.0, 2.0])).unwrap(),
        1.0
    ));
}

// =============================================================================
// Scoring rules
// =============================================================================

#[tokio::test]
async fn exact_normalized_match_merges() {
    let id = Uuid::new_v4();
    let (resolver, _) =
        Builder::new(FakeCandidates::with_exact(vec![row("Acme Corp", id)])).build();
    let resolution = resolve_one(&resolver, "ACME Corporation", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert_eq!(resolution.match_type.as_deref(), Some("exact"));
    assert_eq!(resolution.score, 1.0);
    assert_eq!(resolution.matched_entity_id, Some(id));
    assert_eq!(resolution.entity_id, Some(id));
    assert_eq!(resolution.canonical_name, "Acme Corp");
    assert_eq!(resolution.matched_entity_name.as_deref(), Some("Acme Corp"));
}

#[tokio::test]
async fn declared_alias_merges_without_any_similarity() {
    let id = Uuid::new_v4();
    let (resolver, _) = Builder::new(FakeCandidates::with_exact(vec![row(
        "Acme Corporation",
        id,
    )]))
    .ontology(FakeOntology::vendor(None, None))
    .build();
    let resolution = resolve_one(&resolver, "Acme Co.", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert!(matches!(
        resolution.match_type.as_deref(),
        Some("alias" | "exact")
    ));
    assert_eq!(resolution.matched_entity_id, Some(id));
}

#[tokio::test]
async fn alias_rule_fires_when_keys_differ() {
    let id = Uuid::new_v4();
    let ontology = FakeOntology {
        types: vec![OntologyEntityType {
            label: "Company".to_owned(),
            pole_type: "ORGANIZATION".to_owned(),
            subtype: None,
            aliases: vec![("Big Blue".to_owned(), vec!["Armonk Giant".to_owned()])],
            resolution_threshold: None,
            review_threshold: None,
        }],
    };
    let (resolver, _) = Builder::new(FakeCandidates::with_exact(vec![row("Big Blue", id)]))
        .ontology(ontology)
        .build();
    let resolution = resolve_one(&resolver, "Armonk Giant", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert_eq!(resolution.match_type.as_deref(), Some("alias"));
    assert_eq!(resolution.score, 1.0);
}

#[tokio::test]
async fn alias_surface_forms_become_blocking_keys() {
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .ontology(FakeOntology::vendor(None, None))
        .build();
    resolve_one(&resolver, "ACME", "ORGANIZATION").await;
    let keys = fake.first_keys();
    assert!(keys.contains(&"acme corporation".to_owned()));
    assert!(keys.contains(&"acme co.".to_owned()));
}

#[tokio::test]
async fn alias_gazetteer_can_be_switched_off() {
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .ontology(FakeOntology::vendor(None, None))
        .config(|config| config.use_alias_gazetteer = false)
        .build();
    resolve_one(&resolver, "ACME", "ORGANIZATION").await;
    assert!(!fake.first_keys().contains(&"acme corporation".to_owned()));
}

#[tokio::test]
async fn a_surface_form_two_canonicals_share_merges_nothing() {
    let (resolver, _) = Builder::new(FakeCandidates::with_exact(vec![row(
        "Apple Records",
        Uuid::new_v4(),
    )]))
    .ontology(FakeOntology::shared_surface())
    .build();
    let resolution = resolve_one(&resolver, "Apple Inc", "ORGANIZATION").await;
    assert_ne!(resolution.match_type.as_deref(), Some("alias"));
    assert_ne!(resolution.action, ResolutionAction::Merged);
}

#[tokio::test]
async fn a_group_of_its_own_still_merges_at_one() {
    let id = Uuid::new_v4();
    let (resolver, _) = Builder::new(FakeCandidates::with_exact(vec![row("Apple Records", id)]))
        .ontology(FakeOntology::shared_surface())
        .build();
    let resolution = resolve_one(&resolver, "apple records", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert_eq!(resolution.matched_entity_id, Some(id));
}

#[tokio::test]
async fn acronym_merges_an_organization() {
    let id = Uuid::new_v4();
    let (resolver, fake) = Builder::new(FakeCandidates::with_vector(vec![row(
        "International Business Machines",
        id,
    )]))
    .embedder(Arc::new(BagEmbedder::default()))
    .build();
    let resolution = resolve_one(&resolver, "IBM", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert_eq!(resolution.match_type.as_deref(), Some("acronym"));
    assert!(approx(resolution.score, 0.97));
    assert_eq!(resolution.matched_entity_id, Some(id));
    assert_eq!(fake.count("vector"), 1);
}

#[tokio::test]
async fn bare_prefix_lands_in_the_review_band() {
    let id = Uuid::new_v4();
    let (resolver, _) =
        Builder::new(FakeCandidates::with_prefix(vec![row("Apple Bank", id)])).build();
    let resolution = resolve_one(&resolver, "Apple", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Review);
    assert_eq!(resolution.match_type.as_deref(), Some("prefix"));
    assert!(approx(resolution.score, PREFIX_RULE_BARE));
    assert_eq!(resolution.matched_entity_id, Some(id));
    assert_eq!(resolution.entity_id, None);
    assert_eq!(resolution.canonical_name, "Apple");
}

#[tokio::test]
async fn name_embeddings_do_not_corroborate_a_prefix() {
    let mut candidate = row("Northwind Logistics", Uuid::new_v4());
    candidate.embedding = Some(bag("Northwind Logistics"));
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![candidate]))
        .embedder(Arc::new(BagEmbedder::default()))
        .build();
    let resolution = resolve_one(&resolver, "Northwind", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Review);
    assert_eq!(resolution.match_type.as_deref(), Some("prefix"));
    assert!(approx(resolution.score, PREFIX_RULE_BARE));
}

#[tokio::test]
async fn a_bare_prefix_never_merges_whatever_the_type() {
    for (name, stored, entity_type) in [
        ("Kansas", "Kansas City", "LOCATION"),
        ("Kansas City", "Kansas", "LOCATION"),
        ("Paris", "Paris Hilton", "PERSON"),
        ("Paris Hilton", "Paris", "PERSON"),
        ("Ford", "Ford Explorer", "OBJECT"),
        ("Ada", "Ada Lovelace", "PERSON"),
        ("New York", "New York University", "LOCATION"),
        ("Apple", "Apple Bank", "ORGANIZATION"),
    ] {
        let id = Uuid::new_v4();
        let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![Candidate::new(
            Some(id),
            stored,
            entity_type,
        )]))
        .build();
        let resolution = resolve_one(&resolver, name, entity_type).await;
        assert_eq!(
            resolution.action,
            ResolutionAction::Review,
            "{name:?} onto {stored:?}"
        );
        assert_eq!(resolution.match_type.as_deref(), Some("prefix"));
        assert!(approx(resolution.score, PREFIX_RULE_BARE));
        assert_eq!(resolution.matched_entity_id, Some(id));
        assert_eq!(resolution.canonical_name, name);
    }
}

#[test]
fn fuzzy_alone_cannot_merge_a_superstring_pair() {
    let (resolver, _) = Builder::new(FakeCandidates::default())
        .config(|config| {
            config.auto_merge_threshold = 0.80;
            config.review_threshold = 0.70;
        })
        .build();
    let (score, _) = resolver.score(
        &mention("Turner", "PERSON"),
        &Candidate::new(None, "Isabel Turner", "PERSON"),
    );
    assert!(score <= 0.70, "{score}");
}

#[tokio::test]
async fn a_corroborated_prefix_still_merges_for_any_type() {
    let candidate = with_description(
        Candidate::new(Some(Uuid::new_v4()), "Kansas City", "LOCATION"),
        "Kansas City hosts the barbecue festival every June.",
    );
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![candidate])).build();
    let resolution = resolver
        .resolve_one(
            "Kansas",
            "LOCATION",
            ResolveOneOptions {
                context: Some(
                    "Every June the barbecue festival in Kansas draws a crowd.".to_owned(),
                ),
                ..ResolveOneOptions::default()
            },
            &unowned_scope(),
        )
        .await
        .unwrap();
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert!(approx(resolution.score, PREFIX_RULE_CORROBORATED));
}

#[tokio::test]
async fn the_acronym_rule_is_narrow() {
    for (acronym, expansion, entity_type) in [
        ("IT", "Isabel Turner", "PERSON"),
        ("IT", "Interstate Trucking", "ORGANIZATION"),
        ("ABC", "Ada Beatrice Carter", "PERSON"),
    ] {
        let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![Candidate::new(
            Some(Uuid::new_v4()),
            expansion,
            entity_type,
        )]))
        .build();
        let resolution = resolve_one(&resolver, acronym, entity_type).await;
        assert_ne!(resolution.action, ResolutionAction::Merged, "{acronym}");
        assert_ne!(resolution.match_type.as_deref(), Some("acronym"));
    }
}

#[tokio::test]
async fn a_three_letter_org_acronym_still_expands() {
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![row(
        "Northwind Wholesale Logistics",
        Uuid::new_v4(),
    )]))
    .build();
    let resolution = resolve_one(&resolver, "NWL", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert_eq!(resolution.match_type.as_deref(), Some("acronym"));
}

#[test]
fn the_low_entropy_penalty_is_order_independent() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let (long_first, _) = resolver.score(
        &mention("Dana Whitfield", "PERSON"),
        &Candidate::new(None, "Dana", "PERSON"),
    );
    let (short_first, _) = resolver.score(
        &mention("Dana", "PERSON"),
        &Candidate::new(None, "Dana Whitfield", "PERSON"),
    );
    assert!(approx(long_first, short_first));
    assert!(long_first < resolver.config().auto_merge_threshold);

    let (penalised, _) = resolver.score(
        &mention("Alexander Ross", "PERSON"),
        &Candidate::new(None, "Ada", "PERSON"),
    );
    let (reversed, _) = resolver.score(
        &mention("Ada", "PERSON"),
        &Candidate::new(None, "Alexander Ross", "PERSON"),
    );
    assert!(approx(penalised, reversed));
}

#[test]
fn low_entropy_names_are_penalised() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let (penalised, match_type) = resolver.score(
        &mention("N600", "OBJECT"),
        &Candidate::new(None, "N600X", "OBJECT"),
    );
    let (unpenalised, _) = resolver.score(
        &mention("Northwind", "OBJECT"),
        &Candidate::new(None, "NorthwindX", "OBJECT"),
    );
    assert!((penalised - (unpenalised - LOW_ENTROPY_PENALTY)).abs() <= 0.06);
    assert!(penalised < 0.85);
    assert_eq!(match_type.as_deref(), Some("fuzzy"));
}

#[test]
fn blend_match_types_follow_the_available_components() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let mut with_vector = mention("Globex", "ORGANIZATION");
    with_vector.context = None;
    let mut candidate = Candidate::new(None, "Initech", "ORGANIZATION");
    candidate.vector_score = Some(0.5);
    let (_, match_type) = resolver.score(&with_vector, &candidate);
    assert_eq!(match_type.as_deref(), Some("both"));
}

#[tokio::test]
async fn nothing_similar_creates() {
    let (resolver, _) = Builder::new(FakeCandidates::with_exact(vec![row(
        "Globex",
        Uuid::new_v4(),
    )]))
    .build();
    let resolution = resolve_one(&resolver, "Acme", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Created);
    assert_eq!(resolution.matched_entity_id, None);
    assert_eq!(resolution.canonical_name, "Acme");
    assert_eq!(resolution.match_type, None);
}

// =============================================================================
// Bands, blocking and scope
// =============================================================================

#[tokio::test]
async fn thresholds_come_from_the_config() {
    let rows = || FakeCandidates::with_prefix(vec![row("Apple Bank", Uuid::new_v4())]);
    let (lowered, _) = Builder::new(rows())
        .config(|config| {
            config.auto_merge_threshold = 0.80;
            config.review_threshold = 0.70;
        })
        .build();
    assert_eq!(
        resolve_one(&lowered, "Apple", "ORGANIZATION").await.action,
        ResolutionAction::Merged
    );
    let (raised, _) = Builder::new(rows())
        .config(|config| {
            config.auto_merge_threshold = 0.95;
            config.review_threshold = 0.90;
        })
        .build();
    let created = resolve_one(&raised, "Apple", "ORGANIZATION").await;
    assert_eq!(created.action, ResolutionAction::Created);
    assert!(approx(created.score, PREFIX_RULE_BARE));
}

#[tokio::test]
async fn per_type_overrides_win() {
    let rows = || {
        FakeCandidates::with_vector(vec![row("International Business Machines", Uuid::new_v4())])
    };
    let (strict, _) = Builder::new(rows())
        .embedder(Arc::new(BagEmbedder::default()))
        .ontology(FakeOntology::vendor(Some(0.99), Some(0.95)))
        .build();
    let resolution = resolve_one(&strict, "IBM", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Review);
    assert!(approx(resolution.score, 0.97));
    assert_eq!(strict.thresholds("ORGANIZATION", None), (0.99, 0.95));
    assert_eq!(strict.thresholds("PERSON", None), (0.90, 0.85));

    let (default_bands, _) = Builder::new(rows())
        .embedder(Arc::new(BagEmbedder::default()))
        .ontology(FakeOntology::vendor(None, None))
        .build();
    assert_eq!(
        resolve_one(&default_bands, "IBM", "ORGANIZATION")
            .await
            .action,
        ResolutionAction::Merged
    );
}

#[tokio::test]
async fn one_keys_query_per_type_per_episode() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    let mentions = [
        mention("Acme", "ORGANIZATION"),
        mention("Globex", "ORGANIZATION"),
        mention("Initech", "organization"),
        mention("Ada Lovelace", "PERSON"),
        mention("Alan Turing", "PERSON"),
    ];
    let resolutions = resolver
        .resolve_episode(&mentions, &unowned_scope(), None)
        .await
        .unwrap();
    assert_eq!(resolutions.len(), mentions.len());
    let exact = fake.exact_calls();
    assert_eq!(exact.len(), 2);
    match &exact[0] {
        Call::Exact {
            entity_type, limit, ..
        } => {
            assert_eq!(entity_type, "ORGANIZATION");
            assert_eq!(*limit, 36, "min(200, candidate_limit * mentions)");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_exact_limit_is_capped() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    let mentions: Vec<_> = (0..20)
        .map(|index| mention(&format!("Company {index}"), "ORGANIZATION"))
        .collect();
    resolver
        .resolve_episode(&mentions, &unowned_scope(), None)
        .await
        .unwrap();
    assert!(matches!(
        fake.exact_calls()[0],
        Call::Exact { limit: 200, .. }
    ));
}

#[tokio::test]
async fn a_deterministic_match_skips_the_wider_buckets() {
    let (resolver, fake) = Builder::new(FakeCandidates::with_exact(vec![row(
        "Acme",
        Uuid::new_v4(),
    )]))
    .embedder(Arc::new(BagEmbedder::default()))
    .build();
    resolve_one(&resolver, "Acme", "ORGANIZATION").await;
    assert_eq!(fake.count("prefix"), 0);
    assert_eq!(fake.count("vector"), 0);
}

#[tokio::test]
async fn oversized_prefix_buckets_are_dropped() {
    let rows = (0..61)
        .map(|index| row(&format!("Apple {index}"), Uuid::new_v4()))
        .collect();
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(rows)).build();
    let resolution = resolve_one(&resolver, "Apple", "ORGANIZATION").await;
    assert_eq!(resolution.action, ResolutionAction::Created);

    let sixty = (0..60)
        .map(|index| row(&format!("Apple {index}"), Uuid::new_v4()))
        .collect();
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(sixty)).build();
    let kept = resolve_one(&resolver, "Apple", "ORGANIZATION").await;
    assert_eq!(kept.action, ResolutionAction::Review);
}

#[tokio::test]
async fn embedding_blocking_is_optional() {
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(Arc::new(BagEmbedder::default()))
        .build();
    resolve_one(&resolver, "Acme", "ORGANIZATION").await;
    assert_eq!(fake.count("vector"), 1);
    assert!(matches!(
        fake.calls().last(),
        Some(Call::Vector { limit: 12, .. })
    ));

    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(Arc::new(BagEmbedder::default()))
        .config(|config| config.use_embedding_blocking = false)
        .build();
    resolve_one(&resolver, "Acme", "ORGANIZATION").await;
    assert_eq!(fake.count("vector"), 0);

    // No embedder, no vector: no vector bucket.
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    resolve_one(&resolver, "Acme", "ORGANIZATION").await;
    assert_eq!(fake.count("vector"), 0);
}

#[tokio::test]
async fn user_scope_passes_the_user_to_every_bucket() {
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(Arc::new(BagEmbedder::default()))
        .config(|config| config.scope = ResolutionScope::User)
        .build();
    let owner = OwnerScope::owned("tenant-b").unwrap();
    resolver
        .resolve_one(
            "Alice Chen",
            "PERSON",
            ResolveOneOptions::default(),
            &CandidateScope::new(owner.clone(), Some("alice".to_owned())),
        )
        .await
        .unwrap();
    let calls = fake.calls();
    assert_eq!(calls.len(), 3);
    for call in calls {
        let scope = match call {
            Call::Exact { scope, .. } | Call::Prefix { scope, .. } | Call::Vector { scope, .. } => {
                scope
            }
        };
        assert_eq!(scope.owner_scope, owner);
        assert_eq!(scope.user_identifier.as_deref(), Some("alice"));
    }
}

#[tokio::test]
async fn global_scope_ignores_the_user_identifier() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    let owner = OwnerScope::owned("tenant-a").unwrap();
    resolver
        .resolve_one(
            "Acme",
            "ORGANIZATION",
            ResolveOneOptions::default(),
            &CandidateScope::new(owner.clone(), Some("alice".to_owned())),
        )
        .await
        .unwrap();
    for call in fake.calls() {
        let scope = match call {
            Call::Exact { scope, .. } | Call::Prefix { scope, .. } | Call::Vector { scope, .. } => {
                scope
            }
        };
        assert_eq!(
            scope.owner_scope, owner,
            "owner scope is always passed through"
        );
        assert_eq!(scope.user_identifier, None);
    }
}

#[tokio::test]
async fn another_owners_entity_is_never_a_candidate() {
    let owner_a = OwnerScope::owned("owner-a").unwrap();
    let owner_b = OwnerScope::owned("owner-b").unwrap();
    let fake = FakeCandidates {
        exact: vec![(owner_a.clone(), row("Acme", Uuid::new_v4()))],
        ..FakeCandidates::default()
    };
    let (resolver, fake) = Builder::new(fake).build();
    let resolutions = resolver
        .resolve_episode(
            &[mention("Acme", "ORGANIZATION")],
            &CandidateScope::new(owner_b.clone(), None),
            None,
        )
        .await
        .unwrap();
    assert_eq!(resolutions[0].action, ResolutionAction::Created);
    assert!(fake.calls().iter().all(|call| match call {
        Call::Exact { scope, .. } | Call::Prefix { scope, .. } | Call::Vector { scope, .. } =>
            scope.owner_scope == owner_b,
    }));

    let same_owner = resolver
        .resolve_episode(
            &[mention("Acme", "ORGANIZATION")],
            &CandidateScope::new(owner_a, None),
            None,
        )
        .await
        .unwrap();
    assert_eq!(same_owner[0].action, ResolutionAction::Merged);
}

#[tokio::test]
async fn raw_surface_forms_reach_the_exact_key_bucket() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    resolve_one(&resolver, "Acme Corp.", "ORGANIZATION").await;
    let keys = fake.first_keys();
    for key in ["acme corp.", "acme corp", "acme"] {
        assert!(
            keys.contains(&key.to_owned()),
            "{key} missing from {keys:?}"
        );
    }
    let mut sorted = keys.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(keys, sorted, "keys are sorted and unique");
}

#[tokio::test]
async fn pipes_are_folded_out_of_the_keys() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    resolve_one(&resolver, "Foo|Bar", "OBJECT").await;
    assert!(fake.first_keys().iter().all(|key| !key.contains('|')));
}

#[tokio::test]
async fn blocking_never_crosses_types() {
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(Arc::new(BagEmbedder::default()))
        .build();
    resolve_one(&resolver, "Apple", "object").await;
    for call in fake.calls() {
        let entity_type = match call {
            Call::Exact { entity_type, .. }
            | Call::Prefix { entity_type, .. }
            | Call::Vector { entity_type, .. } => entity_type,
        };
        assert_eq!(entity_type, "OBJECT");
    }
    assert!(fake.calls().iter().any(|call| matches!(
        call,
        Call::Prefix { head: Some(head), tail: Some(tail), .. } if head == "apple" && tail == "apple"
    )));
}

#[tokio::test]
async fn port_failures_propagate() {
    struct Broken;
    #[async_trait]
    impl ResolutionCandidates for Broken {
        async fn exact(
            &self,
            _: &[String],
            _: &str,
            _: i64,
            _: &CandidateScope,
        ) -> MemoryResult<Vec<Candidate>> {
            Err(MemoryError::provider("graph down"))
        }
        async fn token_prefix(
            &self,
            _: Option<&str>,
            _: Option<&str>,
            _: &str,
            _: &CandidateScope,
        ) -> MemoryResult<Vec<Candidate>> {
            Ok(Vec::new())
        }
        async fn vector(
            &self,
            _: &[f64],
            _: &str,
            _: i64,
            _: &CandidateScope,
        ) -> MemoryResult<Vec<Candidate>> {
            Ok(Vec::new())
        }
    }
    let resolver = OntologyResolver::new(Arc::new(Broken), None, None, ResolutionConfig::default());
    assert!(resolver
        .resolve_episode(&[mention("Acme", "ORGANIZATION")], &unowned_scope(), None)
        .await
        .is_err());
}

// =============================================================================
// Two-pass episode resolution
// =============================================================================

#[tokio::test]
async fn variants_in_one_message_collapse_onto_the_first_mention() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let resolutions = resolver
        .resolve_episode(
            &[
                mention("Acme", "ORGANIZATION"),
                mention("Acme Corp", "ORGANIZATION"),
            ],
            &unowned_scope(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(resolutions[0].action, ResolutionAction::Created);
    assert_eq!(resolutions[1].action, ResolutionAction::Merged);
    assert_eq!(resolutions[1].matched_entity_id, None);
    assert_eq!(resolutions[1].entity_id, None);
    assert_eq!(resolutions[1].matched_entity_name.as_deref(), Some("Acme"));
    assert_eq!(resolutions[1].canonical_name, "Acme");
}

#[tokio::test]
async fn two_new_mentions_in_one_episode_cluster() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let resolutions = resolver
        .resolve_episode(
            &[
                mention("Northwind Logistics", "ORGANIZATION"),
                mention("Northwind", "ORGANIZATION"),
            ],
            &unowned_scope(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(resolutions[0].action, ResolutionAction::Created);
    assert!(matches!(
        resolutions[1].action,
        ResolutionAction::Merged | ResolutionAction::Review
    ));
    assert_eq!(resolutions[1].matched_entity_id, None);
    assert_eq!(
        resolutions[1].matched_entity_name.as_deref(),
        Some("Northwind Logistics")
    );
}

#[tokio::test]
async fn two_mentions_of_one_message_do_not_corroborate_each_other() {
    for (first, second, entity_type) in [
        ("Apple Bank", "Apple", "ORGANIZATION"),
        ("New York University", "New York", "LOCATION"),
    ] {
        let context =
            format!("{first} has no relationship with {second}, which is something else.");
        let (resolver, _) = Builder::new(FakeCandidates::default()).build();
        let mut a = mention(first, entity_type);
        a.context = Some(context.clone());
        let mut b = mention(second, entity_type);
        b.context = Some(context);
        let resolutions = resolver
            .resolve_episode(&[a, b], &unowned_scope(), None)
            .await
            .unwrap();
        assert_eq!(resolutions[0].action, ResolutionAction::Created);
        assert_eq!(resolutions[1].action, ResolutionAction::Review);
        assert!(approx(resolutions[1].score, PREFIX_RULE_BARE));
        assert_eq!(resolutions[1].matched_entity_name.as_deref(), Some(first));
    }
}

#[tokio::test]
async fn reviewed_mentions_anchor_later_ones_and_merged_do_not() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let resolutions = resolver
        .resolve_episode(
            &[
                mention("Apple Bank", "ORGANIZATION"),
                mention("Apple", "ORGANIZATION"),
                mention("apple", "ORGANIZATION"),
                mention("Apple", "PERSON"),
            ],
            &unowned_scope(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(resolutions[1].action, ResolutionAction::Review);
    // "apple" scores 0.88 against "Apple Bank" but 1.0 against the reviewed
    // "Apple", which anchors it.
    assert_eq!(resolutions[2].action, ResolutionAction::Merged);
    assert_eq!(resolutions[2].matched_entity_name.as_deref(), Some("Apple"));
    // Anchors never cross types.
    assert_eq!(resolutions[3].action, ResolutionAction::Created);
}

#[tokio::test]
async fn independent_context_still_corroborates() {
    let candidate = with_description(
        row("Northwind Logistics", Uuid::new_v4()),
        "Northwind Logistics ships freight out of the Rotterdam depot.",
    );
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![candidate])).build();
    let resolution = resolver
        .resolve_one(
            "Northwind",
            "ORGANIZATION",
            ResolveOneOptions {
                context: Some(
                    "Freight out of the Rotterdam depot is handled by Northwind.".to_owned(),
                ),
                ..ResolveOneOptions::default()
            },
            &unowned_scope(),
        )
        .await
        .unwrap();
    assert_eq!(resolution.action, ResolutionAction::Merged);
    assert!(approx(resolution.score, PREFIX_RULE_CORROBORATED));
}

#[tokio::test]
async fn a_quoted_context_is_not_independent_evidence() {
    let stored = "Freight out of the Rotterdam depot is handled by Northwind.";
    let candidate = with_description(row("Northwind Logistics", Uuid::new_v4()), stored);
    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![candidate])).build();
    let resolution = resolver
        .resolve_one(
            "Northwind",
            "ORGANIZATION",
            ResolveOneOptions {
                context: Some(format!("  {}  ", stored.to_uppercase())),
                ..ResolveOneOptions::default()
            },
            &unowned_scope(),
        )
        .await
        .unwrap();
    assert_eq!(resolution.action, ResolutionAction::Review);
}

#[tokio::test]
async fn episode_context_follows_the_configured_window() {
    let candidate = || {
        with_description(
            Candidate::new(Some(Uuid::new_v4()), "Kansas City", "LOCATION"),
            "Kansas City hosts the barbecue festival every June.",
        )
    };
    let mut kansas = mention("Kansas", "LOCATION");
    kansas.context = Some("Every June the barbecue festival in Kansas draws a crowd.".to_owned());

    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![candidate()])).build();
    let windowed = resolver
        .resolve_episode(std::slice::from_ref(&kansas), &unowned_scope(), None)
        .await
        .unwrap();
    assert_eq!(windowed[0].action, ResolutionAction::Merged);

    let (resolver, _) = Builder::new(FakeCandidates::with_prefix(vec![candidate()]))
        .config(|config| config.context_window_chars = 0)
        .build();
    let disabled = resolver
        .resolve_episode(&[kansas], &unowned_scope(), None)
        .await
        .unwrap();
    assert_eq!(disabled[0].action, ResolutionAction::Review);
}

#[tokio::test]
async fn a_stored_match_wins_over_an_episode_sibling() {
    let id = Uuid::new_v4();
    let (resolver, _) = Builder::new(FakeCandidates::with_exact(vec![row(
        "Acme Corporation",
        id,
    )]))
    .build();
    let resolutions = resolver
        .resolve_episode(
            &[
                mention("Acme", "ORGANIZATION"),
                mention("Acme Corp", "ORGANIZATION"),
            ],
            &unowned_scope(),
            None,
        )
        .await
        .unwrap();
    assert!(resolutions
        .iter()
        .all(|r| r.matched_entity_id == Some(id) && r.action == ResolutionAction::Merged));
}

#[tokio::test]
async fn unrelated_mentions_stay_separate() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let resolutions = resolver
        .resolve_episode(
            &[
                mention("Acme", "ORGANIZATION"),
                mention("Globex", "ORGANIZATION"),
            ],
            &unowned_scope(),
            None,
        )
        .await
        .unwrap();
    assert!(resolutions
        .iter()
        .all(|r| r.action == ResolutionAction::Created));
}

#[tokio::test]
async fn empty_episode() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    assert!(resolver
        .resolve_episode(&[], &unowned_scope(), None)
        .await
        .unwrap()
        .is_empty());
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn mentions_are_embedded_in_one_batch() {
    let embedder = Arc::new(BagEmbedder::default());
    let (resolver, _) = Builder::new(FakeCandidates::default())
        .embedder(embedder.clone())
        .build();
    resolver
        .resolve_episode(
            &[
                mention("Acme", "ORGANIZATION"),
                mention("Globex", "ORGANIZATION"),
                mention("Ada Lovelace", "PERSON"),
            ],
            &unowned_scope(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(embedder.batch_calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn caller_embeddings_skip_the_embedder() {
    let embedder = Arc::new(BagEmbedder::default());
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(embedder.clone())
        .build();
    let mentions = [
        mention("Acme", "ORGANIZATION"),
        mention("Globex", "ORGANIZATION"),
    ];
    resolver
        .resolve_episode(
            &mentions,
            &unowned_scope(),
            Some(&[Some(bag("Acme")), None]),
        )
        .await
        .unwrap();
    assert_eq!(embedder.batch_calls.load(Ordering::SeqCst), 0);
    // Only the mention with a vector reaches the vector bucket.
    assert_eq!(fake.count("vector"), 1);

    let mismatched = resolver
        .resolve_episode(&mentions, &unowned_scope(), Some(&[None]))
        .await;
    assert!(mismatched.is_err());
}

#[tokio::test]
async fn an_embedder_failure_resolves_without_vectors() {
    let embedder = Arc::new(BagEmbedder {
        fail: true,
        ..BagEmbedder::default()
    });
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(embedder)
        .build();
    let resolutions = resolver
        .resolve_episode(&[mention("Acme", "ORGANIZATION")], &unowned_scope(), None)
        .await
        .unwrap();
    assert_eq!(resolutions[0].action, ResolutionAction::Created);
    assert_eq!(fake.count("vector"), 0);
}

#[tokio::test]
async fn resolve_one_can_skip_embedding() {
    let embedder = Arc::new(BagEmbedder::default());
    let (resolver, fake) = Builder::new(FakeCandidates::default())
        .embedder(embedder.clone())
        .build();
    resolver
        .resolve_one(
            "Acme",
            "ORGANIZATION",
            ResolveOneOptions {
                embed: false,
                ..ResolveOneOptions::default()
            },
            &unowned_scope(),
        )
        .await
        .unwrap();
    assert_eq!(embedder.batch_calls.load(Ordering::SeqCst), 0);
    assert_eq!(fake.count("vector"), 0);
}

// =============================================================================
// EntityResolver protocol
// =============================================================================

#[tokio::test]
async fn existing_entities_are_scored_in_memory() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    let existing = vec!["Globex".to_owned(), "Acme Corp".to_owned()];
    let resolved = resolver
        .resolve("ACME Corporation", "ORGANIZATION", Some(&existing))
        .await
        .unwrap();
    assert_eq!(resolved.canonical_name, "Acme Corp");
    assert_eq!(resolved.match_type.as_deref(), Some("exact"));
    assert_eq!(resolved.merged_from, vec!["ACME Corporation".to_owned()]);
    assert!(
        fake.calls().is_empty(),
        "existing names must not hit the graph"
    );

    let review_only = resolver
        .resolve("Apple", "ORGANIZATION", Some(&["Apple Bank".to_owned()]))
        .await
        .unwrap();
    assert_eq!(
        review_only.canonical_name, "Apple",
        "only auto-merge scores resolve"
    );
    assert_eq!(review_only.match_type.as_deref(), Some("none"));
}

#[tokio::test]
async fn existing_entities_without_a_match() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    for existing in [vec!["Globex".to_owned()], vec![]] {
        let resolved = resolver
            .resolve("Acme", "ORGANIZATION", Some(&existing))
            .await
            .unwrap();
        assert_eq!(resolved.canonical_name, "Acme");
        assert_eq!(resolved.match_type.as_deref(), Some("none"));
        assert_eq!(resolved.confidence, 1.0);
    }
}

#[tokio::test]
async fn resolve_without_existing_entities_queries_the_graph() {
    let (resolver, fake) = Builder::new(FakeCandidates::with_exact(vec![row(
        "Acme Corp",
        Uuid::new_v4(),
    )]))
    .build();
    let resolved = resolver
        .resolve("ACME Corporation", "ORGANIZATION", None)
        .await
        .unwrap();
    assert_eq!(resolved.canonical_name, "Acme Corp");
    assert_eq!(resolved.merged_from, vec!["ACME Corporation".to_owned()]);
    assert_eq!(fake.count("exact"), 1);

    let scoped = resolver
        .resolve_in_scope("Acme Corp", "ORGANIZATION", None, &unowned_scope())
        .await
        .unwrap();
    assert_eq!(scoped.canonical_name, "Acme Corp");
    assert!(scoped.merged_from.is_empty());
}

#[tokio::test]
async fn protocol_exact_match_and_batch() {
    let (resolver, _) = Builder::new(FakeCandidates::default()).build();
    let existing = vec!["John Smith".to_owned(), "Jane Doe".to_owned()];
    let resolved = resolver
        .resolve("John Smith", "PERSON", Some(&existing))
        .await
        .unwrap();
    assert_eq!(resolved.canonical_name, "John Smith");
    assert_eq!(resolved.match_type.as_deref(), Some("exact"));

    let results = resolver
        .resolve_batch(&[
            ("John".to_owned(), "PERSON".to_owned()),
            ("Jane".to_owned(), "PERSON".to_owned()),
            ("John".to_owned(), "PERSON".to_owned()),
        ])
        .await
        .unwrap();
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|r| !r.canonical_name.is_empty()));
}

#[tokio::test]
async fn find_matches_scores_candidates() {
    let (resolver, fake) = Builder::new(FakeCandidates::default()).build();
    let matches = resolver
        .find_matches(
            "Acme Corp",
            "ORGANIZATION",
            &[
                "ACME Corporation".to_owned(),
                "Globex".to_owned(),
                "Acme Bank".to_owned(),
            ],
        )
        .await
        .unwrap();
    let names: Vec<&str> = matches.iter().map(|m| m.entity2_name.as_str()).collect();
    assert_eq!(names, vec!["ACME Corporation", "Acme Bank"]);
    assert!(approx(matches[0].similarity_score, 1.0));
    assert_eq!(matches[0].match_type, "exact");
    assert_eq!(matches[1].match_type, "prefix");
    assert!(fake.calls().is_empty());
}

#[test]
fn ontology_accessor_returns_the_configured_view() {
    let (without, _) = Builder::new(FakeCandidates::default()).build();
    assert!(without.ontology().is_none());

    let (with, _) = Builder::new(FakeCandidates::default())
        .ontology(FakeOntology::vendor(None, None))
        .build();
    let view = with.ontology().expect("the configured ontology");
    assert_eq!(
        view.label_for("ORGANIZATION", None).as_deref(),
        Some("Vendor")
    );
}
