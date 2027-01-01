//! LLM entity extractor (`extraction/llm_extractor.py`).
//!
//! Follows upstream's prompt-engineered JSON path: same prompt, system
//! message, POLE+O subtypes, type mapping and payload filtering. Upstream
//! prefers provider-native structured outputs when available; Muninn asks
//! for a JSON object response and validates it against the same payload
//! shape.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use muninn_core::extraction::{
    ChatMessage, CompletionOptions, EntityExtractor, ExtractOptions, ExtractedEntity,
    ExtractedPreference, ExtractedRelation, ExtractionResult, LlmProvider,
};
use muninn_core::ontology::OntologyView;
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;

pub const DEFAULT_ENTITY_TYPES: [&str; 5] =
    ["PERSON", "ORGANIZATION", "LOCATION", "EVENT", "OBJECT"];

/// Upstream `POLEO_SUBTYPES`.
pub fn poleo_subtypes() -> HashMap<String, Vec<String>> {
    [
        ("PERSON", &["INDIVIDUAL", "ALIAS", "PERSONA"][..]),
        (
            "OBJECT",
            &[
                "VEHICLE", "PHONE", "EMAIL", "DOCUMENT", "DEVICE", "WEAPON", "PRODUCT",
            ][..],
        ),
        (
            "LOCATION",
            &[
                "ADDRESS", "CITY", "REGION", "COUNTRY", "LANDMARK", "FACILITY",
            ][..],
        ),
        (
            "EVENT",
            &[
                "INCIDENT",
                "MEETING",
                "TRANSACTION",
                "COMMUNICATION",
                "DATE",
                "TIME",
            ][..],
        ),
        (
            "ORGANIZATION",
            &["COMPANY", "NONPROFIT", "GOVERNMENT", "EDUCATIONAL", "GROUP"][..],
        ),
    ]
    .into_iter()
    .map(|(kind, subtypes)| {
        (
            kind.to_owned(),
            subtypes.iter().map(|s| (*s).to_owned()).collect(),
        )
    })
    .collect()
}

pub const DEFAULT_EXTRACTION_PROMPT: &str = r#"Extract entities, relationships, and preferences from the following text.

## Entity Types
Extract entities of these types:
{entity_types}

{subtype_info}

## Output Format
Return a JSON object with this structure:
{
    "entities": [
        {"name": "entity name", "type": "ENTITY_TYPE", "subtype": "SUBTYPE or null", "confidence": 0.9}
    ],
    "relations": [
        {"source": "entity1", "target": "entity2", "relation_type": "relationship type", "confidence": 0.8}
    ],
    "preferences": [
        {"category": "category", "preference": "the preference", "context": "when/where it applies", "confidence": 0.85}
    ]
}

## Guidelines
- PERSON: Individuals, people mentioned by name or role
- OBJECT: Physical or digital items (vehicles, phones, documents, devices)
- LOCATION: Places, addresses, geographic areas, landmarks
- EVENT: Incidents, meetings, transactions, things that happened
- ORGANIZATION: Companies, groups, institutions

For relations:
- Identify how entities are connected
- Use clear relationship types (WORKS_AT, LIVES_IN, OWNS, ATTENDED, KNOWS, etc.)
- Only include relations between entities in the entities list

For preferences:
- User preferences, likes, dislikes, opinions
- Categories: food, music, communication, style, technology, etc.

Confidence: 0.0-1.0 based on certainty of extraction

## Text to Analyze
{text}

Return only valid JSON, no other text."#;

const SYSTEM_MESSAGE: &str = "You are an expert at extracting structured information from text. \
You follow the configured entity-type schema. Always respond with valid JSON.";

#[derive(Deserialize)]
struct Payload {
    #[serde(default)]
    entities: Vec<EntityPayload>,
    #[serde(default)]
    relations: Vec<RelationPayload>,
    #[serde(default)]
    preferences: Vec<PreferencePayload>,
}

#[derive(Deserialize)]
struct EntityPayload {
    name: String,
    #[serde(rename = "type", default)]
    entity_type: Option<String>,
    #[serde(default)]
    subtype: Option<String>,
    #[serde(default = "one")]
    confidence: f64,
}

#[derive(Deserialize)]
struct RelationPayload {
    source: String,
    target: String,
    relation_type: String,
    #[serde(default = "one")]
    confidence: f64,
}

#[derive(Deserialize)]
struct PreferencePayload {
    category: String,
    preference: String,
    #[serde(default)]
    context: Option<String>,
    #[serde(default = "one")]
    confidence: f64,
}

const fn one() -> f64 {
    1.0
}

/// Ontology guidance for the prompt (`LLMEntityExtractor(ontology=...)`).
///
/// `muninn-ontology` depends on the persistence adapter, so this crate
/// cannot render the ontology itself: the composition root passes the
/// compiled `prompt_fragment` (rendered with the extractor's
/// `extract_relations` flag, as upstream) together with the ontology view the
/// declared types and subtypes come from.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmOntology {
    entity_types: Vec<String>,
    subtypes: HashMap<String, Vec<String>>,
    prompt_fragment: String,
}

impl LlmOntology {
    pub fn new(ontology: &dyn OntologyView, prompt_fragment: impl Into<String>) -> Self {
        let mut entity_types: Vec<String> = Vec::new();
        let mut subtypes: HashMap<String, Vec<String>> = HashMap::new();
        for entity_type in ontology.entity_types() {
            let pole = entity_type.pole_type.to_uppercase();
            if !entity_types.contains(&pole) {
                entity_types.push(pole.clone());
            }
            if let Some(subtype) = entity_type.subtype {
                let bucket = subtypes.entry(pole).or_default();
                let subtype = subtype.to_uppercase();
                if !bucket.contains(&subtype) {
                    bucket.push(subtype);
                }
            }
        }
        Self {
            entity_types,
            subtypes,
            prompt_fragment: prompt_fragment.into(),
        }
    }
}

/// Wrapper for the ontology fragment in the `{subtype_info}` slot
/// (upstream `ONTOLOGY_INFO_TEMPLATE`).
const ONTOLOGY_INFO_TEMPLATE: &str = "
The graph is governed by this ontology. Use only the entity types and
relationship names it declares; emit the POLE+O type shown in parentheses as
``type`` and the part after the colon (when present) as ``subtype``. Emit a
relation only when the ontology declares that exact source/target pair.

{fragment}
";

/// Constructor arguments of upstream `LLMEntityExtractor`.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmExtractorOptions {
    /// Types to emit. `None` or empty: the ontology's POLE+O types, else
    /// the POLE+O defaults.
    pub entity_types: Option<Vec<String>>,
    /// Per-type subtype hints. `None`: the ontology's subtypes, else the
    /// POLE+O table.
    pub subtypes: Option<HashMap<String, Vec<String>>>,
    /// Prompt template override, in Python `str.format` syntax with the
    /// `{entity_types}`, `{subtype_info}` and `{text}` slots.
    pub extraction_prompt: Option<String>,
    pub temperature: f64,
    pub extract_relations: bool,
    pub extract_preferences: bool,
    pub ontology: Option<LlmOntology>,
}

impl Default for LlmExtractorOptions {
    fn default() -> Self {
        Self {
            entity_types: None,
            subtypes: None,
            extraction_prompt: None,
            temperature: 0.0,
            extract_relations: true,
            extract_preferences: true,
            ontology: None,
        }
    }
}

pub struct LlmEntityExtractor {
    provider: Arc<dyn LlmProvider>,
    entity_types: Vec<String>,
    subtypes: HashMap<String, Vec<String>>,
    extraction_prompt: Option<String>,
    ontology_fragment: Option<String>,
    extract_relations: bool,
    extract_preferences: bool,
    temperature: f64,
}

impl LlmEntityExtractor {
    /// Build an extractor with upstream constructor semantics.
    ///
    /// # Errors
    ///
    /// An invalid-input error when `extraction_prompt` is not a valid
    /// template. The message never repeats the template.
    pub fn new(provider: Arc<dyn LlmProvider>, options: LlmExtractorOptions) -> MemoryResult<Self> {
        if let Some(template) = &options.extraction_prompt {
            format_template(
                template,
                &[("entity_types", ""), ("subtype_info", ""), ("text", "")],
            )?;
        }
        let explicit_types = options.entity_types.filter(|types| !types.is_empty());
        let (entity_types, subtypes, ontology_fragment) = match options.ontology {
            Some(ontology) => {
                let types = explicit_types.unwrap_or_else(|| {
                    if ontology.entity_types.is_empty() {
                        default_entity_types()
                    } else {
                        ontology.entity_types
                    }
                });
                (
                    types,
                    options.subtypes.unwrap_or(ontology.subtypes),
                    Some(ontology.prompt_fragment),
                )
            }
            None => (
                explicit_types.unwrap_or_else(default_entity_types),
                options.subtypes.unwrap_or_else(poleo_subtypes),
                None,
            ),
        };
        Ok(Self {
            provider,
            entity_types,
            subtypes,
            extraction_prompt: options.extraction_prompt,
            ontology_fragment,
            extract_relations: options.extract_relations,
            extract_preferences: options.extract_preferences,
            temperature: options.temperature,
        })
    }

    /// POLE+O configuration (`LLMEntityExtractor.for_poleo`).
    pub fn for_poleo(provider: Arc<dyn LlmProvider>) -> Self {
        Self {
            provider,
            entity_types: default_entity_types(),
            subtypes: poleo_subtypes(),
            extraction_prompt: None,
            ontology_fragment: None,
            extract_relations: true,
            extract_preferences: true,
            temperature: 0.0,
        }
    }

    /// Custom entity types without subtype hints
    /// (`LLMEntityExtractor.for_custom_types`). An empty list keeps the
    /// POLE+O defaults, as upstream.
    pub fn for_custom_types(provider: Arc<dyn LlmProvider>, entity_types: Vec<String>) -> Self {
        let entity_types = if entity_types.is_empty() {
            default_entity_types()
        } else {
            entity_types
        };
        Self {
            subtypes: HashMap::new(),
            entity_types,
            ..Self::for_poleo(provider)
        }
    }

    /// Stage name in a pipeline.
    #[allow(clippy::unused_self)]
    pub const fn name(&self) -> &'static str {
        "llm"
    }

    /// The configured entity types.
    pub fn entity_types(&self) -> &[String] {
        &self.entity_types
    }

    /// The prompt for one call.
    pub fn build_prompt(&self, text: &str, types: &[String]) -> String {
        let subtype_info = self.subtype_info(types);
        let entity_types = types.join(", ");
        match &self.extraction_prompt {
            // Validated at construction, so formatting cannot fail here.
            Some(template) => format_template(
                template,
                &[
                    ("entity_types", &entity_types),
                    ("subtype_info", &subtype_info),
                    ("text", text),
                ],
            )
            .unwrap_or_default(),
            // The text goes in last so its content is never treated as a slot.
            None => DEFAULT_EXTRACTION_PROMPT
                .replace(slot("entity_types").as_str(), &entity_types)
                .replace(slot("subtype_info").as_str(), &subtype_info)
                .replace(slot("text").as_str(), text),
        }
    }

    /// Upstream `_build_subtype_info`.
    fn subtype_info(&self, types: &[String]) -> String {
        if let Some(fragment) = &self.ontology_fragment {
            return ONTOLOGY_INFO_TEMPLATE.replace("{fragment}", fragment);
        }
        let subtype_lines: Vec<String> = types
            .iter()
            .filter_map(|kind| {
                self.subtypes
                    .get(kind)
                    .filter(|subtypes| !subtypes.is_empty())
                    .map(|subtypes| format!("- {kind}: {}", subtypes.join(", ")))
            })
            .collect();
        if subtype_lines.is_empty() {
            String::new()
        } else {
            format!(
                "\nSubtypes (optional, use when you can determine a more specific type):\n{}\n",
                subtype_lines.join("\n")
            )
        }
    }

    fn to_result(
        &self,
        payload: Payload,
        source_text: &str,
        allowed: &[String],
        relations: bool,
        preferences: bool,
    ) -> ExtractionResult {
        let entities: Vec<ExtractedEntity> = payload
            .entities
            .into_iter()
            .map(|entity| {
                let mut kind = entity
                    .entity_type
                    .unwrap_or_else(|| "OBJECT".to_owned())
                    .to_uppercase();
                if !allowed.contains(&kind) {
                    kind = map_to_allowed_type(&kind, allowed);
                }
                let subtype = entity.subtype.map(|s| s.to_uppercase()).filter(|subtype| {
                    self.subtypes
                        .get(&kind)
                        .is_none_or(|allowed| allowed.is_empty() || allowed.contains(subtype))
                });
                ExtractedEntity {
                    name: entity.name,
                    entity_type: kind,
                    subtype,
                    start_pos: None,
                    end_pos: None,
                    confidence: entity.confidence.clamp(0.0, 1.0),
                    extractor: Some("llm".to_owned()),
                    ..Default::default()
                }
            })
            .collect();
        let names: HashSet<String> = entities.iter().map(|e| e.name.to_lowercase()).collect();
        let relations = if relations {
            payload
                .relations
                .into_iter()
                .filter(|rel| {
                    names.contains(&rel.source.to_lowercase())
                        && names.contains(&rel.target.to_lowercase())
                })
                .map(|rel| ExtractedRelation {
                    source: rel.source,
                    target: rel.target,
                    relation_type: rel.relation_type.to_uppercase(),
                    confidence: rel.confidence.clamp(0.0, 1.0),
                    ..Default::default()
                })
                .collect()
        } else {
            Vec::new()
        };
        let preferences = if preferences {
            payload
                .preferences
                .into_iter()
                .map(|pref| ExtractedPreference {
                    category: pref.category,
                    preference: pref.preference,
                    context: pref.context,
                    confidence: pref.confidence.clamp(0.0, 1.0),
                })
                .collect()
        } else {
            Vec::new()
        };
        ExtractionResult {
            entities,
            relations,
            preferences,
            source_text: Some(source_text.to_owned()),
        }
    }
}

fn default_entity_types() -> Vec<String> {
    DEFAULT_ENTITY_TYPES
        .iter()
        .map(|t| (*t).to_owned())
        .collect()
}

/// Python `str.format` with named slots only: `{{`/`}}` escape a brace and
/// every `{name}` must be one of `values`.
fn format_template(template: &str, values: &[(&str, &str)]) -> MemoryResult<String> {
    let invalid = || MemoryError::invalid("extraction prompt is not a valid template");
    let mut out = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                out.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                out.push('}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some('{') | None => return Err(invalid()),
                        Some(other) => name.push(other),
                    }
                }
                let value = values
                    .iter()
                    .find(|(slot, _)| *slot == name)
                    .ok_or_else(invalid)?
                    .1;
                out.push_str(value);
            }
            '}' => return Err(invalid()),
            other => out.push(other),
        }
    }
    Ok(out)
}

/// `{name}` placeholder of the prompt template.
fn slot(name: &str) -> String {
    format!("{{{name}}}")
}

/// Upstream `_map_to_allowed_type`.
fn map_to_allowed_type(kind: &str, allowed: &[String]) -> String {
    let mapped = match kind {
        "PLACE" | "CITY" | "COUNTRY" | "ADDRESS" => "LOCATION",
        "COMPANY" | "ORG" => "ORGANIZATION",
        "INDIVIDUAL" | "HUMAN" => "PERSON",
        "INCIDENT" | "MEETING" | "DATE" | "TIME" => "EVENT",
        _ => "OBJECT",
    };
    if allowed.iter().any(|t| t == mapped) {
        mapped.to_owned()
    } else {
        allowed
            .first()
            .cloned()
            .unwrap_or_else(|| "OBJECT".to_owned())
    }
}

/// Strip a Markdown code fence wrapped around a JSON reply.
fn strip_fence(content: &str) -> &str {
    let trimmed = content.trim();
    if !trimmed.starts_with("```") {
        return trimmed;
    }
    let body = trimmed.split_once('\n').map_or("", |(_, rest)| rest);
    body.trim_end().strip_suffix("```").unwrap_or(body).trim()
}

#[async_trait]
impl EntityExtractor for LlmEntityExtractor {
    async fn extract(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<ExtractionResult> {
        if text.trim().is_empty() {
            return Ok(ExtractionResult {
                source_text: Some(text.to_owned()),
                ..ExtractionResult::default()
            });
        }
        // Upstream `entity_types or self._entity_types`: an empty list falls
        // back to the configured types.
        let types = options
            .entity_types
            .clone()
            .filter(|types| !types.is_empty())
            .unwrap_or_else(|| self.entity_types.clone());
        let messages = [
            ChatMessage::system(SYSTEM_MESSAGE),
            ChatMessage::user(self.build_prompt(text, &types)),
        ];
        let completion = self
            .provider
            .complete(
                &messages,
                &CompletionOptions {
                    temperature: self.temperature,
                    json_object: true,
                    ..CompletionOptions::default()
                },
            )
            .await
            .map_err(|err| MemoryError::provider(format!("failed to extract entities: {err}")))?;
        let payload: Payload = serde_json::from_str(strip_fence(&completion)).map_err(|err| {
            MemoryError::provider(format!(
                "LLM response did not match extraction shape: {err}"
            ))
        })?;
        Ok(self.to_result(
            payload,
            text,
            &types,
            options.extract_relations.unwrap_or(self.extract_relations),
            options
                .extract_preferences
                .unwrap_or(self.extract_preferences),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Canned {
        reply: String,
        prompts: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl LlmProvider for Canned {
        async fn chat(
            &self,
            messages: &[ChatMessage],
            _: &CompletionOptions,
        ) -> MemoryResult<muninn_core::llm::Completion> {
            self.prompts
                .lock()
                .unwrap()
                .push(messages[1].content.clone());
            Ok(muninn_core::llm::Completion::new(
                self.reply.clone(),
                "canned",
            ))
        }
    }

    fn extractor(reply: &str) -> (LlmEntityExtractor, Arc<Canned>) {
        let canned = Arc::new(Canned {
            reply: reply.to_owned(),
            prompts: Mutex::new(Vec::new()),
        });
        (LlmEntityExtractor::for_poleo(canned.clone()), canned)
    }

    #[tokio::test]
    async fn maps_types_filters_subtypes_and_dangling_relations() {
        let (extractor, _) = extractor(
            "```json\n{\"entities\": [\
             {\"name\": \"Alice\", \"type\": \"human\", \"subtype\": \"alias\"},\
             {\"name\": \"Acme\", \"type\": \"COMPANY\", \"subtype\": \"bogus\", \"confidence\": 0.5}],\
             \"relations\": [\
             {\"source\": \"alice\", \"target\": \"ACME\", \"relation_type\": \"works_at\"},\
             {\"source\": \"Alice\", \"target\": \"Bob\", \"relation_type\": \"KNOWS\"}],\
             \"preferences\": [{\"category\": \"food\", \"preference\": \"likes pizza\"}]}\n```",
        );
        let result = extractor
            .extract("Alice works at Acme", &ExtractOptions::default())
            .await
            .unwrap();
        assert_eq!(result.entities[0].entity_type, "PERSON");
        assert_eq!(result.entities[0].subtype.as_deref(), Some("ALIAS"));
        assert_eq!(result.entities[1].entity_type, "ORGANIZATION");
        assert_eq!(result.entities[1].subtype, None);
        assert_eq!(result.relations.len(), 1);
        assert_eq!(result.relations[0].relation_type, "WORKS_AT");
        assert_eq!(result.preferences.len(), 1);
    }

    #[tokio::test]
    async fn prompt_lists_types_and_subtypes() {
        let (extractor, canned) = extractor("{}");
        extractor
            .extract("hello", &ExtractOptions::default())
            .await
            .unwrap();
        let prompt = canned.prompts.lock().unwrap()[0].clone();
        assert!(prompt.contains("PERSON, ORGANIZATION, LOCATION, EVENT, OBJECT"));
        assert!(prompt.contains("- PERSON: INDIVIDUAL, ALIAS, PERSONA"));
        assert!(prompt.ends_with("hello\n\nReturn only valid JSON, no other text."));
    }

    #[tokio::test]
    async fn blank_text_skips_the_provider() {
        let (extractor, canned) = extractor("not json");
        let result = extractor
            .extract("   ", &ExtractOptions::default())
            .await
            .unwrap();
        assert!(result.is_empty());
        assert!(canned.prompts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn malformed_replies_are_provider_errors() {
        let (extractor, _) = extractor("not json");
        assert!(extractor
            .extract("text", &ExtractOptions::default())
            .await
            .is_err());
    }

    struct Failing;

    #[async_trait]
    impl LlmProvider for Failing {
        async fn chat(
            &self,
            _: &[ChatMessage],
            _: &CompletionOptions,
        ) -> MemoryResult<muninn_core::llm::Completion> {
            Err(MemoryError::provider("provider exploded"))
        }
    }

    #[tokio::test]
    async fn provider_failures_are_wrapped_as_provider_errors() {
        let extractor = LlmEntityExtractor::for_poleo(Arc::new(Failing));
        let result = extractor.extract("text", &ExtractOptions::default()).await;
        assert!(matches!(
            result,
            Err(MemoryError::Provider(message))
                if message.contains("failed to extract entities")
                    && message.contains("provider exploded")
        ));
    }

    #[tokio::test]
    async fn entities_without_a_type_default_to_object() {
        let (extractor, _) = extractor("{\"entities\": [{\"name\": \"Widget\"}]}");
        let result = extractor
            .extract("text", &ExtractOptions::default())
            .await
            .expect("a valid payload should extract");
        assert_eq!(result.entities.len(), 1);
        assert_eq!(result.entities[0].entity_type, "OBJECT");
        assert_eq!(result.entities[0].confidence, 1.0);
    }

    #[tokio::test]
    async fn types_outside_the_allowed_set_are_mapped() {
        let (extractor, _) =
            extractor("{\"entities\": [{\"name\": \"Acme\", \"type\": \"COMPANY\"}]}");
        let options = ExtractOptions {
            entity_types: Some(vec!["PERSON".to_owned()]),
            ..ExtractOptions::default()
        };
        let result = extractor
            .extract("text", &options)
            .await
            .expect("a valid payload should extract");
        assert_eq!(result.entities[0].entity_type, "PERSON");
    }

    #[tokio::test]
    async fn relations_and_preferences_can_be_disabled() {
        let (extractor, _) = extractor(
            "{\"entities\": [{\"name\": \"Alice\", \"type\": \"PERSON\"}],\
              \"relations\": [{\"source\": \"Alice\", \"target\": \"Alice\", \"relation_type\": \"knows\"}],\
              \"preferences\": [{\"category\": \"food\", \"preference\": \"likes pizza\"}]}",
        );
        let options = ExtractOptions {
            extract_relations: Some(false),
            extract_preferences: Some(false),
            ..ExtractOptions::default()
        };
        let result = extractor
            .extract("text", &options)
            .await
            .expect("a valid payload should extract");
        assert_eq!(result.entities.len(), 1);
        assert!(result.relations.is_empty());
        assert!(result.preferences.is_empty());
    }

    #[tokio::test]
    async fn types_without_known_subtypes_omit_the_subtype_section() {
        let (extractor, canned) = extractor("{}");
        let options = ExtractOptions {
            entity_types: Some(vec!["CUSTOM".to_owned()]),
            ..ExtractOptions::default()
        };
        extractor
            .extract("hello", &options)
            .await
            .expect("an empty payload should extract");
        let prompt = canned.prompts.lock().unwrap()[0].clone();
        assert!(prompt.contains("Extract entities of these types:\nCUSTOM"));
        assert!(!prompt.contains("Subtypes (optional"));
    }

    #[test]
    fn map_to_allowed_type_maps_place_variants_to_location() {
        let allowed = vec!["LOCATION".to_owned()];
        assert_eq!(map_to_allowed_type("PLACE", &allowed), "LOCATION");
        assert_eq!(map_to_allowed_type("CITY", &allowed), "LOCATION");
        assert_eq!(map_to_allowed_type("COUNTRY", &allowed), "LOCATION");
        assert_eq!(map_to_allowed_type("ADDRESS", &allowed), "LOCATION");
    }

    #[test]
    fn map_to_allowed_type_maps_organization_person_and_event_variants() {
        let allowed = vec![
            "ORGANIZATION".to_owned(),
            "PERSON".to_owned(),
            "EVENT".to_owned(),
        ];
        assert_eq!(map_to_allowed_type("COMPANY", &allowed), "ORGANIZATION");
        assert_eq!(map_to_allowed_type("ORG", &allowed), "ORGANIZATION");
        assert_eq!(map_to_allowed_type("INDIVIDUAL", &allowed), "PERSON");
        assert_eq!(map_to_allowed_type("HUMAN", &allowed), "PERSON");
        assert_eq!(map_to_allowed_type("INCIDENT", &allowed), "EVENT");
        assert_eq!(map_to_allowed_type("MEETING", &allowed), "EVENT");
        assert_eq!(map_to_allowed_type("DATE", &allowed), "EVENT");
        assert_eq!(map_to_allowed_type("TIME", &allowed), "EVENT");
    }

    #[test]
    fn map_to_allowed_type_falls_back_to_object_for_unknown_kinds() {
        let allowed = vec!["OBJECT".to_owned()];
        assert_eq!(map_to_allowed_type("ALIEN", &allowed), "OBJECT");
    }

    #[test]
    fn map_to_allowed_type_falls_back_to_the_first_allowed_type() {
        let allowed = vec!["PERSON".to_owned(), "OBJECT".to_owned()];
        assert_eq!(map_to_allowed_type("PLACE", &allowed), "PERSON");
    }

    #[test]
    fn map_to_allowed_type_falls_back_to_object_without_allowed_types() {
        assert_eq!(map_to_allowed_type("PLACE", &[]), "OBJECT");
    }
}
