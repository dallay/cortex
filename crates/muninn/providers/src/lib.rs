//! Provider adapters behind Muninn ports: embedders, LLM chat and the LLM
//! entity extractor.

pub mod anthropic;
pub mod defaults;
pub mod embeddings;
pub mod enrichment;
pub mod extraction;
pub mod gliner;
pub mod llm;
pub mod ollama;
mod sidecar;
pub mod spacy;
pub mod structured;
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
pub use extraction::LlmEntityExtractor;
pub use llm::OpenAiChat;
