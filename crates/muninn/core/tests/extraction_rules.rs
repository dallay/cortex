//! Extraction model helpers and text rules (agent-memory 0.9.0
//! `extraction/base.py`).

use muninn_core::extraction::{
    ExtractedEntity, ExtractedPreference, ExtractedRelation, ExtractionResult,
};
use muninn_core::extraction_rules::{
    is_type_name_mention, is_valid_entity_name, normalize_relation_type, ENTITY_STOPWORDS,
    MIN_ENTITY_LENGTH,
};

fn entity(name: &str, entity_type: &str) -> ExtractedEntity {
    ExtractedEntity {
        name: name.to_owned(),
        entity_type: entity_type.to_owned(),
        ..ExtractedEntity::default()
    }
}

fn ticket(name: &str) -> ExtractedEntity {
    ExtractedEntity {
        subtype: Some("TICKET".to_owned()),
        ..entity(name, "EVENT")
    }
}

#[test]
fn stopword_numeric_and_punctuation_names_are_invalid() {
    let valid: Vec<&str> = ["it", "42%", "--", "Acme"]
        .into_iter()
        .filter(|name| is_valid_entity_name(name))
        .collect();
    assert_eq!(valid, ["Acme"]);
}

#[test]
fn name_validity_follows_upstream_rules() {
    assert_eq!(MIN_ENTITY_LENGTH, 2);
    for invalid in [
        "",
        " ",
        "a",
        " x ",
        "I",
        "The",
        "THEY",
        "yesterday",
        "3.14",
        "1,000",
        "12 - 13",
        "...",
        "!?",
        "  --  ",
    ] {
        assert!(
            !is_valid_entity_name(invalid),
            "{invalid:?} should be invalid"
        );
    }
    for valid in ["Ada", "TK-2210", "R2D2", "New York", "Añe", "AI"] {
        assert!(is_valid_entity_name(valid), "{valid:?} should be valid");
    }
}

#[test]
fn stopwords_are_the_verbatim_upstream_set() {
    for word in [
        "i",
        "me",
        "they",
        "what",
        "is",
        "should",
        "the",
        "today",
        "yesterday",
    ] {
        assert!(ENTITY_STOPWORDS.contains(&word), "missing {word}");
    }
    assert!(!ENTITY_STOPWORDS.contains(&"acme"));
    assert!(ENTITY_STOPWORDS.iter().all(|w| *w == w.to_lowercase()));
}

#[test]
fn relation_types_normalize_to_upper_snake() {
    for (raw, expected) in [
        ("works at", "WORKS_AT"),
        ("Works-At", "WORKS_AT"),
        ("works   at", "WORKS_AT"),
        ("works--at", "WORKS_AT"),
        ("  employed by  ", "EMPLOYED_BY"),
        ("WORKS_AT", "WORKS_AT"),
        ("_works_at_", "WORKS_AT"),
        ("works - _ at", "WORKS_AT"),
    ] {
        assert_eq!(normalize_relation_type(raw), expected, "{raw:?}");
    }
}

#[test]
fn the_subtype_name_is_a_type_name() {
    for name in [
        "ticket",
        "Tickets",
        "my ticket",
        "the open tickets",
        "TICKET",
    ] {
        assert!(is_type_name_mention(&ticket(name), None), "{name:?}");
    }
}

#[test]
fn a_named_instance_is_kept() {
    for name in ["TK-2210", "ticket TK-2210", "Ticketmaster", "Priya Raman"] {
        assert!(!is_type_name_mention(&ticket(name), None), "{name:?}");
    }
}

#[test]
fn the_extractor_label_counts_as_a_type_name() {
    let mut issue = ticket("issue");
    issue
        .attributes
        .insert("gliner2_label".to_owned(), serde_json::json!("Issue"));
    assert!(is_type_name_mention(&issue, None));

    let mut tickets = entity("my tickets", "OBJECT");
    tickets
        .attributes
        .insert("gliner2_label".to_owned(), serde_json::json!("Ticket"));
    assert!(is_type_name_mention(&tickets, None));
    assert!(!is_type_name_mention(&entity("TK-2210", "OBJECT"), None));
}

#[test]
fn plurals_of_y_words_and_the_pole_type() {
    let mut category = entity("categories", "OBJECT");
    category.subtype = Some("CATEGORY".to_owned());
    assert!(is_type_name_mention(&category, None));
    assert!(!is_type_name_mention(&entity("people", "PERSON"), None));
    assert!(is_type_name_mention(&entity("persons", "PERSON"), None));
}

#[test]
fn entity_helpers_normalize_and_join_types() {
    let mut ada = entity("  Ada Lovelace ", "PERSON");
    assert_eq!(ada.normalized_name(), "ada lovelace");
    assert_eq!(ada.full_type(), "PERSON");
    ada.subtype = Some("INDIVIDUAL".to_owned());
    assert_eq!(ada.full_type(), "PERSON:INDIVIDUAL");
}

#[test]
fn entity_and_relation_defaults_match_upstream() {
    let defaulted = ExtractedEntity::default();
    assert!((defaulted.confidence - 1.0).abs() < f64::EPSILON);
    assert!(defaulted.attributes.is_empty());
    assert_eq!(defaulted.id, None);
    assert_eq!(defaulted.context, None);

    let relation = ExtractedRelation {
        source: "Ada".to_owned(),
        target: "Acme".to_owned(),
        relation_type: "WORKS_AT".to_owned(),
        ..ExtractedRelation::default()
    };
    assert!((relation.confidence - 1.0).abs() < f64::EPSILON);
    assert!(!relation.derived);
    assert_eq!(relation.as_triple(), ("Ada", "WORKS_AT", "Acme"));
    assert!((ExtractedPreference::default().confidence - 1.0).abs() < f64::EPSILON);
}

#[test]
fn legacy_json_still_parses_and_new_fields_are_omitted_when_empty() {
    let entity: ExtractedEntity = serde_json::from_value(serde_json::json!({
        "name": "Ada", "type": "PERSON", "subtype": null, "start_pos": null,
        "end_pos": null, "confidence": 0.9, "extractor": null
    }))
    .expect("legacy entity parses");
    assert_eq!(entity.name, "Ada");
    let encoded = serde_json::to_value(&entity).expect("encodes");
    for absent in ["context", "attributes", "id"] {
        assert!(encoded.get(absent).is_none(), "{absent} should be omitted");
    }

    let relation: ExtractedRelation = serde_json::from_value(serde_json::json!({
        "source": "Ada", "target": "Acme", "relation_type": "WORKS_AT", "confidence": 0.8
    }))
    .expect("legacy relation parses");
    let encoded = serde_json::to_value(&relation).expect("encodes");
    for absent in ["source_id", "target_id", "derived"] {
        assert!(encoded.get(absent).is_none(), "{absent} should be omitted");
    }

    let full: ExtractedRelation = serde_json::from_value(serde_json::json!({
        "source": "Ada", "target": "Acme", "relation_type": "WORKS_AT",
        "source_id": "e1", "target_id": "e2", "derived": true
    }))
    .expect("new relation parses");
    assert_eq!(full.source_id.as_deref(), Some("e1"));
    assert!(full.derived);
    assert!((full.confidence - 1.0).abs() < f64::EPSILON);
}

#[test]
fn result_counts_and_type_grouping() {
    let result = ExtractionResult {
        entities: vec![
            entity("Ada", "PERSON"),
            entity("Acme", "ORGANIZATION"),
            entity("Grace", "PERSON"),
        ],
        relations: vec![ExtractedRelation::default()],
        preferences: vec![],
        source_text: None,
    };
    assert_eq!(result.entity_count(), 3);
    assert_eq!(result.relation_count(), 1);
    assert_eq!(result.preference_count(), 0);

    let grouped = result.entities_by_type();
    let keys: Vec<&str> = grouped.iter().map(|(key, _)| key.as_str()).collect();
    assert_eq!(keys, ["PERSON", "ORGANIZATION"]);
    assert_eq!(grouped[0].1.len(), 2);

    let people: Vec<&str> = result
        .get_entities_of_type("person")
        .into_iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(people, ["Ada", "Grace"]);
}

#[test]
fn filter_invalid_entities_drops_noise_and_dangling_relations() {
    let result = ExtractionResult {
        entities: vec![
            ticket("tickets"),
            ticket("TK-2210"),
            entity("Grace Liu", "PERSON"),
            entity("it", "OBJECT"),
        ],
        relations: vec![
            ExtractedRelation {
                source: "Grace Liu".to_owned(),
                target: "tickets".to_owned(),
                relation_type: "OPENED".to_owned(),
                ..ExtractedRelation::default()
            },
            ExtractedRelation {
                source: " grace liu ".to_owned(),
                target: "TK-2210".to_owned(),
                relation_type: "OPENED".to_owned(),
                ..ExtractedRelation::default()
            },
        ],
        preferences: vec![ExtractedPreference::default()],
        source_text: Some("text".to_owned()),
    };

    let filtered = result.filter_invalid_entities(None);
    let names: Vec<&str> = filtered.entities.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["TK-2210", "Grace Liu"]);
    assert_eq!(filtered.relations.len(), 1);
    assert_eq!(filtered.relations[0].target, "TK-2210");
    assert_eq!(filtered.preferences.len(), 1);
    assert_eq!(filtered.source_text.as_deref(), Some("text"));
}
