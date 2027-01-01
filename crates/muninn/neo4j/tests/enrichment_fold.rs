//! Enrichment read fold (`memory/long_term.py::_enrichment_metadata`,
//! `tests/unit/test_enrichment_metadata.py`). Pure decoding; no database.

use muninn_neo4j::long_term::entity_from_value;
use neo4rs::{BoltMap, BoltType};
use serde_json::{json, Value};
use uuid::Uuid;

fn node(entries: &[(&str, BoltType)]) -> BoltType {
    let mut map = BoltMap::new();
    map.put("id".into(), BoltType::from(Uuid::new_v4().to_string()));
    map.put("name".into(), BoltType::from("Acme Corporation"));
    map.put("type".into(), BoltType::from("ORGANIZATION"));
    for (key, value) in entries {
        map.put((*key).into(), value.clone());
    }
    BoltType::Map(map)
}

#[test]
fn the_enrichment_blob_alone_is_folded_under_upstream_names() {
    let blob = json!({
        "description": "A fictional company.",
        "summary": "Makes everything.",
        "wikipedia_url": "https://en.wikipedia.org/wiki/Acme_Corporation",
        "wikidata_id": "Q286041",
        "image_url": "https://example.invalid/acme.png",
        "source_url": "https://example.invalid/source",
        "confidence": 0.9,
        "retrieved_at": "2026-09-10T12:00:01+00:00",
        "metadata": {"industry": "conglomerate"},
        "ignored": null
    });
    let entity = entity_from_value(&node(&[(
        "enrichment_data",
        BoltType::from(blob.to_string()),
    )]))
    .unwrap();
    assert_eq!(
        Value::Object(entity.metadata),
        json!({
            "enriched_description": "A fictional company.",
            "enriched_summary": "Makes everything.",
            "wikipedia_url": "https://en.wikipedia.org/wiki/Acme_Corporation",
            "wikidata_id": "Q286041",
            "image_url": "https://example.invalid/acme.png",
            "source_url": "https://example.invalid/source",
            "enrichment_confidence": 0.9,
            "enriched_at": "2026-09-10T12:00:01+00:00",
            "enrichment_metadata": {"industry": "conglomerate"},
        })
    );
}

#[test]
fn node_properties_win_over_the_blob_and_metadata_is_preserved() {
    let entity = entity_from_value(&node(&[
        (
            "enrichment_data",
            BoltType::from(r#"{"description": "stale", "summary": "Mathematician"}"#),
        ),
        (
            "enriched_description",
            BoltType::from("Theoretical physicist."),
        ),
        (
            "wikipedia_url",
            BoltType::from("https://en.wikipedia.org/wiki/A"),
        ),
        ("enrichment_provider", BoltType::from("wikimedia")),
        ("enriched_at", BoltType::from("2026-09-10T12:00:01.5Z")),
        (
            "metadata",
            BoltType::from(r#"{"source": "unit-test", "aliases": ["Acme"]}"#),
        ),
    ]))
    .unwrap();
    let metadata = &entity.metadata;
    assert_eq!(
        metadata["enriched_description"],
        json!("Theoretical physicist.")
    );
    assert_eq!(metadata["enriched_summary"], json!("Mathematician"));
    assert_eq!(
        metadata["wikipedia_url"],
        json!("https://en.wikipedia.org/wiki/A")
    );
    assert_eq!(metadata["enrichment_provider"], json!("wikimedia"));
    assert_eq!(
        metadata["enriched_at"],
        json!("2026-09-10T12:00:01.500000+00:00")
    );
    assert_eq!(metadata["source"], json!("unit-test"));
    assert_eq!(entity.aliases, ["Acme"]);
}

#[test]
fn an_unenriched_entity_gains_nothing_and_corrupt_json_is_ignored() {
    let plain = entity_from_value(&node(&[])).unwrap();
    assert!(plain.metadata.is_empty());
    let corrupt = entity_from_value(&node(&[
        ("enrichment_data", BoltType::from("{not json")),
        ("enrichment_provider", BoltType::from("wikimedia")),
    ]))
    .unwrap();
    assert_eq!(
        Value::Object(corrupt.metadata),
        json!({"enrichment_provider": "wikimedia"})
    );
    let not_an_object =
        entity_from_value(&node(&[("enrichment_data", BoltType::from("[1]"))])).unwrap();
    assert!(not_an_object.metadata.is_empty());
}
