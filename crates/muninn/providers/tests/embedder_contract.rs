//! The `Embedder` port against upstream's two embedding protocols
//! (`embeddings/base.py` and `llm/protocol.py:EmbeddingProvider`).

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
}

#[async_trait]
impl Embedder for Recording {
    fn dimensions(&self) -> usize {
        1
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        let mut calls = self.calls.lock().expect("calls lock");
        calls.push(text.to_owned());
        #[allow(clippy::cast_precision_loss)]
        Ok(vec![calls.len() as f64])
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
