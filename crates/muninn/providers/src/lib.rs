//! Provider adapters behind Muninn ports: embedders, LLM chat, structured
//! output and the LLM entity extractor, with the `from_provider` factory.
//!
//! Optional adapters sit behind cargo features: `bedrock` (Amazon Bedrock),
//! `vertex` (Google Vertex AI), `local-bert` (verified local BERT
//! sentence-transformers bundles) and `minilm-cpu` (the pinned MiniLM
//! bundle).

pub mod anthropic;
#[cfg(feature = "bedrock")]
pub mod bedrock;
pub mod defaults;
pub mod embeddings;
pub mod enrichment;
pub mod extraction;
pub mod factory;
pub mod gliner;
mod instructor;
mod litellm;
pub mod llm;
#[cfg(feature = "local-bert")]
pub mod local_bert;
pub mod ollama;
pub mod openai_legacy;
pub mod provider_http;
mod sidecar;
pub mod spacy;
pub mod structured;
#[cfg(feature = "vertex")]
pub mod vertex;
pub use anthropic::AnthropicChat;
pub use enrichment::{DiffbotEnrichment, NominatimGeocoder, WikimediaEnrichment};
pub use gliner::{Gliner2EntityExtractor, Gliner2Health, Gliner2Options, Gliner2Schema};
pub use ollama::{OllamaChat, OllamaEmbedder};
pub use spacy::{SpacyEntityExtractor, SpacyOptions};
#[cfg(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos")))]
pub mod minilm;
#[cfg(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos")))]
pub use minilm::MiniLmEmbedder;

pub use embeddings::{HashEmbedder, OpenAiEmbedder};
pub use extraction::{LlmEntityExtractor, LlmExtractorOptions, LlmOntology};
pub use factory::{from_provider, resolve_route, ProviderKind, ProviderOptions, Resolved};
pub use instructor::InstructorProvider;
pub use litellm::GatewayChat;
pub use llm::OpenAiChat;
pub use openai_legacy::LegacyOpenAiEmbedder;
pub use provider_http::RetryPolicy;
pub use structured::{schema_aligned_extract, tolerant_json_parse};

#[cfg(feature = "bedrock")]
pub use bedrock::{BedrockChat, BedrockEmbedder, SdkBedrockRuntime};
#[cfg(feature = "local-bert")]
pub use local_bert::LocalBertEmbedder;
#[cfg(feature = "vertex")]
pub use vertex::{AdcTokenSource, VertexChat, VertexEmbedder};
