//! Label mapping, domain schemas and templates (agent-memory 0.9.0
//! `extraction/label_mapping.py`, `extraction/domain_schemas.py`,
//! `ontology/compile.py` and `ontology/builtin.py`).

use muninn_ontology::builtin::{get_template, list_templates};
use muninn_ontology::compile::label_map;
use muninn_ontology::domain_schemas::{get_schema, list_schemas, DEFAULT_POLEO_LABELS};
use muninn_ontology::label_mapping::{
    map_label_to_poleo, map_label_to_poleo_with, DEFAULT_LABEL_MAPPING, POLEO_TYPE_NAMES,
};
use std::collections::HashMap;

fn pair(pole: &str, subtype: Option<&str>) -> (String, Option<String>) {
    (pole.to_owned(), subtype.map(str::to_owned))
}

#[test]
fn label_mapping_keeps_subtypes() {
    assert_eq!(
        map_label_to_poleo("company"),
        pair("ORGANIZATION", Some("COMPANY"))
    );
    assert_eq!(map_label_to_poleo("Person"), pair("PERSON", None));
    assert_eq!(map_label_to_poleo("gadget"), pair("OBJECT", Some("GADGET")));
}

#[test]
fn the_table_is_the_verbatim_upstream_table() {
    assert_eq!(DEFAULT_LABEL_MAPPING.len(), 61);
    let lookup = |label: &str| {
        DEFAULT_LABEL_MAPPING
            .iter()
            .find(|(l, _, _)| *l == label)
            .map(|(_, pole, sub)| (*pole, *sub))
    };
    assert_eq!(lookup("individual"), Some(("PERSON", Some("INDIVIDUAL"))));
    assert_eq!(
        lookup("educational institution"),
        Some(("ORGANIZATION", Some("EDUCATIONAL")))
    );
    assert_eq!(lookup("phone number"), Some(("OBJECT", Some("PHONE"))));
    assert_eq!(lookup("tv_show"), Some(("OBJECT", Some("TV_SHOW"))));
    assert_eq!(lookup("date"), Some(("EVENT", Some("DATE"))));
    assert_eq!(lookup("customer"), None);
    let mut labels: Vec<&str> = DEFAULT_LABEL_MAPPING.iter().map(|(l, _, _)| *l).collect();
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(labels.len(), 61, "labels are unique");
    assert!(DEFAULT_LABEL_MAPPING
        .iter()
        .all(|(l, pole, _)| *l == l.to_lowercase() && POLEO_TYPE_NAMES.contains(pole)));
}

#[test]
fn table_first_then_pole_names_then_object_fallback() {
    assert_eq!(
        map_label_to_poleo("Phone Number"),
        pair("OBJECT", Some("PHONE"))
    );
    assert_eq!(map_label_to_poleo("EVENT"), pair("EVENT", None));
    assert_eq!(
        map_label_to_poleo("organization"),
        pair("ORGANIZATION", None)
    );
    assert_eq!(
        map_label_to_poleo("customer"),
        pair("OBJECT", Some("CUSTOMER"))
    );
    assert_eq!(map_label_to_poleo("Widget"), pair("OBJECT", Some("WIDGET")));

    let mut custom = HashMap::new();
    custom.insert("widget".to_owned(), pair("OBJECT", Some("DEVICE")));
    assert_eq!(
        map_label_to_poleo_with("Widget", &custom),
        pair("OBJECT", Some("DEVICE"))
    );
    assert_eq!(
        map_label_to_poleo_with("company", &custom),
        pair("OBJECT", Some("COMPANY"))
    );
    assert_eq!(
        map_label_to_poleo_with("person", &custom),
        pair("PERSON", None)
    );
}

#[test]
fn label_map_layers_the_ontology_over_the_default_table() {
    let mut doc = get_template("poleo").expect("built-in");
    doc.entity_types.push(
        serde_json::from_value(serde_json::json!({
            "label": "Company", "pole_type": "organization", "subtype": "vendor"
        }))
        .expect("entity type"),
    );
    let map = label_map(&doc);
    assert_eq!(
        map.get("company"),
        Some(&pair("ORGANIZATION", Some("VENDOR")))
    );
    assert_eq!(map.get("person"), Some(&pair("PERSON", None)));
    assert_eq!(
        map.get("phone number"),
        Some(&pair("OBJECT", Some("PHONE")))
    );
    assert_eq!(map.len(), 61);
}

#[test]
fn unknown_templates_are_errors() {
    assert!(list_templates().contains(&"poleo"));
    assert_eq!(get_template("poleo").expect("known").domain.id, "poleo");
    let error = get_template("nope").expect_err("unknown");
    assert!(
        error.to_string().contains("Unknown ontology template"),
        "{error}"
    );
}

#[test]
fn the_eight_domain_schemas() {
    assert_eq!(
        list_schemas(),
        [
            "poleo",
            "podcast",
            "news",
            "scientific",
            "business",
            "entertainment",
            "medical",
            "legal"
        ]
    );
    let podcast = get_schema("podcast").expect("known");
    assert_eq!(podcast.name, "podcast");
    assert_eq!(podcast.entity_types.len(), 10);
    assert_eq!(
        podcast.entity_types[0],
        (
            "person".to_owned(),
            "A person mentioned in the podcast, including hosts, guests, and people discussed"
                .to_owned()
        )
    );
    assert!(podcast.relation_types.is_empty());
    let counts: Vec<usize> = list_schemas()
        .iter()
        .map(|name| get_schema(name).unwrap().entity_types.len())
        .collect();
    assert_eq!(counts, [5, 10, 5, 7, 6, 8, 7, 7]);

    let error = get_schema("finance").expect_err("unknown");
    let message = error.to_string();
    assert!(message.contains("Unknown schema 'finance'"), "{message}");
    assert!(message.contains("poleo, podcast, news"), "{message}");
}

#[test]
fn a_domain_schema_converts_to_an_ontology_in_catalog_order() {
    let doc = get_schema("legal").unwrap().to_ontology(None);
    let labels: Vec<(&str, &str, Option<&str>)> = doc
        .entity_types
        .iter()
        .map(|et| {
            (
                et.label.as_str(),
                et.pole_type.as_str(),
                et.subtype.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        labels,
        [
            ("case", "EVENT", Some("CASE")),
            ("person", "PERSON", None),
            ("organization", "ORGANIZATION", None),
            ("law", "OBJECT", Some("LAW")),
            ("court", "ORGANIZATION", Some("COURT")),
            ("date", "EVENT", Some("DATE")),
            ("monetary_amount", "OBJECT", Some("MONETARY_AMOUNT")),
        ]
    );
    assert_eq!(doc.domain.id, "legal");
    assert_eq!(
        doc.entity_types[0].description.as_deref(),
        Some("A legal case or lawsuit")
    );
}

#[test]
fn default_poleo_labels() {
    assert_eq!(DEFAULT_POLEO_LABELS.len(), 17);
    assert_eq!(
        DEFAULT_POLEO_LABELS[..5],
        ["person", "organization", "location", "event", "object"]
    );
    assert_eq!(DEFAULT_POLEO_LABELS[16], "transaction");
}
