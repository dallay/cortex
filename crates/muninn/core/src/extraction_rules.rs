//! Extraction text rules (agent-memory 0.9.0 `extraction/base.py`).
//!
//! These are domain invariants shared by the extraction pipeline, ingest and
//! the persistence adapter: which surface strings can name an entity, the one
//! normal form of a relationship type name, and whether a mention only names
//! its own type ("tickets" typed Ticket).
//!
//! Upstream expresses the rules as Python regular expressions. They are small
//! enough to evaluate with character predicates, so this module needs no regex
//! engine. Python's Unicode `\s`, `\d` and `\w` are approximated by
//! [`is_py_space`], [`char::is_numeric`] and [`char::is_alphanumeric`] plus `_`;
//! they differ only on exotic code points (for example `\d` matches decimal
//! digits only, while `is_numeric` also accepts `½`).

use std::collections::HashSet;
use std::sync::LazyLock;

use crate::extraction::ExtractedEntity;
use crate::ontology::OntologyView;

/// Common words that are never named entities (upstream `ENTITY_STOPWORDS`,
/// verbatim and in source order).
pub const ENTITY_STOPWORDS: &[&str] = &[
    // Pronouns
    "i",
    "me",
    "my",
    "myself",
    "we",
    "our",
    "ours",
    "ourselves",
    "you",
    "your",
    "yours",
    "yourself",
    "yourselves",
    "he",
    "him",
    "his",
    "himself",
    "she",
    "her",
    "hers",
    "herself",
    "it",
    "its",
    "itself",
    "they",
    "them",
    "their",
    "theirs",
    "themselves",
    "what",
    "which",
    "who",
    "whom",
    "this",
    "that",
    "these",
    "those",
    // Common verbs
    "am",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "have",
    "has",
    "had",
    "having",
    "do",
    "does",
    "did",
    "doing",
    "would",
    "should",
    "could",
    "ought",
    "might",
    "must",
    "shall",
    "will",
    "can",
    // Articles and determiners
    "a",
    "an",
    "the",
    "some",
    "any",
    "no",
    "every",
    "each",
    "either",
    "neither",
    // Prepositions
    "in",
    "on",
    "at",
    "by",
    "for",
    "with",
    "about",
    "against",
    "between",
    "into",
    "through",
    "during",
    "before",
    "after",
    "above",
    "below",
    "to",
    "from",
    "up",
    "down",
    "out",
    "off",
    "over",
    "under",
    // Conjunctions
    "and",
    "but",
    "or",
    "nor",
    "so",
    "yet",
    "both",
    "not",
    "only",
    "than",
    "when",
    "where",
    "while",
    "if",
    "because",
    "although",
    // Adverbs
    "here",
    "there",
    "why",
    "how",
    "all",
    "few",
    "more",
    "most",
    "other",
    "such",
    "own",
    "same",
    "too",
    "very",
    "just",
    "also",
    "now",
    "then",
    "once",
    "always",
    "never",
    "often",
    "still",
    "already",
    // Common nouns that are too generic
    "thing",
    "things",
    "stuff",
    "way",
    "ways",
    "something",
    "anything",
    "nothing",
    "someone",
    "anyone",
    "everyone",
    "nobody",
    "everybody",
    "somebody",
    "people",
    "person",
    "man",
    "woman",
    "men",
    "women",
    "guy",
    "guys",
    "time",
    "times",
    "day",
    "days",
    "year",
    "years",
    "today",
    "tomorrow",
    "yesterday",
    // Generic references
    "one",
    "ones",
    "two",
    "first",
    "second",
    "third",
    "last",
    "next",
    // Filler words
    "like",
    "really",
    "actually",
    "basically",
    "literally",
    "maybe",
    "probably",
    "perhaps",
    "well",
    "okay",
    "ok",
    "yes",
    "yeah",
    "yep",
    "nope",
    // Conversation artifacts
    "um",
    "uh",
    "ah",
    "oh",
    "hmm",
    "hm",
    "er",
    "eh",
    // Minimum length for entity names (single characters and very short strings are usually noise)
];

/// Shortest valid entity name, in characters (upstream `MIN_ENTITY_LENGTH`).
pub const MIN_ENTITY_LENGTH: usize = 2;

static STOPWORD_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| ENTITY_STOPWORDS.iter().copied().collect());

/// Leading words that do not change what a mention names ("my ticket").
const TYPE_NAME_LEADERS: &[&str] = &[
    "a", "an", "the", "my", "your", "our", "their", "his", "her", "its", "this", "that", "these",
    "those", "any", "all", "some", "each", "every", "new", "open",
];

/// Python's Unicode `\s`: `str.isspace`, which also covers the ASCII
/// information separators `\x1c`..`\x1f` that [`char::is_whitespace`] omits.
pub fn is_py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn py_strip(value: &str) -> &str {
    value.trim_matches(is_py_space)
}

/// Whether a string can name an entity (upstream `is_valid_entity_name`).
///
/// Rejects names shorter than [`MIN_ENTITY_LENGTH`] after trimming,
/// stopwords, purely numeric names (`^[\d\s.,%-]+$`) and punctuation-only
/// names (`^[\s\W]+$`).
pub fn is_valid_entity_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let lowered = name.to_lowercase();
    let normalized = py_strip(&lowered);
    if normalized.chars().count() < MIN_ENTITY_LENGTH {
        return false;
    }
    if STOPWORD_SET.contains(normalized) {
        return false;
    }
    let numeric = normalized
        .chars()
        .all(|c| c.is_numeric() || is_py_space(c) || matches!(c, '.' | ',' | '%' | '-'));
    if numeric {
        return false;
    }
    let punctuation_only = normalized
        .chars()
        .all(|c| is_py_space(c) || !(c.is_alphanumeric() || c == '_'));
    !punctuation_only
}

/// The one normal form of a relationship type name (upstream
/// `normalize_relation_type`): whitespace and hyphen runs become `_`, repeated
/// underscores collapse, outer underscores are trimmed, and the result is
/// uppercased. `"works at"` and `"Works-At"` both become `"WORKS_AT"`.
pub fn normalize_relation_type(name: &str) -> String {
    let mut collapsed = String::with_capacity(name.len());
    for c in py_strip(name).chars() {
        let c = if is_py_space(c) || c == '-' { '_' } else { c };
        if c == '_' && collapsed.ends_with('_') {
            continue;
        }
        collapsed.push(c);
    }
    collapsed.trim_matches('_').to_uppercase()
}

/// `SupportCase` / `support_case` / `SUPPORT_CASE` -> `"support case"`.
fn type_name_words(label: &str) -> String {
    let label = py_strip(label);
    let mut spaced = String::with_capacity(label.len() + 4);
    let mut previous: Option<char> = None;
    for c in label.chars() {
        // Upstream: `(?<=[a-z0-9])(?=[A-Z])`, ASCII classes only.
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            spaced.push(' ');
        }
        spaced.push(if c == '_' { ' ' } else { c });
        previous = Some(c);
    }
    spaced
        .to_lowercase()
        .split(is_py_space)
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The phrase and its regular plurals (`ticket`/`tickets`,
/// `category`/`categories`).
fn plural_forms(words: &str) -> Vec<String> {
    let mut forms = vec![words.to_owned(), format!("{words}s"), format!("{words}es")];
    if let Some(stem) = words.strip_suffix('y') {
        forms.push(format!("{stem}ies"));
    }
    forms
}

/// The label a stored node of this exact pair carries (upstream
/// `OntologyDocument.node_label`): the pair must be declared exactly, a base
/// declaration only matches an entity without a subtype, and a pair declared
/// by two labels is ambiguous.
pub fn node_label(
    ontology: &dyn OntologyView,
    pole_type: &str,
    subtype: Option<&str>,
) -> Option<String> {
    let wanted_type = pole_type.to_uppercase();
    let wanted_subtype = subtype.filter(|s| !s.is_empty()).map(str::to_uppercase);
    let mut matches: Vec<String> = Vec::new();
    for declared in ontology.entity_types() {
        let declared_subtype = declared
            .subtype
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_uppercase);
        if declared.pole_type.to_uppercase() == wanted_type
            && declared_subtype == wanted_subtype
            && !matches.contains(&declared.label)
        {
            matches.push(declared.label);
        }
    }
    if matches.len() == 1 {
        matches.pop()
    } else {
        None
    }
}

/// Whether a mention is only the name of its own type, such as `"tickets"`
/// typed Ticket (upstream `is_type_name_mention`).
///
/// The type's names are the mention's POLE+O type and subtype, its
/// `gliner2_label` attribute and, with an ontology, the label declared for the
/// mention's exact pair ([`node_label`]). Leading articles and possessives,
/// case and regular plurals are ignored. `"TK-2210"` is kept.
pub fn is_type_name_mention(entity: &ExtractedEntity, ontology: Option<&dyn OntologyView>) -> bool {
    let words = type_name_words(&entity.name);
    let mut words: Vec<&str> = words.split(' ').filter(|w| !w.is_empty()).collect();
    while words.len() > 1 && TYPE_NAME_LEADERS.contains(&words[0]) {
        words.remove(0);
    }
    let name = words.join(" ");
    if name.is_empty() {
        return false;
    }

    let gliner_label = match entity.attributes.get("gliner2_label") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(label)) => label.clone(),
        Some(other) => other.to_string(),
    };
    let mut labels = vec![
        entity.entity_type.clone(),
        entity.subtype.clone().unwrap_or_default(),
        gliner_label,
    ];
    if let Some(ontology) = ontology {
        labels.push(
            node_label(ontology, &entity.entity_type, entity.subtype.as_deref())
                .unwrap_or_default(),
        );
    }
    labels
        .iter()
        .filter(|label| !label.is_empty())
        .any(|label| plural_forms(&type_name_words(label)).contains(&name))
}
