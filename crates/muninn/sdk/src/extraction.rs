//! Extractor composition (`extraction/factory.py`): the fluent
//! [`ExtractorBuilder`] and the settings-driven [`create_extractor`].
//!
//! spaCy and GLiNER2 run in loopback sidecars, so their stages take an
//! endpoint where upstream takes a model name; the sidecar process chooses
//! the model. An LLM stage takes an [`LlmProvider`]: the one built from the
//! `llm` settings ([`crate::llm::extraction_llm`]) or a caller's.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use muninn_application::pipeline::{
    ExtractionPipeline, ExtractorStage, MergeStrategy, NoOpExtractor,
};
use muninn_core::config::{ExtractionConfig, ExtractorType};
use muninn_core::extraction::{EntityExtractor, ExtractOptions, ExtractionResult, LlmProvider};
use muninn_core::ontology::OntologyView;
use muninn_core::{MemoryError, MemoryResult};
use muninn_ontology::builtin::{get_template, poleo_ontology};
use muninn_ontology::{
    from_entity_schema, prompt_fragment, spacy_label_map, EntitySchemaConfig, OntologyDocument,
};
use muninn_providers::extraction::{LlmEntityExtractor, LlmExtractorOptions, LlmOntology};
use muninn_providers::gliner::{Gliner2EntityExtractor, Gliner2Options, Gliner2Schema};
use muninn_providers::spacy::{SpacyEntityExtractor, SpacyOptions};

use crate::settings::{ExtractionSettings, DEFAULT_GLINER_TIMEOUT, DEFAULT_SPACY_TIMEOUT};
use crate::{SdkError, SdkResult};

const DEFAULT_ENTITY_TYPES: [&str; 5] = ["PERSON", "ORGANIZATION", "LOCATION", "EVENT", "OBJECT"];

/// What a build produced. It is an [`EntityExtractor`] itself; use
/// [`BuiltExtractor::into_arc`] to hand it to a memory client.
#[derive(Clone, Debug)]
pub enum BuiltExtractor {
    /// No stage: extraction returns nothing.
    NoOp(NoOpExtractor),
    /// One bare stage, with no pipeline confidence floor.
    Stage(ExtractorStage),
    /// Several stages merged by an [`ExtractionPipeline`].
    Pipeline(ExtractionPipeline),
}

impl BuiltExtractor {
    /// Stage names in run order; empty for [`BuiltExtractor::NoOp`].
    pub fn stage_names(&self) -> Vec<String> {
        match self {
            Self::NoOp(_) => Vec::new(),
            Self::Stage(stage) => vec![stage.name.clone()],
            Self::Pipeline(pipeline) => pipeline.stage_names(),
        }
    }

    pub fn into_arc(self) -> Arc<dyn EntityExtractor> {
        match self {
            Self::NoOp(noop) => Arc::new(noop),
            Self::Stage(stage) => stage.extractor,
            Self::Pipeline(pipeline) => Arc::new(pipeline),
        }
    }
}

#[async_trait]
impl EntityExtractor for BuiltExtractor {
    async fn extract(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<ExtractionResult> {
        match self {
            Self::NoOp(noop) => noop.extract(text, options).await,
            Self::Stage(stage) => stage.extractor.extract(text, options).await,
            Self::Pipeline(pipeline) => pipeline.extract(text, options).await,
        }
    }
}

/// Fluent extractor configuration (upstream `ExtractorBuilder`).
#[derive(Clone)]
pub struct ExtractorBuilder {
    spacy_endpoint: Option<String>,
    spacy_timeout: Duration,
    gliner_endpoint: Option<String>,
    gliner_timeout: Duration,
    gliner_threshold: f64,
    gliner_relation_threshold: Option<f64>,
    gliner_schema: Option<String>,
    gliner_entity_labels: Option<Vec<String>>,
    ontology: Option<OntologyDocument>,
    llm: Option<Arc<dyn LlmProvider>>,
    merge_strategy: MergeStrategy,
    entity_types: Vec<String>,
    extract_relations: bool,
    extract_preferences: bool,
    confidence_threshold: Option<f64>,
}

impl Default for ExtractorBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ExtractorBuilder {
    /// No stage, `confidence` merging, POLE+O types, relations and
    /// preferences on, no confidence floor.
    pub fn new() -> Self {
        Self {
            spacy_endpoint: None,
            spacy_timeout: DEFAULT_SPACY_TIMEOUT,
            gliner_endpoint: None,
            gliner_timeout: DEFAULT_GLINER_TIMEOUT,
            gliner_threshold: 0.5,
            gliner_relation_threshold: None,
            gliner_schema: None,
            gliner_entity_labels: None,
            ontology: None,
            llm: None,
            merge_strategy: MergeStrategy::Confidence,
            entity_types: DEFAULT_ENTITY_TYPES.map(str::to_owned).to_vec(),
            extract_relations: true,
            extract_preferences: true,
            confidence_threshold: None,
        }
    }

    /// Add the spaCy stage, served by the sidecar at `endpoint`
    /// (its `POST /extract` URL).
    #[must_use]
    pub fn with_spacy(mut self, endpoint: impl Into<String>) -> Self {
        self.spacy_endpoint = Some(endpoint.into());
        self
    }

    /// Deadline of one spaCy request (default 10 s).
    #[must_use]
    pub const fn with_spacy_timeout(mut self, timeout: Duration) -> Self {
        self.spacy_timeout = timeout;
        self
    }

    /// Add the GLiNER2 stage, served by the sidecar at the base URL
    /// `endpoint`.
    #[must_use]
    pub fn with_gliner(
        mut self,
        endpoint: impl Into<String>,
        threshold: f64,
        relation_threshold: Option<f64>,
    ) -> Self {
        self.gliner_endpoint = Some(endpoint.into());
        self.gliner_threshold = threshold;
        self.gliner_relation_threshold = relation_threshold;
        self
    }

    /// Add the GLiNER2 stage on a built-in domain template. The template
    /// also becomes the ontology of every stage; an unknown name fails the
    /// build.
    #[must_use]
    pub fn with_gliner_schema(
        self,
        schema_name: impl Into<String>,
        endpoint: impl Into<String>,
        threshold: f64,
        relation_threshold: Option<f64>,
    ) -> Self {
        let mut builder = self.with_gliner(endpoint, threshold, relation_threshold);
        builder.gliner_schema = Some(schema_name.into());
        builder
    }

    /// Deadline of one GLiNER2 request (default 60 s).
    #[must_use]
    pub const fn with_gliner_timeout(mut self, timeout: Duration) -> Self {
        self.gliner_timeout = timeout;
        self
    }

    /// Extract against an explicit ontology. Sets the entity types to its
    /// sorted, uppercased POLE+O types; enables no stage.
    #[must_use]
    pub fn with_ontology(mut self, ontology: OntologyDocument) -> Self {
        let mut types: Vec<String> = ontology
            .entity_types
            .iter()
            .map(|entity_type| entity_type.pole_type.to_uppercase())
            .collect();
        types.sort();
        types.dedup();
        if !types.is_empty() {
            self.entity_types = types;
        }
        self.ontology = Some(ontology);
        self
    }

    /// Add the LLM stage.
    #[must_use]
    pub fn with_llm_fallback(mut self, provider: Arc<dyn LlmProvider>) -> Self {
        self.llm = Some(provider);
        self
    }

    /// Alias of [`Self::with_llm_fallback`].
    #[must_use]
    pub fn with_llm(self, provider: Arc<dyn LlmProvider>) -> Self {
        self.with_llm_fallback(provider)
    }

    /// Entity types to extract; also the GLiNER2 labels, lowercased, when no
    /// ontology is set.
    #[must_use]
    pub fn with_entity_types(mut self, types: Vec<String>) -> Self {
        self.gliner_entity_labels = Some(types.iter().map(|t| t.to_lowercase()).collect());
        self.entity_types = types;
        self
    }

    /// GLiNER2's entity threshold and, for a pipeline, the floor of the
    /// merged result.
    ///
    /// # Errors
    ///
    /// [`SdkError::Validation`] outside `[0, 1]`.
    pub fn with_confidence_threshold(mut self, threshold: f64) -> SdkResult<Self> {
        if !(0.0..=1.0).contains(&threshold) {
            return Err(SdkError::Validation(
                "confidence_threshold must be in [0.0, 1.0]".to_owned(),
            ));
        }
        self.confidence_threshold = Some(threshold);
        self.gliner_threshold = threshold;
        Ok(self)
    }

    /// Configure from a legacy entity schema: its ontology, and its type
    /// names as the entity types and GLiNER2 labels.
    #[must_use]
    pub fn with_schema(mut self, schema: &EntitySchemaConfig) -> Self {
        self.ontology = Some(from_entity_schema(schema));
        let names: Vec<String> = schema.entity_types.iter().map(|t| t.name.clone()).collect();
        if !names.is_empty() {
            self.gliner_entity_labels = Some(names.iter().map(|t| t.to_lowercase()).collect());
            self.entity_types = names;
        }
        self
    }

    #[must_use]
    pub const fn merge_by_union(mut self) -> Self {
        self.merge_strategy = MergeStrategy::Union;
        self
    }

    #[must_use]
    pub const fn merge_by_intersection(mut self) -> Self {
        self.merge_strategy = MergeStrategy::Intersection;
        self
    }

    #[must_use]
    pub const fn merge_by_confidence(mut self) -> Self {
        self.merge_strategy = MergeStrategy::Confidence;
        self
    }

    #[must_use]
    pub const fn merge_by_cascade(mut self) -> Self {
        self.merge_strategy = MergeStrategy::Cascade;
        self
    }

    #[must_use]
    pub const fn extract_relations(mut self, enabled: bool) -> Self {
        self.extract_relations = enabled;
        self
    }

    #[must_use]
    pub const fn extract_preferences(mut self, enabled: bool) -> Self {
        self.extract_preferences = enabled;
        self
    }

    /// No stage: the no-op extractor. One stage: that stage, bare. More: a
    /// pipeline with the merge strategy, the ontology (only when one was
    /// named) and the confidence threshold as its floor.
    ///
    /// # Errors
    ///
    /// [`SdkError::Validation`] for an unknown GLiNER2 schema name, and
    /// [`SdkError::Configuration`] for a stage whose sidecar settings are
    /// invalid.
    pub fn build(self) -> SdkResult<BuiltExtractor> {
        let ontology = match &self.gliner_schema {
            Some(name) => Some(get_template(name)?),
            None => self.ontology.clone(),
        };
        let mut stages = Vec::new();
        if let Some(endpoint) = &self.spacy_endpoint {
            stages.push(spacy_stage(
                endpoint,
                self.spacy_timeout,
                ontology.as_ref(),
                None,
            )?);
        }
        if let Some(endpoint) = &self.gliner_endpoint {
            let schema = match &ontology {
                Some(document) => gliner_ontology(document)?,
                None => self
                    .gliner_entity_labels
                    .clone()
                    .map_or(Gliner2Schema::Poleo, Gliner2Schema::EntityLabels),
            };
            let options = Gliner2Options {
                schema,
                threshold: self.gliner_threshold,
                relation_threshold: self.gliner_relation_threshold,
                extract_relations: self.extract_relations,
                ..Gliner2Options::default()
            };
            stages.push(gliner_stage(endpoint, self.gliner_timeout, options)?);
        }
        if let Some(provider) = &self.llm {
            stages.push(llm_stage(
                provider.clone(),
                Some(self.entity_types.clone()),
                self.extract_relations,
                self.extract_preferences,
                ontology.as_ref(),
            )?);
        }
        Ok(match stages.len() {
            0 => BuiltExtractor::NoOp(NoOpExtractor),
            1 => BuiltExtractor::Stage(stages.remove(0)),
            _ => {
                let mut pipeline = ExtractionPipeline::new(stages);
                pipeline.merge_strategy = self.merge_strategy;
                pipeline.ontology = ontology.map(view);
                pipeline.min_confidence = self.confidence_threshold;
                BuiltExtractor::Pipeline(pipeline)
            }
        })
    }
}

/// The one ontology every stage extracts against: the `gliner_schema`
/// template, else `ontology`, else POLE+O. An unknown template name warns
/// and falls through.
pub fn resolve_ontology(
    config: &ExtractionConfig,
    ontology: Option<&OntologyDocument>,
) -> OntologyDocument {
    if let Some(name) = &config.gliner_schema {
        match get_template(name) {
            Ok(template) => return template,
            Err(_) => tracing::warn!("invalid GLiNER2 schema; using the default ontology"),
        }
    }
    ontology.cloned().unwrap_or_else(poleo_ontology)
}

/// Build the extractor `settings` describe (upstream `create_extractor`).
///
/// `pipeline` skips a stage it cannot build: spaCy or GLiNER2 without an
/// endpoint, or the LLM without `llm`. A single-stage type needs its
/// backend instead.
///
/// # Errors
///
/// [`SdkError::Configuration`] when a single spaCy or GLiNER2 stage has no
/// endpoint or invalid sidecar settings, or for an `llm` extractor without
/// `llm`.
pub fn create_extractor(
    settings: &ExtractionSettings,
    llm: Option<Arc<dyn LlmProvider>>,
    ontology: Option<&OntologyDocument>,
) -> SdkResult<BuiltExtractor> {
    let config = &settings.config;
    match config.extractor_type {
        ExtractorType::None => Ok(BuiltExtractor::NoOp(NoOpExtractor)),
        ExtractorType::Spacy => {
            let endpoint = required(settings.spacy_endpoint.as_deref(), "spacy_endpoint")?;
            spacy_stage(endpoint, settings.spacy_timeout, ontology, Some(config))
                .map(BuiltExtractor::Stage)
        }
        ExtractorType::Gliner => {
            let endpoint = required(settings.gliner_endpoint.as_deref(), "gliner_endpoint")?;
            let resolved = resolve_ontology(config, ontology);
            factory_gliner_stage(endpoint, settings, &resolved).map(BuiltExtractor::Stage)
        }
        ExtractorType::Llm => {
            let provider = llm.ok_or_else(llm_not_configured)?;
            llm_stage(
                provider,
                Some(config.entity_types.clone()),
                config.extract_relations,
                config.extract_preferences,
                ontology,
            )
            .map(BuiltExtractor::Stage)
        }
        ExtractorType::Pipeline => Ok(BuiltExtractor::Pipeline(create_pipeline(
            settings, llm, ontology,
        )?)),
    }
}

/// The extractor a memory client wires from settings, or `None` to keep
/// extraction unconfigured.
///
/// `llm` is the LLM of the extraction stage, when there is one. A pipeline
/// is wired only when a spaCy or GLiNER2 stage is enabled and has an
/// endpoint, or when the LLM fallback is on and `llm` is given, so default
/// settings keep the previous no-extraction behavior.
///
/// # Errors
///
/// As [`create_extractor`]; an `llm` extractor type without `llm` is
/// [`SdkError::Configuration`].
pub fn extractor_from_settings(
    settings: &ExtractionSettings,
    llm: Option<Arc<dyn LlmProvider>>,
) -> SdkResult<Option<BuiltExtractor>> {
    let config = &settings.config;
    match config.extractor_type {
        ExtractorType::None => Ok(None),
        ExtractorType::Llm => create_extractor(settings, llm, None).map(Some),
        ExtractorType::Spacy | ExtractorType::Gliner => {
            create_extractor(settings, None, None).map(Some)
        }
        ExtractorType::Pipeline => {
            let sidecar = (config.enable_spacy && settings.spacy_endpoint.is_some())
                || (config.enable_gliner && settings.gliner_endpoint.is_some());
            let llm_stage = config.enable_llm_fallback && llm.is_some();
            if sidecar || llm_stage {
                create_extractor(settings, llm, None).map(Some)
            } else {
                Ok(None)
            }
        }
    }
}

fn create_pipeline(
    settings: &ExtractionSettings,
    llm: Option<Arc<dyn LlmProvider>>,
    ontology: Option<&OntologyDocument>,
) -> SdkResult<ExtractionPipeline> {
    let config = &settings.config;
    let resolved = resolve_ontology(config, ontology);
    let mut stages = Vec::new();
    if config.enable_spacy {
        match settings.spacy_endpoint.as_deref() {
            Some(endpoint) => stages.push(spacy_stage(
                endpoint,
                settings.spacy_timeout,
                Some(&resolved),
                Some(config),
            )?),
            None => tracing::warn!("spaCy sidecar endpoint not configured, skipping"),
        }
    }
    if config.enable_gliner {
        match settings.gliner_endpoint.as_deref() {
            Some(endpoint) => stages.push(factory_gliner_stage(endpoint, settings, &resolved)?),
            None => tracing::warn!("GLiNER2 sidecar endpoint not configured, skipping"),
        }
    }
    if config.enable_llm_fallback {
        match llm {
            Some(provider) => stages.push(llm_stage(
                provider,
                Some(config.entity_types.clone()),
                config.extract_relations,
                config.extract_preferences,
                Some(&resolved),
            )?),
            None => tracing::warn!("LLM extractor not available, skipping"),
        }
    }
    if stages.is_empty() {
        tracing::warn!("no extraction stages available, using NoOpExtractor");
        stages.push(ExtractorStage::of(NoOpExtractor));
    }
    let mut pipeline = ExtractionPipeline::new(stages);
    pipeline.merge_strategy = config.merge_strategy.into();
    pipeline.stop_on_success = !config.fallback_on_empty;
    pipeline.ontology = Some(view(resolved));
    pipeline.min_confidence = Some(config.confidence_threshold);
    Ok(pipeline)
}

fn view(ontology: OntologyDocument) -> Arc<dyn OntologyView> {
    Arc::new(ontology)
}

fn required<'a>(endpoint: Option<&'a str>, field: &str) -> SdkResult<&'a str> {
    endpoint.ok_or_else(|| {
        SdkError::Configuration(format!("extraction.{field} is required for this extractor"))
    })
}

fn llm_not_configured() -> SdkError {
    SdkError::Configuration(
        "the llm extractor needs an LLM: set NAM_LLM or the llm section, or pass one to \
         MemoryClientBuilder::llm"
            .to_owned(),
    )
}

/// A sidecar construction error: its message is static and redacted.
fn configuration(error: MemoryError) -> SdkError {
    match error {
        MemoryError::Provider(message) | MemoryError::InvalidInput(message) => {
            SdkError::Configuration(message)
        }
        other => other.into(),
    }
}

/// Upstream `_spacy_label_mappings`: remap spaCy's labels only when the
/// ontology declares subtypes.
fn spacy_mappings(
    ontology: Option<&OntologyDocument>,
) -> Option<(BTreeMap<String, String>, BTreeMap<String, String>)> {
    let ontology = ontology?;
    if ontology.entity_types.iter().all(|et| et.subtype.is_none()) {
        return None;
    }
    let mapping = spacy_label_map(ontology)?;
    let types = mapping
        .iter()
        .map(|(label, (pole, _))| (label.clone(), pole.clone()))
        .collect();
    let subtypes = mapping
        .iter()
        .filter_map(|(label, (_, subtype))| subtype.clone().map(|s| (label.clone(), s)))
        .collect();
    Some((types, subtypes))
}

/// The spaCy stage; `config` adds the factory's `default_confidence`.
fn spacy_stage(
    endpoint: &str,
    timeout: Duration,
    ontology: Option<&OntologyDocument>,
    config: Option<&ExtractionConfig>,
) -> SdkResult<ExtractorStage> {
    let mappings = spacy_mappings(ontology);
    let drop_unmapped = mappings.is_some();
    let (type_mapping, subtype_mapping) = mappings.unzip();
    let mut options = SpacyOptions {
        type_mapping,
        subtype_mapping,
        drop_unmapped,
        ..SpacyOptions::default()
    };
    if let Some(config) = config {
        options.default_confidence = config.spacy_confidence;
    }
    let extractor =
        SpacyEntityExtractor::with_options(endpoint, timeout, options).map_err(configuration)?;
    Ok(ExtractorStage::new(extractor.name(), Arc::new(extractor)))
}

fn gliner_ontology(document: &OntologyDocument) -> SdkResult<Gliner2Schema> {
    serde_json::to_value(document)
        .map(Gliner2Schema::Ontology)
        .map_err(|_| SdkError::Validation("ontology could not be serialized".to_owned()))
}

fn gliner_stage(
    endpoint: &str,
    timeout: Duration,
    options: Gliner2Options,
) -> SdkResult<ExtractorStage> {
    let extractor =
        Gliner2EntityExtractor::new(endpoint, timeout, options).map_err(configuration)?;
    Ok(ExtractorStage::new(extractor.name(), Arc::new(extractor)))
}

/// Upstream `create_gliner_extractor`.
fn factory_gliner_stage(
    endpoint: &str,
    settings: &ExtractionSettings,
    resolved: &OntologyDocument,
) -> SdkResult<ExtractorStage> {
    let config = &settings.config;
    let options = Gliner2Options {
        schema: gliner_ontology(resolved)?,
        threshold: config.gliner_threshold,
        relation_threshold: config.gliner_relation_threshold,
        max_words: config.gliner_max_words,
        chunk_overlap: config.gliner_chunk_overlap,
        extract_attributes: config.gliner_extract_attributes,
        extract_relations: config.extract_relations,
        ..Gliner2Options::default()
    };
    gliner_stage(endpoint, settings.gliner_timeout, options)
}

fn llm_stage(
    provider: Arc<dyn LlmProvider>,
    entity_types: Option<Vec<String>>,
    extract_relations: bool,
    extract_preferences: bool,
    ontology: Option<&OntologyDocument>,
) -> SdkResult<ExtractorStage> {
    let options = LlmExtractorOptions {
        entity_types,
        extract_relations,
        extract_preferences,
        ontology: ontology.map(|document| {
            LlmOntology::new(document, prompt_fragment(document, extract_relations))
        }),
        ..LlmExtractorOptions::default()
    };
    let extractor = LlmEntityExtractor::new(provider, options).map_err(configuration)?;
    Ok(ExtractorStage::new(extractor.name(), Arc::new(extractor)))
}
