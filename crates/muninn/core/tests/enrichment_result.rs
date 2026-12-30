//! `EnrichmentResult` shape (`enrichment/base.py`, `tests/unit/test_enrichment.py`
//! `TestEnrichmentResult`).

use chrono::{TimeZone, Utc};
use muninn_core::enrichment::{isoformat, EnrichmentRelation, EnrichmentResult, EnrichmentStatus};
use serde_json::{json, Value};

fn base() -> EnrichmentResult {
    EnrichmentResult::success("Albert Einstein", "PERSON", "wikimedia")
}

#[test]
fn has_data_needs_a_success_with_description_summary_or_metadata() {
    assert!(EnrichmentResult {
        description: Some("Physicist".into()),
        ..base()
    }
    .has_data());
    assert!(EnrichmentResult {
        summary: Some("A physicist.".into()),
        ..base()
    }
    .has_data());
    let mut metadata_only = base();
    metadata_only.metadata.insert("pageid".into(), json!(1));
    assert!(metadata_only.has_data(), "metadata alone counts as data");
    assert!(!base().has_data(), "an empty success has no data");
    assert!(!EnrichmentResult {
        status: EnrichmentStatus::Error,
        description: Some("Physicist".into()),
        ..base()
    }
    .has_data());
}

#[test]
fn defaults_match_upstream() {
    let result = base();
    assert_eq!(result.confidence, 1.0);
    assert!(result.metadata.is_empty());
    assert!(result.images.is_empty());
    assert!(result.related_entities.is_empty());
    assert!((Utc::now() - result.retrieved_at).num_seconds() < 5);
    assert_eq!(result.failure, None);
}

#[test]
fn attributes_carry_metadata_and_the_retrieval_time() {
    let retrieved_at = Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 1).unwrap();
    let mut result = EnrichmentResult {
        description: Some("Physicist".into()),
        summary: Some("A physicist.".into()),
        wikipedia_url: Some("https://en.wikipedia.org/wiki/Albert_Einstein".into()),
        wikidata_id: Some("Q937".into()),
        image_url: Some("https://example.invalid/einstein.jpg".into()),
        confidence: 0.9,
        retrieved_at,
        related_entities: vec![EnrichmentRelation {
            name: Some("ETH Zurich".into()),
            relation: "employers".into(),
            diffbot_uri: None,
        }],
        ..base()
    };
    result.metadata.insert("lang".into(), json!("en"));
    let attributes = result.attributes();
    assert_eq!(attributes.enrichment_timestamp, retrieved_at);
    assert_eq!(
        attributes.enrichment_metadata.as_ref().unwrap().get("lang"),
        Some(&json!("en"))
    );
    let value = serde_json::to_value(&attributes).unwrap();
    assert_eq!(value["enrichment_metadata"], json!({"lang": "en"}));
    assert!(
        value.get("enrichment_data").is_none(),
        "the persisted blob is not part of the attribute view"
    );

    let minimal = EnrichmentResult {
        description: Some("Physicist".into()),
        ..base()
    }
    .attributes();
    assert_eq!(minimal.enrichment_metadata, None);
    let value = serde_json::to_value(&minimal).unwrap();
    assert!(value.get("enrichment_metadata").is_none());
}

#[test]
fn enrichment_data_holds_the_data_fields_without_nulls() {
    let retrieved_at = Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 1).unwrap();
    let mut result = EnrichmentResult {
        description: Some("Physicist".into()),
        summary: Some("Mathematician".into()),
        source_url: Some("https://example.invalid/source".into()),
        confidence: 0.7,
        retrieved_at,
        images: vec!["https://example.invalid/a.png".into()],
        ..base()
    };
    result.metadata.insert("lang".into(), json!("en"));
    let data = result.enrichment_data();
    assert_eq!(
        Value::Object(data.clone()),
        json!({
            "description": "Physicist",
            "summary": "Mathematician",
            "source_url": "https://example.invalid/source",
            "confidence": 0.7,
            "retrieved_at": "2026-09-10T12:00:01+00:00",
            "metadata": {"lang": "en"},
        })
    );
    let attributes = result.attributes();
    let parsed: Value = serde_json::from_str(&attributes.enrichment_data).unwrap();
    assert_eq!(parsed, Value::Object(data));
}

#[test]
fn isoformat_matches_python() {
    let whole = Utc.with_ymd_and_hms(2026, 9, 10, 12, 0, 1).unwrap();
    assert_eq!(isoformat(whole), "2026-09-10T12:00:01+00:00");
    let fractional = whole + chrono::Duration::nanoseconds(123_456_789);
    assert_eq!(isoformat(fractional), "2026-09-10T12:00:01.123456+00:00");
}
