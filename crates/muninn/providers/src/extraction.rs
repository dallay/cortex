//! LLM entity extractor (`extraction/llm_extractor.py`).
//!
//! Same prompt, system message, POLE+O subtypes, type mapping and payload
//! filtering as upstream. When the provider has a native structured
//! extractor ([`LlmProvider::as_structured`]), extraction runs through it
//! with the `ExtractionPayload` schema (OpenAI strict mode, Anthropic forced
//! tool, schema-aligned retries), or with the ontology's own labels for a
//! custom ontology; a failure there falls back to the prompt-and-JSON path,
//! as upstream. [`LlmEntityExtractor::from_model`] builds a default provider
//! through [`from_provider`] like upstream's `model=`/`api_key=` arguments.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use muninn_core::extraction::{
    ChatMessage, CompletionOptions, EntityExtractor, ExtractOptions, ExtractedEntity,
    ExtractedPreference, ExtractedRelation, ExtractionResult, LlmProvider,
};
use muninn_core::llm::{ResponseSchema, StructuredExtractor, StructuredOptions, StructuredRequest};
use muninn_core::ontology::OntologyView;
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::factory::{
    from_provider, resolve_route, NativeProvider, ProviderKind, ProviderOptions, Resolved,
    RouteTarget,
};

/// Model of the default provider (upstream `openai/gpt-4o-mini`).
pub const DEFAULT_EXTRACTION_MODEL: &str = "openai/gpt-4o-mini";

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

/// Prompt of the labelled path: a custom ontology and a structured provider
/// (upstream `LABELLED_EXTRACTION_PROMPT`).
pub const LABELLED_EXTRACTION_PROMPT: &str =
    "Extract entities, relationships, and preferences from the text below.

The graph is governed by this ontology.

{fragment}

## Entities
Give each entity the label of the entity type that fits it best, exactly as the
type is named above (the part before the parentheses). Use a general type only
when none of the more specific ones applies. Use the name as it appears in the text.

## Relationships
Use only the relationship types listed above, and only between entities you
extracted, in the direction and for the pair of entity types the ontology declares.
{relation_note}
## Preferences
The user's likes, dislikes and opinions, each with a short category.

Confidence: 0.0-1.0 based on how certain the extraction is.

## Text to Analyze
{text}";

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

/// Upstream's `LabelledExtraction` model: every field is required.
#[derive(Deserialize)]
struct LabelledPayload {
    entities: Vec<LabelledEntity>,
    relations: Vec<LabelledRelation>,
    preferences: Vec<LabelledPreference>,
}

#[derive(Deserialize)]
struct LabelledEntity {
    name: String,
    label: String,
    confidence: f64,
}

#[derive(Deserialize)]
struct LabelledRelation {
    source: String,
    target: String,
    relation_type: String,
    confidence: f64,
}

#[derive(Deserialize)]
struct LabelledPreference {
    category: String,
    preference: String,
    context: Option<String>,
    confidence: f64,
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
    /// `(label, POLE+O type, subtype)` in declaration order.
    labels: Vec<(String, String, Option<String>)>,
    relation_types: Vec<String>,
    /// Upstream skips the labelled path for the built-in POLE+O domain.
    poleo: bool,
}

impl LlmOntology {
    pub fn new(ontology: &dyn OntologyView, prompt_fragment: impl Into<String>) -> Self {
        let mut entity_types: Vec<String> = Vec::new();
        let mut subtypes: HashMap<String, Vec<String>> = HashMap::new();
        let mut labels = Vec::new();
        for entity_type in ontology.entity_types() {
            labels.push((
                entity_type.label.clone(),
                entity_type.pole_type.to_uppercase(),
                entity_type.subtype.as_deref().map(str::to_uppercase),
            ));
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
            labels,
            relation_types: ontology.relation_types(),
            poleo: ontology.domain_id().as_deref() == Some("poleo"),
        }
    }
}

/// The labelled path of one extractor (upstream `_labelled_payload_model`).
struct Labelled {
    /// Distinct labels, in declaration order.
    labels: Vec<String>,
    /// Lowercased label -> `(POLE+O type, subtype)`; later declarations win.
    types: HashMap<String, (String, Option<String>)>,
    relation_types: Vec<String>,
    fragment: String,
    schema: ResponseSchema,
}

impl Labelled {
    /// `None` for the POLE+O domain and an ontology without entity types.
    fn from_ontology(ontology: &LlmOntology) -> Option<Self> {
        if ontology.poleo || ontology.labels.is_empty() {
            return None;
        }
        let mut labels: Vec<String> = Vec::new();
        let mut types = HashMap::new();
        for (label, pole, subtype) in &ontology.labels {
            if !labels.contains(label) {
                labels.push(label.clone());
            }
            types.insert(label.to_lowercase(), (pole.clone(), subtype.clone()));
        }
        let schema = labelled_schema(&labels, &ontology.relation_types);
        Some(Self {
            labels,
            types,
            relation_types: ontology.relation_types.clone(),
            fragment: ontology.prompt_fragment.clone(),
            schema,
        })
    }

    /// Pydantic's checks of the labelled model: required fields and the
    /// `Literal` label and relation types (exact match).
    fn validate(&self, value: &Value) -> Result<(), String> {
        let payload: LabelledPayload =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        for (index, entity) in payload.entities.iter().enumerate() {
            if !self.labels.contains(&entity.label) {
                return Err(format!(
                    "entities.{index}.label: Input should be one of the ontology labels"
                ));
            }
        }
        if !self.relation_types.is_empty() {
            for (index, relation) in payload.relations.iter().enumerate() {
                if !self.relation_types.contains(&relation.relation_type) {
                    return Err(format!(
                        "relations.{index}.relation_type: Input should be one of the \
                         ontology relationship types"
                    ));
                }
            }
        }
        Ok(())
    }
}

fn string_property(title: &str, description: &str) -> Value {
    json!({"description": description, "title": title, "type": "string"})
}

fn confidence_property(description: &str) -> Value {
    json!({"description": description, "title": "Confidence", "type": "number"})
}

/// The JSON schema pydantic generates for the labelled model.
fn labelled_schema(labels: &[String], relation_types: &[String]) -> ResponseSchema {
    let mut label = string_property("Label", "The ontology label that fits best.");
    label["enum"] = json!(labels);
    let mut relation_type =
        string_property("Relation Type", "A relationship type of the ontology.");
    if !relation_types.is_empty() {
        relation_type["enum"] = json!(relation_types);
    }
    let list = |title: &str, description: &str, item: &str| {
        json!({
            "description": description,
            "items": {"$ref": format!("#/$defs/{item}")},
            "title": title,
            "type": "array"
        })
    };
    ResponseSchema::new(
        "LabelledExtraction",
        json!({
            "$defs": {
                "LabelledEntity": {
                    "properties": {
                        "name": string_property("Name", "Entity name, as it appears in the text."),
                        "label": label,
                        "confidence": confidence_property("Confidence, 0.0 to 1.0.")
                    },
                    "required": ["name", "label", "confidence"],
                    "additionalProperties": false,
                    "title": "LabelledEntity",
                    "type": "object"
                },
                "LabelledRelation": {
                    "properties": {
                        "source": string_property(
                            "Source", "Source entity name; must be an extracted entity."),
                        "target": string_property(
                            "Target", "Target entity name; must be an extracted entity."),
                        "relation_type": relation_type,
                        "confidence": confidence_property("Confidence, 0.0 to 1.0.")
                    },
                    "required": ["source", "target", "relation_type", "confidence"],
                    "additionalProperties": false,
                    "title": "LabelledRelation",
                    "type": "object"
                },
                "LabelledPreference": {
                    "properties": {
                        "category": string_property("Category", "Preference category."),
                        "preference": string_property("Preference", "The preference."),
                        "context": {
                            "anyOf": [{"type": "string"}, {"type": "null"}],
                            "description": "When or where it applies, or null.",
                            "title": "Context"
                        },
                        "confidence": confidence_property("Confidence, 0.0 to 1.0.")
                    },
                    "required": ["category", "preference", "context", "confidence"],
                    "additionalProperties": false,
                    "title": "LabelledPreference",
                    "type": "object"
                }
            },
            "properties": {
                "entities": list("Entities", "Entities found in the text.", "LabelledEntity"),
                "relations": list("Relations", "Relationships between them.", "LabelledRelation"),
                "preferences": list("Preferences", "Preferences stated.", "LabelledPreference")
            },
            "required": ["entities", "relations", "preferences"],
            "additionalProperties": false,
            "title": "LabelledExtraction",
            "type": "object"
        }),
    )
}

/// The JSON schema pydantic generates for upstream's `ExtractionPayload`.
pub fn extraction_payload_schema() -> ResponseSchema {
    let confidence = |description: Option<&str>| {
        let mut property = json!({
            "maximum": 1.0, "minimum": 0.0, "title": "Confidence", "type": "number"
        });
        if let Some(description) = description {
            property["description"] = json!(description);
        }
        property
    };
    let optional = |title: &str, description: &str| {
        json!({
            "anyOf": [{"type": "string"}, {"type": "null"}],
            "description": description,
            "title": title
        })
    };
    let list = |title: &str, item: &str| json!({"items": {"$ref": format!("#/$defs/{item}")}, "title": title, "type": "array"});
    ResponseSchema::new(
        "ExtractionPayload",
        json!({
            "$defs": {
                "EntityPayload": {
                    "description": "An entity payload from LLM structured extraction.",
                    "properties": {
                        "name": string_property("Name", "Entity name, as it appears in the text."),
                        "type": string_property(
                            "Type",
                            "Entity type. One of the allowed types (PERSON, OBJECT, LOCATION, \
                             EVENT, ORGANIZATION for POLE+O, or as configured)."
                        ),
                        "subtype": optional(
                            "Subtype",
                            "Optional subtype (e.g., VEHICLE for OBJECT, ADDRESS for LOCATION). \
                             Use null when no specific subtype applies."
                        ),
                        "confidence": confidence(
                            Some("Confidence score for the extraction (0.0 to 1.0).")
                        )
                    },
                    "required": ["name", "type", "subtype", "confidence"],
                    "additionalProperties": false,
                    "title": "EntityPayload",
                    "type": "object"
                },
                "PreferencePayload": {
                    "description": "A preference payload from LLM structured extraction.",
                    "properties": {
                        "category": string_property(
                            "Category",
                            "Preference category (food, music, communication, style, \
                             technology, etc.)."
                        ),
                        "preference": string_property("Preference", "The preference statement."),
                        "context": optional(
                            "Context", "Optional context for when/where the preference applies."
                        ),
                        "confidence": confidence(None)
                    },
                    "required": ["category", "preference", "context", "confidence"],
                    "additionalProperties": false,
                    "title": "PreferencePayload",
                    "type": "object"
                },
                "RelationPayload": {
                    "description": "A relation payload from LLM structured extraction.",
                    "properties": {
                        "source": string_property(
                            "Source", "Source entity name (must match an extracted entity)."),
                        "target": string_property(
                            "Target", "Target entity name (must match an extracted entity)."),
                        "relation_type": string_property(
                            "Relation Type",
                            "Relationship type (WORKS_AT, LIVES_IN, OWNS, KNOWS, FOUNDED, etc.)."
                        ),
                        "confidence": confidence(None)
                    },
                    "required": ["source", "target", "relation_type", "confidence"],
                    "additionalProperties": false,
                    "title": "RelationPayload",
                    "type": "object"
                }
            },
            "description": "Top-level payload for LLM structured extraction.",
            "properties": {
                "entities": list("Entities", "EntityPayload"),
                "relations": list("Relations", "RelationPayload"),
                "preferences": list("Preferences", "PreferencePayload")
            },
            "required": ["entities", "relations", "preferences"],
            "additionalProperties": false,
            "title": "ExtractionPayload",
            "type": "object"
        }),
    )
}

/// Pydantic's checks of `ExtractionPayload`: a required entity `type` and
/// confidences in `[0, 1]`.
fn validate_payload(value: &Value) -> Result<(), String> {
    let payload: Payload =
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    let unit = |confidence: f64, path: String| {
        if (0.0..=1.0).contains(&confidence) {
            Ok(())
        } else {
            Err(format!(
                "{path}.confidence: Input should be between 0 and 1"
            ))
        }
    };
    for (index, entity) in payload.entities.iter().enumerate() {
        if entity.entity_type.is_none() {
            return Err(format!("entities.{index}.type: Field required"));
        }
        unit(entity.confidence, format!("entities.{index}"))?;
    }
    for (index, relation) in payload.relations.iter().enumerate() {
        unit(relation.confidence, format!("relations.{index}"))?;
    }
    for (index, preference) in payload.preferences.iter().enumerate() {
        unit(preference.confidence, format!("preferences.{index}"))?;
    }
    Ok(())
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

impl LlmExtractorOptions {
    /// The POLE+O configuration of `LLMEntityExtractor.for_poleo`.
    pub fn poleo() -> Self {
        Self {
            entity_types: Some(default_entity_types()),
            subtypes: Some(poleo_subtypes()),
            ..Self::default()
        }
    }

    /// Custom types without subtype hints (`for_custom_types`).
    pub fn custom_types(entity_types: Vec<String>) -> Self {
        Self {
            entity_types: Some(entity_types),
            subtypes: Some(HashMap::new()),
            ..Self::default()
        }
    }
}

/// The provider the extractor calls.
#[derive(Clone)]
enum Backend {
    Llm(Arc<dyn LlmProvider>),
    /// A structured-only provider (`instructor/`): no JSON-mode fallback.
    Structured(Arc<dyn StructuredExtractor>),
}

pub struct LlmEntityExtractor {
    backend: Backend,
    entity_types: Vec<String>,
    subtypes: HashMap<String, Vec<String>>,
    extraction_prompt: Option<String>,
    ontology_fragment: Option<String>,
    labelled: Option<Labelled>,
    payload_schema: ResponseSchema,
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
        Self::with_backend(Backend::Llm(provider), options)
    }

    /// Build an extractor over a default provider, as upstream does when no
    /// `provider` is passed: `model` (default `openai/gpt-4o-mini`) resolves
    /// through [`from_provider`] with `provider_options` (key, base URL,
    /// retries, usage ledger...).
    ///
    /// # Errors
    ///
    /// `InvalidInput` when an OpenAI or Anthropic model has neither an
    /// `api_key` nor an `api_base` (Muninn reads no provider environment
    /// variable), when no adapter serves `model`, or for an invalid
    /// `extraction_prompt`.
    pub async fn from_model(
        model: Option<&str>,
        provider_options: ProviderOptions,
        options: LlmExtractorOptions,
    ) -> MemoryResult<Self> {
        let model = model.unwrap_or(DEFAULT_EXTRACTION_MODEL);
        if provider_options.api_key.is_none() && provider_options.api_base.is_none() {
            let route = resolve_route(model, ProviderKind::Llm, false);
            if matches!(
                route.target,
                RouteTarget::Native(NativeProvider::OpenAi | NativeProvider::Anthropic)
            ) {
                return Err(MemoryError::invalid(format!(
                    "the default extraction provider for '{model}' needs an api_key \
                     (or an api_base for an OpenAI-compatible gateway)"
                )));
            }
        }
        let backend = match from_provider(model, ProviderKind::Llm, false, provider_options).await?
        {
            Resolved::Llm(provider) => Backend::Llm(provider),
            Resolved::Structured(extractor) => Backend::Structured(extractor),
            Resolved::Embedding(_) => {
                return Err(MemoryError::invalid(format!(
                    "'{model}' resolved to an embedding provider"
                )))
            }
        };
        Self::with_backend(backend, options)
    }

    fn with_backend(backend: Backend, options: LlmExtractorOptions) -> MemoryResult<Self> {
        if let Some(template) = &options.extraction_prompt {
            format_template(
                template,
                &[("entity_types", ""), ("subtype_info", ""), ("text", "")],
            )?;
        }
        Ok(Self::assemble(backend, options))
    }

    /// Upstream constructor semantics; the prompt template is already valid.
    fn assemble(backend: Backend, options: LlmExtractorOptions) -> Self {
        let explicit_types = options.entity_types.filter(|types| !types.is_empty());
        // Upstream asks for the ontology's labels only without a custom prompt.
        let labelled = options
            .ontology
            .as_ref()
            .filter(|_| options.extraction_prompt.is_none())
            .and_then(Labelled::from_ontology);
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
        Self {
            backend,
            entity_types,
            subtypes,
            extraction_prompt: options.extraction_prompt,
            ontology_fragment,
            labelled,
            payload_schema: extraction_payload_schema(),
            extract_relations: options.extract_relations,
            extract_preferences: options.extract_preferences,
            temperature: options.temperature,
        }
    }

    /// POLE+O configuration (`LLMEntityExtractor.for_poleo`).
    pub fn for_poleo(provider: Arc<dyn LlmProvider>) -> Self {
        Self::assemble(Backend::Llm(provider), LlmExtractorOptions::poleo())
    }

    /// Custom entity types without subtype hints
    /// (`LLMEntityExtractor.for_custom_types`). An empty list keeps the
    /// POLE+O defaults, as upstream.
    pub fn for_custom_types(provider: Arc<dyn LlmProvider>, entity_types: Vec<String>) -> Self {
        Self::assemble(
            Backend::Llm(provider),
            LlmExtractorOptions::custom_types(entity_types),
        )
    }

    /// The provider's model label (upstream `_model_label`); `"unknown"`
    /// for a structured-only provider.
    pub fn model(&self) -> &str {
        match &self.backend {
            Backend::Llm(provider) => provider.model(),
            Backend::Structured(_) => "unknown",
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
        let relations = options.extract_relations.unwrap_or(self.extract_relations);
        let preferences = options
            .extract_preferences
            .unwrap_or(self.extract_preferences);
        let provider = match &self.backend {
            Backend::Llm(provider) => provider,
            // No plain chat to fall back to.
            Backend::Structured(extractor) => {
                return self
                    .extract_structured(extractor.as_ref(), text, &types, relations, preferences)
                    .await
                    .map_err(|error| {
                        MemoryError::provider(format!("failed to extract entities: {error}"))
                    });
            }
        };
        if let Some(extractor) = provider.as_structured() {
            match self
                .extract_structured(extractor, text, &types, relations, preferences)
                .await
            {
                Ok(result) => return Ok(result),
                // The category only, as upstream logs the exception type.
                Err(error) => tracing::warn!(
                    error = error.category(),
                    "structured extraction failed; falling back to plain LLM call"
                ),
            }
        }
        let messages = [
            ChatMessage::system(SYSTEM_MESSAGE),
            ChatMessage::user(self.build_prompt(text, &types)),
        ];
        let completion = provider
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
        // serde's message quotes the reply, so only the failure is reported.
        let payload: Payload = serde_json::from_str(strip_fence(&completion))
            .map_err(|_| MemoryError::provider("LLM response did not match extraction shape"))?;
        Ok(self.to_result(payload, text, &types, relations, preferences))
    }
}

impl LlmEntityExtractor {
    /// Upstream `_extract_structured` and `_extract_labelled`.
    async fn extract_structured(
        &self,
        extractor: &dyn StructuredExtractor,
        text: &str,
        types: &[String],
        relations: bool,
        preferences: bool,
    ) -> MemoryResult<ExtractionResult> {
        let defaults = StructuredOptions::default();
        if let Some(labelled) = &self.labelled {
            let prompt = LABELLED_EXTRACTION_PROMPT
                .replace("{fragment}", &labelled.fragment)
                .replace(
                    "{relation_note}",
                    if relations {
                        ""
                    } else {
                        "Return no relationships.\n"
                    },
                )
                .replace("{text}", text);
            let validate = |value: &Value| labelled.validate(value);
            let request = StructuredRequest {
                schema: &labelled.schema,
                validate: &validate,
                temperature: self.temperature,
                max_retries: defaults.max_retries,
                timeout: defaults.timeout,
            };
            let value = extractor
                .complete_structured_value(
                    &[
                        ChatMessage::system(SYSTEM_MESSAGE),
                        ChatMessage::user(prompt),
                    ],
                    &request,
                )
                .await?;
            let payload: LabelledPayload = serde_json::from_value(value).map_err(|_| {
                MemoryError::provider("structured result does not match LabelledExtraction")
            })?;
            return Ok(labelled_result(
                labelled,
                payload,
                text,
                relations,
                preferences,
            ));
        }
        let validate = validate_payload;
        let request = StructuredRequest {
            schema: &self.payload_schema,
            validate: &validate,
            temperature: self.temperature,
            max_retries: defaults.max_retries,
            timeout: defaults.timeout,
        };
        let messages = [
            ChatMessage::system(SYSTEM_MESSAGE),
            ChatMessage::user(self.build_prompt(text, types)),
        ];
        let value = extractor
            .complete_structured_value(&messages, &request)
            .await?;
        let payload: Payload = serde_json::from_value(value).map_err(|_| {
            MemoryError::provider("structured result does not match ExtractionPayload")
        })?;
        Ok(self.to_result(payload, text, types, relations, preferences))
    }
}

/// Map a labelled payload onto the ontology's POLE+O types.
fn labelled_result(
    labelled: &Labelled,
    payload: LabelledPayload,
    text: &str,
    relations: bool,
    preferences: bool,
) -> ExtractionResult {
    let entities: Vec<ExtractedEntity> = payload
        .entities
        .into_iter()
        .filter(|entity| !entity.name.trim().is_empty())
        .filter_map(|entity| {
            let (pole, subtype) = labelled.types.get(&entity.label.to_lowercase())?;
            Some(ExtractedEntity {
                name: entity.name,
                entity_type: pole.clone(),
                subtype: subtype.clone(),
                start_pos: None,
                end_pos: None,
                confidence: entity.confidence.clamp(0.0, 1.0),
                extractor: Some("llm".to_owned()),
                ..Default::default()
            })
        })
        .collect();
    let relations = if relations {
        let names: HashSet<String> = entities.iter().map(|e| e.name.to_lowercase()).collect();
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
        source_text: Some(text.to_owned()),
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

    fn assert_openai_strict_objects(value: &Value) {
        if let Some(object) = value.as_object() {
            assert!(
                !object.contains_key("default"),
                "unsupported default: {object:?}"
            );
            if let Some(properties) = object.get("properties").and_then(Value::as_object) {
                assert_eq!(
                    object.get("additionalProperties"),
                    Some(&Value::Bool(false))
                );
                let required: Vec<&str> = object
                    .get("required")
                    .and_then(Value::as_array)
                    .expect("strict object requires every property")
                    .iter()
                    .map(|name| name.as_str().expect("required name is a string"))
                    .collect();
                assert_eq!(required.len(), properties.len());
                for name in properties.keys() {
                    assert!(required.contains(&name.as_str()), "missing {name}");
                }
            }
            for child in object.values() {
                assert_openai_strict_objects(child);
            }
        } else if let Some(array) = value.as_array() {
            for child in array {
                assert_openai_strict_objects(child);
            }
        }
    }

    #[test]
    fn extraction_schemas_are_compatible_with_openai_strict_mode() {
        assert_openai_strict_objects(&extraction_payload_schema().schema);
        assert_openai_strict_objects(
            &labelled_schema(&["PERSON".to_owned()], &["KNOWS".to_owned()]).schema,
        );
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
