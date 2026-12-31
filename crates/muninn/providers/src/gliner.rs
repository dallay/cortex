//! HTTP boundary for the GLiNER2 stage (`extraction/gliner2_extractor.py`).
//!
//! GLiNER2's joint schema compilation needs the live model, so the model
//! work happens in the loopback sidecar `dev/muninn/gliner_service.py`,
//! which wraps the pinned reference extractor. This adapter is off by
//! default: nothing builds it unless a GLiNER2 endpoint is configured.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedRelation, ExtractionResult,
};
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::sidecar;

const STAGE: &str = "GLiNER2 extraction";
const EXTRACTOR: &str = "gliner2";
const MAX_RESPONSE: usize = 4 * 1_048_576;
const MAX_BATCH_RESPONSE: usize = 16 * 1_048_576;
const MAX_HEALTH_RESPONSE: usize = 65_536;
/// The sidecar's `MAX_BATCH_TEXTS`.
const MAX_BATCH_SIZE: usize = 64;

/// What the sidecar compiles its JointIE schema from.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Gliner2Schema {
    /// The built-in POLE+O ontology (upstream `ontology=None`).
    #[default]
    Poleo,
    /// An ontology document, in the `OntologyDocument` JSON shape.
    Ontology(Value),
    /// Entity labels (upstream `entity_labels=[...]`).
    EntityLabels(Vec<String>),
    /// Entity labels with descriptions (upstream `entity_labels={...}`).
    DescribedLabels(BTreeMap<String, String>),
}

/// Upstream `GLiNER2Extractor` arguments the sidecar applies. Model,
/// device, quantization and compilation belong to the sidecar process.
#[derive(Debug, Clone, PartialEq)]
pub struct Gliner2Options {
    pub schema: Gliner2Schema,
    /// Entity confidence floor passed to the decoder.
    pub threshold: f64,
    /// Confidence floor for decoded relations; `None` keeps the ontology's.
    pub relation_threshold: Option<f64>,
    /// Longest input decoded in one pass; longer text is windowed.
    pub max_words: usize,
    /// Word overlap between windows; must be below `max_words`.
    pub chunk_overlap: usize,
    /// Characters of surrounding text captured per entity.
    pub context_window: usize,
    /// Run the opt-in attribute pass.
    pub extract_attributes: bool,
    /// Set `false` to decode entities only.
    pub extract_relations: bool,
    /// Texts per `/extract_batch` request (upstream `batch_size`), at most 64.
    pub batch_size: usize,
}

impl Default for Gliner2Options {
    fn default() -> Self {
        Self {
            schema: Gliner2Schema::Poleo,
            threshold: 0.5,
            relation_threshold: None,
            max_words: 384,
            chunk_overlap: 64,
            context_window: 50,
            extract_attributes: false,
            extract_relations: true,
            batch_size: 8,
        }
    }
}

impl Gliner2Options {
    fn validate(&self) -> MemoryResult<()> {
        let unit = |value: f64| (0.0..=1.0).contains(&value);
        let valid = unit(self.threshold)
            && self.relation_threshold.is_none_or(unit)
            // Upstream `_validate_windowing`.
            && self.max_words > 0
            && self.chunk_overlap < self.max_words
            && (1..=MAX_BATCH_SIZE).contains(&self.batch_size)
            && match &self.schema {
                Gliner2Schema::Ontology(document) => document.is_object(),
                _ => true,
            };
        if valid {
            Ok(())
        } else {
            Err(MemoryError::provider(format!(
                "{STAGE} invalid configuration"
            )))
        }
    }

    /// The sidecar's `schema` object.
    fn schema(&self) -> Value {
        let mut schema = json!({
            "threshold": self.threshold,
            "max_words": self.max_words,
            "chunk_overlap": self.chunk_overlap,
            "context_window": self.context_window,
            "extract_attributes": self.extract_attributes,
        });
        if let Some(threshold) = self.relation_threshold {
            schema["relation_threshold"] = json!(threshold);
        }
        match &self.schema {
            Gliner2Schema::Poleo => {}
            Gliner2Schema::Ontology(document) => schema["ontology"] = document.clone(),
            Gliner2Schema::EntityLabels(labels) => schema["entity_labels"] = json!(labels),
            Gliner2Schema::DescribedLabels(labels) => schema["entity_labels"] = json!(labels),
        }
        schema
    }
}

/// The sidecar's `GET /health` reply.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Gliner2Health {
    pub status: String,
    pub model: String,
    pub gliner2_version: String,
}

#[derive(Deserialize)]
struct BatchReply {
    results: Vec<ExtractionResult>,
}

pub struct Gliner2EntityExtractor {
    client: reqwest::Client,
    extract_url: reqwest::Url,
    batch_url: reqwest::Url,
    health_url: reqwest::Url,
    options: Gliner2Options,
    schema: Value,
}

impl Gliner2EntityExtractor {
    /// `endpoint` is the sidecar's base URL (for example
    /// `http://127.0.0.1:8766`); the routes are appended to its path.
    /// Redirects and URL credentials are disallowed; errors never include
    /// URLs, response bodies or input text.
    ///
    /// # Errors
    ///
    /// A provider error for an invalid endpoint, a zero timeout, a threshold
    /// outside `[0, 1]`, `max_words` of zero, `chunk_overlap >= max_words`,
    /// a batch size outside `1..=64` or an ontology that is not an object.
    pub fn new(endpoint: &str, timeout: Duration, options: Gliner2Options) -> MemoryResult<Self> {
        options.validate()?;
        let (client, base) = sidecar::client(STAGE, endpoint, timeout)?;
        let route = |name: &str| {
            let mut url = base.clone();
            let prefix = base.path().trim_end_matches('/').to_owned();
            url.set_path(&format!("{prefix}/{name}"));
            url
        };
        Ok(Self {
            client,
            extract_url: route("extract"),
            batch_url: route("extract_batch"),
            health_url: route("health"),
            schema: options.schema(),
            options,
        })
    }

    /// Stage name in a pipeline (upstream `GLiNER2Extractor.name`).
    #[allow(clippy::unused_self)]
    pub const fn name(&self) -> &'static str {
        EXTRACTOR
    }

    /// The sidecar's identity and status.
    ///
    /// # Errors
    ///
    /// A redacted provider error when the sidecar is unreachable or replies
    /// with anything but a health object.
    pub async fn health(&self) -> MemoryResult<Gliner2Health> {
        let request = self.client.get(self.health_url.clone());
        let bytes = sidecar::send(STAGE, request, MAX_HEALTH_RESPONSE).await?;
        serde_json::from_slice(&bytes).map_err(|_| invalid_response())
    }

    /// Extract from several texts in order, `batch_size` texts per request
    /// (upstream `extract_batch`).
    ///
    /// # Errors
    ///
    /// The first failing request's redacted provider error, or an invalid
    /// response when a reply does not hold one valid result per text.
    pub async fn extract_batch(
        &self,
        texts: &[String],
        options: &ExtractOptions,
    ) -> MemoryResult<Vec<ExtractionResult>> {
        let mut results = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(self.options.batch_size) {
            let mut body = self.request(options);
            body["texts"] = json!(chunk);
            let request = self.client.post(self.batch_url.clone()).json(&body);
            let bytes = sidecar::send(STAGE, request, MAX_BATCH_RESPONSE).await?;
            let reply: BatchReply =
                serde_json::from_slice(&bytes).map_err(|_| invalid_response())?;
            if reply.results.len() != chunk.len() {
                return Err(invalid_response());
            }
            for (text, result) in chunk.iter().zip(reply.results) {
                results.push(self.checked(text, result)?);
            }
        }
        Ok(results)
    }

    /// The request fields shared by `/extract` and `/extract_batch`.
    fn request(&self, options: &ExtractOptions) -> Value {
        // Upstream `_wants_relations`: the constructor flag and the call's.
        let relations = self.options.extract_relations && options.extract_relations.unwrap_or(true);
        // Upstream treats an empty type list as no filter.
        let types = options
            .entity_types
            .as_ref()
            .filter(|types| !types.is_empty());
        json!({"entity_types": types, "extract_relations": relations, "schema": self.schema})
    }

    /// Validate a sidecar result for `text`, like the spaCy adapter does.
    fn checked(&self, text: &str, mut result: ExtractionResult) -> MemoryResult<ExtractionResult> {
        let invalid_entity = || MemoryError::provider(format!("{STAGE} invalid entity"));
        let mut ids = HashSet::new();
        for entity in &result.entities {
            entity.validate(text).map_err(|_| invalid_entity())?;
            let context_ok = entity.context.is_none()
                || sidecar::context_matches(entity, text, self.options.context_window);
            if entity.extractor.as_deref() != Some(EXTRACTOR) || !context_ok {
                return Err(invalid_entity());
            }
            if let Some(id) = entity.id.as_deref() {
                ids.insert(id.to_owned());
            }
        }
        if !result
            .relations
            .iter()
            .all(|relation| relation_is_valid(relation, &ids))
        {
            return Err(MemoryError::provider(format!("{STAGE} invalid relation")));
        }
        // GLiNER2 extracts no preferences.
        result.preferences.clear();
        result.source_text = Some(text.to_owned());
        Ok(result)
    }
}

fn invalid_response() -> MemoryError {
    MemoryError::provider(format!("{STAGE} invalid response"))
}

fn relation_is_valid(relation: &ExtractedRelation, ids: &HashSet<String>) -> bool {
    let endpoint_ok = |id: Option<&str>| id.is_none_or(|id| ids.contains(id));
    !relation.source.trim().is_empty()
        && !relation.target.trim().is_empty()
        && !relation.relation_type.trim().is_empty()
        && relation.confidence.is_finite()
        && (0.0..=1.0).contains(&relation.confidence)
        && endpoint_ok(relation.source_id.as_deref())
        && endpoint_ok(relation.target_id.as_deref())
}

#[async_trait]
impl EntityExtractor for Gliner2EntityExtractor {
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
        let mut body = self.request(options);
        body["text"] = json!(text);
        let request = self.client.post(self.extract_url.clone()).json(&body);
        let bytes = sidecar::send(STAGE, request, MAX_RESPONSE).await?;
        let result = serde_json::from_slice(&bytes).map_err(|_| invalid_response())?;
        self.checked(text, result)
    }
}
