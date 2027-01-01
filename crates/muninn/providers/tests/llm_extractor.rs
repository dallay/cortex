//! LLM extractor fidelity with upstream `extraction/llm_extractor.py`:
//! ontology prompts, custom types, prompt overrides and type fallbacks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use muninn_core::extraction::{
    ChatMessage, CompletionOptions, EntityExtractor, ExtractOptions, LlmProvider,
};
use muninn_core::llm::Completion;
use muninn_core::ontology::{OntologyEntityType, OntologyView};
use muninn_core::MemoryResult;
use muninn_providers::extraction::{LlmEntityExtractor, LlmExtractorOptions, LlmOntology};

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

struct Ontology(Vec<(&'static str, &'static str, Option<&'static str>)>);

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
}

fn medical() -> Ontology {
    Ontology(vec![
        ("Drug", "OBJECT", Some("DRUG")),
        ("Doctor", "PERSON", None),
        ("Device", "OBJECT", Some("DEVICE")),
        ("Hospital", "ORGANIZATION", Some("HOSPITAL")),
    ])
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
            ontology: Some(LlmOntology::new(&Ontology(Vec::new()), "")),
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
