//! Mapping from free-form extractor labels onto POLE+O types (agent-memory
//! 0.9.0 `extraction/label_mapping.py`).
//!
//! Zero-shot extractors emit whatever labels the schema asked for
//! (`company`, `phone number`, `tv_show`); the graph stores POLE+O
//! `(type, subtype)` pairs. This is the single lookup table both sides agree
//! on.

use std::collections::HashMap;

/// Extractor label (lowercase) -> `(TYPE, SUBTYPE)`, verbatim from upstream
/// `DEFAULT_LABEL_MAPPING` and in its order.
pub const DEFAULT_LABEL_MAPPING: &[(&str, &str, Option<&str>)] = &[
    // Person types -> (TYPE, SUBTYPE)
    ("person", "PERSON", None),
    ("individual", "PERSON", Some("INDIVIDUAL")),
    ("alias", "PERSON", Some("ALIAS")),
    ("author", "PERSON", Some("AUTHOR")),
    ("actor", "PERSON", Some("ACTOR")),
    ("director", "PERSON", Some("DIRECTOR")),
    // Organization types
    ("organization", "ORGANIZATION", None),
    ("company", "ORGANIZATION", Some("COMPANY")),
    ("nonprofit", "ORGANIZATION", Some("NONPROFIT")),
    ("government", "ORGANIZATION", Some("GOVERNMENT")),
    (
        "educational institution",
        "ORGANIZATION",
        Some("EDUCATIONAL"),
    ),
    ("institution", "ORGANIZATION", Some("INSTITUTION")),
    ("studio", "ORGANIZATION", Some("STUDIO")),
    ("court", "ORGANIZATION", Some("COURT")),
    // Location types
    ("location", "LOCATION", None),
    ("address", "LOCATION", Some("ADDRESS")),
    ("city", "LOCATION", Some("CITY")),
    ("country", "LOCATION", Some("COUNTRY")),
    ("region", "LOCATION", Some("REGION")),
    ("landmark", "LOCATION", Some("LANDMARK")),
    // Event types
    ("event", "EVENT", None),
    ("incident", "EVENT", Some("INCIDENT")),
    ("meeting", "EVENT", Some("MEETING")),
    ("transaction", "EVENT", Some("TRANSACTION")),
    ("communication", "EVENT", Some("COMMUNICATION")),
    ("case", "EVENT", Some("CASE")),
    // Object types
    ("object", "OBJECT", None),
    ("vehicle", "OBJECT", Some("VEHICLE")),
    ("phone number", "OBJECT", Some("PHONE")),
    ("phone", "OBJECT", Some("PHONE")),
    ("email address", "OBJECT", Some("EMAIL")),
    ("email", "OBJECT", Some("EMAIL")),
    ("document", "OBJECT", Some("DOCUMENT")),
    ("device", "OBJECT", Some("DEVICE")),
    ("weapon", "OBJECT", Some("WEAPON")),
    ("product", "OBJECT", Some("PRODUCT")),
    ("book", "OBJECT", Some("BOOK")),
    ("film", "OBJECT", Some("FILM")),
    ("tv_show", "OBJECT", Some("TV_SHOW")),
    ("dataset", "OBJECT", Some("DATASET")),
    ("tool", "OBJECT", Some("TOOL")),
    ("technology", "OBJECT", Some("TECHNOLOGY")),
    ("drug", "OBJECT", Some("DRUG")),
    ("law", "OBJECT", Some("LAW")),
    // Concept types (map to OBJECT with CONCEPT subtype)
    ("concept", "OBJECT", Some("CONCEPT")),
    ("method", "OBJECT", Some("METHOD")),
    ("metric", "OBJECT", Some("METRIC")),
    ("financial_metric", "OBJECT", Some("FINANCIAL_METRIC")),
    ("role", "OBJECT", Some("ROLE")),
    ("industry", "OBJECT", Some("INDUSTRY")),
    ("genre", "OBJECT", Some("GENRE")),
    ("symptom", "OBJECT", Some("SYMPTOM")),
    ("procedure", "OBJECT", Some("PROCEDURE")),
    ("body_part", "OBJECT", Some("BODY_PART")),
    ("gene", "OBJECT", Some("GENE")),
    ("organism", "OBJECT", Some("ORGANISM")),
    ("disease", "OBJECT", Some("DISEASE")),
    ("character", "OBJECT", Some("CHARACTER")),
    ("award", "OBJECT", Some("AWARD")),
    ("monetary_amount", "OBJECT", Some("MONETARY_AMOUNT")),
    ("date", "EVENT", Some("DATE")),
];

/// POLE+O top-level type names, recognised directly whatever their casing.
pub const POLEO_TYPE_NAMES: &[&str] = &["PERSON", "ORGANIZATION", "LOCATION", "EVENT", "OBJECT"];

/// `DEFAULT_LABEL_MAPPING` as an owned lookup table.
pub fn default_label_mapping() -> HashMap<String, (String, Option<String>)> {
    DEFAULT_LABEL_MAPPING
        .iter()
        .map(|(label, pole, subtype)| {
            (
                (*label).to_owned(),
                ((*pole).to_owned(), subtype.map(str::to_owned)),
            )
        })
        .collect()
}

/// Map an extractor label onto a POLE+O `(type, subtype)` pair with the
/// default table (`map_label_to_poleo`).
///
/// Resolution order: the table entry for the lowercased label, then a POLE+O
/// type name spelled out directly (no subtype), then `("OBJECT", label
/// uppercased)`.
pub fn map_label_to_poleo(label: &str) -> (String, Option<String>) {
    let lower = label.to_lowercase();
    if let Some((_, pole, subtype)) = DEFAULT_LABEL_MAPPING.iter().find(|(l, _, _)| *l == lower) {
        return ((*pole).to_owned(), subtype.map(str::to_owned));
    }
    fallback(label)
}

/// [`map_label_to_poleo`] with an explicit lookup table in place of the
/// default one.
pub fn map_label_to_poleo_with<S: std::hash::BuildHasher>(
    label: &str,
    mapping: &HashMap<String, (String, Option<String>), S>,
) -> (String, Option<String>) {
    if let Some(mapped) = mapping.get(&label.to_lowercase()) {
        return mapped.clone();
    }
    fallback(label)
}

/// Whether the default table or the POLE+O names know this label.
pub fn is_known_label(label: &str) -> bool {
    let lower = label.to_lowercase();
    DEFAULT_LABEL_MAPPING.iter().any(|(l, _, _)| *l == lower)
        || POLEO_TYPE_NAMES.contains(&label.to_uppercase().as_str())
}

fn fallback(label: &str) -> (String, Option<String>) {
    let upper = label.to_uppercase();
    if POLEO_TYPE_NAMES.contains(&upper.as_str()) {
        return (upper, None);
    }
    ("OBJECT".to_owned(), Some(upper))
}
