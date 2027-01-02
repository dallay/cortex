//! Amazon Bedrock adapters (upstream `llm/adapters/bedrock.py`,
//! `embeddings/bedrock.py`), behind the `bedrock` feature.
//!
//! Chat goes through the Converse API and embeddings through InvokeModel.
//! Both adapters talk to a [`BedrockRuntime`] seam; [`SdkBedrockRuntime`] is
//! the production implementation over the official AWS SDK, which signs
//! requests (SigV4), resolves credentials and applies its default retry
//! policy.
//!
//! Credentials come only from the AWS default chain (environment, shared
//! profile, web identity, container and instance roles). The region and the
//! profile name are configuration; there is deliberately no option that
//! accepts access keys (upstream's `aws_access_key_id` and
//! `aws_secret_access_key`, documented divergence D-5), so passing keys is a
//! compile error rather than a runtime check.
//!
//! Errors carry the AWS error code and HTTP status, never the service
//! message, a credential or the request (D-14).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_config::timeout::TimeoutConfig;
use aws_config::{BehaviorVersion, Region};
use aws_credential_types::provider::error::CredentialsError;
use aws_sdk_bedrockruntime::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_bedrockruntime::primitives::Blob;
use aws_sdk_bedrockruntime::types::{
    ContentBlock, ConversationRole, ConverseOutput as SdkConverseOutput, InferenceConfiguration,
    Message, SpecificToolChoice, SystemContentBlock, Tool, ToolChoice, ToolConfiguration,
    ToolInputSchema, ToolSpecification,
};
use aws_smithy_types::{Document, Number};
use muninn_core::error::ProviderErrorKind;
use muninn_core::llm::{
    ChatMessage, ChatRole, Completion, CompletionOptions, LlmProvider, StructuredExtractor,
    StructuredRequest, Usage,
};
use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_core::{MemoryError, MemoryResult};
use serde_json::{json, Map, Value};

use crate::defaults::{legacy_bedrock_dimensions, lookup_embedding_dimensions};
use crate::factory::ProviderOptions;
use crate::structured::schema_aligned_extract;

const PROVIDER: &str = "Bedrock";
const PREFIX: &str = "bedrock/";
const DEFAULT_MAX_TOKENS: u32 = 4096;
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// Texts per InvokeModel chunk (upstream `DEFAULT_BATCH_SIZE`, also the cap).
pub const MAX_BATCH_SIZE: usize = 25;
const TOOL_NAME: &str = "submit_extraction";

fn bare_model(model: &str) -> &str {
    model.strip_prefix(PREFIX).unwrap_or(model)
}

// ---------------------------------------------------------------------------
// Runtime seam
// ---------------------------------------------------------------------------

/// Role of a Converse message (Bedrock has no `system` or `tool` role).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConverseRole {
    User,
    Assistant,
}

/// One Converse message with a single text block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConverseMessage {
    pub role: ConverseRole,
    pub text: String,
}

/// Converse `inferenceConfig`.
#[derive(Debug, Clone, PartialEq)]
pub struct InferenceConfig {
    pub temperature: f64,
    pub max_tokens: u32,
    /// `None` sends no `stopSequences`.
    pub stop_sequences: Option<Vec<String>>,
}

/// A tool the model is forced to call (`toolConfig` with `toolChoice`).
#[derive(Debug, Clone, PartialEq)]
pub struct ForcedTool {
    pub name: String,
    pub description: String,
    /// JSON Schema sent as `inputSchema.json`.
    pub input_schema: Value,
}

/// One Converse request.
#[derive(Debug, Clone, PartialEq)]
pub struct ConverseCall {
    /// The bare model id (`modelId`).
    pub model_id: String,
    /// `system` text blocks in order; empty sends no `system`.
    pub system: Vec<String>,
    pub messages: Vec<ConverseMessage>,
    pub inference: InferenceConfig,
    pub tool: Option<ForcedTool>,
}

/// A content block of the Converse reply.
#[derive(Debug, Clone, PartialEq)]
pub enum ReplyBlock {
    Text(String),
    ToolUse {
        name: String,
        input: Value,
    },
    /// A block kind the adapters do not read (images, reasoning…).
    Other,
}

/// Token counts of a Converse reply.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenCounts {
    pub input: u64,
    pub output: u64,
    pub total: u64,
}

/// The parts of a Converse reply the adapters use.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConverseReply {
    pub content: Vec<ReplyBlock>,
    pub usage: Option<TokenCounts>,
    pub stop_reason: Option<String>,
}

/// One InvokeModel request with a JSON body (content type and accept are
/// `application/json`).
#[derive(Clone, PartialEq, Eq)]
pub struct InvokeCall {
    /// The bare model id (`modelId`).
    pub model_id: String,
    pub body: Vec<u8>,
}

impl fmt::Debug for InvokeCall {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The body holds user text.
        formatter
            .debug_struct("InvokeCall")
            .field("model_id", &self.model_id)
            .field("body_len", &self.body.len())
            .finish()
    }
}

/// A Bedrock call failure, reduced to what the error tables need. It never
/// carries the service message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BedrockCallError {
    /// The AWS credential chain could not provide credentials.
    Auth,
    /// Read or connect timeout.
    Timeout,
    /// The endpoint could not be reached.
    Connect,
    /// The service answered with an error.
    Service {
        code: Option<String>,
        status: Option<u16>,
    },
    /// Any other failure (request construction, unparseable response…).
    Other,
}

impl BedrockCallError {
    fn describe(&self) -> String {
        match self {
            Self::Auth => format!("{PROVIDER} credentials could not be resolved"),
            Self::Timeout => format!("{PROVIDER} request timed out"),
            Self::Connect => format!("{PROVIDER} connection failed"),
            Self::Service { code, status } => {
                let code = code.as_deref().unwrap_or("an unknown error");
                match status {
                    Some(status) => format!("{PROVIDER} returned {code} (HTTP {status})"),
                    None => format!("{PROVIDER} returned {code}"),
                }
            }
            Self::Other => format!("{PROVIDER} request failed"),
        }
    }

    /// The typed error of the chat adapter (`_translate_bedrock_exception`).
    fn into_chat_error(self) -> MemoryError {
        let message = self.describe();
        let kind = match &self {
            Self::Auth => Some(ProviderErrorKind::Auth),
            Self::Timeout => Some(ProviderErrorKind::Timeout),
            Self::Connect => Some(ProviderErrorKind::Service),
            Self::Service { code, .. } => code.as_deref().and_then(kind_for_code),
            Self::Other => None,
        };
        match kind {
            Some(kind) => MemoryError::provider_failure(kind, message),
            None => MemoryError::provider(message),
        }
    }

    /// Embedding failures stay unclassified (upstream `EmbeddingError`).
    fn into_embedding_error(self) -> MemoryError {
        MemoryError::provider(format!("Failed to generate embedding: {}", self.describe()))
    }
}

fn kind_for_code(code: &str) -> Option<ProviderErrorKind> {
    match code {
        "UnrecognizedClientException" | "InvalidSignatureException" | "AccessDeniedException" => {
            Some(ProviderErrorKind::Auth)
        }
        "ThrottlingException" | "TooManyRequestsException" => {
            Some(ProviderErrorKind::RateLimit { retry_after: None })
        }
        "ValidationException" => Some(ProviderErrorKind::InvalidRequest),
        "InternalServerException" | "ServiceUnavailableException" | "ModelTimeoutException" => {
            Some(ProviderErrorKind::Service)
        }
        _ => None,
    }
}

/// The Bedrock runtime operations the adapters use.
#[async_trait]
pub trait BedrockRuntime: Send + Sync {
    async fn converse(&self, call: ConverseCall) -> Result<ConverseReply, BedrockCallError>;

    /// Returns the raw response body.
    async fn invoke_model(&self, call: InvokeCall) -> Result<Vec<u8>, BedrockCallError>;
}

/// [`BedrockRuntime`] over the official AWS SDK client.
#[derive(Clone)]
pub struct SdkBedrockRuntime {
    client: aws_sdk_bedrockruntime::Client,
}

impl fmt::Debug for SdkBedrockRuntime {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SdkBedrockRuntime")
            .finish_non_exhaustive()
    }
}

impl SdkBedrockRuntime {
    /// Load the AWS configuration from the default chain, with an optional
    /// region and shared-config profile, a 60-second read timeout and the
    /// SDK's default retry policy. Credentials are resolved lazily, at the
    /// first request.
    pub async fn load(region: Option<&str>, profile: Option<&str>) -> Self {
        let mut loader = aws_config::defaults(BehaviorVersion::latest())
            .timeout_config(TimeoutConfig::builder().read_timeout(READ_TIMEOUT).build());
        if let Some(region) = region {
            loader = loader.region(Region::new(region.to_owned()));
        }
        if let Some(profile) = profile {
            loader = loader.profile_name(profile);
        }
        Self::from_client(aws_sdk_bedrockruntime::Client::new(&loader.load().await))
    }

    /// Wrap a client built by the caller (custom endpoint, test transport).
    pub fn from_client(client: aws_sdk_bedrockruntime::Client) -> Self {
        Self { client }
    }
}

fn sdk_error<E: ProvideErrorMetadata + std::error::Error + 'static>(
    error: &SdkError<E>,
) -> BedrockCallError {
    match error {
        _ if contains_credentials_error(error) => BedrockCallError::Auth,
        SdkError::TimeoutError(_) => BedrockCallError::Timeout,
        SdkError::DispatchFailure(failure) if failure.is_timeout() => BedrockCallError::Timeout,
        SdkError::DispatchFailure(failure) if failure.is_io() || failure.is_other() => {
            BedrockCallError::Connect
        }
        SdkError::ServiceError(service) => BedrockCallError::Service {
            code: service.err().code().map(str::to_owned),
            status: Some(service.raw().status().as_u16()),
        },
        _ => BedrockCallError::Other,
    }
}

fn contains_credentials_error(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(error) = source {
        if error.is::<CredentialsError>() {
            return true;
        }
        source = error.source();
    }
    false
}

fn build_error<T, E>(result: Result<T, E>) -> Result<T, BedrockCallError> {
    result.map_err(|_| BedrockCallError::Other)
}

#[async_trait]
impl BedrockRuntime for SdkBedrockRuntime {
    async fn converse(&self, call: ConverseCall) -> Result<ConverseReply, BedrockCallError> {
        let messages = call
            .messages
            .into_iter()
            .map(|message| {
                let role = match message.role {
                    ConverseRole::User => ConversationRole::User,
                    ConverseRole::Assistant => ConversationRole::Assistant,
                };
                build_error(
                    Message::builder()
                        .role(role)
                        .content(ContentBlock::Text(message.text))
                        .build(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let system = (!call.system.is_empty()).then(|| {
            call.system
                .into_iter()
                .map(SystemContentBlock::Text)
                .collect::<Vec<_>>()
        });
        let inference = InferenceConfiguration::builder()
            .temperature(call.inference.temperature as f32)
            .max_tokens(i32::try_from(call.inference.max_tokens).unwrap_or(i32::MAX))
            .set_stop_sequences(call.inference.stop_sequences)
            .build();
        let tool_config = match call.tool {
            Some(tool) => {
                let spec = build_error(
                    ToolSpecification::builder()
                        .name(tool.name.clone())
                        .description(tool.description)
                        .input_schema(ToolInputSchema::Json(to_document(&tool.input_schema)))
                        .build(),
                )?;
                let choice = build_error(SpecificToolChoice::builder().name(tool.name).build())?;
                Some(build_error(
                    ToolConfiguration::builder()
                        .tools(Tool::ToolSpec(spec))
                        .tool_choice(ToolChoice::Tool(choice))
                        .build(),
                )?)
            }
            None => None,
        };
        let output = self
            .client
            .converse()
            .model_id(call.model_id)
            .set_system(system)
            .set_messages(Some(messages))
            .inference_config(inference)
            .set_tool_config(tool_config)
            .send()
            .await
            .map_err(|error| sdk_error(&error))?;
        let content = match output.output {
            Some(SdkConverseOutput::Message(message)) => message
                .content
                .into_iter()
                .map(|block| match block {
                    ContentBlock::Text(text) => ReplyBlock::Text(text),
                    ContentBlock::ToolUse(tool_use) => ReplyBlock::ToolUse {
                        name: tool_use.name,
                        input: from_document(&tool_use.input),
                    },
                    _ => ReplyBlock::Other,
                })
                .collect(),
            _ => Vec::new(),
        };
        let usage = output.usage.map(|usage| TokenCounts {
            input: u64::try_from(usage.input_tokens).unwrap_or(0),
            output: u64::try_from(usage.output_tokens).unwrap_or(0),
            total: u64::try_from(usage.total_tokens).unwrap_or(0),
        });
        Ok(ConverseReply {
            content,
            usage,
            stop_reason: Some(output.stop_reason.as_str().to_owned()),
        })
    }

    async fn invoke_model(&self, call: InvokeCall) -> Result<Vec<u8>, BedrockCallError> {
        let output = self
            .client
            .invoke_model()
            .model_id(call.model_id)
            .content_type("application/json")
            .accept("application/json")
            .body(Blob::new(call.body))
            .send()
            .await
            .map_err(|error| sdk_error(&error))?;
        Ok(output.body.into_inner())
    }
}

fn to_document(value: &Value) -> Document {
    match value {
        Value::Null => Document::Null,
        Value::Bool(value) => Document::Bool(*value),
        Value::Number(number) => Document::Number(if let Some(value) = number.as_u64() {
            Number::PosInt(value)
        } else if let Some(value) = number.as_i64() {
            Number::NegInt(value)
        } else {
            Number::Float(number.as_f64().unwrap_or_default())
        }),
        Value::String(value) => Document::String(value.clone()),
        Value::Array(items) => Document::Array(items.iter().map(to_document).collect()),
        Value::Object(map) => Document::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), to_document(value)))
                .collect::<HashMap<_, _>>(),
        ),
    }
}

fn from_document(document: &Document) -> Value {
    match document {
        Document::Null => Value::Null,
        Document::Bool(value) => Value::Bool(*value),
        Document::Number(Number::PosInt(value)) => Value::from(*value),
        Document::Number(Number::NegInt(value)) => Value::from(*value),
        Document::Number(Number::Float(value)) => {
            serde_json::Number::from_f64(*value).map_or(Value::Null, Value::Number)
        }
        Document::String(value) => Value::String(value.clone()),
        Document::Array(items) => Value::Array(items.iter().map(from_document).collect()),
        Document::Object(map) => Value::Object(
            map.iter()
                .map(|(key, value)| (key.clone(), from_document(value)))
                .collect::<Map<_, _>>(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Chat
// ---------------------------------------------------------------------------

/// Bedrock chat through Converse (`BedrockProvider`).
///
/// `model()` is `bedrock/<bare>`; the bare id is sent as `modelId` and
/// reported as the completion's model. The per-call timeout is ignored (the
/// client's 60-second read timeout applies), and usage is not recorded in a
/// ledger, as upstream.
#[derive(Clone)]
pub struct BedrockChat {
    runtime: Arc<dyn BedrockRuntime>,
    model: String,
    bare: String,
    return_raw: bool,
    default_max_tokens: u32,
}

impl fmt::Debug for BedrockChat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BedrockChat")
            .field("model", &self.model)
            .field("return_raw", &self.return_raw)
            .field("default_max_tokens", &self.default_max_tokens)
            .finish_non_exhaustive()
    }
}

impl BedrockChat {
    /// A chat adapter for `model` (with or without the `bedrock/` prefix).
    pub fn new(runtime: Arc<dyn BedrockRuntime>, model: &str) -> Self {
        let bare = bare_model(model).to_owned();
        Self {
            runtime,
            model: format!("{PREFIX}{bare}"),
            bare,
            return_raw: false,
            default_max_tokens: DEFAULT_MAX_TOKENS,
        }
    }

    /// The factory's construction: `return_raw` and `default_max_tokens`
    /// come from `options`; every other option is ignored.
    pub fn from_options(
        runtime: Arc<dyn BedrockRuntime>,
        model: &str,
        options: &ProviderOptions,
    ) -> Self {
        let chat = Self::new(runtime, model).with_return_raw(options.return_raw);
        match options.default_max_tokens {
            Some(max_tokens) => chat.with_default_max_tokens(max_tokens),
            None => chat,
        }
    }

    /// Keep the reply, rendered as Converse JSON, in `Completion.raw`.
    #[must_use]
    pub fn with_return_raw(mut self, return_raw: bool) -> Self {
        self.return_raw = return_raw;
        self
    }

    /// `maxTokens` when a call sets none, and for structured output
    /// (default 4096).
    #[must_use]
    pub fn with_default_max_tokens(mut self, max_tokens: u32) -> Self {
        self.default_max_tokens = max_tokens;
        self
    }

    fn call(
        &self,
        messages: &[ChatMessage],
        inference: InferenceConfig,
        tool: Option<ForcedTool>,
    ) -> ConverseCall {
        let mut system = Vec::new();
        let mut converse = Vec::with_capacity(messages.len());
        for message in messages {
            let role = match message.role {
                ChatRole::System => {
                    system.push(message.content.clone());
                    continue;
                }
                ChatRole::Assistant => ConverseRole::Assistant,
                ChatRole::User | ChatRole::Tool => ConverseRole::User,
            };
            converse.push(ConverseMessage {
                role,
                text: message.content.clone(),
            });
        }
        ConverseCall {
            model_id: self.bare.clone(),
            system,
            messages: converse,
            inference,
            tool,
        }
    }

    fn is_anthropic(&self) -> bool {
        self.bare.starts_with("anthropic.") || self.bare.starts_with("us.anthropic.")
    }
}

fn raw_reply(reply: &ConverseReply) -> Value {
    let content: Vec<Value> = reply
        .content
        .iter()
        .filter_map(|block| match block {
            ReplyBlock::Text(text) => Some(json!({ "text": text })),
            ReplyBlock::ToolUse { name, input } => {
                Some(json!({ "toolUse": { "name": name, "input": input } }))
            }
            ReplyBlock::Other => None,
        })
        .collect();
    let mut raw = json!({
        "output": { "message": { "role": "assistant", "content": content } },
    });
    if let Some(stop_reason) = &reply.stop_reason {
        raw["stopReason"] = json!(stop_reason);
    }
    if let Some(usage) = reply.usage {
        raw["usage"] = json!({
            "inputTokens": usage.input,
            "outputTokens": usage.output,
            "totalTokens": usage.total,
        });
    }
    raw
}

#[async_trait]
impl LlmProvider for BedrockChat {
    fn model(&self) -> &str {
        &self.model
    }

    async fn chat(
        &self,
        messages: &[ChatMessage],
        options: &CompletionOptions,
    ) -> MemoryResult<Completion> {
        let inference = InferenceConfig {
            temperature: options.temperature,
            max_tokens: options.max_tokens.unwrap_or(self.default_max_tokens),
            stop_sequences: (!options.stop.is_empty()).then(|| options.stop.clone()),
        };
        let reply = self
            .runtime
            .converse(self.call(messages, inference, None))
            .await
            .map_err(BedrockCallError::into_chat_error)?;
        let content: String = reply
            .content
            .iter()
            .filter_map(|block| match block {
                ReplyBlock::Text(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let counts = reply.usage.unwrap_or_default();
        Ok(Completion {
            content,
            model: self.bare.clone(),
            usage: Some(Usage {
                prompt_tokens: counts.input,
                completion_tokens: counts.output,
                total_tokens: counts.total,
                ..Usage::default()
            }),
            finish_reason: reply.stop_reason.clone(),
            raw: self.return_raw.then(|| raw_reply(&reply)),
        })
    }

    fn as_structured(&self) -> Option<&dyn StructuredExtractor> {
        Some(self)
    }
}

#[async_trait]
impl StructuredExtractor for BedrockChat {
    /// Forced `submit_extraction` tool use for `anthropic.` and
    /// `us.anthropic.` ids; every other id (including the `eu.`, `apac.` and
    /// `global.` profiles, an upstream hazard kept on purpose) and every
    /// invalid or missing tool call use schema-aligned extraction.
    async fn complete_structured_value(
        &self,
        messages: &[ChatMessage],
        request: &StructuredRequest<'_>,
    ) -> MemoryResult<Value> {
        if self.is_anthropic() {
            let tool = ForcedTool {
                name: TOOL_NAME.to_owned(),
                description: format!(
                    "Submit a structured extraction matching the {} schema.",
                    request.schema.name
                ),
                input_schema: request.schema.schema.clone(),
            };
            let inference = InferenceConfig {
                temperature: request.temperature,
                max_tokens: self.default_max_tokens,
                stop_sequences: None,
            };
            let reply = self
                .runtime
                .converse(self.call(messages, inference, Some(tool)))
                .await
                .map_err(BedrockCallError::into_chat_error)?;
            let tool_input = reply.content.into_iter().find_map(|block| match block {
                ReplyBlock::ToolUse { input, .. } => Some(input),
                _ => None,
            });
            if let Some(input) = tool_input {
                if (request.validate)(&input).is_ok() {
                    return Ok(input);
                }
                // The validation text can quote model output (D-15).
                tracing::debug!(
                    schema = request.schema.name.as_str(),
                    "Bedrock tool-use response failed validation; falling back to SAP"
                );
            }
        }
        schema_aligned_extract(self, messages, request).await
    }
}

// ---------------------------------------------------------------------------
// Embeddings
// ---------------------------------------------------------------------------

/// Bedrock embeddings through InvokeModel (`BedrockEmbeddingProvider` and the
/// legacy `BedrockEmbedder`).
///
/// One request per text; texts of a chunk (at most 25) run concurrently,
/// chunks run in order and vectors keep input order. No dimension parameter
/// is sent and text is not truncated. Every returned vector must have the
/// declared length (Muninn integrity rule, D-4).
#[derive(Clone)]
pub struct BedrockEmbedder {
    runtime: Arc<dyn BedrockRuntime>,
    model: String,
    bare: String,
    dimensions: usize,
    batch_size: usize,
    normalize: bool,
    identity: Option<EmbeddingIdentity>,
}

impl fmt::Debug for BedrockEmbedder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BedrockEmbedder")
            .field("model", &self.model)
            .field("dimensions", &self.dimensions)
            .field("batch_size", &self.batch_size)
            .field("normalize", &self.normalize)
            .finish_non_exhaustive()
    }
}

impl BedrockEmbedder {
    /// An embedder of `dimensions` for `model` (with or without `bedrock/`),
    /// batch size 25 and Titan normalization on.
    pub fn new(runtime: Arc<dyn BedrockRuntime>, model: &str, dimensions: usize) -> Self {
        let bare = bare_model(model).to_owned();
        Self {
            runtime,
            model: format!("{PREFIX}{bare}"),
            bare,
            dimensions,
            batch_size: MAX_BATCH_SIZE,
            normalize: true,
            identity: None,
        }
    }

    /// The factory path: dimensions from `options.dimensions`, else the
    /// defaults table; `options.batch_size` is capped at 25.
    ///
    /// # Errors
    ///
    /// `InvalidInput` with upstream's message when neither gives dimensions.
    pub fn from_options(
        runtime: Arc<dyn BedrockRuntime>,
        model: &str,
        options: &ProviderOptions,
    ) -> MemoryResult<Self> {
        let dimensions = factory_dimensions(model, options)?;
        let embedder = Self::new(runtime, model, dimensions);
        Ok(match options.batch_size {
            Some(batch_size) => embedder.with_batch_size(batch_size),
            None => embedder,
        })
    }

    /// The legacy settings path: dimensions from the legacy table, 1024 for
    /// an unknown model.
    pub fn legacy(runtime: Arc<dyn BedrockRuntime>, model: &str) -> Self {
        let dimensions = legacy_bedrock_dimensions(bare_model(model));
        Self::new(runtime, model, dimensions)
    }

    /// Texts per concurrent chunk, between 1 and 25.
    #[must_use]
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.batch_size = batch_size.clamp(1, MAX_BATCH_SIZE);
        self
    }

    /// Titan's `normalize` flag (default true; other models ignore it).
    #[must_use]
    pub fn with_normalize(mut self, normalize: bool) -> Self {
        self.normalize = normalize;
        self
    }

    /// The persistent identity of the vector space.
    ///
    /// # Errors
    ///
    /// `InvalidInput` when the identity's dimensions differ.
    pub fn with_identity(mut self, identity: EmbeddingIdentity) -> MemoryResult<Self> {
        if identity.dimensions() != self.dimensions {
            return Err(MemoryError::invalid(
                "embedding identity dimensions mismatch",
            ));
        }
        self.identity = Some(identity);
        Ok(self)
    }

    pub const fn batch_size(&self) -> usize {
        self.batch_size
    }

    fn request_body(&self, text: &str) -> Vec<u8> {
        let body = if self.bare.starts_with("amazon.titan") {
            if self.normalize {
                json!({ "inputText": text, "normalize": true })
            } else {
                json!({ "inputText": text })
            }
        } else if self.bare.starts_with("cohere") {
            json!({ "texts": [text], "input_type": "search_document" })
        } else {
            json!({ "inputText": text })
        };
        body.to_string().into_bytes()
    }

    fn parse_vector(&self, body: &[u8]) -> MemoryResult<Vec<f64>> {
        let invalid = || {
            MemoryError::provider(format!(
                "Failed to generate embedding: {PROVIDER} returned an invalid response"
            ))
        };
        let Value::Object(object) = serde_json::from_slice::<Value>(body).map_err(|_| invalid())?
        else {
            return Err(invalid());
        };
        let titan = self.bare.starts_with("amazon.titan");
        let cohere = !titan && self.bare.starts_with("cohere");
        let candidate = if titan {
            object.get("embedding")
        } else if cohere {
            object.get("embeddings").and_then(|list| list.get(0))
        } else {
            object
                .get("embedding")
                .or_else(|| object.get("embeddings").and_then(|list| list.get(0)))
        };
        let Some(candidate) = candidate else {
            let keys: Vec<&str> = object.keys().map(String::as_str).collect();
            return Err(MemoryError::provider(format!(
                "Unknown response format: keys [{}]",
                keys.join(", ")
            )));
        };
        let vector: Vec<f64> = serde_json::from_value(candidate.clone()).map_err(|_| invalid())?;
        if vector.len() != self.dimensions {
            return Err(MemoryError::DimensionMismatch(format!(
                "model '{}' returned {} dimensions, configured {}",
                self.model,
                vector.len(),
                self.dimensions
            )));
        }
        Ok(vector)
    }
}

fn factory_dimensions(model: &str, options: &ProviderOptions) -> MemoryResult<usize> {
    let canonical = format!("{PREFIX}{}", bare_model(model));
    options
        .dimensions
        .or_else(|| lookup_embedding_dimensions(&canonical))
        .ok_or_else(|| {
            MemoryError::invalid(format!(
                "Could not determine dimensions for Bedrock model '{canonical}'. Pass \
                 dimensions=N explicitly or use a model in the defaults table."
            ))
        })
}

#[async_trait]
impl Embedder for BedrockEmbedder {
    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        self.identity
            .clone()
            .ok_or_else(|| MemoryError::invalid("remote embedding identity is required"))
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        let body = self
            .runtime
            .invoke_model(InvokeCall {
                model_id: self.bare.clone(),
                body: self.request_body(text),
            })
            .await
            .map_err(BedrockCallError::into_embedding_error)?;
        self.parse_vector(&body)
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        let mut vectors = Vec::with_capacity(texts.len());
        for chunk in texts.chunks(self.batch_size) {
            let chunk_vectors =
                futures::future::try_join_all(chunk.iter().map(|text| self.embed(text))).await?;
            vectors.extend(chunk_vectors);
        }
        Ok(vectors)
    }
}

// ---------------------------------------------------------------------------
// Factory
// ---------------------------------------------------------------------------

async fn sdk_runtime(options: &ProviderOptions) -> Arc<dyn BedrockRuntime> {
    Arc::new(
        SdkBedrockRuntime::load(
            options.aws_region.as_deref(),
            options.aws_profile.as_deref(),
        )
        .await,
    )
}

/// Factory constructor for the `bedrock/` LLM route.
pub(crate) async fn chat_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn LlmProvider>> {
    let runtime = sdk_runtime(options).await;
    Ok(Arc::new(BedrockChat::from_options(runtime, model, options)))
}

/// Factory constructor for the `bedrock/` embedding route. The dimension
/// check runs before the AWS configuration is loaded.
pub(crate) async fn embedder_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    factory_dimensions(model, options)?;
    let runtime = sdk_runtime(options).await;
    Ok(Arc::new(BedrockEmbedder::from_options(
        runtime, model, options,
    )?))
}
