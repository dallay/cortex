//! HTTP boundary for the local spaCy stage (`extraction/spacy_extractor.py`).
use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use muninn_core::extraction::{EntityExtractor, ExtractOptions, ExtractedEntity, ExtractionResult};
use muninn_core::{MemoryError, MemoryResult};

use crate::sidecar;

const STAGE: &str = "spaCy extraction";
const MAX_RESPONSE: usize = 1_048_576;
/// Muninn's inclusive confidence floor for spaCy entities (a documented
/// deviation; see `docs/muninn/extraction.md`).
const CONFIDENCE_FLOOR: f64 = 0.85;
const DEFAULT_CONFIDENCE: f64 = 0.85;
const MAX_MAPPING_ENTRIES: usize = 256;
const MAX_MAPPING_TEXT: usize = 64;
const POLEO_TYPES: [&str; 5] = ["PERSON", "OBJECT", "LOCATION", "EVENT", "ORGANIZATION"];

/// Upstream `SpacyEntityExtractor` arguments the sidecar applies.
#[derive(Debug, Clone, PartialEq)]
pub struct SpacyOptions {
    /// spaCy label -> POLE+O type. `None` keeps the sidecar's pinned table.
    pub type_mapping: Option<BTreeMap<String, String>>,
    /// spaCy label -> subtype. `None` keeps the sidecar's pinned table.
    pub subtype_mapping: Option<BTreeMap<String, String>>,
    /// Constant confidence of every entity. Values below Muninn's 0.85
    /// floor yield no entities.
    pub default_confidence: f64,
    /// Characters of context each side of an entity. `Some` also asks for
    /// the `spacy_label`/`spacy_label_description` attributes; `None` keeps
    /// the pre-0.9 wire shape without either.
    pub context_window: Option<usize>,
    /// Skip labels `type_mapping` does not name instead of typing them
    /// `OBJECT`.
    pub drop_unmapped: bool,
}

impl Default for SpacyOptions {
    /// Upstream defaults: pinned mappings, 0.85, a 50-character window.
    fn default() -> Self {
        Self {
            type_mapping: None,
            subtype_mapping: None,
            default_confidence: DEFAULT_CONFIDENCE,
            context_window: Some(50),
            drop_unmapped: false,
        }
    }
}

impl SpacyOptions {
    /// The options `SpacyEntityExtractor::new` has always sent: none.
    const fn legacy() -> Self {
        Self {
            type_mapping: None,
            subtype_mapping: None,
            default_confidence: DEFAULT_CONFIDENCE,
            context_window: None,
            drop_unmapped: false,
        }
    }

    fn validate(&self) -> MemoryResult<()> {
        let invalid = || MemoryError::provider(format!("{STAGE} invalid configuration"));
        if !(0.0..=1.0).contains(&self.default_confidence) {
            return Err(invalid());
        }
        let bounded = |map: &BTreeMap<String, String>| {
            map.len() <= MAX_MAPPING_ENTRIES
                && map.iter().all(|(key, value)| {
                    (1..=MAX_MAPPING_TEXT).contains(&key.chars().count())
                        && (1..=MAX_MAPPING_TEXT).contains(&value.chars().count())
                })
        };
        if let Some(map) = &self.type_mapping {
            // Muninn only stores POLE+O types.
            if !bounded(map)
                || !map
                    .values()
                    .all(|kind| POLEO_TYPES.contains(&kind.as_str()))
            {
                return Err(invalid());
            }
        }
        if self
            .subtype_mapping
            .as_ref()
            .is_some_and(|map| !bounded(map))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn request(&self, text: &str, entity_types: Option<&Vec<String>>) -> serde_json::Value {
        let mut body = serde_json::json!({"text": text, "entity_types": entity_types});
        if let Some(mapping) = &self.type_mapping {
            body["type_mapping"] = serde_json::json!(mapping);
        }
        if let Some(mapping) = &self.subtype_mapping {
            body["subtype_mapping"] = serde_json::json!(mapping);
        }
        if self.drop_unmapped {
            body["drop_unmapped"] = serde_json::Value::Bool(true);
        }
        if self.default_confidence.to_bits() != DEFAULT_CONFIDENCE.to_bits() {
            body["default_confidence"] = serde_json::json!(self.default_confidence);
        }
        if let Some(window) = self.context_window {
            body["context_window"] = serde_json::json!(window);
        }
        body
    }

    /// The sidecar returns context and attributes exactly when asked.
    fn details_are_valid(&self, entity: &ExtractedEntity, text: &str) -> bool {
        let Some(window) = self.context_window else {
            return entity.context.is_none() && entity.attributes.is_empty();
        };
        let label_ok = |key: &str| {
            entity
                .attributes
                .get(key)
                .and_then(serde_json::Value::as_str)
                .is_some_and(|label| (1..=MAX_MAPPING_TEXT).contains(&label.chars().count()))
        };
        sidecar::context_matches(entity, text, window)
            && entity.attributes.len() == 2
            && label_ok("spacy_label")
            && label_ok("spacy_label_description")
    }
}

pub struct SpacyEntityExtractor {
    client: reqwest::Client,
    endpoint: reqwest::Url,
    options: SpacyOptions,
}
impl SpacyEntityExtractor {
    /// Endpoint must be a trusted local sidecar. Redirects and URL credentials
    /// are disallowed; errors never include URLs, response bodies or input text.
    ///
    /// Sends only the text and entity types, the wire shape before 0.9
    /// fidelity; use [`Self::with_options`] for upstream context and
    /// attributes.
    pub fn new(endpoint: &str, timeout: Duration) -> MemoryResult<Self> {
        Self::with_options(endpoint, timeout, SpacyOptions::legacy())
    }

    /// Like [`Self::new`], with upstream `SpacyEntityExtractor` options.
    ///
    /// # Errors
    ///
    /// A provider error for an invalid endpoint, a zero timeout, a
    /// confidence outside `[0, 1]`, a mapping entry that is empty or longer
    /// than 64 characters, more than 256 entries, or a type mapping onto a
    /// type outside POLE+O.
    pub fn with_options(
        endpoint: &str,
        timeout: Duration,
        options: SpacyOptions,
    ) -> MemoryResult<Self> {
        options.validate()?;
        let (client, endpoint) = sidecar::client(STAGE, endpoint, timeout)?;
        Ok(Self {
            client,
            endpoint,
            options,
        })
    }

    /// Stage name in a pipeline.
    #[allow(clippy::unused_self)]
    pub const fn name(&self) -> &'static str {
        "spacy"
    }
}
#[async_trait]
impl EntityExtractor for SpacyEntityExtractor {
    async fn extract(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<ExtractionResult> {
        let request = self
            .client
            .post(self.endpoint.clone())
            .json(&self.options.request(text, options.entity_types.as_ref()));
        let bytes = sidecar::send(STAGE, request, MAX_RESPONSE).await?;
        let mut result: ExtractionResult = serde_json::from_slice(&bytes)
            .map_err(|_| MemoryError::provider(format!("{STAGE} invalid response")))?;
        for entity in &result.entities {
            let invalid = || MemoryError::provider(format!("{STAGE} invalid entity"));
            entity.validate(text).map_err(|_| invalid())?;
            if entity.extractor.as_deref() != Some("spacy")
                || !self.options.details_are_valid(entity, text)
            {
                return Err(invalid());
            }
        }
        result.entities.retain(|entity| {
            entity.confidence >= CONFIDENCE_FLOOR
                && options
                    .entity_types
                    .as_ref()
                    .is_none_or(|types| types.is_empty() || types.contains(&entity.entity_type))
        });
        // spaCy cannot supply relationships, preferences or private reasoning.
        result.relations.clear();
        result.preferences.clear();
        result.source_text = None;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn spacy_maps_spans_and_filters_inclusive_boundary() {
        let server = MockServer::start().await;
        let entity = |confidence| {
            json!({"name":"Alice", "type":"PERSON", "subtype":null,
            "start_pos":0, "end_pos":5, "confidence":confidence, "extractor":"spacy"})
        };
        Mock::given(method("POST"))
            .and(path("/extract"))
            .and(body_json(
                json!({"text":"Alice", "entity_types":["PERSON"]}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "entities":[entity(0.849999),entity(0.85),entity(0.850001)],
                "relations":[],"preferences":[],"source_text":"Alice"})))
            .expect(1)
            .mount(&server)
            .await;
        let adapter =
            SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(1))
                .unwrap();
        let result = adapter
            .extract(
                "Alice",
                &ExtractOptions {
                    entity_types: Some(vec!["PERSON".into()]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(result.entities.len(), 2);
        let entity = &result.entities[0];
        assert_eq!(entity.name, "Alice");
        assert_eq!(entity.entity_type, "PERSON");
        assert_eq!(entity.subtype, None);
        assert_eq!((entity.start_pos, entity.end_pos), (Some(0), Some(5)));
        assert_eq!(entity.confidence, 0.85);
        assert_eq!(entity.extractor.as_deref(), Some("spacy"));
        assert!(result.relations.is_empty() && result.preferences.is_empty());
    }

    #[tokio::test]
    async fn spacy_rejects_forged_spans() {
        let server = MockServer::start().await;
        let forged = json!({"entities":[{"name":"Mallory","type":"PERSON","subtype":null,
            "start_pos":0,"end_pos":5,"confidence":0.85,"extractor":"spacy"}],
            "relations":[],"preferences":[],"source_text":null});
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(forged))
            .mount(&server)
            .await;
        let adapter =
            SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(2))
                .unwrap();
        let error = adapter
            .extract("Alice", &Default::default())
            .await
            .unwrap_err();
        assert!(matches!(error, MemoryError::Provider(_)));
        assert!(!error.to_string().contains("Mallory"));
    }

    #[tokio::test]
    async fn spacy_rejects_oversized_valid_json() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "entities":[],"relations":[],"preferences":[],"source_text":"x".repeat(1_048_577)
            })))
            .mount(&server)
            .await;
        let adapter =
            SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(2))
                .unwrap();
        assert_eq!(
            adapter
                .extract("Alice", &Default::default())
                .await
                .unwrap_err()
                .to_string(),
            "provider error: spaCy extraction response too large"
        );
    }

    #[tokio::test]
    async fn spacy_rejects_malformed_types_and_spans_and_keeps_unicode_offsets() {
        let server = MockServer::start().await;
        let entity = json!({"name":"Éva","type":"PERSON","subtype":null,
            "start_pos":1,"end_pos":4,"confidence":0.85,"extractor":"spacy"});
        let adapter =
            SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(2))
                .unwrap();
        for (key, value) in [
            ("type", json!("INJECT")),
            ("type", json!(1)),
            ("start_pos", json!(-1)),
            ("end_pos", json!(99)),
            ("start_pos", json!(null)),
            ("confidence", json!("0.85")),
            ("extractor", json!("private")),
        ] {
            let mut invalid = entity.clone();
            invalid[key] = value;
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "entities":[entity,invalid],"relations":[],"preferences":[],"source_text":null
                })))
                .mount(&server)
                .await;
            let error = adapter
                .extract(" Éva ", &Default::default())
                .await
                .unwrap_err();
            assert!(matches!(error, MemoryError::Provider(_)));
            assert!(!error.to_string().contains("private"));
        }
        server.reset().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "entities":[entity],"relations":[],"preferences":[],"source_text":" Éva "
            })))
            .mount(&server)
            .await;
        let result = adapter.extract(" Éva ", &Default::default()).await.unwrap();
        assert_eq!(
            (result.entities[0].start_pos, result.entities[0].end_pos),
            (Some(1), Some(4))
        );
        assert_eq!(result.source_text, None);
    }

    #[tokio::test]
    async fn spacy_rejects_redirect_with_a_valid_extraction_body() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(302).set_body_json(json!({
                "entities":[],"relations":[],"preferences":[],"source_text":null
            })))
            .mount(&server)
            .await;
        let adapter =
            SpacyEntityExtractor::new(&format!("{}/extract", server.uri()), Duration::from_secs(2))
                .unwrap();
        assert_eq!(
            adapter
                .extract("Alice", &Default::default())
                .await
                .unwrap_err()
                .to_string(),
            "provider error: spaCy extraction service failed"
        );
    }

    #[test]
    fn spacy_invalid_configuration_does_not_disclose_credentials() {
        for url in [
            "http://user:synthetic-secret@127.0.0.1/extract",
            "file:///invalid",
            "not-a-url",
        ] {
            let error = SpacyEntityExtractor::new(url, Duration::from_secs(1))
                .err()
                .unwrap();
            assert!(matches!(error, MemoryError::Provider(_)));
            assert!(!error.to_string().contains("synthetic-secret"));
            assert!(!error.to_string().contains(url));
        }
        assert!(SpacyEntityExtractor::new("http://127.0.0.1/extract", Duration::ZERO).is_err());
    }

    #[tokio::test]
    async fn spacy_errors_are_explicit_and_redacted() {
        let server = MockServer::start().await;
        for response in [
            ResponseTemplate::new(503).set_body_string("private payload"),
            ResponseTemplate::new(200).set_body_string("private malformed payload"),
            ResponseTemplate::new(200).set_delay(Duration::from_millis(100)),
        ] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(response)
                .mount(&server)
                .await;
            let adapter = SpacyEntityExtractor::new(
                &format!("{}/extract", server.uri()),
                Duration::from_millis(20),
            )
            .unwrap();
            let error = adapter
                .extract("secret message", &Default::default())
                .await
                .unwrap_err();
            assert!(matches!(error, MemoryError::Provider(_)));
            assert!(
                error
                    .to_string()
                    .starts_with("provider error: spaCy extraction "),
                "{error}"
            );
            for secret in ["private", "secret", &server.uri()] {
                assert!(!error.to_string().contains(secret));
            }
        }
        let address = server.uri();
        drop(server);
        let adapter =
            SpacyEntityExtractor::new(&format!("{address}/extract"), Duration::from_millis(20))
                .unwrap();
        assert!(matches!(
            adapter.extract("x", &Default::default()).await,
            Err(MemoryError::Provider(_))
        ));
    }
}
