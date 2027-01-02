//! Dimension table, shared HTTP error mapping and the provider factory
//! (agent-memory 0.9.0 `llm/defaults.py`, `llm/factory.py` and the adapters'
//! error translation).

use std::time::Duration;

use muninn_core::error::ProviderErrorKind;
use muninn_core::MemoryError;
use muninn_providers::defaults::{
    legacy_bedrock_dimensions, legacy_openai_dimensions, legacy_sentence_transformers_dimensions,
    lookup_embedding_dimensions, unknown_dimensions_error, EMBEDDING_DIMENSIONS,
};
use muninn_providers::factory::{
    from_provider, resolve_route, NativeProvider, ProviderKind, ProviderOptions, Route, RouteTarget,
};
use muninn_providers::provider_http::{
    map_status, map_transport, retry_after_from_headers, ErrorTable,
};
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::StatusCode;

#[test]
fn dimension_table_matches_upstream() {
    assert_eq!(EMBEDDING_DIMENSIONS.len(), 38);
    assert!(EMBEDDING_DIMENSIONS.iter().all(|(_, dims)| *dims > 0));
    let mut keys: Vec<&str> = EMBEDDING_DIMENSIONS.iter().map(|(key, _)| *key).collect();
    assert_eq!(keys[0], "openai/text-embedding-3-small");
    assert_eq!(keys[37], "intfloat/e5-large-v2");
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 38, "keys are unique");
    let total: usize = EMBEDDING_DIMENSIONS.iter().map(|(_, dims)| dims).sum();
    // Sum of upstream's 38 values, a cheap checksum of the copied table.
    assert_eq!(total, 34_816);
}

#[test]
fn dimension_lookup_rules() {
    assert_eq!(
        lookup_embedding_dimensions("openai/text-embedding-3-small"),
        Some(1536)
    );
    assert_eq!(
        lookup_embedding_dimensions("text-embedding-3-large"),
        Some(3072)
    );
    assert_eq!(lookup_embedding_dimensions("all-MiniLM-L6-v2"), Some(384));
    assert_eq!(
        lookup_embedding_dimensions("foo/BAAI/bge-small-en-v1.5"),
        Some(384)
    );
    assert_eq!(lookup_embedding_dimensions("BAAI/bge-m3"), Some(1024));
    assert_eq!(lookup_embedding_dimensions("vendor-x/unknown-v9"), None);
    assert_eq!(
        lookup_embedding_dimensions("vertex_ai/gemini-embedding-001"),
        None
    );
    assert_eq!(lookup_embedding_dimensions("unknown-model"), None);
    // Rule 3 strips one segment only and looks for an exact key.
    assert_eq!(lookup_embedding_dimensions("openai/all-MiniLM-L6-v2"), None);
    let message = unknown_dimensions_error("openai/acme-embed").to_string();
    assert!(
        message.contains(
            "Could not determine dimensions for embedding model 'openai/acme-embed'. Pass \
             dimensions=N explicitly or use a model in the defaults table"
        ),
        "{message}"
    );
}

#[test]
fn legacy_tables_match_upstream() {
    assert_eq!(legacy_openai_dimensions("text-embedding-3-small"), 1536);
    assert_eq!(legacy_openai_dimensions("text-embedding-3-large"), 3072);
    assert_eq!(legacy_openai_dimensions("text-embedding-ada-002"), 1536);
    assert_eq!(legacy_openai_dimensions("acme-embed"), 1536);

    assert_eq!(
        legacy_bedrock_dimensions("amazon.titan-embed-text-v2:0"),
        1024
    );
    assert_eq!(
        legacy_bedrock_dimensions("amazon.titan-embed-text-v1"),
        1536
    );
    assert_eq!(legacy_bedrock_dimensions("cohere.embed-english-v3"), 1024);
    assert_eq!(
        legacy_bedrock_dimensions("cohere.embed-multilingual-v3"),
        1024
    );
    assert_eq!(legacy_bedrock_dimensions("acme.embed"), 1024);

    for (model, dims) in [
        ("all-MiniLM-L6-v2", 384),
        ("all-MiniLM-L12-v2", 384),
        ("all-mpnet-base-v2", 768),
        ("paraphrase-MiniLM-L6-v2", 384),
        ("multi-qa-MiniLM-L6-cos-v1", 384),
        ("all-distilroberta-v1", 768),
        ("acme-mini", 384),
    ] {
        assert_eq!(
            legacy_sentence_transformers_dimensions(model),
            dims,
            "{model}"
        );
    }
}

fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (name, value) in pairs {
        map.insert(*name, HeaderValue::from_static(value));
    }
    map
}

fn kind_of(error: &MemoryError) -> Option<ProviderErrorKind> {
    error.provider_kind().cloned()
}

#[test]
fn openai_status_table() {
    let none = HeaderMap::new();
    let cases = [
        (401, Some(ProviderErrorKind::Auth)),
        (400, Some(ProviderErrorKind::InvalidRequest)),
        (403, Some(ProviderErrorKind::InvalidRequest)),
        (404, Some(ProviderErrorKind::InvalidRequest)),
        (409, Some(ProviderErrorKind::InvalidRequest)),
        (422, Some(ProviderErrorKind::InvalidRequest)),
        (500, Some(ProviderErrorKind::Service)),
        (503, Some(ProviderErrorKind::Service)),
        (529, Some(ProviderErrorKind::Service)),
        (
            429,
            Some(ProviderErrorKind::RateLimit { retry_after: None }),
        ),
    ];
    for (status, expected) in cases {
        let status = StatusCode::from_u16(status).expect("status");
        let error = map_status(ErrorTable::OpenAi, "openai", status, &none);
        assert_eq!(kind_of(&error), expected, "{status}");
        assert_eq!(error.category(), "provider error");
        let shown = error.to_string();
        assert!(shown.contains("openai"), "{shown}");
        assert!(shown.contains(status.as_str()), "{shown}");
    }
    let limited = map_status(
        ErrorTable::OpenAi,
        "openai",
        StatusCode::TOO_MANY_REQUESTS,
        &headers(&[("retry-after", "2.5")]),
    );
    assert_eq!(
        kind_of(&limited),
        Some(ProviderErrorKind::RateLimit {
            retry_after: Some(Duration::from_millis(2500))
        })
    );
}

#[test]
fn retry_after_reads_the_numeric_header_only() {
    assert_eq!(
        retry_after_from_headers(&headers(&[("Retry-After", "30")])),
        Some(Duration::from_secs(30))
    );
    assert_eq!(
        retry_after_from_headers(&headers(&[(
            "retry-after",
            "Wed, 21 Oct 2026 07:28:00 GMT"
        )])),
        None
    );
    assert_eq!(
        retry_after_from_headers(&headers(&[("retry-after-ms", "2500")])),
        None
    );
    assert_eq!(retry_after_from_headers(&HeaderMap::new()), None);
}

#[test]
fn gateway_status_table() {
    let none = HeaderMap::new();
    let cases = [
        (401, Some(ProviderErrorKind::Auth)),
        (400, Some(ProviderErrorKind::InvalidRequest)),
        (503, Some(ProviderErrorKind::Service)),
        (
            429,
            Some(ProviderErrorKind::RateLimit { retry_after: None }),
        ),
        (403, None),
        (404, None),
        (422, None),
        (500, None),
        (502, None),
    ];
    for (status, expected) in cases {
        let status = StatusCode::from_u16(status).expect("status");
        let error = map_status(ErrorTable::Gateway, "gateway", status, &none);
        assert_eq!(kind_of(&error), expected, "{status}");
        assert_eq!(error.category(), "provider error");
        if expected.is_none() {
            assert!(matches!(error, MemoryError::Provider(_)), "{error:?}");
        }
        assert!(error.to_string().contains(status.as_str()));
    }
}

#[tokio::test]
async fn transport_failures_map_to_timeout_or_service() {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(5)))
        .mount(&server)
        .await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(50))
        .build()
        .expect("client");
    let timeout = client
        .get(server.uri())
        .send()
        .await
        .expect_err("times out");
    let mapped = map_transport("openai", &timeout);
    assert_eq!(kind_of(&mapped), Some(ProviderErrorKind::Timeout));
    assert_eq!(
        mapped.to_string(),
        "provider error: timeout: openai request timed out"
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;

        let (mut stream, _) = listener.accept().await.expect("accept TLS handshake");
        stream
            .write_all(b"not a TLS stream")
            .await
            .expect("reject TLS");
    });
    let refused = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .expect("client")
        .get(format!("https://{address}/"))
        .send()
        .await
        .expect_err("invalid TLS handshake");
    server.await.expect("server");
    let mapped = map_transport("openai", &refused);
    assert_eq!(kind_of(&mapped), Some(ProviderErrorKind::Service));
    assert!(
        !mapped.to_string().contains(&address.to_string()),
        "{mapped}"
    );
}

const KNOWN_PREFIXES: [&str; 19] = [
    "openai",
    "anthropic",
    "bedrock",
    "vertex_ai",
    "gemini",
    "azure",
    "cohere",
    "mistral",
    "groq",
    "together_ai",
    "ollama",
    "openrouter",
    "voyage",
    "deepseek",
    "fireworks_ai",
    "perplexity",
    "replicate",
    "anyscale",
    "palm",
];

fn route(prefix: &str, model: &str, target: RouteTarget) -> Route {
    Route {
        prefix: prefix.to_owned(),
        model: model.to_owned(),
        target,
        structured_only: false,
    }
}

const fn native(provider: NativeProvider) -> RouteTarget {
    RouteTarget::Native(provider)
}

#[test]
fn factory_routes_like_upstream() {
    use NativeProvider::{Anthropic, Bedrock, OpenAi, SentenceTransformers, VertexAi};
    use ProviderKind::{Embedding, Llm};

    // Bare names.
    assert_eq!(
        resolve_route("gpt-4o-mini", Llm, false),
        route("openai", "openai/gpt-4o-mini", native(OpenAi))
    );
    assert_eq!(
        resolve_route("text-embedding-3-large", Embedding, false),
        route("openai", "openai/text-embedding-3-large", native(OpenAi))
    );
    assert_eq!(
        resolve_route("embedding-001", Embedding, false),
        route("openai", "openai/embedding-001", native(OpenAi))
    );
    assert_eq!(
        resolve_route("all-MiniLM-L6-v2", Embedding, false),
        route(
            "sentence-transformers",
            "all-MiniLM-L6-v2",
            native(SentenceTransformers)
        )
    );

    // Native prefixes.
    assert_eq!(
        resolve_route("anthropic/claude-sonnet-4-5", Llm, false),
        route(
            "anthropic",
            "anthropic/claude-sonnet-4-5",
            native(Anthropic)
        )
    );
    assert_eq!(
        resolve_route("bedrock/anthropic.claude-3-haiku", Llm, false),
        route(
            "bedrock",
            "bedrock/anthropic.claude-3-haiku",
            native(Bedrock)
        )
    );
    assert_eq!(
        resolve_route("vertex_ai/gemini-2.5-flash", Llm, false).target,
        native(VertexAi)
    );
    assert_eq!(
        resolve_route("vertex_ai/text-embedding-004", Embedding, false).target,
        native(VertexAi)
    );
    assert_eq!(
        resolve_route("bedrock/amazon.titan-embed-text-v2:0", Embedding, false).target,
        native(Bedrock)
    );
    // Anthropic has no embeddings: the gateway answers.
    assert_eq!(
        resolve_route("anthropic/x", Embedding, false).target,
        RouteTarget::Gateway
    );

    // The 19 known prefixes are never Hugging Face ids.
    for prefix in KNOWN_PREFIXES {
        let model = format!("{prefix}/some-model");
        let resolved = resolve_route(&model, Embedding, false);
        assert_eq!(resolved.prefix, prefix, "{model}");
        assert_eq!(resolved.model, model);
        let expected = match prefix {
            "openai" => native(OpenAi),
            "bedrock" => native(Bedrock),
            "vertex_ai" => native(VertexAi),
            _ => RouteTarget::Gateway,
        };
        assert_eq!(resolved.target, expected, "{model}");
    }

    // Hugging Face ids route to sentence-transformers for embeddings only.
    for id in [
        "BAAI/bge-small-en-v1.5",
        "sentence-transformers/all-MiniLM-L6-v2",
        "acme/bert-tiny",
    ] {
        assert_eq!(
            resolve_route(id, Embedding, false),
            route("sentence-transformers", id, native(SentenceTransformers))
        );
    }
    assert_eq!(
        resolve_route("BAAI/bge-small-en-v1.5", Llm, false),
        route("BAAI", "BAAI/bge-small-en-v1.5", RouteTarget::Gateway)
    );

    // Unknown prefixes and prefer_litellm go to the gateway with the full id.
    assert_eq!(
        resolve_route("groq/llama-3.1-8b", Llm, false),
        route("groq", "groq/llama-3.1-8b", RouteTarget::Gateway)
    );
    assert_eq!(
        resolve_route("openai/gpt-4o-mini", Llm, true),
        route("openai", "openai/gpt-4o-mini", RouteTarget::Gateway)
    );
    assert_eq!(
        resolve_route("gpt-4o-mini", Llm, true),
        route("openai", "openai/gpt-4o-mini", RouteTarget::Gateway)
    );

    // instructor/ wraps the route of the remaining model.
    assert_eq!(
        resolve_route("instructor/openai/gpt-4o-mini", Llm, false),
        Route {
            structured_only: true,
            ..route("openai", "openai/gpt-4o-mini", native(OpenAi))
        }
    );
    assert_eq!(
        resolve_route("instructor/gpt-4o-mini", Llm, false),
        Route {
            structured_only: true,
            ..route("openai", "openai/gpt-4o-mini", native(OpenAi))
        }
    );
}

fn factory_error(model: &str, kind: ProviderKind) -> String {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    match runtime.block_on(from_provider(
        model,
        kind,
        false,
        ProviderOptions::default(),
    )) {
        Ok(_) => panic!("{model} should not resolve"),
        Err(error) => {
            assert!(matches!(error, MemoryError::InvalidInput(_)), "{error:?}");
            error.to_string()
        }
    }
}

#[test]
fn no_gateway_names_api_base() {
    let message = factory_error("groq/llama-3.1-8b", ProviderKind::Llm);
    assert!(
        message.contains("No llm adapter available for provider 'groq'."),
        "{message}"
    );
    assert!(message.contains("api_base"), "{message}");
    assert!(message.contains("NAM_LLM__BASE_URL"), "{message}");
    assert!(!message.contains("pip install"), "{message}");
    let message = factory_error("cohere/embed-english-v3.0", ProviderKind::Embedding);
    assert!(message.contains("NAM_EMBEDDING__BASE_URL"), "{message}");
    assert!(message.contains("--embedding-base-url"), "{message}");
    assert!(
        message.contains("No embedding adapter available for provider 'cohere'."),
        "{message}"
    );
}

#[allow(dead_code)]
fn assert_names_feature(model: &str, kind: ProviderKind, prefix: &str, feature: &str) {
    let message = factory_error(model, kind);
    assert!(
        message.contains(&format!("adapter available for provider '{prefix}'.")),
        "{message}"
    );
    assert!(message.contains(&format!("`{feature}`")), "{message}");
    assert!(
        message.contains("muninn-providers, muninn-sdk or the muninn binary"),
        "{message}"
    );
    assert!(message.contains("api_base"), "{message}");
    assert!(!message.contains("pip install"), "{message}");
}

#[test]
fn compiled_out_provider_names_its_feature() {
    #[cfg(not(feature = "bedrock"))]
    {
        assert_names_feature(
            "bedrock/amazon.titan-embed-text-v2:0",
            ProviderKind::Embedding,
            "bedrock",
            "bedrock",
        );
        assert_names_feature(
            "bedrock/anthropic.claude-3-haiku",
            ProviderKind::Llm,
            "bedrock",
            "bedrock",
        );
    }
    #[cfg(not(feature = "vertex"))]
    {
        assert_names_feature(
            "vertex_ai/text-embedding-004",
            ProviderKind::Embedding,
            "vertex_ai",
            "vertex",
        );
        assert_names_feature(
            "vertex_ai/gemini-2.5-flash",
            ProviderKind::Llm,
            "vertex_ai",
            "vertex",
        );
    }
    #[cfg(not(feature = "local-bert"))]
    {
        assert_names_feature(
            "BAAI/bge-small-en-v1.5",
            ProviderKind::Embedding,
            "sentence-transformers",
            "local-bert",
        );
        assert_names_feature(
            "all-MiniLM-L6-v2",
            ProviderKind::Embedding,
            "sentence-transformers",
            "local-bert",
        );
    }
}

#[test]
fn top_level_reexports_name_the_adapters() {
    // Compile-time check: the adapters and the factory are reachable from
    // the crate root.
    let _: Option<muninn_providers::GatewayChat> = None;
    let _: Option<muninn_providers::InstructorProvider> = None;
    let _: Option<muninn_providers::LegacyOpenAiEmbedder> = None;
    let _: Option<muninn_providers::LlmExtractorOptions> = None;
    let _ = muninn_providers::RetryPolicy::none();
    let route = muninn_providers::resolve_route(
        "bedrock/amazon.titan-embed-text-v2:0",
        muninn_providers::ProviderKind::Embedding,
        false,
    );
    assert_eq!(route.prefix, "bedrock");
    let _: fn(&str) -> Result<serde_json::Value, _> = muninn_providers::tolerant_json_parse;
}
