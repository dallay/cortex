//! Extraction results and the extractor/LLM ports (`extraction/base.py`,
//! `llm/protocol.py`).

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::error::{MemoryError, MemoryResult};
use crate::extraction_rules::{
    is_type_name_mention, is_valid_entity_name, normalize_relation_type,
};
use crate::ontology::OntologyView;

/// Free-form attributes an extractor attaches to an entity.
pub type EntityAttributes = serde_json::Map<String, serde_json::Value>;

const fn default_confidence() -> f64 {
    1.0
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(value: &bool) -> bool {
    !*value
}

/// Entity extracted from text (`ExtractedEntity`).
///
/// The fields added in 0.9.0 (`context`, `attributes`, `id`) default to empty
/// and are omitted from JSON when empty, so older payloads keep round-tripping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedEntity {
    pub name: String,
    #[serde(rename = "type")]
    pub entity_type: String,
    pub subtype: Option<String>,
    pub start_pos: Option<i64>,
    pub end_pos: Option<i64>,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
    /// Name of the stage that produced the entity (`"llm"`, `"spacy"`...).
    pub extractor: Option<String>,
    /// Surrounding context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    /// Additional attributes extracted for this entity.
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub attributes: EntityAttributes,
    /// Per-result mention id, scoped to one extraction call. Relations name
    /// their endpoints by it through `source_id`/`target_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl Default for ExtractedEntity {
    fn default() -> Self {
        Self {
            name: String::new(),
            entity_type: String::new(),
            subtype: None,
            start_pos: None,
            end_pos: None,
            confidence: default_confidence(),
            extractor: None,
            context: None,
            attributes: EntityAttributes::new(),
            id: None,
        }
    }
}

impl ExtractedEntity {
    /// Lowercased and trimmed name (`normalized_name`).
    pub fn normalized_name(&self) -> String {
        self.name.to_lowercase().trim().to_owned()
    }

    /// `TYPE:SUBTYPE` when a subtype is set, otherwise `TYPE` (`full_type`).
    pub fn full_type(&self) -> String {
        match self.subtype.as_deref() {
            Some(subtype) if !subtype.is_empty() => format!("{}:{subtype}", self.entity_type),
            _ => self.entity_type.clone(),
        }
    }

    /// Validate untrusted extraction evidence before provider calls or writes.
    /// spaCy offsets count Unicode characters, not UTF-8 bytes.
    pub fn validate(&self, text: &str) -> MemoryResult<()> {
        let invalid = || MemoryError::provider("extraction invalid entity");
        if self.name.trim().is_empty()
            || !self.confidence.is_finite()
            || !(0.0..=1.0).contains(&self.confidence)
            || !["PERSON", "OBJECT", "LOCATION", "EVENT", "ORGANIZATION"]
                .contains(&self.entity_type.as_str())
        {
            return Err(invalid());
        }
        match (self.start_pos, self.end_pos) {
            (None, None) if self.extractor.as_deref() != Some("spacy") => {}
            (Some(start), Some(end)) if 0 <= start && start < end => {
                let start = usize::try_from(start).map_err(|_| invalid())?;
                let end = usize::try_from(end).map_err(|_| invalid())?;
                if end > text.chars().count() {
                    return Err(invalid());
                }
                if self.extractor.as_deref() == Some("spacy") {
                    let surface: String = text.chars().skip(start).take(end - start).collect();
                    if surface.trim() != self.name {
                        return Err(invalid());
                    }
                }
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
}

/// Relation extracted from text (`ExtractedRelation`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedRelation {
    pub source: String,
    pub target: String,
    pub relation_type: String,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
    /// Mention id of the source entity in the same extraction call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Mention id of the target entity in the same extraction call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    /// Derived (for example an inverse mirror) rather than observed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub derived: bool,
}

impl Default for ExtractedRelation {
    fn default() -> Self {
        Self {
            source: String::new(),
            target: String::new(),
            relation_type: String::new(),
            confidence: default_confidence(),
            source_id: None,
            target_id: None,
            derived: false,
        }
    }
}

impl ExtractedRelation {
    /// `(source, relation_type, target)` (`as_triple`).
    pub fn as_triple(&self) -> (&str, &str, &str) {
        (&self.source, &self.relation_type, &self.target)
    }
}

/// Preference extracted from text (`ExtractedPreference`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedPreference {
    pub category: String,
    pub preference: String,
    pub context: Option<String>,
    #[serde(default = "default_confidence")]
    pub confidence: f64,
}

impl Default for ExtractedPreference {
    fn default() -> Self {
        Self {
            category: String::new(),
            preference: String::new(),
            context: None,
            confidence: default_confidence(),
        }
    }
}

/// How [`ExtractionResult::validate_relations`] treats violations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RelationValidationMode {
    /// Keep every relation and report the violations.
    #[default]
    Warn,
    /// Return a copy without the violations.
    Drop,
    /// Fail, naming at most the first ten violations.
    Raise,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub entities: Vec<ExtractedEntity>,
    pub relations: Vec<ExtractedRelation>,
    pub preferences: Vec<ExtractedPreference>,
    pub source_text: Option<String>,
}

impl ExtractionResult {
    pub const fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.relations.is_empty() && self.preferences.is_empty()
    }

    pub const fn entity_count(&self) -> usize {
        self.entities.len()
    }

    pub const fn relation_count(&self) -> usize {
        self.relations.len()
    }

    pub const fn preference_count(&self) -> usize {
        self.preferences.len()
    }

    /// Entities grouped by exact type, in first-seen type order.
    pub fn entities_by_type(&self) -> Vec<(String, Vec<ExtractedEntity>)> {
        let mut groups: Vec<(String, Vec<ExtractedEntity>)> = Vec::new();
        for entity in &self.entities {
            match groups
                .iter_mut()
                .find(|(key, _)| *key == entity.entity_type)
            {
                Some((_, members)) => members.push(entity.clone()),
                None => groups.push((entity.entity_type.clone(), vec![entity.clone()])),
            }
        }
        groups
    }

    /// Entities of one type, compared case-insensitively.
    pub fn get_entities_of_type(&self, entity_type: &str) -> Vec<&ExtractedEntity> {
        let wanted = entity_type.to_uppercase();
        self.entities
            .iter()
            .filter(|entity| entity.entity_type.to_uppercase() == wanted)
            .collect()
    }

    /// A copy without invalid names or type-name mentions, and without the
    /// relations whose endpoints no longer name a kept entity
    /// (`filter_invalid_entities`).
    pub fn filter_invalid_entities(&self, ontology: Option<&dyn OntologyView>) -> Self {
        let entities: Vec<ExtractedEntity> = self
            .entities
            .iter()
            .filter(|e| is_valid_entity_name(&e.name) && !is_type_name_mention(e, ontology))
            .cloned()
            .collect();
        let names: std::collections::HashSet<String> = entities
            .iter()
            .map(ExtractedEntity::normalized_name)
            .collect();
        let relations = self
            .relations
            .iter()
            .filter(|r| {
                names.contains(r.source.to_lowercase().trim())
                    && names.contains(r.target.to_lowercase().trim())
            })
            .cloned()
            .collect();
        Self {
            entities,
            relations,
            preferences: self.preferences.clone(),
            source_text: self.source_text.clone(),
        }
    }

    /// Check every relation against the ontology's endpoint typing
    /// (`validate_relations`).
    ///
    /// A relation violates the ontology when its normalized type is not
    /// declared, an endpoint does not resolve to an entity of this result (by
    /// mention id first, then by normalized name), or the endpoint labels are
    /// not a declared pattern. Type names are compared through
    /// [`normalize_relation_type`] on both sides.
    ///
    /// Returns the result to use and the violations. Warn mode keeps the
    /// violations; logging them is left to the caller (this crate does not
    /// log). The raise error omits the ontology name, which the view does not
    /// expose.
    ///
    /// # Errors
    ///
    /// In [`RelationValidationMode::Raise`], an invalid-input error listing at
    /// most the first ten violations.
    pub fn validate_relations(
        &self,
        ontology: &dyn OntologyView,
        mode: RelationValidationMode,
    ) -> MemoryResult<(Self, Vec<ExtractedRelation>)> {
        let patterns = ontology.patterns();
        if patterns.is_empty() || self.relations.is_empty() {
            return Ok((self.clone(), Vec::new()));
        }

        let mut by_id: std::collections::HashMap<&str, &ExtractedEntity> =
            std::collections::HashMap::new();
        for entity in &self.entities {
            if let Some(id) = entity.id.as_deref() {
                // Upstream builds a dict, so the last entity with an id wins.
                by_id.insert(id, entity);
            }
        }
        let mut by_name: std::collections::HashMap<String, &ExtractedEntity> =
            std::collections::HashMap::new();
        for entity in &self.entities {
            by_name.entry(entity.normalized_name()).or_insert(entity);
        }
        let declared_types: std::collections::HashSet<String> = patterns
            .iter()
            .map(|(_, rel_type, _)| normalize_relation_type(rel_type))
            .collect();
        let permitted: std::collections::HashSet<(String, String, String)> = patterns
            .iter()
            .map(|(source, rel_type, target)| {
                (
                    source.to_lowercase(),
                    normalize_relation_type(rel_type),
                    target.to_lowercase(),
                )
            })
            .collect();

        let endpoint_label = |mention_id: Option<&str>, name: &str| -> Option<String> {
            let entity = mention_id
                .and_then(|id| by_id.get(id).copied())
                .or_else(|| by_name.get(name.to_lowercase().trim()).copied())?;
            ontology.label_for(&entity.entity_type, entity.subtype.as_deref())
        };

        let mut kept = Vec::new();
        let mut violations = Vec::new();
        for relation in &self.relations {
            let rel_type = normalize_relation_type(&relation.relation_type);
            let permitted = declared_types.contains(&rel_type)
                && match (
                    endpoint_label(relation.source_id.as_deref(), &relation.source),
                    endpoint_label(relation.target_id.as_deref(), &relation.target),
                ) {
                    (Some(source), Some(target)) => permitted.contains(&(
                        source.to_lowercase(),
                        rel_type,
                        target.to_lowercase(),
                    )),
                    _ => false,
                };
            if permitted {
                kept.push(relation.clone());
            } else {
                violations.push(relation.clone());
            }
        }

        if violations.is_empty() {
            return Ok((self.clone(), violations));
        }
        match mode {
            RelationValidationMode::Raise => {
                let summary = violations
                    .iter()
                    .take(10)
                    .map(|r| format!("{} -[{}]-> {}", r.source, r.relation_type, r.target))
                    .collect::<Vec<_>>()
                    .join(", ");
                Err(MemoryError::invalid(format!(
                    "{} relation(s) are not permitted by the ontology: {summary}",
                    violations.len()
                )))
            }
            RelationValidationMode::Drop => Ok((
                Self {
                    entities: self.entities.clone(),
                    relations: kept,
                    preferences: self.preferences.clone(),
                    source_text: self.source_text.clone(),
                },
                violations,
            )),
            RelationValidationMode::Warn => Ok((self.clone(), violations)),
        }
    }
}

/// Per-call overrides for [`EntityExtractor::extract`].
#[derive(Debug, Clone, Default)]
pub struct ExtractOptions {
    pub entity_types: Option<Vec<String>>,
    pub extract_relations: Option<bool>,
    pub extract_preferences: Option<bool>,
}

/// Entity/relation/preference extraction stage (`EntityExtractor`).
#[async_trait]
pub trait EntityExtractor: Send + Sync {
    async fn extract(&self, text: &str, options: &ExtractOptions)
        -> MemoryResult<ExtractionResult>;
}

/// Opt-in message ingestion mode. Absence preserves legacy no-extraction behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtractionMode {
    Auto,
    Skip,
    Explicit,
}

/// Evidence recorded by the single MENTIONS writer, never private reasoning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MentionProvenance {
    pub confidence: f64,
    pub start_pos: Option<i64>,
    pub end_pos: Option<i64>,
    pub derived: bool,
    pub extractor: Option<String>,
    pub support: i64,
    pub source_message_ids: Vec<uuid::Uuid>,
    pub evidence: Option<String>,
}

impl Default for MentionProvenance {
    fn default() -> Self {
        Self {
            confidence: 1.0,
            start_pos: None,
            end_pos: None,
            derived: false,
            extractor: None,
            support: 1,
            source_message_ids: Vec::new(),
            evidence: None,
        }
    }
}

/// One chat message sent to an LLM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_owned(),
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_owned(),
            content: content.into(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CompletionOptions {
    pub temperature: f64,
    /// Ask the provider for a JSON object response when it supports it.
    pub json_object: bool,
}

/// Chat-completion provider (`LLMProvider.complete`).
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn complete(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(name: &str, entity_type: &str) -> ExtractedEntity {
        ExtractedEntity {
            name: name.to_owned(),
            entity_type: entity_type.to_owned(),
            subtype: None,
            start_pos: None,
            end_pos: None,
            confidence: 0.9,
            extractor: None,
            ..Default::default()
        }
    }

    #[test]
    fn validation_accepts_entities_without_offsets() {
        assert!(entity("Ada", "PERSON").validate("Ada works here").is_ok());
    }

    #[test]
    fn validation_rejects_blank_names_unknown_types_and_bad_confidence() {
        let blank = entity("", "PERSON");
        assert!(blank.validate("text").is_err());

        let unknown_type = entity("Ada", "ROBOT");
        assert!(unknown_type.validate("text").is_err());

        let mut too_high = entity("Ada", "PERSON");
        too_high.confidence = 1.5;
        assert!(too_high.validate("text").is_err());

        let mut negative = entity("Ada", "PERSON");
        negative.confidence = -0.1;
        assert!(negative.validate("text").is_err());

        let mut not_finite = entity("Ada", "PERSON");
        not_finite.confidence = f64::NAN;
        assert!(not_finite.validate("text").is_err());
    }

    #[test]
    fn validation_rejects_partial_offsets() {
        let mut only_start = entity("Ada", "PERSON");
        only_start.start_pos = Some(0);
        assert!(only_start.validate("Ada").is_err());

        let mut only_end = entity("Ada", "PERSON");
        only_end.end_pos = Some(3);
        assert!(only_end.validate("Ada").is_err());
    }

    #[test]
    fn validation_rejects_inverted_and_out_of_range_offsets() {
        let mut inverted = entity("Ada", "PERSON");
        inverted.start_pos = Some(2);
        inverted.end_pos = Some(2);
        assert!(inverted.validate("Ada").is_err());

        let mut negative = entity("Ada", "PERSON");
        negative.start_pos = Some(-1);
        negative.end_pos = Some(3);
        assert!(negative.validate("Ada").is_err());

        let mut beyond_text = entity("Ada", "PERSON");
        beyond_text.start_pos = Some(0);
        beyond_text.end_pos = Some(99);
        assert!(beyond_text.validate("Ada").is_err());
    }

    #[test]
    fn validation_requires_offsets_for_spacy_entities() {
        let mut spacy = entity("Ada", "PERSON");
        spacy.extractor = Some("spacy".to_owned());
        assert!(spacy.validate("Ada works here").is_err());
    }

    #[test]
    fn validation_checks_spacy_offsets_against_the_surface() {
        let mut spacy = entity("Ada", "PERSON");
        spacy.extractor = Some("spacy".to_owned());
        spacy.start_pos = Some(0);
        spacy.end_pos = Some(3);
        assert!(spacy.validate("Ada works here").is_ok());

        let mut mismatch = entity("Grace", "PERSON");
        mismatch.extractor = Some("spacy".to_owned());
        mismatch.start_pos = Some(0);
        mismatch.end_pos = Some(3);
        assert!(mismatch.validate("Ada works here").is_err());
    }

    #[test]
    fn validation_counts_unicode_characters_not_bytes() {
        let mut spacy = entity("Añe", "PERSON");
        spacy.extractor = Some("spacy".to_owned());
        spacy.start_pos = Some(0);
        spacy.end_pos = Some(3);
        assert!(spacy.validate("Añe is here").is_ok());
    }

    #[test]
    fn extraction_result_is_empty_only_without_any_payload() {
        assert!(ExtractionResult::default().is_empty());

        let mut with_entity = ExtractionResult::default();
        with_entity.entities.push(entity("Ada", "PERSON"));
        assert!(!with_entity.is_empty());

        let mut with_relation = ExtractionResult::default();
        with_relation.relations.push(ExtractedRelation {
            source: "Ada".to_owned(),
            target: "Analytical Engine".to_owned(),
            relation_type: "WORKS_ON".to_owned(),
            confidence: 0.8,
            ..Default::default()
        });
        assert!(!with_relation.is_empty());

        let mut with_preference = ExtractionResult::default();
        with_preference.preferences.push(ExtractedPreference {
            category: "ui".to_owned(),
            preference: "dark mode".to_owned(),
            context: None,
            confidence: 0.7,
        });
        assert!(!with_preference.is_empty());
    }

    #[test]
    fn mention_provenance_defaults_to_confident_single_support() {
        let provenance = MentionProvenance::default();
        assert!((provenance.confidence - 1.0).abs() < f64::EPSILON);
        assert_eq!(provenance.start_pos, None);
        assert_eq!(provenance.end_pos, None);
        assert!(!provenance.derived);
        assert_eq!(provenance.extractor, None);
        assert_eq!(provenance.support, 1);
        assert!(provenance.source_message_ids.is_empty());
        assert_eq!(provenance.evidence, None);
    }

    #[test]
    fn chat_messages_use_fixed_roles() {
        assert_eq!(ChatMessage::system("be brief").role, "system");
        assert_eq!(ChatMessage::system("be brief").content, "be brief");
        assert_eq!(ChatMessage::user("hello").role, "user");
        assert_eq!(ChatMessage::user("hello").content, "hello");
    }

    #[test]
    fn extraction_options_default_to_no_overrides() {
        let options = ExtractOptions::default();
        assert_eq!(options.entity_types, None);
        assert_eq!(options.extract_relations, None);
        assert_eq!(options.extract_preferences, None);
    }

    #[test]
    fn completion_options_default_to_deterministic_defaults() {
        let options = CompletionOptions::default();
        assert!((options.temperature - 0.0).abs() < f64::EPSILON);
        assert!(!options.json_object);
    }
}
