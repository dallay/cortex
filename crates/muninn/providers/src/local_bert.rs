//! Generic local BERT sentence-transformers bundles (upstream
//! `llm/adapters/sentence_transformers.py` and
//! `embeddings/sentence_transformers.py`), behind the `local-bert` feature.
//!
//! Models load only from verified local bundles, on CPU; Muninn never
//! downloads them (documented divergence D-10). A bundle is a directory
//! holding a sentence-transformers export and a manifest,
//! [`MANIFEST_FILE`]:
//!
//! ```json
//! {"model_id": "BAAI/bge-small-en-v1.5", "revision": "<commit>",
//!  "files": [{"path": "config.json", "size": 743, "sha256": "<hex>"}, …]}
//! ```
//!
//! The configured bundle id is the SHA-256 of the manifest bytes. Every
//! listed file is opened without following symbolic links, read under a size
//! cap while hashing and checked against the manifest before anything is
//! parsed; the parsers then see only those verified bytes (no re-open).
//! The pinned MiniLM path (`minilm.rs`, `minilm-cpu`) is separate and
//! unchanged.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use candle_core::{DType, Device, Tensor};
use candle_transformers::models::bert::{BertModel, Config as BertConfig};
use muninn_core::ports::{Embedder, EmbeddingIdentity};
use muninn_core::{MemoryError, MemoryResult};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;

use crate::factory::ProviderOptions;

/// The manifest file at the root of every bundle.
pub const MANIFEST_FILE: &str = "muninn-bundle.json";
/// Upstream's legacy default model (`SentenceTransformerEmbedder`).
pub const LEGACY_DEFAULT_MODEL: &str = "all-MiniLM-L6-v2";
/// Size limit of `model.safetensors`.
pub const MAX_WEIGHTS_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Size limit of `tokenizer.json`.
pub const MAX_TOKENIZER_BYTES: u64 = 32 * 1024 * 1024;
/// Size limit of every other listed file.
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
/// Texts per forward pass (sentence-transformers' default batch size).
pub const CHUNK_SIZE: usize = 32;
/// Bytes per input text accepted for tokenization.
pub const MAX_INPUT_BYTES: usize = 1024 * 1024;

const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
const MAX_MANIFEST_FILES: usize = 64;
const MAX_PATH_BYTES: usize = 255;
const WEIGHTS: &str = "model.safetensors";
const CONFIG: &str = "config.json";
const TOKENIZER: &str = "tokenizer.json";
const MODULES: &str = "modules.json";
const SENTENCE_CONFIG: &str = "sentence_bert_config.json";
const FORBIDDEN_WEIGHT_EXTENSIONS: [&str; 10] = [
    "bin",
    "pt",
    "pth",
    "ckpt",
    "pkl",
    "pickle",
    "h5",
    "msgpack",
    "onnx",
    "safetensors",
];
const MODULE_PREFIX: &str = "sentence_transformers.models.";

/// Sentence pooling read from `1_Pooling/config.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pooling {
    /// Attention-masked mean of the token states.
    Mean,
    /// The first (`[CLS]`) token state.
    Cls,
}

impl Pooling {
    const fn name(self) -> &'static str {
        match self {
            Self::Mean => "mean",
            Self::Cls => "cls",
        }
    }
}

/// Where a bundle is and what it must contain.
#[derive(Debug, Clone)]
pub struct BundleConfig {
    /// The configured model id; the manifest's `model_id` must match.
    pub model: String,
    /// The bundle directory (it holds [`MANIFEST_FILE`]).
    pub bundle_path: PathBuf,
    /// SHA-256 (hex) of the manifest bytes.
    pub bundle_id: String,
    /// `cpu` or `None`; any other device is rejected.
    pub device: Option<String>,
}

/// A sentence embedder over a verified local BERT bundle.
pub struct LocalBertEmbedder {
    encoder: Arc<Encoder>,
    capacity: Arc<tokio::sync::Semaphore>,
    identity: EmbeddingIdentity,
    model: String,
    dimensions: usize,
}

impl fmt::Debug for LocalBertEmbedder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("LocalBertEmbedder")
            .field("model", &self.model)
            .field("dimensions", &self.dimensions)
            .field("identity", &self.identity.key())
            .field("pooling", &self.encoder.pooling)
            .field("normalize", &self.encoder.normalize)
            .field("max_seq_length", &self.encoder.max_seq_length)
            .finish_non_exhaustive()
    }
}

fn bundle_error(message: impl fmt::Display) -> MemoryError {
    MemoryError::provider(format!("local BERT bundle: {message}"))
}

/// Upstream's `ValueError` for a model outside the table.
fn unknown_dimensions(model: &str) -> MemoryError {
    MemoryError::invalid(format!(
        "Unknown sentence-transformers model dimensions for '{model}'. Pass \
         dimensions=<positive-int> explicitly."
    ))
}

fn check_device(device: Option<&str>) -> MemoryResult<()> {
    match device {
        None => Ok(()),
        Some(device) if device.eq_ignore_ascii_case("cpu") => Ok(()),
        Some(_) => Err(MemoryError::invalid(
            "local BERT bundles run on the cpu device only",
        )),
    }
}

fn missing_bundle(model: &str, path: &Path) -> MemoryError {
    bundle_error(format!(
        "no bundle for model '{model}' at '{}'; Muninn never downloads models, build a local \
         bundle and point bundle_path at it",
        path.display()
    ))
}

/// Declared dimensions on the legacy settings path before a model is
/// loaded: the legacy table, else 384.
pub fn legacy_declared_dimensions(model: Option<&str>) -> usize {
    crate::defaults::legacy_sentence_transformers_dimensions(model.unwrap_or(LEGACY_DEFAULT_MODEL))
}

impl LocalBertEmbedder {
    /// Verify and load a bundle. With `declared` dimensions the bundle's
    /// hidden size must equal them; without, the hidden size is used.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a device other than CPU; a provider error for a
    /// missing, tampered, unsafe or unsupported bundle; `DimensionMismatch`
    /// when the declared dimensions differ from the hidden size.
    pub fn load(config: &BundleConfig, declared: Option<usize>) -> MemoryResult<Self> {
        check_device(config.device.as_deref())?;
        if declared == Some(0) {
            return Err(unknown_dimensions(&config.model));
        }
        let mut verified = VerifiedBundle::open(config)?;
        let encoder = Encoder::load(&mut verified)?;
        let dimensions = encoder.hidden_size;
        if let Some(declared) = declared {
            if declared != dimensions {
                return Err(MemoryError::DimensionMismatch(format!(
                    "model '{}' declares {declared} dimensions but its bundle has hidden size \
                     {dimensions}",
                    config.model
                )));
            }
        }
        let identity = EmbeddingIdentity::new(
            format!(
                "st-bundle:{}:{}:{}",
                verified.bundle_id,
                encoder.pooling.name(),
                encoder.normalize
            ),
            dimensions,
        )?;
        Ok(Self {
            encoder: Arc::new(encoder),
            capacity: Arc::new(tokio::sync::Semaphore::new(1)),
            identity,
            model: config.model.clone(),
            dimensions,
        })
    }

    /// Factory constructor (`SentenceTransformersProvider`): dimensions from
    /// the explicit value, else the defaults table, else upstream's error;
    /// the bundle from `bundle_path` and `bundle_id`.
    ///
    /// # Errors
    ///
    /// See [`LocalBertEmbedder::load`]; also `InvalidInput` for unknown
    /// dimensions, and a provider error without a bundle path or id.
    pub fn from_options(model: &str, options: &ProviderOptions) -> MemoryResult<Self> {
        check_device(options.device.as_deref())?;
        let declared = match options.dimensions {
            Some(dimensions) => dimensions,
            None => crate::defaults::lookup_embedding_dimensions(model)
                .ok_or_else(|| unknown_dimensions(model))?,
        };
        let bundle_path = options.bundle_path.as_ref().ok_or_else(|| {
            bundle_error(format!(
                "model '{model}' needs bundle_path; Muninn never downloads models"
            ))
        })?;
        let bundle_id = options.bundle_id.as_ref().ok_or_else(|| {
            bundle_error(format!(
                "model '{model}' needs bundle_id (the manifest SHA-256)"
            ))
        })?;
        Self::load(
            &BundleConfig {
                model: model.to_owned(),
                bundle_path: bundle_path.clone(),
                bundle_id: bundle_id.clone(),
                device: options.device.clone(),
            },
            Some(declared),
        )
    }

    /// Legacy settings path (`SentenceTransformerEmbedder`): `model`
    /// defaults to `all-MiniLM-L6-v2` and the dimensions are the loaded
    /// model's.
    ///
    /// # Errors
    ///
    /// See [`LocalBertEmbedder::load`].
    pub fn legacy(
        model: Option<&str>,
        bundle_path: &Path,
        bundle_id: &str,
        device: Option<&str>,
    ) -> MemoryResult<Self> {
        Self::load(
            &BundleConfig {
                model: model.unwrap_or(LEGACY_DEFAULT_MODEL).to_owned(),
                bundle_path: bundle_path.to_path_buf(),
                bundle_id: bundle_id.to_owned(),
                device: device.map(str::to_owned),
            },
            None,
        )
    }

    /// The bundle's pooling.
    pub fn pooling(&self) -> Pooling {
        self.encoder.pooling
    }

    /// Whether `modules.json` lists Normalize.
    pub fn normalizes(&self) -> bool {
        self.encoder.normalize
    }

    /// Tokens per input after truncation.
    pub fn max_seq_length(&self) -> usize {
        self.encoder.max_seq_length
    }
}

/// Factory constructor for the sentence-transformers embedding route.
pub(crate) fn embedder_from_options(
    model: &str,
    options: &ProviderOptions,
) -> MemoryResult<Arc<dyn Embedder>> {
    LocalBertEmbedder::from_options(model, options)
        .map(|embedder| Arc::new(embedder) as Arc<dyn Embedder>)
}

#[async_trait]
impl Embedder for LocalBertEmbedder {
    fn dimensions(&self) -> usize {
        self.dimensions
    }

    fn identity(&self) -> MemoryResult<EmbeddingIdentity> {
        Ok(self.identity.clone())
    }

    fn model(&self) -> &str {
        &self.model
    }

    async fn embed(&self, text: &str) -> MemoryResult<Vec<f64>> {
        self.embed_batch(&[text.to_owned()])
            .await?
            .pop()
            .ok_or_else(|| MemoryError::provider("local BERT output missing"))
    }

    async fn embed_batch(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        if texts.iter().any(|text| text.len() > MAX_INPUT_BYTES) {
            return Err(MemoryError::invalid(
                "local BERT input is above the 1 MiB limit",
            ));
        }
        // Acquire before spawning so queued calls do not fill the blocking pool.
        let capacity = Arc::clone(&self.capacity);
        let encoder = Arc::clone(&self.encoder);
        let texts = texts.to_vec();
        let dimensions = self.dimensions;
        run_inference(capacity, move || {
            let mut vectors = Vec::with_capacity(texts.len());
            for chunk in texts.chunks(CHUNK_SIZE) {
                vectors.extend(encoder.encode(chunk)?);
            }
            if vectors.len() != texts.len()
                || vectors.iter().any(|vector| {
                    vector.len() != dimensions || !vector.iter().all(|value| value.is_finite())
                })
            {
                return Err(MemoryError::provider("local BERT output invalid"));
            }
            Ok(vectors)
        })
        .await
    }
}

async fn run_inference<T, F>(capacity: Arc<tokio::sync::Semaphore>, work: F) -> MemoryResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> MemoryResult<T> + Send + 'static,
{
    let permit = capacity
        .acquire_owned()
        .await
        .map_err(|_| MemoryError::provider("local BERT worker unavailable"))?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|_| MemoryError::provider("local BERT worker interrupted"))?
}

// ---------------------------------------------------------------------------
// Verification
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    model_id: String,
    #[allow(dead_code, reason = "required by the manifest format, unused at load")]
    revision: String,
    files: Vec<ManifestFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestFile {
    path: String,
    size: u64,
    sha256: String,
}

/// The bytes of every manifest file, verified against the manifest.
struct VerifiedBundle {
    bundle_id: String,
    files: HashMap<String, Vec<u8>>,
}

impl VerifiedBundle {
    fn open(config: &BundleConfig) -> MemoryResult<Self> {
        let bundle_id = normalized_digest(&config.bundle_id)
            .ok_or_else(|| bundle_error("the bundle id is not a SHA-256 hex digest"))?;
        let root = fs::canonicalize(&config.bundle_path)
            .ok()
            .filter(|root| root.is_dir())
            .ok_or_else(|| missing_bundle(&config.model, &config.bundle_path))?;
        let manifest_path = root.join(MANIFEST_FILE);
        if fs::symlink_metadata(&manifest_path).is_err() {
            return Err(missing_bundle(&config.model, &config.bundle_path));
        }
        let (manifest_bytes, manifest_digest) =
            read_checked(&root, MANIFEST_FILE, None, MAX_MANIFEST_BYTES)?;
        if manifest_digest != bundle_id {
            return Err(bundle_error(
                "the manifest digest does not match the configured bundle id",
            ));
        }
        let manifest: Manifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|_| bundle_error(format!("{MANIFEST_FILE} is not a valid manifest")))?;
        if !model_matches(&config.model, &manifest.model_id) {
            return Err(bundle_error(format!(
                "the bundle is not for model '{}'",
                config.model
            )));
        }
        check_inventory(&manifest.files)?;
        let mut files = HashMap::with_capacity(manifest.files.len());
        for file in &manifest.files {
            let expected = normalized_digest(&file.sha256).ok_or_else(|| {
                bundle_error(format!(
                    "{} has an invalid digest in the manifest",
                    file.path
                ))
            })?;
            let (bytes, digest) =
                read_checked(&root, &file.path, Some(file.size), size_limit(&file.path))?;
            if digest != expected {
                return Err(bundle_error(format!(
                    "{} does not match its manifest digest",
                    file.path
                )));
            }
            files.insert(file.path.clone(), bytes);
        }
        Ok(Self { bundle_id, files })
    }

    fn take(&mut self, path: &str) -> MemoryResult<Vec<u8>> {
        self.files
            .remove(path)
            .ok_or_else(|| bundle_error(format!("the manifest does not list {path}")))
    }

    fn file(&self, path: &str) -> MemoryResult<&[u8]> {
        self.files
            .get(path)
            .map(Vec::as_slice)
            .ok_or_else(|| bundle_error(format!("the manifest does not list {path}")))
    }
}

/// A bare legacy name (`all-MiniLM-L6-v2`) also matches the
/// `sentence-transformers/` organization, as the hub resolves it.
fn model_matches(configured: &str, manifest: &str) -> bool {
    configured == manifest
        || (!configured.contains('/')
            && manifest.strip_prefix("sentence-transformers/") == Some(configured))
}

fn normalized_digest(value: &str) -> Option<String> {
    (value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| value.to_ascii_lowercase())
}

fn size_limit(path: &str) -> u64 {
    match path {
        WEIGHTS => MAX_WEIGHTS_BYTES,
        TOKENIZER => MAX_TOKENIZER_BYTES,
        _ => MAX_CONFIG_BYTES,
    }
}

/// A relative path of normal components separated by `/`.
fn valid_relative(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_PATH_BYTES
        && !path.contains(['\\', '\0', ':'])
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn check_inventory(files: &[ManifestFile]) -> MemoryResult<()> {
    if files.len() > MAX_MANIFEST_FILES {
        return Err(bundle_error("the manifest lists too many files"));
    }
    let mut seen = HashSet::new();
    for file in files {
        if !valid_relative(&file.path) {
            return Err(bundle_error("the manifest lists an invalid path"));
        }
        if !seen.insert(file.path.as_str()) {
            return Err(bundle_error(format!(
                "the manifest lists {} twice",
                file.path
            )));
        }
        let extension = Path::new(&file.path)
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .map(str::to_ascii_lowercase);
        if file.path != WEIGHTS
            && extension
                .as_deref()
                .is_some_and(|extension| FORBIDDEN_WEIGHT_EXTENSIONS.contains(&extension))
        {
            return Err(bundle_error(format!(
                "{} is not accepted; weights load only from {WEIGHTS}",
                file.path
            )));
        }
        if file.size > size_limit(&file.path) {
            return Err(bundle_error(format!(
                "{} is above its size limit",
                file.path
            )));
        }
    }
    for required in [CONFIG, WEIGHTS, TOKENIZER, MODULES, SENTENCE_CONFIG] {
        if !seen.contains(required) {
            return Err(bundle_error(format!(
                "the manifest does not list {required}"
            )));
        }
    }
    Ok(())
}

/// Walk `relative` under `root` without following symbolic links; the last
/// component must be a regular file.
fn checked_metadata(root: &Path, relative: &str) -> MemoryResult<(PathBuf, Metadata)> {
    let parts: Vec<&str> = relative.split('/').collect();
    let mut current = root.to_path_buf();
    for (index, part) in parts.iter().enumerate() {
        current.push(part);
        let metadata = fs::symlink_metadata(&current)
            .map_err(|_| bundle_error(format!("{relative} is missing")))?;
        let last = index + 1 == parts.len();
        if metadata.file_type().is_symlink()
            || (last && !metadata.is_file())
            || (!last && !metadata.is_dir())
        {
            return Err(bundle_error(format!("{relative} is not a regular file")));
        }
        if last {
            return Ok((current, metadata));
        }
    }
    Err(bundle_error("the manifest lists an invalid path"))
}

#[cfg(unix)]
fn same_file(before: &Metadata, after: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev() && before.ino() == after.ino()
}

#[cfg(not(unix))]
fn same_file(before: &Metadata, after: &Metadata) -> bool {
    before.len() == after.len()
}

/// Read one bundle file under `limit` while hashing it; with `expected`,
/// the size must match. Returns the bytes and their hex digest.
fn read_checked(
    root: &Path,
    relative: &str,
    expected: Option<u64>,
    limit: u64,
) -> MemoryResult<(Vec<u8>, String)> {
    let (path, metadata) = checked_metadata(root, relative)?;
    if metadata.len() > limit {
        return Err(bundle_error(format!("{relative} is above its size limit")));
    }
    if expected.is_some_and(|size| size != metadata.len()) {
        return Err(bundle_error(format!(
            "{relative} does not match its manifest size"
        )));
    }
    let file = File::open(&path).map_err(|_| bundle_error(format!("{relative} is unreadable")))?;
    let opened = file
        .metadata()
        .map_err(|_| bundle_error(format!("{relative} is unreadable")))?;
    // The checked path and the opened file must be the same object.
    if !opened.is_file() || !same_file(&metadata, &opened) {
        return Err(bundle_error(format!("{relative} is not a regular file")));
    }
    let capacity = usize::try_from(metadata.len()).unwrap_or(0);
    let mut bytes = Vec::with_capacity(capacity);
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| bundle_error(format!("{relative} is unreadable")))?;
    let length = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if length > limit {
        return Err(bundle_error(format!("{relative} is above its size limit")));
    }
    if expected.is_some_and(|size| size != length) {
        return Err(bundle_error(format!(
            "{relative} does not match its manifest size"
        )));
    }
    let digest = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((bytes, digest))
}

// ---------------------------------------------------------------------------
// Parsing the verified bytes
// ---------------------------------------------------------------------------

/// A short identifier from a bundle file, safe to echo in an error.
fn echo(value: &str) -> Option<&str> {
    (!value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'))
    .then_some(value)
}

fn parse_json(verified: &VerifiedBundle, path: &str) -> MemoryResult<Value> {
    serde_json::from_slice(verified.file(path)?)
        .map_err(|_| bundle_error(format!("{path} is not valid JSON")))
}

fn bert_config(verified: &VerifiedBundle) -> MemoryResult<BertConfig> {
    let value = parse_json(verified, CONFIG)?;
    let object = value
        .as_object()
        .ok_or_else(|| bundle_error(format!("{CONFIG} is not an object")))?;
    if object.contains_key("auto_map") {
        return Err(bundle_error(format!(
            "{CONFIG} declares auto_map (remote code); it is not supported"
        )));
    }
    match object.get("model_type").and_then(Value::as_str) {
        Some("bert") => {}
        Some(other) => {
            return Err(bundle_error(match echo(other) {
                Some(name) => format!("model type '{name}' is not supported; only bert loads"),
                None => "the model type is not supported; only bert loads".to_owned(),
            }))
        }
        None => return Err(bundle_error(format!("{CONFIG} has no model_type"))),
    }
    let config: BertConfig = serde_json::from_value(value)
        .map_err(|_| bundle_error(format!("{CONFIG} is not a supported BERT configuration")))?;
    if config.hidden_size == 0
        || config.num_attention_heads == 0
        || !config
            .hidden_size
            .is_multiple_of(config.num_attention_heads)
        || config.num_hidden_layers == 0
        || config.vocab_size == 0
        || config.type_vocab_size == 0
        || config.max_position_embeddings < 2
    {
        return Err(bundle_error(format!(
            "{CONFIG} is not a supported BERT configuration"
        )));
    }
    Ok(config)
}

/// `modules.json`: Transformer at the root, then Pooling, then an optional
/// Normalize. Returns the pooling directory and whether Normalize is
/// listed.
fn module_layout(verified: &VerifiedBundle) -> MemoryResult<(String, bool)> {
    let value = parse_json(verified, MODULES)?;
    let modules = value
        .as_array()
        .ok_or_else(|| bundle_error(format!("{MODULES} is not a list")))?;
    let mut kinds = Vec::with_capacity(modules.len());
    for module in modules {
        let kind = module.get("type").and_then(Value::as_str).unwrap_or("");
        let path = module.get("path").and_then(Value::as_str).unwrap_or("");
        let name = kind.strip_prefix(MODULE_PREFIX).unwrap_or("");
        if !matches!(name, "Transformer" | "Pooling" | "Normalize") {
            return Err(bundle_error(match echo(name) {
                Some(name) => format!("module '{name}' is not supported"),
                None => format!("{MODULES} lists an unsupported module"),
            }));
        }
        kinds.push((name, path));
    }
    match kinds.as_slice() {
        [("Transformer", ""), ("Pooling", pooling)] => Ok(((*pooling).to_owned(), false)),
        [("Transformer", ""), ("Pooling", pooling), ("Normalize", _)] => {
            Ok(((*pooling).to_owned(), true))
        }
        _ => Err(bundle_error(format!(
            "{MODULES} must list Transformer, Pooling and optionally Normalize, in that order"
        ))),
    }
}

fn pooling(verified: &VerifiedBundle, directory: &str, hidden: usize) -> MemoryResult<Pooling> {
    if !valid_relative(directory) {
        return Err(bundle_error(format!(
            "{MODULES} names an invalid pooling path"
        )));
    }
    let path = format!("{directory}/config.json");
    let value = parse_json(verified, &path)?;
    let object = value
        .as_object()
        .ok_or_else(|| bundle_error(format!("{path} is not an object")))?;
    let flag = |key: &str| object.get(key).and_then(Value::as_bool).unwrap_or(false);
    let others = object
        .iter()
        .filter(|(key, _)| {
            key.starts_with("pooling_mode_")
                && *key != "pooling_mode_cls_token"
                && *key != "pooling_mode_mean_tokens"
        })
        .any(|(_, value)| value.as_bool() != Some(false));
    let declared = object
        .get("word_embedding_dimension")
        .and_then(Value::as_u64);
    if declared.is_some_and(|declared| usize::try_from(declared).ok() != Some(hidden)) {
        return Err(bundle_error(format!(
            "{path} does not match the model's hidden size"
        )));
    }
    match (
        flag("pooling_mode_mean_tokens"),
        flag("pooling_mode_cls_token"),
        others,
    ) {
        (true, false, false) => Ok(Pooling::Mean),
        (false, true, false) => Ok(Pooling::Cls),
        _ => Err(bundle_error(
            "only mean or cls pooling is supported, and exactly one of them",
        )),
    }
}

#[derive(Deserialize)]
struct SentenceConfig {
    max_seq_length: usize,
    #[serde(default)]
    do_lower_case: bool,
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

struct Encoder {
    model: BertModel,
    tokenizer: Tokenizer,
    pooling: Pooling,
    normalize: bool,
    lowercase: bool,
    max_seq_length: usize,
    hidden_size: usize,
    vocab_size: usize,
    type_vocab_size: usize,
}

impl Encoder {
    fn load(verified: &mut VerifiedBundle) -> MemoryResult<Self> {
        let config = bert_config(verified)?;
        let (pooling_directory, normalize) = module_layout(verified)?;
        let pooling = pooling(verified, &pooling_directory, config.hidden_size)?;
        let sentence: SentenceConfig = serde_json::from_slice(verified.file(SENTENCE_CONFIG)?)
            .map_err(|_| bundle_error(format!("{SENTENCE_CONFIG} is not valid")))?;
        if !(2..=config.max_position_embeddings).contains(&sentence.max_seq_length) {
            return Err(bundle_error(format!(
                "{SENTENCE_CONFIG} max_seq_length is outside the model's positions"
            )));
        }
        let tokenizer = configure_tokenizer(
            Tokenizer::from_bytes(verified.file(TOKENIZER)?)
                .map_err(|_| bundle_error(format!("{TOKENIZER} is not a valid tokenizer")))?,
            sentence.max_seq_length,
            config.pad_token_id,
        )?;
        // Ownership of the verified bytes moves into Candle: no copy, no re-read.
        let weights = verified.take(WEIGHTS)?;
        let variables =
            candle_nn::VarBuilder::from_buffered_safetensors(weights, DType::F32, &Device::Cpu)
                .map_err(|_| bundle_error(format!("{WEIGHTS} is not valid safetensors")))?;
        let model = BertModel::load(variables, &config)
            .map_err(|_| bundle_error(format!("{WEIGHTS} does not match {CONFIG}")))?;
        Ok(Self {
            model,
            tokenizer,
            pooling,
            normalize,
            lowercase: sentence.do_lower_case,
            max_seq_length: sentence.max_seq_length,
            hidden_size: config.hidden_size,
            vocab_size: config.vocab_size,
            type_vocab_size: config.type_vocab_size,
        })
    }

    /// Embed at most [`CHUNK_SIZE`] texts in one forward pass.
    fn encode(&self, texts: &[String]) -> MemoryResult<Vec<Vec<f64>>> {
        let inputs: Vec<String> = if self.lowercase {
            texts.iter().map(|text| text.to_lowercase()).collect()
        } else {
            texts.to_vec()
        };
        let encodings = self
            .tokenizer
            .encode_batch(inputs, true)
            .map_err(|_| MemoryError::provider("local BERT tokenization failed"))?;
        let rows = encodings.len();
        let width = encodings.first().map_or(0, tokenizers::Encoding::len);
        if rows != texts.len() || width == 0 || encodings.iter().any(|row| row.len() != width) {
            return Err(MemoryError::provider("local BERT tokenization failed"));
        }
        let mut ids = Vec::with_capacity(rows * width);
        let mut types = Vec::with_capacity(rows * width);
        let mut mask = Vec::with_capacity(rows * width);
        for encoding in &encodings {
            ids.extend_from_slice(encoding.get_ids());
            types.extend_from_slice(encoding.get_type_ids());
            mask.extend_from_slice(encoding.get_attention_mask());
        }
        // Out-of-range ids would index past the embedding tables.
        if ids
            .iter()
            .any(|id| usize::try_from(*id).map_or(true, |id| id >= self.vocab_size))
            || types
                .iter()
                .any(|id| usize::try_from(*id).map_or(true, |id| id >= self.type_vocab_size))
        {
            return Err(MemoryError::provider(
                "local BERT tokenizer does not match the model vocabulary",
            ));
        }
        let shape = (rows, width);
        let ids = Tensor::from_vec(ids, shape, &Device::Cpu).map_err(inference_error)?;
        let types = Tensor::from_vec(types, shape, &Device::Cpu).map_err(inference_error)?;
        let mask = Tensor::from_vec(mask, shape, &Device::Cpu).map_err(inference_error)?;
        let hidden = self
            .model
            .forward(&ids, &types, Some(&mask))
            .map_err(inference_error)?;
        let pooled = match self.pooling {
            Pooling::Cls => hidden
                .narrow(1, 0, 1)
                .and_then(|first| first.squeeze(1))
                .map_err(inference_error)?,
            Pooling::Mean => masked_mean(&hidden, &mask).map_err(inference_error)?,
        };
        let pooled = if self.normalize {
            l2_normalize(&pooled).map_err(inference_error)?
        } else {
            pooled
        };
        Ok(pooled
            .to_vec2::<f32>()
            .map_err(inference_error)?
            .into_iter()
            .map(|row| row.into_iter().map(f64::from).collect())
            .collect())
    }
}

fn configure_tokenizer(
    mut tokenizer: Tokenizer,
    max_length: usize,
    pad_token_id: usize,
) -> MemoryResult<Tokenizer> {
    let padding = match tokenizer.get_padding() {
        Some(existing) => tokenizers::PaddingParams {
            strategy: tokenizers::PaddingStrategy::BatchLongest,
            direction: tokenizers::PaddingDirection::Right,
            pad_to_multiple_of: None,
            ..existing.clone()
        },
        None => {
            let pad_id = u32::try_from(pad_token_id)
                .map_err(|_| bundle_error(format!("{CONFIG} pad_token_id is out of range")))?;
            tokenizers::PaddingParams {
                strategy: tokenizers::PaddingStrategy::BatchLongest,
                direction: tokenizers::PaddingDirection::Right,
                pad_to_multiple_of: None,
                pad_id,
                pad_type_id: 0,
                pad_token: tokenizer
                    .id_to_token(pad_id)
                    .unwrap_or_else(|| "[PAD]".to_owned()),
            }
        }
    };
    tokenizer.with_padding(Some(padding));
    tokenizer
        .with_truncation(Some(tokenizers::TruncationParams {
            direction: tokenizers::TruncationDirection::Right,
            max_length,
            strategy: tokenizers::TruncationStrategy::LongestFirst,
            stride: 0,
        }))
        .map_err(|_| bundle_error(format!("{TOKENIZER} cannot truncate to max_seq_length")))?;
    Ok(tokenizer)
}

fn inference_error<E>(_: E) -> MemoryError {
    MemoryError::provider("local BERT inference failed")
}

/// Attention-masked mean over the sequence (sentence-transformers' mean
/// pooling).
fn masked_mean(hidden: &Tensor, mask: &Tensor) -> candle_core::Result<Tensor> {
    let mask = mask.to_dtype(DType::F32)?.unsqueeze(2)?;
    let sum = hidden.broadcast_mul(&mask)?.sum(1)?;
    let count = mask.sum(1)?.clamp(1e-9, f64::from(f32::MAX))?;
    sum.broadcast_div(&count)
}

/// `x / max(‖x‖, 1e-12)` per row (`torch.nn.functional.normalize`).
fn l2_normalize(pooled: &Tensor) -> candle_core::Result<Tensor> {
    let norms = pooled
        .sqr()?
        .sum_keepdim(1)?
        .sqrt()?
        .clamp(1e-12, f64::from(f32::MAX))?;
    pooled.broadcast_div(&norms)
}

#[cfg(test)]
mod worker_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    #[tokio::test(flavor = "current_thread")]
    async fn blocked_worker_keeps_runtime_responsive_and_serializes_calls() {
        let capacity = Arc::new(tokio::sync::Semaphore::new(1));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let ticks = Arc::new(AtomicUsize::new(0));
        let second_started = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();

        let release_ticks = Arc::clone(&ticks);
        let release_second = Arc::clone(&second_started);
        let releaser = std::thread::spawn(move || {
            let started = Instant::now();
            let minimum_wait = started + Duration::from_millis(50);
            let deadline = started + Duration::from_secs(1);
            while Instant::now() < deadline
                && (release_ticks.load(Ordering::SeqCst) == 0 || Instant::now() < minimum_wait)
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let snapshot = (
                release_ticks.load(Ordering::SeqCst),
                release_second.load(Ordering::SeqCst),
            );
            let _ = release_tx.send(());
            snapshot
        });

        let first_active = Arc::clone(&active);
        let first_max = Arc::clone(&max_active);
        let first = tokio::spawn(run_inference(Arc::clone(&capacity), move || {
            let running = first_active.fetch_add(1, Ordering::SeqCst) + 1;
            first_max.fetch_max(running, Ordering::SeqCst);
            let _ = started_tx.send(());
            release_rx.recv().expect("release worker");
            first_active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }));
        started_rx.await.expect("worker started");

        let second_active = Arc::clone(&active);
        let second_max = Arc::clone(&max_active);
        let second_started_flag = Arc::clone(&second_started);
        let second = tokio::spawn(run_inference(Arc::clone(&capacity), move || {
            second_started_flag.store(1, Ordering::SeqCst);
            let running = second_active.fetch_add(1, Ordering::SeqCst) + 1;
            second_max.fetch_max(running, Ordering::SeqCst);
            second_active.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        }));
        let ticker_ticks = Arc::clone(&ticks);
        let ticker = tokio::spawn(async move {
            for _ in 0..10_000 {
                ticker_ticks.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        });

        ticker.await.expect("ticker");
        first
            .await
            .expect("first worker task")
            .expect("first worker");
        second
            .await
            .expect("second worker task")
            .expect("second worker");
        let (ticks_while_blocked, second_was_started) = releaser.join().expect("releaser");
        assert!(ticks_while_blocked > 0);
        assert_eq!(second_was_started, 0);
        assert_eq!(max_active.load(Ordering::SeqCst), 1);
    }
}
