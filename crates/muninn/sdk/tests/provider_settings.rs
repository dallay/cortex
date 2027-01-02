//! Provider settings (E4): the embedder and LLM factories of the SDK
//! (`_create_embedder`, `_resolve_llm_provider`, `create_llm_extractor`).

use std::sync::Arc;

use muninn_core::extraction::{EntityExtractor, ExtractOptions};
use muninn_core::usage::UsageLedger;
use muninn_sdk::embedding::build_embedder;
use muninn_sdk::extraction::extractor_from_settings;
use muninn_sdk::llm::{build_llm, extraction_llm};
use muninn_sdk::settings::{EmbeddingProvider, EmbeddingSettings, MemorySettings};
use muninn_sdk::SdkError;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn ledger() -> Arc<UsageLedger> {
    Arc::new(UsageLedger::new())
}

/// Requests recorded in `ledger`, over every model.
fn recorded_requests(ledger: &UsageLedger) -> u64 {
    ledger
        .snapshot()
        .values()
        .map(|totals| totals.requests)
        .sum()
}

fn read(pairs: &[(&str, &str)]) -> MemorySettings {
    MemorySettings::from_vars(
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
    )
    .expect("valid settings")
}

fn configuration(error: SdkError) -> String {
    match error {
        SdkError::Configuration(message) => message,
        other => panic!("expected Configuration, got {other:?}"),
    }
}

async fn embedder_error(settings: &EmbeddingSettings) -> String {
    match build_embedder(settings, &ledger()).await {
        Err(error) => configuration(error),
        Ok(_) => panic!("expected an error"),
    }
}

/// Answers every `/embeddings` request with one vector of `dimensions`
/// per input and 7 prompt tokens.
async fn embeddings_server(dimensions: usize) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/embeddings"))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).expect("json body");
            let count = body["input"].as_array().map_or(1, Vec::len);
            let data: Vec<Value> = (0..count)
                .map(|index| json!({"index": index, "embedding": vec![0.5; dimensions]}))
                .collect();
            ResponseTemplate::new(200).set_body_json(json!({
                "data": data,
                "model": "text-embedding-3-small",
                "usage": {"prompt_tokens": 7, "total_tokens": 7}
            }))
        })
        .mount(&server)
        .await;
    server
}

// 5.2 Embedder factory.

#[tokio::test]
async fn remote_providers_require_identity() {
    for provider in [
        EmbeddingProvider::OpenAi,
        EmbeddingProvider::Bedrock,
        EmbeddingProvider::VertexAi,
    ] {
        let message = embedder_error(&EmbeddingSettings {
            provider,
            project_id: Some("p".to_owned()),
            ..EmbeddingSettings::default()
        })
        .await;
        assert!(message.contains("identity"), "{provider:?}: {message}");
    }
    let message = embedder_error(&EmbeddingSettings {
        shorthand: Some("openai/text-embedding-3-small".to_owned()),
        ..EmbeddingSettings::default()
    })
    .await;
    assert!(message.contains("identity"), "{message}");
}

#[cfg(feature = "vertex")]
#[tokio::test]
async fn vertex_shorthand_uses_explicit_output_dimensionality() {
    let embedder = build_embedder(
        &EmbeddingSettings {
            shorthand: Some("vertex_ai/text-embedding-005".to_owned()),
            project_id: Some("test-project".to_owned()),
            identity: Some("vertex:model@revision".to_owned()),
            output_dimensionality: Some(256),
            ..EmbeddingSettings::default()
        },
        &ledger(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(embedder.dimensions(), 256);
    assert_eq!(embedder.identity().unwrap().dimensions(), 256);
}

#[tokio::test]
async fn openai_builds_the_legacy_embedder() {
    let server = embeddings_server(3072).await;
    let ledger = ledger();
    let settings = EmbeddingSettings {
        model: "text-embedding-3-large".to_owned(),
        base_url: format!("{}/v1", server.uri()),
        identity: Some("openai:3-large:v1".to_owned()),
        ..EmbeddingSettings::default()
    };
    let embedder = build_embedder(&settings, &ledger).await.unwrap().unwrap();
    // The 1536 default is not sent: the legacy table decides.
    assert_eq!(embedder.dimensions(), 3072);
    assert_eq!(embedder.identity().unwrap().key(), "openai:3-large:v1");
    let long = "x".repeat(40_000);
    embedder.embed(&long).await.expect("embedding");
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(
        body["input"][0].as_str().unwrap().len(),
        32_000,
        "legacy truncation"
    );
    assert_eq!(recorded_requests(&ledger), 1);
}

#[tokio::test]
async fn embedding_shorthand_uses_from_provider() {
    let settings = read(&[
        ("NAM_EMBEDDING", "openai/text-embedding-3-large"),
        ("NAM_EMBEDDING__IDENTITY", "openai:3-large:v1"),
    ]);
    let embedder = build_embedder(&settings.embedding, &ledger())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(embedder.dimensions(), 3072);
    assert_eq!(embedder.model(), "openai/text-embedding-3-large");
    assert_eq!(embedder.identity().unwrap().key(), "openai:3-large:v1");

    let server = embeddings_server(8).await;
    let settings = read(&[
        ("NAM_EMBEDDING", "openai/custom-embed"),
        ("NAM_EMBEDDING__DIMENSIONS", "8"),
        ("NAM_EMBEDDING__IDENTITY", "custom:v1"),
        ("NAM_EMBEDDING__BASE_URL", &format!("{}/v1", server.uri())),
    ]);
    let ledger = ledger();
    let embedder = build_embedder(&settings.embedding, &ledger)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(embedder.embed("hello").await.unwrap().len(), 8);
    assert_eq!(recorded_requests(&ledger), 1);

    let message = embedder_error(&EmbeddingSettings {
        shorthand: Some("acme/embedder".to_owned()),
        identity: Some("x".to_owned()),
        ..EmbeddingSettings::default()
    })
    .await;
    assert!(
        message.contains("sentence-transformers") || message.contains("No embedding adapter"),
        "{message}"
    );
}

#[cfg(not(feature = "local-bert"))]
#[tokio::test]
async fn local_bundle_needs_the_feature() {
    let message = embedder_error(&EmbeddingSettings {
        provider: EmbeddingProvider::SentenceTransformers,
        bundle_path: Some("/synthetic/bundle".into()),
        bundle_id: Some("0".repeat(64)),
        ..EmbeddingSettings::default()
    })
    .await;
    assert!(message.contains("local-bert"), "{message}");
}

#[tokio::test]
async fn local_bundles_need_a_path_and_an_id() {
    let message = embedder_error(&EmbeddingSettings {
        provider: EmbeddingProvider::SentenceTransformers,
        ..EmbeddingSettings::default()
    })
    .await;
    assert!(message.contains("BUNDLE_PATH"), "{message}");
    let message = embedder_error(&EmbeddingSettings {
        provider: EmbeddingProvider::SentenceTransformers,
        bundle_path: Some("/synthetic/bundle".into()),
        bundle_id: Some("0".repeat(64)),
        identity: Some("x".to_owned()),
        ..EmbeddingSettings::default()
    })
    .await;
    assert!(message.contains("identity from the bundle"), "{message}");
}

#[cfg(not(feature = "bedrock"))]
#[tokio::test]
async fn bedrock_needs_the_feature() {
    let message = embedder_error(&EmbeddingSettings {
        provider: EmbeddingProvider::Bedrock,
        identity: Some("titan:v2".to_owned()),
        ..EmbeddingSettings::default()
    })
    .await;
    assert!(message.contains("`bedrock`"), "{message}");
}

#[cfg(not(feature = "vertex"))]
#[tokio::test]
async fn vertex_needs_a_project_and_the_feature() {
    let settings = EmbeddingSettings {
        provider: EmbeddingProvider::VertexAi,
        identity: Some("vertex:005:v1".to_owned()),
        ..EmbeddingSettings::default()
    };
    let message = embedder_error(&settings).await;
    assert!(message.contains("PROJECT_ID"), "{message}");
    let message = embedder_error(&EmbeddingSettings {
        project_id: Some("p".to_owned()),
        ..settings
    })
    .await;
    assert!(message.contains("`vertex`"), "{message}");
}

// 5.3 LLM factory.

#[tokio::test]
async fn llm_section_builds_the_provider() {
    let settings = read(&[
        ("NAM_LLM__PROVIDER", "anthropic"),
        ("NAM_LLM__MODEL", "claude-sonnet-4-20250514"),
        ("NAM_LLM__API_KEY", "sk-test-SECRET"),
    ]);
    let llm = build_llm(settings.llm.as_ref().unwrap(), &ledger())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(llm.model(), "anthropic/claude-sonnet-4-20250514");
    assert!(llm.as_structured().is_some());

    let none = read(&[("NAM_LLM__PROVIDER", "none")]);
    assert!(build_llm(none.llm.as_ref().unwrap(), &ledger())
        .await
        .unwrap()
        .is_none());
    let message = configuration(
        build_llm(
            read(&[("NAM_LLM__PROVIDER", "openai")])
                .llm
                .as_ref()
                .unwrap(),
            &ledger(),
        )
        .await
        .err()
        .unwrap(),
    );
    assert!(message.contains("NAM_LLM__API_KEY"), "{message}");
    assert!(!message.contains("sk-test-SECRET"), "{message}");
}

#[tokio::test]
async fn shorthand_without_route_is_configuration() {
    let settings = read(&[("NAM_LLM", "groq/llama-3.1-8b")]);
    let message = configuration(
        build_llm(settings.llm.as_ref().unwrap(), &ledger())
            .await
            .err()
            .unwrap(),
    );
    assert!(
        message.contains("No llm adapter available for provider 'groq'."),
        "{message}"
    );
}

async fn chat_server(content: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "model": "gpt-4o-mini",
            "choices": [{"message": {"content": content}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 11, "completion_tokens": 5, "total_tokens": 16}
        })))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn extractor_uses_the_built_llm() {
    let server = chat_server("{\"entities\": [{\"name\": \"Ada\", \"type\": \"PERSON\"}]}").await;
    let settings = read(&[
        ("NAM_LLM", "openai/gpt-4o-mini"),
        ("NAM_LLM__API_KEY", "sk-test-SECRET"),
        ("NAM_LLM__BASE_URL", &server.uri()),
        ("NAM_LLM__MAX_RETRIES", "0"),
        ("NAM_EXTRACTION__EXTRACTOR_TYPE", "llm"),
    ]);
    let ledger = ledger();
    let llm = extraction_llm(&settings, &ledger).await.unwrap();
    let extractor = extractor_from_settings(&settings.extraction, llm)
        .unwrap()
        .unwrap();
    assert_eq!(extractor.stage_names(), ["llm"]);
    let result = extractor
        .extract("Ada wrote notes.", &ExtractOptions::default())
        .await
        .unwrap();
    assert_eq!(result.entities[0].name, "Ada");
    // The structured path asked for the extraction payload.
    let requests = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(
        body["response_format"]["json_schema"]["name"],
        "ExtractionPayload"
    );
    assert_eq!(recorded_requests(&ledger), 1, "the client's ledger");
}

#[tokio::test]
async fn llm_model_overrides_the_extraction_stage() {
    let settings = read(&[
        ("NAM_LLM__PROVIDER", "anthropic"),
        ("NAM_LLM__MODEL", "claude-sonnet-4-20250514"),
        ("NAM_LLM__API_KEY", "k"),
        ("NAM_EXTRACTION__LLM_MODEL", "claude-3-5-haiku-latest"),
    ]);
    let llm = extraction_llm(&settings, &ledger()).await.unwrap().unwrap();
    assert_eq!(llm.model(), "anthropic/claude-3-5-haiku-latest");

    let shorthand = read(&[
        ("NAM_LLM", "anthropic/claude-sonnet-4-20250514"),
        ("NAM_LLM__API_KEY", "k"),
        ("NAM_EXTRACTION__LLM_MODEL", "claude-3-5-haiku-latest"),
    ]);
    let llm = extraction_llm(&shorthand, &ledger())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(llm.model(), "anthropic/claude-3-5-haiku-latest");

    // Without an llm section the model alone needs a key, but only when the
    // extractor has an LLM stage.
    let mut alone = read(&[("NAM_EXTRACTION__LLM_MODEL", "gpt-4.1-mini")]);
    let message = configuration(extraction_llm(&alone, &ledger()).await.err().unwrap());
    assert!(message.contains("openai/gpt-4.1-mini"), "{message}");
    alone.extraction.config.enable_llm_fallback = false;
    assert!(extraction_llm(&alone, &ledger()).await.unwrap().is_none());
}

#[cfg(feature = "vertex")]
#[tokio::test]
async fn extraction_model_override_keeps_vertex_route_and_settings() {
    let settings = read(&[
        ("NAM_LLM__PROVIDER", "none"),
        ("NAM_LLM", "vertex_ai/gemini-2.0-flash"),
        ("NAM_LLM__PROJECT_ID", "vertex-project"),
        ("NAM_LLM__LOCATION", "europe-west4"),
        ("NAM_EXTRACTION__LLM_MODEL", "gemini-2.5-flash"),
    ]);
    let provider = extraction_llm(&settings, &ledger())
        .await
        .unwrap()
        .expect("Vertex provider");
    assert_eq!(provider.model(), "vertex_ai/gemini-2.5-flash");
}
