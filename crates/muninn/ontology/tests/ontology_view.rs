//! `OntologyDocument` seen through the core `OntologyView` port.
use muninn_core::ontology::OntologyView;
use muninn_ontology::models::{EntityTypeDef, OntologyDocument};
use std::collections::HashMap;

fn custom() -> OntologyDocument {
    let mut document = muninn_ontology::builtin::poleo_ontology();
    let mut aliases = HashMap::new();
    aliases.insert("Acme Corp".to_owned(), vec!["Acme".to_owned()]);
    document.entity_types.push(EntityTypeDef {
        label: "Vendor".to_owned(),
        pole_type: "organization".to_owned(),
        subtype: Some("vendor".to_owned()),
        color: None,
        icon: None,
        properties: Vec::new(),
        description: None,
        aliases,
        threshold: None,
        resolution_threshold: Some(0.95),
        review_threshold: Some(0.8),
    });
    document
}

#[test]
fn view_reports_labels_types_and_thresholds() {
    let document = custom();
    let view: &dyn OntologyView = &document;
    assert_eq!(
        view.label_for("ORGANIZATION", Some("VENDOR")).as_deref(),
        Some("Vendor")
    );
    assert!(view.declares("PERSON", None));
    let vendor = view.entity_type("vendor").expect("declared");
    assert_eq!(vendor.pole_type, "ORGANIZATION");
    assert_eq!(vendor.subtype.as_deref(), Some("VENDOR"));
    assert_eq!(vendor.resolution_threshold, Some(0.95));
    assert_eq!(
        vendor.aliases,
        vec![("Acme Corp".to_owned(), vec!["Acme".to_owned()])]
    );
}

#[test]
fn view_patterns_match_the_document() {
    let document = custom();
    let view: &dyn OntologyView = &document;
    assert_eq!(view.patterns().len(), document.patterns().len());
    assert_eq!(
        view.declares_relationships(),
        !document.relationships.is_empty()
    );
}
