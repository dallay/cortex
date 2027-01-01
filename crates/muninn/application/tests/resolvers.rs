//! In-memory resolvers (agent-memory 0.9.0 `resolution/{exact,fuzzy,semantic,composite}.py`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use muninn_application::fuzzy::Scorer;
use muninn_application::resolvers::{
    normalize_text, CompositeResolver, CompositeResolverOptions, EntityResolver,
    ExactMatchResolver, FuzzyMatchResolver, ResolvedEntity, SemanticMatchResolver,
};
use muninn_core::ports::Embedder;
use muninn_core::{MemoryError, MemoryResult};

/// Embeds a fixed vocabulary; anything else gets an orthogonal axis.
struct TableEmbedder {
    table: HashMap<String, Vec<f64>>,
    calls: AtomicUsize,
    fail: bool,
}

impl TableEmbedder {
    fn new(entries: &[(&str, [f64; 3])]) -> Self {
        Self {
            table: entries
                .iter()
                .map(|(text, vector)| ((*text).to_owned(), vector.to_vec()))
                .collect(),
            calls: AtomicUsize::new(0),
            fail: false,
        }
    }
}

#[async_trait]
impl Embedder for TableEmbedder {
    fn dimensions(&self) -> usize {
        3
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(MemoryError::provider("embedder down"));
        }
        Ok(self
            .table
            .get(text)
            .cloned()
            .unwrap_or_else(|| vec![0.0, 0.0, 1.0]))
    }
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

// ---------------------------------------------------------------- base model

#[test]
fn normalize_collapses_whitespace_and_lowercases() {
    assert_eq!(normalize_text("  John   SMITH \t"), "john smith");
}

#[test]
fn resolved_entity_normalized_name_is_canonical_lower_strip() {
    let resolved = ResolvedEntity {
        original_name: "x".to_owned(),
        canonical_name: "  Ada Lovelace ".to_owned(),
        entity_type: "PERSON".to_owned(),
        cluster_id: None,
        confidence: 1.0,
        merged_from: vec![],
        match_type: None,
    };
    assert_eq!(resolved.normalized_name(), "ada lovelace");
    assert_eq!(resolved.cluster_id, None);
}

// ---------------------------------------------------------------- exact

#[tokio::test]
async fn exact_match_returns_the_existing_name() {
    let resolver = ExactMatchResolver::default();
    let existing = names(&["John Smith", "Jane Doe"]);
    let result = resolver
        .resolve("John Smith", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "John Smith");
    assert_eq!(result.confidence, 1.0);
    assert_eq!(result.match_type.as_deref(), Some("exact"));
    assert!(result.merged_from.is_empty());
}

#[tokio::test]
async fn exact_match_is_case_insensitive_and_records_the_variant() {
    let resolver = ExactMatchResolver::default();
    let existing = names(&["John Smith"]);
    let result = resolver
        .resolve("john  smith", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "John Smith");
    assert_eq!(result.merged_from, vec!["john  smith".to_owned()]);
}

#[tokio::test]
async fn exact_match_case_sensitive_compares_raw_strings() {
    let resolver = ExactMatchResolver::new(true);
    let existing = names(&["John Smith"]);
    let result = resolver
        .resolve("john smith", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.match_type.as_deref(), Some("none"));
    assert_eq!(result.canonical_name, "john smith");
}

#[tokio::test]
async fn exact_miss_and_empty_lists_report_none() {
    let resolver = ExactMatchResolver::default();
    let existing = names(&["John Smith"]);
    let miss = resolver
        .resolve("Alice Johnson", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(miss.canonical_name, "Alice Johnson");
    assert_eq!(miss.original_name, "Alice Johnson");
    assert_eq!(miss.match_type.as_deref(), Some("none"));

    for existing in [None, Some(&[][..])] {
        let result = resolver
            .resolve("John Smith", "PERSON", existing)
            .await
            .unwrap();
        assert_eq!(result.canonical_name, "John Smith");
        assert_eq!(result.match_type.as_deref(), Some("none"));
    }
}

#[tokio::test]
async fn exact_first_match_in_list_order_wins() {
    let resolver = ExactMatchResolver::default();
    let existing = names(&["ACME", "acme"]);
    let result = resolver
        .resolve("Acme", "ORG", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "ACME");
}

#[tokio::test]
async fn exact_find_matches_returns_every_equal_candidate() {
    let resolver = ExactMatchResolver::default();
    let matches = resolver
        .find_matches(
            "John Smith",
            "PERSON",
            &names(&["john smith", "Jane Doe", "John Smith"]),
        )
        .await
        .unwrap();
    assert_eq!(matches.len(), 2);
    assert!(matches.iter().all(|m| m.similarity_score == 1.0));
    assert!(matches.iter().all(|m| m.match_type == "exact"));
    assert_eq!(matches[0].entity1_name, "John Smith");
}

// ---------------------------------------------------------------- fuzzy

#[tokio::test]
async fn fuzzy_matches_word_order_variants() {
    let resolver = FuzzyMatchResolver::default();
    let existing = names(&["Ada Lovelace"]);
    let result = resolver
        .resolve("Lovelace Ada", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "Ada Lovelace");
    assert_eq!(result.confidence, 1.0);
    assert_eq!(result.match_type.as_deref(), Some("fuzzy"));
    assert_eq!(result.merged_from, vec!["Lovelace Ada".to_owned()]);
}

#[tokio::test]
async fn fuzzy_no_match_still_reports_fuzzy_with_full_confidence() {
    let resolver = FuzzyMatchResolver::default();
    let existing = names(&["Globex"]);
    let result = resolver
        .resolve("Acme", "ORG", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "Acme");
    assert_eq!(result.confidence, 1.0);
    assert_eq!(result.match_type.as_deref(), Some("fuzzy"));

    let empty = resolver.resolve("Acme", "ORG", None).await.unwrap();
    assert_eq!(empty.match_type.as_deref(), Some("fuzzy"));
}

#[tokio::test]
async fn fuzzy_picks_the_best_candidate_by_strict_improvement() {
    let resolver = FuzzyMatchResolver::new(0.5, Scorer::Ratio);
    // "jon smith" vs "john smith" (0.947) beats "jon smyth" (0.889); a tie
    // keeps the first.
    let existing = names(&["Jon Smyth", "John Smith", "john smith"]);
    let result = resolver
        .resolve("Jon Smith", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "John Smith");
    assert!(result.confidence > 0.9 && result.confidence < 1.0);
}

#[tokio::test]
async fn fuzzy_scorer_names_fall_back_to_token_sort() {
    let resolver = FuzzyMatchResolver::with_scorer_name(0.85, "no_such_scorer");
    assert_eq!(resolver.scorer(), Scorer::TokenSortRatio);
    assert!(resolver.is_available());
}

#[tokio::test]
async fn fuzzy_find_matches_sorted_descending_above_threshold() {
    let resolver = FuzzyMatchResolver::new(0.6, Scorer::Ratio);
    let matches = resolver
        .find_matches(
            "John Smith",
            "PERSON",
            &names(&["Jon Smyth", "Globex", "john smith"]),
        )
        .await
        .unwrap();
    let found: Vec<&str> = matches.iter().map(|m| m.entity2_name.as_str()).collect();
    assert_eq!(found, vec!["john smith", "Jon Smyth"]);
    assert!(matches[0].similarity_score >= matches[1].similarity_score);
    assert!(matches.iter().all(|m| m.match_type == "fuzzy"));
}

// ---------------------------------------------------------------- semantic

#[tokio::test]
async fn semantic_matches_by_cosine_and_caches_by_normalized_text() {
    let embedder = Arc::new(TableEmbedder::new(&[
        ("NYC", [1.0, 0.0, 0.0]),
        ("New York City", [0.9, 0.1, 0.0]),
        ("Paris", [0.0, 1.0, 0.0]),
    ]));
    let resolver = SemanticMatchResolver::new(embedder.clone(), 0.8);
    let existing = names(&["Paris", "New York City"]);
    let result = resolver
        .resolve("NYC", "LOCATION", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "New York City");
    assert_eq!(result.match_type.as_deref(), Some("semantic"));
    assert!(result.confidence > 0.99 && result.confidence <= 1.0);
    assert_eq!(embedder.calls.load(Ordering::SeqCst), 3);

    // Same normalized texts: served from the cache.
    resolver
        .resolve("nyc", "LOCATION", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(embedder.calls.load(Ordering::SeqCst), 3);

    resolver.clear_cache();
    resolver
        .resolve("NYC", "LOCATION", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(embedder.calls.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn semantic_no_match_reports_semantic_and_zero_vectors_score_zero() {
    let embedder = Arc::new(TableEmbedder::new(&[
        ("Zero", [0.0, 0.0, 0.0]),
        ("Paris", [0.0, 1.0, 0.0]),
    ]));
    let resolver = SemanticMatchResolver::new(embedder, 0.8);
    let existing = names(&["Paris"]);
    let result = resolver
        .resolve("Zero", "LOCATION", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "Zero");
    assert_eq!(result.match_type.as_deref(), Some("semantic"));
    assert_eq!(result.confidence, 1.0);
}

#[tokio::test]
async fn semantic_embedder_failure_propagates() {
    let mut embedder = TableEmbedder::new(&[]);
    embedder.fail = true;
    let resolver = SemanticMatchResolver::new(Arc::new(embedder), 0.8);
    let existing = names(&["Paris"]);
    assert!(resolver
        .resolve("NYC", "LOCATION", Some(existing.as_slice()))
        .await
        .is_err());
}

#[tokio::test]
async fn semantic_find_matches_sorted() {
    let embedder = Arc::new(TableEmbedder::new(&[
        ("NYC", [1.0, 0.0, 0.0]),
        ("New York", [0.95, 0.05, 0.0]),
        ("New York City", [0.9, 0.3, 0.0]),
        ("Paris", [0.0, 1.0, 0.0]),
    ]));
    let resolver = SemanticMatchResolver::new(embedder, 0.8);
    let matches = resolver
        .find_matches(
            "NYC",
            "LOCATION",
            &names(&["New York City", "Paris", "New York"]),
        )
        .await
        .unwrap();
    let found: Vec<&str> = matches.iter().map(|m| m.entity2_name.as_str()).collect();
    assert_eq!(found, vec!["New York", "New York City"]);
}

// ---------------------------------------------------------------- composite

#[tokio::test]
async fn composite_stops_at_the_first_stage_that_changes_the_name() {
    let embedder = Arc::new(TableEmbedder::new(&[]));
    let resolver = CompositeResolver::new(CompositeResolverOptions {
        embedder: Some(embedder.clone()),
        ..CompositeResolverOptions::default()
    });
    let existing = names(&["Ada Lovelace"]);
    let result = resolver
        .resolve("ada lovelace", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "Ada Lovelace");
    assert_eq!(result.match_type.as_deref(), Some("exact"));
    assert_eq!(result.merged_from, vec!["ada lovelace".to_owned()]);
    assert_eq!(
        embedder.calls.load(Ordering::SeqCst),
        0,
        "semantic never ran"
    );
}

#[tokio::test]
async fn composite_identical_string_falls_through_to_none() {
    let resolver = CompositeResolver::default();
    let existing = names(&["John Smith"]);
    let result = resolver
        .resolve("John Smith", "PERSON", Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "John Smith");
    assert_eq!(result.match_type.as_deref(), Some("none"));
}

#[tokio::test]
async fn composite_uses_fuzzy_then_semantic() {
    let embedder = Arc::new(TableEmbedder::new(&[
        ("NYC", [1.0, 0.0, 0.0]),
        ("New York City", [0.9, 0.1, 0.0]),
    ]));
    let resolver = CompositeResolver::new(CompositeResolverOptions {
        embedder: Some(embedder),
        ..CompositeResolverOptions::default()
    });
    let fuzzy = resolver
        .resolve(
            "Lovelace Ada",
            "PERSON",
            Some(names(&["Ada Lovelace"]).as_slice()),
        )
        .await
        .unwrap();
    assert_eq!(fuzzy.match_type.as_deref(), Some("fuzzy"));

    let semantic = resolver
        .resolve(
            "NYC",
            "LOCATION",
            Some(names(&["New York City"]).as_slice()),
        )
        .await
        .unwrap();
    assert_eq!(semantic.canonical_name, "New York City");
    assert_eq!(semantic.match_type.as_deref(), Some("semantic"));
}

#[tokio::test]
async fn composite_no_match_and_empty() {
    let resolver = CompositeResolver::default();
    let result = resolver
        .resolve(
            "Bob Wilson",
            "PERSON",
            Some(names(&["Alice Johnson"]).as_slice()),
        )
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "Bob Wilson");
    assert_eq!(result.match_type.as_deref(), Some("none"));
    let empty = resolver.resolve("Bob", "PERSON", None).await.unwrap();
    assert_eq!(empty.match_type.as_deref(), Some("none"));
}

#[tokio::test]
async fn composite_type_filter_never_crosses_types() {
    let resolver = CompositeResolver::default();
    let existing = names(&["john smith"]);
    let types = HashMap::from([("john smith".to_owned(), "LOCATION".to_owned())]);
    let result = resolver
        .resolve_typed(
            "John Smith",
            "PERSON",
            Some(existing.as_slice()),
            Some(&types),
        )
        .await
        .unwrap();
    assert_eq!(result.canonical_name, "John Smith");
    assert_eq!(result.match_type.as_deref(), Some("none"));

    // Unknown types default to the mention's type.
    let untyped = HashMap::from([("other".to_owned(), "LOCATION".to_owned())]);
    let kept = resolver
        .resolve_typed(
            "John Smith",
            "PERSON",
            Some(existing.as_slice()),
            Some(&untyped),
        )
        .await
        .unwrap();
    assert_eq!(kept.canonical_name, "john smith");

    // type_strict = false keeps every candidate.
    let loose = CompositeResolver::new(CompositeResolverOptions {
        type_strict: false,
        ..CompositeResolverOptions::default()
    });
    let crossed = loose
        .resolve_typed(
            "John Smith",
            "PERSON",
            Some(existing.as_slice()),
            Some(&types),
        )
        .await
        .unwrap();
    assert_eq!(crossed.canonical_name, "john smith");
}

#[tokio::test]
async fn composite_find_matches_unions_stages_earliest_wins() {
    let resolver = CompositeResolver::default();
    let matches = resolver
        .find_matches(
            "Ada Lovelace",
            "PERSON",
            &names(&["Lovelace Ada", "ada lovelace", "Globex"]),
        )
        .await
        .unwrap();
    let found: Vec<(&str, &str)> = matches
        .iter()
        .map(|m| (m.entity2_name.as_str(), m.match_type.as_str()))
        .collect();
    // Both score 1.0; the exact stage claims "ada lovelace" first and the
    // stable sort keeps insertion order on ties.
    assert_eq!(
        found,
        vec![("ada lovelace", "exact"), ("Lovelace Ada", "fuzzy")]
    );

    let types = HashMap::from([("ada lovelace".to_owned(), "LOCATION".to_owned())]);
    let filtered = resolver
        .find_matches_typed(
            "Ada Lovelace",
            "PERSON",
            &names(&["ada lovelace"]),
            Some(&types),
        )
        .await
        .unwrap();
    assert!(filtered.is_empty());
}

#[tokio::test]
async fn composite_resolve_batch_folds_duplicates() {
    let resolver = CompositeResolver::default();
    let batch = vec![
        ("John".to_owned(), "PERSON".to_owned()),
        ("Jane".to_owned(), "PERSON".to_owned()),
        ("John".to_owned(), "PERSON".to_owned()),
        ("john".to_owned(), "LOCATION".to_owned()),
        ("Smith John".to_owned(), "PERSON".to_owned()),
        ("John Smith".to_owned(), "PERSON".to_owned()),
    ];
    let results = resolver.resolve_batch(&batch).await.unwrap();
    assert_eq!(results.len(), 6);
    assert_eq!(results[0].match_type.as_deref(), Some("none"));
    assert_eq!(results[2].canonical_name, results[0].canonical_name);
    assert_eq!(results[2].match_type.as_deref(), Some("batch"));
    // A different type does not fold onto the PERSON entry... but it does
    // overwrite the normalized slot, so the type map now says LOCATION.
    assert_eq!(results[3].match_type.as_deref(), Some("none"));
    assert_eq!(results[3].canonical_name, "john");
    // Resolved against the canonicals already seen for PERSON.
    assert_eq!(results[5].canonical_name, "Smith John");
    assert_eq!(results[5].match_type.as_deref(), Some("fuzzy"));
    assert!(resolver.resolve_batch(&[]).await.unwrap().is_empty());
}

#[tokio::test]
async fn composite_resolve_with_types_grows_each_bucket() {
    let resolver = CompositeResolver::default();
    let entities = vec![
        ("ACME".to_owned(), "ORGANIZATION".to_owned()),
        ("Globex Corp".to_owned(), "ORGANIZATION".to_owned()),
        ("globex corp".to_owned(), "ORGANIZATION".to_owned()),
        ("acme".to_owned(), "LOCATION".to_owned()),
    ];
    let existing = vec![
        ("Acme".to_owned(), "ORGANIZATION".to_owned()),
        ("Paris".to_owned(), "LOCATION".to_owned()),
    ];
    let results = resolver
        .resolve_with_types(&entities, Some(existing.as_slice()))
        .await
        .unwrap();
    assert_eq!(results[0].canonical_name, "Acme");
    assert_eq!(results[0].match_type.as_deref(), Some("exact"));
    assert_eq!(results[1].match_type.as_deref(), Some("none"));
    // The earlier result joined the ORGANIZATION bucket.
    assert_eq!(results[2].canonical_name, "Globex Corp");
    // "Acme" is typed ORGANIZATION, so the LOCATION mention stays separate.
    assert_eq!(results[3].canonical_name, "acme");
    assert_eq!(results[3].match_type.as_deref(), Some("none"));
}

#[tokio::test]
async fn default_resolve_batch_resolves_each_item_without_existing() {
    let resolver = ExactMatchResolver::default();
    let results = resolver
        .resolve_batch(&[
            ("John".to_owned(), "PERSON".to_owned()),
            ("John".to_owned(), "PERSON".to_owned()),
        ])
        .await
        .unwrap();
    assert!(results
        .iter()
        .all(|r| r.match_type.as_deref() == Some("none") && r.canonical_name == "John"));
}
