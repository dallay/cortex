//! Read-only view of an ontology for extraction, resolution and ingest.
//!
//! `muninn-ontology` owns the document model and depends on the persistence
//! adapter, so application services cannot depend on it directly. They read
//! the few facts they need through this port, which `OntologyDocument`
//! implements.

/// One declared entity type, as resolution and the extractor builder see it.
#[derive(Debug, Clone, PartialEq)]
pub struct OntologyEntityType {
    pub label: String,
    /// POLE+O type, uppercased.
    pub pole_type: String,
    /// Subtype, uppercased.
    pub subtype: Option<String>,
    /// Canonical name -> known surface forms (the resolution gazetteer).
    pub aliases: Vec<(String, Vec<String>)>,
    pub resolution_threshold: Option<f64>,
    pub review_threshold: Option<f64>,
}

/// The ontology facts extraction and resolution read.
pub trait OntologyView: Send + Sync {
    /// Declared label for a POLE+O pair (`OntologyDocument.label_for`).
    fn label_for(&self, pole_type: &str, subtype: Option<&str>) -> Option<String>;

    /// Declared entity types, in declaration order.
    fn entity_types(&self) -> Vec<OntologyEntityType>;

    /// Every declared `(source_label, relation_type, target_label)` pattern.
    fn patterns(&self) -> Vec<(String, String, String)>;

    /// Whether the ontology declares an entity type for this pair.
    fn declares(&self, pole_type: &str, subtype: Option<&str>) -> bool {
        self.label_for(pole_type, subtype).is_some()
    }

    /// Whether any relationship is declared. Relation validation is a no-op
    /// without one, as upstream.
    fn declares_relationships(&self) -> bool {
        !self.patterns().is_empty()
    }

    /// The ontology's domain id (`OntologyDocument.domain.id`), when known.
    /// LLM extraction keeps the POLE+O payload for the `poleo` domain.
    fn domain_id(&self) -> Option<String> {
        None
    }

    /// Declared relationship types, uppercased and deduplicated in
    /// declaration order.
    fn relation_types(&self) -> Vec<String> {
        let mut types: Vec<String> = Vec::new();
        for (_, relation, _) in self.patterns() {
            let relation = relation.to_uppercase();
            if !types.contains(&relation) {
                types.push(relation);
            }
        }
        types
    }

    /// The declared type for a label (case-insensitive).
    fn entity_type(&self, label: &str) -> Option<OntologyEntityType> {
        let wanted = label.to_lowercase();
        self.entity_types()
            .into_iter()
            .find(|entity_type| entity_type.label.to_lowercase() == wanted)
    }
}
