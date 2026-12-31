//! `ExtractionResult::validate_relations` and ontology-aware filtering against a
//! real `OntologyDocument` (agent-memory 0.9.0 `test_relation_validation.py`
//! and `test_type_name_mentions.py`).

use muninn_core::extraction::{
    ExtractedEntity, ExtractedRelation, ExtractionResult, RelationValidationMode,
};
use muninn_core::extraction_rules::is_type_name_mention;
use muninn_ontology::models::OntologyDocument;
use serde_json::json;

fn ontology(relationships: &[(&str, &str, &str)]) -> OntologyDocument {
    let relationships: Vec<_> = relationships
        .iter()
        .map(|(rel_type, source, target)| json!({"type": rel_type, "source": source, "target": target}))
        .collect();
    serde_json::from_value(json!({
        "domain": {"id": "test", "name": "test"},
        "entity_types": [
            {"label": "Person", "pole_type": "PERSON"},
            {"label": "Company", "pole_type": "ORGANIZATION", "subtype": "COMPANY"},
            {"label": "City", "pole_type": "LOCATION", "subtype": "CITY"}
        ],
        "relationships": relationships
    }))
    .expect("valid ontology")
}

fn standard() -> OntologyDocument {
    ontology(&[
        ("EMPLOYED_BY", "Person", "Company"),
        ("LOCATED_IN", "Company", "City"),
    ])
}

fn entity(
    id: Option<&str>,
    name: &str,
    entity_type: &str,
    subtype: Option<&str>,
) -> ExtractedEntity {
    ExtractedEntity {
        id: id.map(str::to_owned),
        name: name.to_owned(),
        entity_type: entity_type.to_owned(),
        subtype: subtype.map(str::to_owned),
        ..ExtractedEntity::default()
    }
}

fn relation(
    source: &str,
    target: &str,
    rel_type: &str,
    ids: Option<(&str, &str)>,
) -> ExtractedRelation {
    ExtractedRelation {
        source: source.to_owned(),
        target: target.to_owned(),
        relation_type: rel_type.to_owned(),
        source_id: ids.map(|(s, _)| s.to_owned()),
        target_id: ids.map(|(_, t)| t.to_owned()),
        ..ExtractedRelation::default()
    }
}

fn ada_and_acme(relations: Vec<ExtractedRelation>) -> ExtractionResult {
    ExtractionResult {
        entities: vec![
            entity(Some("e1"), "Ada", "PERSON", None),
            entity(Some("e2"), "Acme", "ORGANIZATION", Some("COMPANY")),
        ],
        relations,
        preferences: vec![],
        source_text: Some("Ada works at Acme, which she founded.".to_owned()),
    }
}

fn mixed() -> ExtractionResult {
    ada_and_acme(vec![
        relation("Ada", "Acme", "EMPLOYED_BY", Some(("e1", "e2"))),
        relation("Ada", "Acme", "FOUNDED", Some(("e1", "e2"))),
    ])
}

fn violations(result: &ExtractionResult, doc: &OntologyDocument) -> Vec<ExtractedRelation> {
    result
        .validate_relations(doc, RelationValidationMode::Drop)
        .expect("drop never fails")
        .1
}

#[test]
fn warn_keeps_the_violation_and_reports_it() {
    let result = mixed();
    let (validated, violations) = result
        .validate_relations(&standard(), RelationValidationMode::Warn)
        .expect("warn never fails");
    assert_eq!(validated, result);
    let types: Vec<&str> = violations
        .iter()
        .map(|r| r.relation_type.as_str())
        .collect();
    assert_eq!(types, ["FOUNDED"]);
    assert_eq!(
        RelationValidationMode::default(),
        RelationValidationMode::Warn
    );
}

#[test]
fn drop_removes_only_the_violation() {
    let result = mixed();
    let (validated, violations) = result
        .validate_relations(&standard(), RelationValidationMode::Drop)
        .expect("drop never fails");
    let kept: Vec<&str> = validated
        .relations
        .iter()
        .map(|r| r.relation_type.as_str())
        .collect();
    assert_eq!(kept, ["EMPLOYED_BY"]);
    assert_eq!(violations.len(), 1);
    assert_eq!(validated.entities, result.entities);
    assert_eq!(validated.source_text, result.source_text);
    assert_eq!(result.relation_count(), 2);
}

#[test]
fn raise_names_the_offending_triple() {
    let error = mixed()
        .validate_relations(&standard(), RelationValidationMode::Raise)
        .expect_err("violations raise");
    let message = error.to_string();
    assert!(message.contains("Ada -[FOUNDED]-> Acme"), "{message}");
}

#[test]
fn raise_lists_at_most_ten_violations() {
    let relations = (0..12)
        .map(|i| relation("Ada", "Acme", &format!("BAD_{i}"), Some(("e1", "e2"))))
        .collect();
    let message = ada_and_acme(relations)
        .validate_relations(&standard(), RelationValidationMode::Raise)
        .expect_err("violations raise")
        .to_string();
    assert!(message.contains("12 relation(s)"), "{message}");
    assert!(message.contains("BAD_9"), "{message}");
    assert!(!message.contains("BAD_10"), "{message}");
}

#[test]
fn a_clean_result_is_returned_as_is_in_every_mode() {
    let clean = ada_and_acme(vec![relation(
        "Ada",
        "Acme",
        "EMPLOYED_BY",
        Some(("e1", "e2")),
    )]);
    for mode in [
        RelationValidationMode::Warn,
        RelationValidationMode::Drop,
        RelationValidationMode::Raise,
    ] {
        let (validated, violations) = clean.validate_relations(&standard(), mode).expect("clean");
        assert_eq!(validated, clean);
        assert!(violations.is_empty());
    }
}

#[test]
fn undeclared_relation_pattern_is_dropped() {
    let doc = ontology(&[("WORKS_AT", "Person", "Company")]);
    let result = ExtractionResult {
        entities: vec![
            entity(None, "Ada", "PERSON", None),
            entity(None, "London", "LOCATION", Some("CITY")),
        ],
        relations: vec![relation("Ada", "London", "LIVES_IN", None)],
        ..ExtractionResult::default()
    };
    let (validated, violations) = result
        .validate_relations(&doc, RelationValidationMode::Drop)
        .expect("drop");
    assert!(validated.relations.is_empty());
    assert_eq!(violations.len(), 1);
}

#[test]
fn ids_win_over_names_when_a_name_is_mentioned_twice() {
    let result = ExtractionResult {
        entities: vec![
            entity(Some("p"), "Ada", "PERSON", None),
            entity(Some("c"), "Acme", "LOCATION", Some("CITY")),
            entity(Some("o"), "Acme", "ORGANIZATION", Some("COMPANY")),
        ],
        relations: vec![
            relation("Ada", "Acme", "EMPLOYED_BY", Some(("p", "c"))),
            relation("Ada", "Acme", "EMPLOYED_BY", Some(("p", "o"))),
        ],
        ..ExtractionResult::default()
    };
    let (validated, violations) = result
        .validate_relations(&standard(), RelationValidationMode::Drop)
        .expect("drop");
    let kept: Vec<_> = validated
        .relations
        .iter()
        .map(|r| r.target_id.as_deref())
        .collect();
    assert_eq!(kept, [Some("o")]);
    let dropped: Vec<_> = violations.iter().map(|r| r.target_id.as_deref()).collect();
    assert_eq!(dropped, [Some("c")]);
}

#[test]
fn names_resolve_when_no_ids_are_present() {
    let result = ExtractionResult {
        entities: vec![
            entity(None, "Ada", "PERSON", None),
            entity(None, "Acme", "ORGANIZATION", Some("COMPANY")),
        ],
        relations: vec![relation(" ADA ", "acme", "EMPLOYED_BY", None)],
        ..ExtractionResult::default()
    };
    assert!(violations(&result, &standard()).is_empty());
}

#[test]
fn unresolvable_or_undeclared_endpoints_are_violations() {
    let ghost = ExtractionResult {
        entities: vec![entity(None, "Ada", "PERSON", None)],
        relations: vec![relation("Ada", "Ghost", "EMPLOYED_BY", None)],
        ..ExtractionResult::default()
    };
    assert_eq!(violations(&ghost, &standard()).len(), 1);

    let event = ExtractionResult {
        entities: vec![
            entity(Some("e1"), "Ada", "PERSON", None),
            entity(Some("e2"), "Launch", "EVENT", None),
        ],
        relations: vec![relation("Ada", "Launch", "EMPLOYED_BY", Some(("e1", "e2")))],
        ..ExtractionResult::default()
    };
    assert_eq!(violations(&event, &standard()).len(), 1);
}

#[test]
fn a_subtype_the_ontology_omits_falls_back_to_the_base_label() {
    let doc = ontology(&[("EMPLOYED_BY", "Person", "Company")]);
    let result = ExtractionResult {
        entities: vec![
            entity(Some("e1"), "Ada", "PERSON", Some("ALIAS")),
            entity(Some("e2"), "Acme", "ORGANIZATION", Some("COMPANY")),
        ],
        relations: vec![relation("Ada", "Acme", "EMPLOYED_BY", Some(("e1", "e2")))],
        ..ExtractionResult::default()
    };
    assert!(violations(&result, &doc).is_empty());
}

#[test]
fn direction_matters_and_type_case_does_not() {
    let reversed = ada_and_acme(vec![relation(
        "Acme",
        "Ada",
        "EMPLOYED_BY",
        Some(("e2", "e1")),
    )]);
    assert_eq!(violations(&reversed, &standard()).len(), 1);

    let lower = ada_and_acme(vec![relation(
        "Ada",
        "Acme",
        "employed_by",
        Some(("e1", "e2")),
    )]);
    assert!(violations(&lower, &standard()).is_empty());
}

#[test]
fn pass_through_without_relationships_or_relations() {
    let result = mixed();
    let (validated, violations) = result
        .validate_relations(&ontology(&[]), RelationValidationMode::Raise)
        .expect("no relationships declared");
    assert_eq!(validated, result);
    assert!(violations.is_empty());

    let entities_only = ExtractionResult {
        entities: vec![entity(None, "Ada", "PERSON", None)],
        ..ExtractionResult::default()
    };
    let (validated, violations) = entities_only
        .validate_relations(&standard(), RelationValidationMode::Raise)
        .expect("no relations");
    assert_eq!(validated, entities_only);
    assert!(violations.is_empty());
}

#[test]
fn loosely_spelled_types_match_on_both_sides() {
    for declared in ["works at", "Works-At", "works  at", "WORKS_AT"] {
        let doc = ontology(&[(declared, "Person", "Company")]);
        let result = ada_and_acme(vec![relation(
            "Ada",
            "Acme",
            "WORKS_AT",
            Some(("e1", "e2")),
        )]);
        assert!(violations(&result, &doc).is_empty(), "{declared:?}");
    }
    let doc = ontology(&[("WORKS_AT", "Person", "Company")]);
    let loose = ada_and_acme(vec![relation(
        "Ada",
        "Acme",
        "works at",
        Some(("e1", "e2")),
    )]);
    assert!(violations(&loose, &doc).is_empty());

    let doc = ontology(&[("works at", "Person", "Company")]);
    let other = ada_and_acme(vec![relation("Ada", "Acme", "FOUNDED", Some(("e1", "e2")))]);
    assert_eq!(violations(&other, &doc).len(), 1);
}

fn support_desk() -> OntologyDocument {
    serde_json::from_value(json!({
        "domain": {"id": "support-desk", "name": "support-desk"},
        "entity_types": [
            {"label": "SupportCase", "pole_type": "EVENT", "subtype": "TICKET"},
            {"label": "Customer", "pole_type": "PERSON", "subtype": "CUSTOMER"}
        ]
    }))
    .expect("valid ontology")
}

#[test]
fn the_ontology_label_counts_as_a_type_name() {
    let doc = support_desk();
    let cases = entity(None, "support cases", "EVENT", Some("TICKET"));
    assert!(is_type_name_mention(&cases, Some(&doc)));
    assert!(!is_type_name_mention(&cases, None));
}

#[test]
fn filter_drops_type_name_mentions_and_their_relations() {
    let doc = support_desk();
    let result = ExtractionResult {
        entities: vec![
            entity(None, "tickets", "EVENT", Some("TICKET")),
            entity(None, "TK-2210", "EVENT", Some("TICKET")),
            entity(None, "Grace Liu", "PERSON", Some("CUSTOMER")),
        ],
        relations: vec![
            relation("Grace Liu", "tickets", "OPENED", None),
            relation("Grace Liu", "TK-2210", "OPENED", None),
        ],
        ..ExtractionResult::default()
    };
    let filtered = result.filter_invalid_entities(Some(&doc));
    let names: Vec<&str> = filtered.entities.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["TK-2210", "Grace Liu"]);
    let pairs: Vec<(&str, &str)> = filtered
        .relations
        .iter()
        .map(|r| (r.source.as_str(), r.target.as_str()))
        .collect();
    assert_eq!(pairs, [("Grace Liu", "TK-2210")]);
}
