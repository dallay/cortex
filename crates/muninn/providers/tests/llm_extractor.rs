//! LLM extractor fidelity with upstream `extraction/llm_extractor.py`:
//! ontology prompts, custom types, prompt overrides and type fallbacks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muninn_core::error::ProviderErrorKind;
use muninn_core::extraction::{
    ChatMessage, CompletionOptions, EntityExtractor, ExtractOptions, LlmProvider,
};
use muninn_core::llm::{Completion, StructuredExtractor, StructuredRequest};
use muninn_core::ontology::{OntologyEntityType, OntologyView};
use muninn_core::secret::Secret;
use muninn_core::{MemoryError, MemoryResult};
use muninn_providers::extraction::{LlmEntityExtractor, LlmExtractorOptions, LlmOntology};
use muninn_providers::factory::ProviderOptions;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Canned {
    reply: String,
    prompts: Mutex<Vec<String>>,
    options: Mutex<Vec<CompletionOptions>>,
}

#[async_trait]
impl LlmProvider for Canned {
    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        self.prompts
            .lock()
            .unwrap()
            .push(messages[1].content.clone());
        self.options.lock().unwrap().push(options.clone());
        Ok(Completion::new(self.reply.clone(), "canned"))
    }
}

fn canned(reply: &str) -> Arc<Canned> {
    Arc::new(Canned {
        reply: reply.to_owned(),
        prompts: Mutex::new(Vec::new()),
        options: Mutex::new(Vec::new()),
    })
}

fn last_prompt(provider: &Canned) -> String {
    provider.prompts.lock().unwrap().last().cloned().unwrap()
}

struct Ontology(
    Vec<(&'static str, &'static str, Option<&'static str>)>,
    Option<&'static str>,
);

impl OntologyView for Ontology {
    fn label_for(&self, pole_type: &str, subtype: Option<&str>) -> Option<String> {
        self.0
            .iter()
            .find(|(_, pole, sub)| *pole == pole_type && *sub == subtype)
            .map(|(label, _, _)| (*label).to_owned())
    }

    fn entity_types(&self) -> Vec<OntologyEntityType> {
        self.0
            .iter()
            .map(|(label, pole, subtype)| OntologyEntityType {
                label: (*label).to_owned(),
                pole_type: (*pole).to_owned(),
                subtype: subtype.map(str::to_owned),
                aliases: Vec::new(),
                resolution_threshold: None,
                review_threshold: None,
            })
            .collect()
    }

    fn patterns(&self) -> Vec<(String, String, String)> {
        Vec::new()
    }

    fn domain_id(&self) -> Option<String> {
        self.1.map(str::to_owned)
    }
}

fn medical() -> Ontology {
    Ontology(
        vec![
            ("Drug", "OBJECT", Some("DRUG")),
            ("Doctor", "PERSON", None),
            ("Device", "OBJECT", Some("DEVICE")),
            ("Hospital", "ORGANIZATION", Some("HOSPITAL")),
        ],
        Some("medical"),
    )
}

#[tokio::test]
async fn an_empty_entity_type_list_falls_back_to_the_configured_types() {
    let provider = canned("{\"entities\": [{\"name\": \"Acme\", \"type\": \"ORGANIZATION\"}]}");
    let extractor = LlmEntityExtractor::for_poleo(provider.clone());
    let options = ExtractOptions {
        entity_types: Some(Vec::new()),
        ..ExtractOptions::default()
    };
    let result = extractor.extract("Acme", &options).await.unwrap();
    assert!(last_prompt(&provider).contains(
        "Extract entities of these types:\nPERSON, ORGANIZATION, LOCATION, EVENT, OBJECT"
    ));
    // With an empty allowed list every type would collapse to OBJECT.
    assert_eq!(result.entities[0].entity_type, "ORGANIZATION");
}

#[tokio::test]
async fn custom_types_carry_no_subtype_hints() {
    let provider = canned(
        "{\"entities\": [{\"name\": \"Al\", \"type\": \"PERSON\", \"subtype\": \"whatever\"}]}",
    );
    let extractor = LlmEntityExtractor::for_custom_types(
        provider.clone(),
        vec!["PERSON".to_owned(), "LOCATION".to_owned()],
    );
    let result = extractor
        .extract("Al", &ExtractOptions::default())
        .await
        .unwrap();
    let prompt = last_prompt(&provider);
    assert!(prompt.contains("Extract entities of these types:\nPERSON, LOCATION\n"));
    assert!(!prompt.contains("Subtypes (optional"));
    // No subtype table: any subtype is kept, uppercased, as upstream.
    assert_eq!(result.entities[0].subtype.as_deref(), Some("WHATEVER"));
    assert_eq!(extractor.entity_types(), ["PERSON", "LOCATION"]);
}

#[tokio::test]
async fn extraction_runs_on_the_chat_contract() {
    let provider = canned(
        "{\"entities\": [{\"name\": \"Ada Lovelace\", \"type\": \"PERSON\"}], \
         \"relations\": [], \"preferences\": []}",
    );
    let extractor = LlmEntityExtractor::for_poleo(provider.clone());
    let result = extractor
        .extract("Ada Lovelace wrote notes.", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities.len(), 1);
    assert_eq!(result.entities[0].name, "Ada Lovelace");
    assert_eq!(result.entities[0].entity_type, "PERSON");
    let options = provider.options.lock().unwrap();
    assert_eq!(options.len(), 1, "one chat call per extraction");
    assert!(options[0].json_object);
    assert_eq!(options[0].max_tokens, None);
    assert!(options[0].stop.is_empty());
}

#[tokio::test]
async fn a_reply_of_the_wrong_shape_is_not_echoed_in_the_error() {
    let provider = canned("{\"entities\": \"private-user-data\"}");
    let extractor = LlmEntityExtractor::for_poleo(provider);
    let error = extractor
        .extract("Ada Lovelace wrote notes.", &ExtractOptions::default())
        .await
        .unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("did not match extraction shape"),
        "{message}"
    );
    assert!(!message.contains("private-user-data"), "{message}");
    assert!(!format!("{error:?}").contains("private-user-data"));
}

#[test]
fn the_extractor_is_named_llm() {
    let extractor = LlmEntityExtractor::for_poleo(canned("{}"));
    assert_eq!(extractor.name(), "llm");
}

#[tokio::test]
async fn a_custom_prompt_uses_python_format_slots_and_escapes() {
    let provider = canned("{}");
    let extractor = LlmEntityExtractor::new(
        provider.clone(),
        LlmExtractorOptions {
            entity_types: Some(vec!["PERSON".to_owned()]),
            extraction_prompt: Some(
                "Types: {entity_types}|{subtype_info}|{{\"json\": true}}|Text: {text}".to_owned(),
            ),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    extractor
        .extract("say {entity_types}", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(
        last_prompt(&provider),
        "Types: PERSON|\nSubtypes (optional, use when you can determine a more specific type):\n\
         - PERSON: INDIVIDUAL, ALIAS, PERSONA\n|{\"json\": true}|Text: say {entity_types}"
    );
}

#[test]
fn a_malformed_custom_prompt_is_rejected_without_echoing_it() {
    for template in [
        "{unknown} {text}",
        "unbalanced { brace",
        "closing } alone",
        "{text",
    ] {
        let error = LlmEntityExtractor::new(
            canned("{}"),
            LlmExtractorOptions {
                extraction_prompt: Some(template.to_owned()),
                ..LlmExtractorOptions::default()
            },
        )
        .err()
        .unwrap();
        assert!(!error.to_string().contains(template), "{error}");
    }
}

#[tokio::test]
async fn an_ontology_replaces_the_subtype_block_with_its_fragment() {
    let provider = canned("{}");
    let extractor = LlmEntityExtractor::new(
        provider.clone(),
        LlmExtractorOptions {
            ontology: Some(LlmOntology::new(
                &medical(),
                "## Entity types\n\n- Drug (OBJECT:DRUG): A medicine.",
            )),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    extractor
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    let prompt = last_prompt(&provider);
    // Declared POLE+O types, in declaration order, deduplicated.
    assert!(prompt.contains("Extract entities of these types:\nOBJECT, PERSON, ORGANIZATION\n"));
    assert!(prompt.contains(
        "\nThe graph is governed by this ontology. Use only the entity types and\n\
         relationship names it declares; emit the POLE+O type shown in parentheses as\n\
         ``type`` and the part after the colon (when present) as ``subtype``. Emit a\n\
         relation only when the ontology declares that exact source/target pair.\n\n\
         ## Entity types\n\n- Drug (OBJECT:DRUG): A medicine.\n"
    ));
    assert!(!prompt.contains("Subtypes (optional"));
}

#[tokio::test]
async fn ontology_subtypes_filter_the_reply() {
    let provider = canned(
        "{\"entities\": [\
         {\"name\": \"Aspirin\", \"type\": \"OBJECT\", \"subtype\": \"drug\"},\
         {\"name\": \"Car\", \"type\": \"OBJECT\", \"subtype\": \"vehicle\"},\
         {\"name\": \"Dr Who\", \"type\": \"PERSON\", \"subtype\": \"alias\"}]}",
    );
    let extractor = LlmEntityExtractor::new(
        provider,
        LlmExtractorOptions {
            ontology: Some(LlmOntology::new(&medical(), "fragment")),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    let result = extractor
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities[0].subtype.as_deref(), Some("DRUG"));
    // OBJECT declares DRUG and DEVICE only.
    assert_eq!(result.entities[1].subtype, None);
    // PERSON declares no subtype, so any subtype is kept.
    assert_eq!(result.entities[2].subtype.as_deref(), Some("ALIAS"));
}

#[tokio::test]
async fn explicit_types_and_subtypes_win_over_the_ontology() {
    let provider = canned("{}");
    let mut subtypes = HashMap::new();
    subtypes.insert("EVENT".to_owned(), vec!["MEETING".to_owned()]);
    let extractor = LlmEntityExtractor::new(
        provider.clone(),
        LlmExtractorOptions {
            entity_types: Some(vec!["EVENT".to_owned()]),
            subtypes: Some(subtypes),
            ontology: Some(LlmOntology::new(&medical(), "fragment")),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    assert_eq!(extractor.entity_types(), ["EVENT"]);
    extractor
        .extract("text", &ExtractOptions::default())
        .await
        .unwrap();
    assert!(last_prompt(&provider).contains("Extract entities of these types:\nEVENT\n"));
}

#[test]
fn an_ontology_without_types_keeps_the_poleo_defaults() {
    let extractor = LlmEntityExtractor::new(
        canned("{}"),
        LlmExtractorOptions {
            ontology: Some(LlmOntology::new(&Ontology(Vec::new(), None), "")),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        extractor.entity_types(),
        ["PERSON", "ORGANIZATION", "LOCATION", "EVENT", "OBJECT"]
    );
}

#[test]
fn empty_explicit_types_fall_back_like_upstream() {
    let extractor = LlmEntityExtractor::new(
        canned("{}"),
        LlmExtractorOptions {
            entity_types: Some(Vec::new()),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    assert_eq!(extractor.entity_types().len(), 5);
}

// Task 5.0: provider-native structured output and the default provider.

/// One structured request: schema name, schema, temperature and messages.
type Request = (String, Value, f64, Vec<ChatMessage>);

/// A provider with a native structured extractor. `structured` replies are
/// served in order; `chat` answers with `reply`.
struct Structured {
    chat: Arc<Canned>,
    replies: Mutex<Vec<MemoryResult<Value>>>,
    requests: Mutex<Vec<Request>>,
    verdicts: Mutex<Vec<Result<(), String>>>,
    probe: Option<Value>,
}

impl Structured {
    fn new(replies: Vec<MemoryResult<Value>>, chat_reply: &str) -> Arc<Self> {
        Self::probing(replies, chat_reply, None)
    }

    /// Also runs the caller's validator on `probe`.
    fn probing(
        replies: Vec<MemoryResult<Value>>,
        chat_reply: &str,
        probe: Option<Value>,
    ) -> Arc<Self> {
        Arc::new(Self {
            chat: canned(chat_reply),
            replies: Mutex::new(replies),
            requests: Mutex::new(Vec::new()),
            verdicts: Mutex::new(Vec::new()),
            probe,
        })
    }
}

#[async_trait]
impl LlmProvider for Structured {
    fn model(&self) -> &str {
        "fake/structured"
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        self.chat.chat(messages, options).await
    }

    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        Some(self)
    }
}

#[async_trait]
impl StructuredExtractor for Structured {
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        self.requests.lock().unwrap().push((
            request.schema.name.clone(),
            request.schema.schema.clone(),
            request.temperature,
            messages.to_vec(),
        ));
        if let Some(probe) = &self.probe {
            self.verdicts
                .lock()
                .unwrap()
                .push((request.validate)(probe));
        }
        let reply = self.replies.lock().unwrap().remove(0)?;
        (request.validate)(&reply).map_err(MemoryError::provider)?;
        Ok(reply)
    }
}

#[tokio::test]
async fn extractor_uses_native_structured_when_available() {
    let provider = Structured::new(
        vec![Ok(json!({
            "entities": [{"name": "Ada", "type": "person", "subtype": "alias", "confidence": 0.9}],
            "relations": [],
            "preferences": [{"category": "food", "preference": "tea", "context": null, "confidence": 0.8}]
        }))],
        "not used",
    );
    let extractor = LlmEntityExtractor::new(
        provider.clone(),
        LlmExtractorOptions {
            temperature: 0.3,
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    assert_eq!(extractor.model(), "fake/structured");
    let result = extractor
        .extract("Ada likes tea.", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities[0].entity_type, "PERSON");
    assert_eq!(result.entities[0].subtype.as_deref(), Some("ALIAS"));
    assert_eq!(result.preferences[0].preference, "tea");
    assert!(
        provider.chat.prompts.lock().unwrap().is_empty(),
        "no chat call"
    );
    let requests = provider.requests.lock().unwrap();
    let (name, schema, temperature, messages) = &requests[0];
    assert_eq!(name, "ExtractionPayload");
    assert_eq!(
        schema["$defs"]["EntityPayload"]["required"],
        json!(["name", "type", "subtype", "confidence"])
    );
    assert_eq!(*temperature, 0.3);
    assert_eq!(messages[0].role, "system");
    assert!(messages[1].content.contains("Ada likes tea."));
}

#[tokio::test]
async fn structured_payload_is_validated_like_pydantic() {
    let provider = Structured::probing(
        vec![Ok(json!({"entities": []}))],
        "{}",
        Some(json!({"entities": [{"name": "Ada", "type": "PERSON", "confidence": 1.5}]})),
    );
    LlmEntityExtractor::for_poleo(provider.clone())
        .extract("Ada", &ExtractOptions::default())
        .await
        .unwrap();
    let verdicts = provider.verdicts.lock().unwrap();
    let message = verdicts[0]
        .clone()
        .expect_err("confidence above 1 is rejected");
    assert!(message.contains("confidence"), "{message}");
}

#[tokio::test]
async fn extractor_falls_back_to_json_mode() {
    let provider = Structured::new(
        vec![Err(MemoryError::provider_failure(
            ProviderErrorKind::StructuredExtraction,
            "structured output failed",
        ))],
        "{\"entities\": [{\"name\": \"Acme\", \"type\": \"ORGANIZATION\"}]}",
    );
    let result = LlmEntityExtractor::for_poleo(provider.clone())
        .extract("Acme", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities[0].name, "Acme");
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    let options = provider.chat.options.lock().unwrap();
    assert_eq!(options.len(), 1);
    assert!(options[0].json_object, "the fallback asks for JSON mode");
}

#[tokio::test]
async fn a_custom_ontology_extracts_its_own_labels() {
    let provider = Structured::probing(
        vec![Ok(json!({
            "entities": [
                {"name": "Aspirin", "label": "Drug", "confidence": 0.8},
                {"name": "  ", "label": "Drug", "confidence": 0.8},
                {"name": "Dr Kim", "label": "Doctor", "confidence": 1.7}
            ],
            "relations": [],
            "preferences": []
        }))],
        "{}",
        Some(json!({
            "entities": [{"name": "X", "label": "Planet", "confidence": 0.5}],
            "relations": [],
            "preferences": []
        })),
    );
    let extractor = LlmEntityExtractor::new(
        provider.clone(),
        LlmExtractorOptions {
            ontology: Some(LlmOntology::new(&medical(), "FRAGMENT")),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap();
    let options = ExtractOptions {
        extract_relations: Some(false),
        ..ExtractOptions::default()
    };
    let result = extractor.extract("text", &options).await.unwrap();
    assert_eq!(result.entities.len(), 2, "blank names are dropped");
    assert_eq!(result.entities[0].entity_type, "OBJECT");
    assert_eq!(result.entities[0].subtype.as_deref(), Some("DRUG"));
    assert_eq!(result.entities[1].entity_type, "PERSON");
    assert_eq!(result.entities[1].confidence, 1.0);
    let requests = provider.requests.lock().unwrap();
    let (name, schema, _, messages) = &requests[0];
    assert_eq!(name, "LabelledExtraction");
    let labels = &schema["$defs"]["LabelledEntity"]["properties"]["label"]["enum"];
    assert_eq!(*labels, json!(["Drug", "Doctor", "Device", "Hospital"]));
    assert!(messages[1].content.contains("FRAGMENT"));
    assert!(messages[1].content.contains("Return no relationships.\n"));
    assert!(
        provider.verdicts.lock().unwrap()[0].is_err(),
        "unknown label"
    );
}

#[tokio::test]
async fn the_poleo_ontology_keeps_the_default_payload() {
    let provider = Structured::new(vec![Ok(json!({}))], "{}");
    let mut poleo = medical();
    poleo.1 = Some("poleo");
    LlmEntityExtractor::new(
        provider.clone(),
        LlmExtractorOptions {
            ontology: Some(LlmOntology::new(&poleo, "fragment")),
            ..LlmExtractorOptions::default()
        },
    )
    .unwrap()
    .extract("text", &ExtractOptions::default())
    .await
    .unwrap();
    assert_eq!(provider.requests.lock().unwrap()[0].0, "ExtractionPayload");
}

async fn openai_server(content: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "gpt-4o-mini",
            "choices": [{"message": {"content": content}, "finish_reason": "stop"}]
        })))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn extractor_builds_a_default_provider_from_model_and_key() {
    let server = openai_server("{\"entities\": [{\"name\": \"Ada\", \"type\": \"PERSON\"}]}").await;
    let extractor = LlmEntityExtractor::from_model(
        None,
        ProviderOptions {
            api_key: Some(Secret::new("sk-test-SECRET")),
            api_base: Some(server.uri()),
            max_retries: Some(0),
            ..ProviderOptions::default()
        },
        LlmExtractorOptions::default(),
    )
    .await
    .unwrap();
    assert_eq!(extractor.model(), "openai/gpt-4o-mini");
    let result = extractor
        .extract("Ada", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities[0].name, "Ada");
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        requests[0].headers.get("authorization").unwrap(),
        "Bearer sk-test-SECRET"
    );
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["model"], "gpt-4o-mini");
    assert_eq!(body["response_format"]["type"], "json_schema");
    assert_eq!(
        body["response_format"]["json_schema"]["name"],
        "ExtractionPayload"
    );
}

#[tokio::test]
async fn default_provider_options_cover_the_class_constructors() {
    let server = openai_server("{}").await;
    let options = || ProviderOptions {
        api_key: Some(Secret::new("sk-test-SECRET")),
        api_base: Some(server.uri()),
        ..ProviderOptions::default()
    };
    let poleo = LlmEntityExtractor::from_model(
        Some("openai/gpt-4.1-mini"),
        options(),
        LlmExtractorOptions::poleo(),
    )
    .await
    .unwrap();
    assert_eq!(poleo.model(), "openai/gpt-4.1-mini");
    let custom = LlmEntityExtractor::from_model(
        None,
        options(),
        LlmExtractorOptions::custom_types(vec!["PERSON".to_owned()]),
    )
    .await
    .unwrap();
    assert_eq!(custom.entity_types(), ["PERSON"]);
    assert!(!custom
        .build_prompt("x", custom.entity_types())
        .contains("Subtypes (optional"));
}

#[tokio::test]
async fn default_provider_needs_a_key_for_remote_models() {
    for model in [
        None,
        Some("openai/gpt-4o-mini"),
        Some("anthropic/claude-sonnet-4-20250514"),
    ] {
        let error = LlmEntityExtractor::from_model(
            model,
            ProviderOptions::default(),
            LlmExtractorOptions::default(),
        )
        .await
        .err()
        .expect("a remote model needs a key");
        assert_eq!(error.category(), "invalid input", "{error}");
        assert!(error.to_string().contains("api_key"), "{error}");
    }
    // A gateway or local OpenAI-compatible server may not need one.
    let server = openai_server("{}").await;
    LlmEntityExtractor::from_model(
        Some("openai/llama3"),
        ProviderOptions {
            api_base: Some(server.uri()),
            ..ProviderOptions::default()
        },
        LlmExtractorOptions::default(),
    )
    .await
    .expect("api_base without a key");
}
