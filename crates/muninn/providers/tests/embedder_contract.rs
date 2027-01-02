//! The `Embedder` port against upstream's two embedding protocols
//! (`embeddings/base.py` and `llm/protocol.py:EmbeddingProvider`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use muninn_core::ports::Embedder;
use muninn_core::MemoryResult;
use muninn_providers::{HashEmbedder, OpenAiEmbedder};
use wiremock::matchers::any;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Implements only `embed` and records the order of its calls.
#[derive(Default)]
struct Recording {
    calls: Mutex<Vec<String>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
}

#[async_trait]
impl Embedder for Recording {
    fn dimensions(&self) -> usize {
        1
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
        tokio::task::yield_now().await;
        let mut calls = self.calls.lock().expect("calls lock");
        calls.push(text.to_owned());
        #[allow(clippy::cast_precision_loss)]
        let vector = vec![calls.len() as f64];
        self.active.fetch_sub(1, Ordering::SeqCst);
        Ok(vector)
    }
}

fn texts(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[tokio::test]
async fn default_embed_batch_is_sequential() {
    let embedder = Recording::default();
    let vectors = embedder
        .embed_batch(&texts(&["a", "b", "c"]))
        .await
        .expect("batch embeds");
    assert_eq!(vectors, vec![vec![1.0], vec![2.0], vec![3.0]]);
    assert_eq!(*embedder.calls.lock().expect("calls lock"), ["a", "b", "c"]);
    assert_eq!(embedder.max_active.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn embed_one_equals_embed() {
    let embedder = HashEmbedder::new(16);
    let one = embedder.embed_one("hello").await.expect("embed_one");
    let plain = embedder.embed("hello").await.expect("embed");
    assert_eq!(one, plain);
    assert_eq!(one.len(), embedder.dimensions());
}

#[tokio::test]
async fn empty_batch_returns_empty_without_calls() {
    let recording = Recording::default();
    assert!(recording.embed_batch(&[]).await.expect("empty").is_empty());
    assert!(recording.calls.lock().expect("calls lock").is_empty());

    let server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let openai = OpenAiEmbedder::new(server.uri(), None, "text-embedding-3-small", 4)
        .expect("embedder builds");
    assert!(openai.embed_batch(&[]).await.expect("empty").is_empty());
    server.verify().await;
}

#[test]
fn model_defaults_to_unknown() {
    assert_eq!(Recording::default().model(), "unknown");
    let shared: &dyn Embedder = &Recording::default();
    assert_eq!(shared.model(), "unknown");
}

mod openai_builder {
    use std::sync::Arc;

    use muninn_core::ports::Embedder;
    use muninn_core::secret::Secret;
    use muninn_core::usage::UsageLedger;
    use muninn_providers::factory::ProviderOptions;
    use muninn_providers::OpenAiEmbedder;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, Request, ResponseTemplate};

    fn vectors(request: &Request) -> ResponseTemplate {
        let body: serde_json::Value = serde_json::from_slice(&request.body).expect("json body");
        let inputs = body["input"].as_array().expect("input array").len();
        let data: Vec<_> = (0..inputs)
            .rev()
            .map(|index| json!({"index": index, "embedding": [index, 0.0]}))
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({
            "model": "text-embedding-3-small-reported",
            "data": data,
            "usage": {"prompt_tokens": 4, "total_tokens": 4}
        }))
    }

    #[tokio::test]
    async fn builder_setters_shape_requests_and_record_usage() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/embeddings"))
            .and(body_partial_json(json!({"dimensions": 2})))
            .respond_with(vectors)
            .expect(3)
            .mount(&server)
            .await;
        let ledger = Arc::new(UsageLedger::new());
        let embedder = OpenAiEmbedder::new(server.uri(), None, "text-embedding-3-small", 2)
            .expect("embedder builds")
            .with_batch_size(2)
            .with_request_dimensions(true)
            .with_usage(Arc::clone(&ledger));
        let texts: Vec<String> = ["a", "b", "c", "d", "e"].map(str::to_owned).to_vec();
        let result = embedder.embed_batch(&texts).await.expect("embeds");
        assert_eq!(result.len(), 5);
        assert_eq!(result[0], vec![0.0, 0.0]);
        assert_eq!(result[1], vec![1.0, 0.0]);
        let snapshot = ledger.snapshot();
        assert_eq!(snapshot["text-embedding-3-small-reported"].requests, 3);
        assert_eq!(snapshot["text-embedding-3-small-reported"].input_tokens, 12);
    }

    #[tokio::test]
    async fn from_options_uses_the_table_and_the_key() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .and(header("authorization", "Bearer sk-test-SECRET"))
            .and(body_partial_json(
                json!({"model": "text-embedding-3-small"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": vec![0.5; 1536]}]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let options = ProviderOptions {
            api_key: Some(Secret::new("sk-test-SECRET")),
            api_base: Some(format!("{}/v1", server.uri())),
            ..ProviderOptions::default()
        };
        let embedder = OpenAiEmbedder::from_options("openai/text-embedding-3-small", &options)
            .expect("known model");
        assert_eq!(embedder.dimensions(), 1536);
        assert!(!format!("{embedder:?}").contains("sk-test-SECRET"));
        assert_eq!(embedder.embed("hi").await.expect("embeds").len(), 1536);

        let explicit = OpenAiEmbedder::from_options(
            "openai/acme-embed",
            &ProviderOptions {
                dimensions: Some(64),
                ..ProviderOptions::default()
            },
        )
        .expect("explicit dimensions");
        assert_eq!(explicit.dimensions(), 64);

        let unknown =
            OpenAiEmbedder::from_options("openai/acme-embed", &ProviderOptions::default())
                .expect_err("unknown model without dimensions");
        assert!(unknown
            .to_string()
            .contains("Could not determine dimensions for embedding model 'openai/acme-embed'"));
    }
}
