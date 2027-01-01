//! Generic local BERT bundles (unit D of `muninn-providers-0-9`). Runs only with
//! `--features local-bert`.
//!
//! Every test builds a tiny synthetic sentence-transformers bundle (hidden
//! size 8, one layer, deterministic weights, a WordPiece tokenizer written
//! here) in a temporary directory. Nothing is downloaded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use candle_core::{DType, Device, Tensor};
use muninn_core::ports::Embedder;
use muninn_core::MemoryError;
use muninn_providers::factory::{from_provider, ProviderKind, ProviderOptions, Resolved};
use muninn_providers::local_bert::{
    legacy_declared_dimensions, BundleConfig, LocalBertEmbedder, Pooling, LEGACY_DEFAULT_MODEL,
    MANIFEST_FILE,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const HIDDEN: usize = 8;
const INTERMEDIATE: usize = 16;
const POSITIONS: usize = 32;
const SENTINEL: &str = "SENTINEL-CONTENT-7f3a";
const MODEL: &str = "acme/bert-tiny";

const VOCAB: [&str; 14] = [
    "[PAD]", "[UNK]", "[CLS]", "[SEP]", "hello", "world", "the", "cat", "sat", "on", "mat", "a",
    "dog", "##s",
];

// ---------------------------------------------------------------------------
// Synthetic bundle builder
// ---------------------------------------------------------------------------

/// A temporary directory removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos());
        let path = std::env::temp_dir().join(format!(
            "muninn-local-bert-{}-{}-{nanos}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).expect("temporary directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tokenizer_json() -> String {
    let vocab: serde_json::Map<String, Value> = VOCAB
        .iter()
        .enumerate()
        .map(|(id, token)| ((*token).to_owned(), json!(id)))
        .collect();
    let added: Vec<Value> = VOCAB[..4]
        .iter()
        .enumerate()
        .map(|(id, token)| {
            json!({"id": id, "content": token, "single_word": false, "lstrip": false,
                   "rstrip": false, "normalized": false, "special": true})
        })
        .collect();
    json!({
        "version": "1.0",
        "truncation": null,
        "padding": null,
        "added_tokens": added,
        "normalizer": {"type": "BertNormalizer", "clean_text": true,
                       "handle_chinese_chars": true, "strip_accents": null, "lowercase": true},
        "pre_tokenizer": {"type": "BertPreTokenizer"},
        "post_processor": {"type": "BertProcessing", "sep": ["[SEP]", 3], "cls": ["[CLS]", 2]},
        "decoder": null,
        "model": {"type": "WordPiece", "unk_token": "[UNK]", "continuing_subword_prefix": "##",
                  "max_input_chars_per_word": 100, "vocab": vocab}
    })
    .to_string()
}

fn bert_config() -> Value {
    json!({
        "architectures": ["BertModel"],
        "model_type": "bert",
        "vocab_size": VOCAB.len(),
        "hidden_size": HIDDEN,
        "num_hidden_layers": 1,
        "num_attention_heads": 2,
        "intermediate_size": INTERMEDIATE,
        "hidden_act": "gelu",
        "hidden_dropout_prob": 0.0,
        "attention_probs_dropout_prob": 0.0,
        "max_position_embeddings": POSITIONS,
        "type_vocab_size": 2,
        "initializer_range": 0.02,
        "layer_norm_eps": 1e-12,
        "pad_token_id": 0
    })
}

fn tensor(shape: &[usize], seed: usize, offset: f32) -> Tensor {
    let count: usize = shape.iter().product();
    #[allow(clippy::cast_precision_loss)]
    let values: Vec<f32> = (0..count)
        .map(|index| offset + 0.5 * ((index * 7 + seed * 13) as f32 * 0.37).sin())
        .collect();
    Tensor::from_vec(values, shape, &Device::Cpu).expect("tensor")
}

fn weights() -> Vec<u8> {
    let mut tensors: HashMap<String, Tensor> = HashMap::new();
    let mut seed = 0;
    let mut add = |name: &str, shape: &[usize], offset: f32| {
        seed += 1;
        tensors.insert(name.to_owned(), tensor(shape, seed, offset));
    };
    add(
        "embeddings.word_embeddings.weight",
        &[VOCAB.len(), HIDDEN],
        0.0,
    );
    add(
        "embeddings.position_embeddings.weight",
        &[POSITIONS, HIDDEN],
        0.0,
    );
    add("embeddings.token_type_embeddings.weight", &[2, HIDDEN], 0.0);
    add("embeddings.LayerNorm.weight", &[HIDDEN], 1.0);
    add("embeddings.LayerNorm.bias", &[HIDDEN], 0.0);
    let layer = "encoder.layer.0";
    for part in ["query", "key", "value"] {
        add(
            &format!("{layer}.attention.self.{part}.weight"),
            &[HIDDEN, HIDDEN],
            0.0,
        );
        add(
            &format!("{layer}.attention.self.{part}.bias"),
            &[HIDDEN],
            0.0,
        );
    }
    add(
        &format!("{layer}.attention.output.dense.weight"),
        &[HIDDEN, HIDDEN],
        0.0,
    );
    add(
        &format!("{layer}.attention.output.dense.bias"),
        &[HIDDEN],
        0.0,
    );
    add(
        &format!("{layer}.attention.output.LayerNorm.weight"),
        &[HIDDEN],
        1.0,
    );
    add(
        &format!("{layer}.attention.output.LayerNorm.bias"),
        &[HIDDEN],
        0.0,
    );
    add(
        &format!("{layer}.intermediate.dense.weight"),
        &[INTERMEDIATE, HIDDEN],
        0.0,
    );
    add(
        &format!("{layer}.intermediate.dense.bias"),
        &[INTERMEDIATE],
        0.0,
    );
    add(
        &format!("{layer}.output.dense.weight"),
        &[HIDDEN, INTERMEDIATE],
        0.0,
    );
    add(&format!("{layer}.output.dense.bias"), &[HIDDEN], 0.0);
    add(&format!("{layer}.output.LayerNorm.weight"), &[HIDDEN], 1.0);
    add(&format!("{layer}.output.LayerNorm.bias"), &[HIDDEN], 0.0);
    let scratch = TempDir::new();
    let file = scratch.path().join("weights.safetensors");
    candle_core::safetensors::save(&tensors, &file).expect("save safetensors");
    std::fs::read(file).expect("read safetensors")
}

fn modules(normalize: bool) -> Value {
    let mut list = vec![
        json!({"idx": 0, "name": "0", "path": "", "type": "sentence_transformers.models.Transformer"}),
        json!({"idx": 1, "name": "1", "path": "1_Pooling", "type": "sentence_transformers.models.Pooling"}),
    ];
    if normalize {
        list.push(json!({"idx": 2, "name": "2", "path": "2_Normalize",
                         "type": "sentence_transformers.models.Normalize"}));
    }
    Value::Array(list)
}

fn pooling_config(pooling: Pooling) -> Value {
    json!({
        "word_embedding_dimension": HIDDEN,
        "pooling_mode_cls_token": pooling == Pooling::Cls,
        "pooling_mode_mean_tokens": pooling == Pooling::Mean,
        "pooling_mode_max_tokens": false,
        "pooling_mode_mean_sqrt_len_tokens": false
    })
}

/// The files of a bundle before it is written; tests mutate them freely.
struct Spec {
    model_id: String,
    files: Vec<(String, Vec<u8>)>,
}

impl Spec {
    fn new(pooling: Pooling, normalize: bool) -> Self {
        let text = |value: &Value| value.to_string().into_bytes();
        Self {
            model_id: MODEL.to_owned(),
            files: vec![
                ("config.json".to_owned(), text(&bert_config())),
                ("model.safetensors".to_owned(), weights()),
                ("tokenizer.json".to_owned(), tokenizer_json().into_bytes()),
                ("modules.json".to_owned(), text(&modules(normalize))),
                (
                    "1_Pooling/config.json".to_owned(),
                    text(&pooling_config(pooling)),
                ),
                (
                    "sentence_bert_config.json".to_owned(),
                    text(&json!({"max_seq_length": 16, "do_lower_case": false})),
                ),
            ],
        }
    }

    fn mean() -> Self {
        Self::new(Pooling::Mean, true)
    }

    fn set(mut self, path: &str, bytes: Vec<u8>) -> Self {
        match self.files.iter_mut().find(|(name, _)| name == path) {
            Some(entry) => entry.1 = bytes,
            None => self.files.push((path.to_owned(), bytes)),
        }
        self
    }

    fn set_json(self, path: &str, value: &Value) -> Self {
        self.set(path, value.to_string().into_bytes())
    }

    fn model(mut self, model_id: &str) -> Self {
        model_id.clone_into(&mut self.model_id);
        self
    }

    /// Write the files and a manifest listing `listed` entries (path, size,
    /// digest) computed from the written bytes.
    fn write(self) -> Bundle {
        let dir = TempDir::new();
        let mut entries = Vec::new();
        for (path, bytes) in &self.files {
            let target = dir.path().join(path);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).expect("bundle subdirectory");
            }
            std::fs::write(&target, bytes).expect("bundle file");
            entries.push(entry(path, bytes));
        }
        Bundle::with_manifest(dir, &self.model_id, entries)
    }
}

fn entry(path: &str, bytes: &[u8]) -> Value {
    json!({"path": path, "size": bytes.len(), "sha256": hex(&Sha256::digest(bytes))})
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

struct Bundle {
    dir: TempDir,
    bundle_id: String,
    model_id: String,
}

impl Bundle {
    fn with_manifest(dir: TempDir, model_id: &str, files: Vec<Value>) -> Self {
        let manifest = json!({"model_id": model_id, "revision": "synthetic-1", "files": files});
        let bytes = serde_json::to_vec_pretty(&manifest).expect("manifest");
        std::fs::write(dir.path().join(MANIFEST_FILE), &bytes).expect("manifest file");
        Self {
            dir,
            bundle_id: hex(&Sha256::digest(&bytes)),
            model_id: model_id.to_owned(),
        }
    }

    /// Rewrite the manifest with extra raw entries appended.
    fn relist(self, extra: Vec<Value>) -> Self {
        let bytes = std::fs::read(self.dir.path().join(MANIFEST_FILE)).expect("manifest");
        let mut manifest: Value = serde_json::from_slice(&bytes).expect("manifest json");
        let files = manifest["files"].as_array_mut().expect("files");
        files.extend(extra);
        let files = files.clone();
        let model_id = self.model_id.clone();
        Self::with_manifest(self.dir, &model_id, files)
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn config(&self, model: &str) -> BundleConfig {
        BundleConfig {
            model: model.to_owned(),
            bundle_path: self.path().to_path_buf(),
            bundle_id: self.bundle_id.clone(),
            device: None,
        }
    }

    fn load(&self) -> Result<LocalBertEmbedder, MemoryError> {
        LocalBertEmbedder::load(&self.config(&self.model_id), Some(HIDDEN))
    }

    fn options(&self) -> ProviderOptions {
        ProviderOptions {
            bundle_path: Some(self.path().to_path_buf()),
            bundle_id: Some(self.bundle_id.clone()),
            dimensions: Some(HIDDEN),
            ..ProviderOptions::default()
        }
    }
}

fn load_error(bundle: &Bundle) -> String {
    match bundle.load() {
        Ok(_) => panic!("the bundle must be rejected"),
        Err(error) => error.to_string(),
    }
}

fn norm(vector: &[f64]) -> f64 {
    vector.iter().map(|value| value * value).sum::<f64>().sqrt()
}

// ---------------------------------------------------------------------------
// 4.1 Bundle verification
// ---------------------------------------------------------------------------

#[test]
fn synthetic_bundle_loads() {
    let bundle = Spec::mean().write();
    let embedder = bundle.load().expect("a valid bundle loads");
    assert_eq!(embedder.dimensions(), HIDDEN);
    assert_eq!(embedder.model(), MODEL);
    assert_eq!(embedder.pooling(), Pooling::Mean);
    assert!(embedder.normalizes());
}

#[test]
fn manifest_digest_must_match_bundle_id() {
    let bundle = Spec::mean().write();
    let mut config = bundle.config(MODEL);
    config.bundle_id = "0".repeat(64);
    let message = LocalBertEmbedder::load(&config, Some(HIDDEN))
        .expect_err("wrong bundle id")
        .to_string();
    assert!(message.contains("bundle id"), "{message}");
    config.bundle_id = "not-a-digest".to_owned();
    assert!(LocalBertEmbedder::load(&config, Some(HIDDEN)).is_err());
}

#[test]
fn tampered_file_is_rejected() {
    let bundle = Spec::mean().write();
    let weights = bundle.path().join("model.safetensors");
    let mut bytes = std::fs::read(&weights).expect("weights");
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    std::fs::write(&weights, &bytes).expect("tamper");
    let message = load_error(&bundle);
    assert!(message.contains("model.safetensors"), "{message}");
    assert!(message.contains("digest"), "{message}");

    // Same size check: a file whose size differs from the manifest.
    let bundle = Spec::mean().write();
    std::fs::write(bundle.path().join("config.json"), b"{}").expect("shrink");
    let message = load_error(&bundle);
    assert!(message.contains("config.json"), "{message}");
}

#[test]
fn path_traversal_is_rejected() {
    let outside = TempDir::new();
    std::fs::write(outside.path().join("secret"), SENTINEL).expect("outside file");
    for path in [
        "../secret".to_owned(),
        "1_Pooling/../../secret".to_owned(),
        outside.path().join("secret").display().to_string(),
        "./config.json".to_owned(),
        "1_Pooling//config.json".to_owned(),
        "1_Pooling\\config.json".to_owned(),
        String::new(),
    ] {
        let bundle = Spec::mean()
            .write()
            .relist(vec![entry(&path, SENTINEL.as_bytes())]);
        let message = load_error(&bundle);
        assert!(message.contains("invalid path"), "{path}: {message}");
        assert!(!message.contains(SENTINEL), "{message}");
    }
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_rejected() {
    let outside = TempDir::new();
    let config = bert_config().to_string().into_bytes();
    std::fs::write(outside.path().join("config.json"), &config).expect("outside config");

    // A listed file that is a symbolic link, even to identical bytes.
    let bundle = Spec::mean().write();
    let link = bundle.path().join("config.json");
    std::fs::remove_file(&link).expect("remove config");
    std::os::unix::fs::symlink(outside.path().join("config.json"), &link).expect("symlink");
    let message = load_error(&bundle);
    assert!(message.contains("config.json"), "{message}");
    assert!(message.contains("regular file"), "{message}");

    // A listed file below a directory that is a symbolic link.
    let bundle = Spec::mean().write();
    let pooling = bundle.path().join("1_Pooling");
    let moved = outside.path().join("pooling");
    std::fs::rename(&pooling, &moved).expect("move pooling");
    std::os::unix::fs::symlink(&moved, &pooling).expect("directory symlink");
    let message = load_error(&bundle);
    assert!(message.contains("1_Pooling/config.json"), "{message}");

    // The manifest itself as a symbolic link.
    let bundle = Spec::mean().write();
    let manifest = bundle.path().join(MANIFEST_FILE);
    let copy = outside.path().join(MANIFEST_FILE);
    std::fs::rename(&manifest, &copy).expect("move manifest");
    std::os::unix::fs::symlink(&copy, &manifest).expect("manifest symlink");
    assert!(bundle.load().is_err());
}

#[test]
fn oversized_file_is_rejected() {
    // A configuration file above the 1 MiB limit, correctly listed.
    let mut config = bert_config().to_string().into_bytes();
    config.resize(1024 * 1024 + 1, b' ');
    let bundle = Spec::mean().set("config.json", config).write();
    let message = load_error(&bundle);
    assert!(message.contains("config.json"), "{message}");
    assert!(message.contains("size limit"), "{message}");
}

#[test]
fn model_id_must_match() {
    let bundle = Spec::mean().write();
    let message = LocalBertEmbedder::load(&bundle.config("acme/other-model"), Some(HIDDEN))
        .expect_err("model id differs")
        .to_string();
    assert!(message.contains("acme/other-model"), "{message}");

    // A bare legacy name matches the `sentence-transformers/` organization.
    let bundle = Spec::mean()
        .model("sentence-transformers/all-MiniLM-L6-v2")
        .write();
    assert!(LocalBertEmbedder::load(&bundle.config("all-MiniLM-L6-v2"), Some(HIDDEN)).is_ok());
}

#[test]
fn pickle_weights_are_rejected() {
    for name in ["pytorch_model.bin", "model.pt", "weights.pkl", "model.ckpt"] {
        let bundle = Spec::mean().set(name, b"not a pickle".to_vec()).write();
        let message = load_error(&bundle);
        assert!(message.contains(name), "{message}");
        assert!(message.contains("model.safetensors"), "{message}");
    }
    // Weights are required.
    let mut spec = Spec::mean();
    spec.files.retain(|(name, _)| name != "model.safetensors");
    let message = load_error(&spec.write());
    assert!(message.contains("model.safetensors"), "{message}");
}

#[test]
fn remote_code_config_is_rejected() {
    let mut config = bert_config();
    config["auto_map"] = json!({"AutoModel": "modeling_acme.AcmeModel"});
    let bundle = Spec::mean().set_json("config.json", &config).write();
    let message = load_error(&bundle);
    assert!(message.contains("auto_map"), "{message}");
}

#[test]
fn non_bert_model_type_is_rejected() {
    let mut config = bert_config();
    config["model_type"] = json!("mpnet");
    let bundle = Spec::mean().set_json("config.json", &config).write();
    let message = load_error(&bundle);
    assert!(message.contains("mpnet"), "{message}");
}

#[test]
fn unsupported_module_is_rejected() {
    let mut list = modules(true);
    list.as_array_mut().expect("modules").push(json!({
        "idx": 3, "name": "3", "path": "3_Dense", "type": "sentence_transformers.models.Dense"
    }));
    let bundle = Spec::mean().set_json("modules.json", &list).write();
    let message = load_error(&bundle);
    assert!(message.contains("Dense"), "{message}");
}

#[test]
fn unsupported_pooling_is_rejected() {
    let mut pooling = pooling_config(Pooling::Mean);
    pooling["pooling_mode_mean_tokens"] = json!(false);
    pooling["pooling_mode_max_tokens"] = json!(true);
    let bundle = Spec::mean()
        .set_json("1_Pooling/config.json", &pooling)
        .write();
    let message = load_error(&bundle);
    assert!(message.contains("pooling"), "{message}");

    let mut both = pooling_config(Pooling::Mean);
    both["pooling_mode_cls_token"] = json!(true);
    let bundle = Spec::mean()
        .set_json("1_Pooling/config.json", &both)
        .write();
    assert!(bundle.load().is_err());
}

#[test]
fn errors_do_not_include_file_contents() {
    let cases: Vec<Spec> = vec![
        Spec::mean().set(
            "config.json",
            format!("{{\"model_type\": \"bert\", {SENTINEL}").into_bytes(),
        ),
        Spec::mean().set_json(
            "config.json",
            &json!({"model_type": format!("x {SENTINEL} with spaces and more text")}),
        ),
        Spec::mean().set("tokenizer.json", SENTINEL.as_bytes().to_vec()),
        Spec::mean().set("modules.json", SENTINEL.as_bytes().to_vec()),
        Spec::mean().set_json(
            "modules.json",
            &json!([{"path": "", "type": format!("sentence_transformers.{SENTINEL}!")}]),
        ),
        Spec::mean().set("1_Pooling/config.json", SENTINEL.as_bytes().to_vec()),
        Spec::mean().set("sentence_bert_config.json", SENTINEL.as_bytes().to_vec()),
        Spec::mean().set("model.safetensors", SENTINEL.as_bytes().to_vec()),
    ];
    for spec in cases {
        let bundle = spec.write();
        let message = load_error(&bundle);
        assert!(!message.contains(SENTINEL), "{message}");
    }
    // A tampered file: the message names the file, never its bytes.
    let bundle = Spec::mean().write();
    std::fs::write(bundle.path().join("tokenizer.json"), SENTINEL).expect("tamper");
    let message = load_error(&bundle);
    assert!(message.contains("tokenizer.json"), "{message}");
    assert!(!message.contains(SENTINEL), "{message}");
}

// ---------------------------------------------------------------------------
// 4.2 Inference
// ---------------------------------------------------------------------------

/// The first-token hidden state computed directly with Candle, as an oracle
/// for CLS pooling.
fn first_token_state(bundle: &Bundle, text: &str) -> Vec<f64> {
    let read = |name: &str| std::fs::read(bundle.path().join(name)).expect("bundle file");
    let config: candle_transformers::models::bert::Config =
        serde_json::from_slice(&read("config.json")).expect("config");
    let tokenizer = tokenizers::Tokenizer::from_bytes(read("tokenizer.json")).expect("tokenizer");
    let encoding = tokenizer.encode(text, true).expect("encoding");
    let ids = encoding.get_ids().to_vec();
    let width = ids.len();
    let ids = Tensor::from_vec(ids, (1, width), &Device::Cpu).expect("ids");
    let types = Tensor::zeros((1, width), DType::U32, &Device::Cpu).expect("types");
    let mask = Tensor::ones((1, width), DType::U32, &Device::Cpu).expect("mask");
    let variables = candle_nn::VarBuilder::from_buffered_safetensors(
        read("model.safetensors"),
        DType::F32,
        &Device::Cpu,
    )
    .expect("weights");
    let model =
        candle_transformers::models::bert::BertModel::load(variables, &config).expect("model");
    let hidden = model.forward(&ids, &types, Some(&mask)).expect("forward");
    hidden
        .narrow(1, 0, 1)
        .and_then(|first| first.flatten_all())
        .and_then(|first| first.to_vec1::<f32>())
        .expect("first token")
        .into_iter()
        .map(f64::from)
        .collect()
}

#[tokio::test]
async fn verified_bert_bundle_embeds() {
    let bundle = Spec::mean().write();
    let embedder = bundle.load().expect("load");
    let texts = vec!["hello world".to_owned(), "the cat sat on a mat".to_owned()];
    let vectors = embedder.embed_batch(&texts).await.expect("embeddings");
    assert_eq!(vectors.len(), 2);
    for vector in &vectors {
        assert_eq!(vector.len(), HIDDEN);
        assert!((norm(vector) - 1.0).abs() < 1e-5, "unit norm: {vector:?}");
    }
    assert_ne!(vectors[0], vectors[1]);
    // Batching and padding do not change a text's vector.
    let single = embedder.embed(&texts[0]).await.expect("single");
    for (left, right) in single.iter().zip(&vectors[0]) {
        assert!((left - right).abs() < 1e-5);
    }
    let key = embedder.identity().expect("identity").key().to_owned();
    assert_eq!(key, format!("st-bundle:{}:mean:true", bundle.bundle_id));
    assert_eq!(embedder.identity().expect("identity").dimensions(), HIDDEN);
}

#[tokio::test]
async fn cls_pooling_without_normalization() {
    let bundle = Spec::new(Pooling::Cls, false).write();
    let embedder = bundle.load().expect("load");
    assert_eq!(embedder.pooling(), Pooling::Cls);
    assert!(!embedder.normalizes());
    let vector = embedder.embed_one("hello world").await.expect("embedding");
    let expected = first_token_state(&bundle, "hello world");
    assert_eq!(vector.len(), expected.len());
    for (left, right) in vector.iter().zip(&expected) {
        assert!((left - right).abs() < 1e-5, "{vector:?} vs {expected:?}");
    }
    assert!((norm(&vector) - 1.0).abs() > 1e-3, "not normalized");
    assert_eq!(
        embedder.identity().expect("identity").key(),
        format!("st-bundle:{}:cls:false", bundle.bundle_id)
    );
}

#[tokio::test]
async fn max_seq_length_truncates() {
    let bundle = Spec::mean()
        .set_json(
            "sentence_bert_config.json",
            &json!({"max_seq_length": 4, "do_lower_case": false}),
        )
        .write();
    let embedder = bundle.load().expect("load");
    assert_eq!(embedder.max_seq_length(), 4);
    // [CLS] hello world [SEP]: the rest is cut.
    let long = embedder
        .embed("hello world the cat sat on a mat")
        .await
        .expect("long");
    let short = embedder.embed("hello world").await.expect("short");
    for (left, right) in long.iter().zip(&short) {
        assert!((left - right).abs() < 1e-6);
    }
    let other = embedder.embed("the cat").await.expect("other");
    assert_ne!(short, other);
}

#[test]
fn inference_is_serialized_off_the_runtime() {
    // A single-threaded runtime: inference must run on the blocking pool,
    // one call at a time, and concurrent calls must not mix their results.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let bundle = Spec::mean().write();
    let embedder = Arc::new(bundle.load().expect("load"));
    let texts: Vec<String> = (0..70)
        .map(|index| ["hello world", "the cat sat", "a dog", "on the mat"][index % 4].to_owned())
        .collect();
    runtime.block_on(async {
        let expected = embedder.embed_batch(&texts).await.expect("sequential");
        assert_eq!(expected.len(), 70, "three chunks of at most 32");
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..4 {
            let embedder = Arc::clone(&embedder);
            let texts = texts.clone();
            tasks.spawn(async move { embedder.embed_batch(&texts).await });
        }
        let ticker = tokio::spawn(async {
            for _ in 0..3 {
                tokio::task::yield_now().await;
            }
        });
        while let Some(result) = tasks.join_next().await {
            let vectors = result.expect("task").expect("embeddings");
            assert_eq!(vectors, expected);
        }
        ticker.await.expect("the runtime stays responsive");
    });
}

#[tokio::test]
async fn empty_batch_loads_nothing() {
    let bundle = Spec::mean().write();
    let embedder = bundle.load().expect("load");
    assert!(embedder.embed_batch(&[]).await.expect("empty").is_empty());
}

#[tokio::test]
async fn oversized_input_is_rejected_without_echo() {
    let bundle = Spec::mean().write();
    let embedder = bundle.load().expect("load");
    let text = SENTINEL.repeat(1024 * 1024 / SENTINEL.len() + 1);
    let message = embedder
        .embed(&text)
        .await
        .expect_err("above the input limit")
        .to_string();
    assert!(!message.contains(SENTINEL), "{message}");
}

#[tokio::test]
async fn do_lower_case_lowercases_input() {
    // A cased tokenizer: without lowercasing, "HELLO" would be [UNK].
    let mut tokenizer: Value = serde_json::from_str(&tokenizer_json()).expect("tokenizer");
    tokenizer["normalizer"]["lowercase"] = json!(false);
    let bundle = Spec::mean()
        .set_json("tokenizer.json", &tokenizer)
        .set_json(
            "sentence_bert_config.json",
            &json!({"max_seq_length": 16, "do_lower_case": true}),
        )
        .write();
    let embedder = bundle.load().expect("load");
    let upper = embedder.embed("HELLO World").await.expect("upper");
    let lower = embedder.embed("hello world").await.expect("lower");
    assert_eq!(upper, lower);
}

// ---------------------------------------------------------------------------
// 4.3 Dimensions, device and no download
// ---------------------------------------------------------------------------

async fn factory(model: &str, options: ProviderOptions) -> Result<Arc<dyn Embedder>, MemoryError> {
    match from_provider(model, ProviderKind::Embedding, false, options).await? {
        Resolved::Embedding(embedder) => Ok(embedder),
        other => panic!("an embedder was expected, got {other:?}"),
    }
}

async fn factory_error(model: &str, options: ProviderOptions) -> MemoryError {
    match factory(model, options).await {
        Ok(_) => panic!("the factory must fail for {model}"),
        Err(error) => error,
    }
}

#[tokio::test]
async fn factory_unknown_model_fails_with_upstream_message() {
    let bundle = Spec::mean().write();
    let options = ProviderOptions {
        dimensions: None,
        ..bundle.options()
    };
    let error = factory_error(MODEL, options).await;
    assert!(matches!(error, MemoryError::InvalidInput(_)), "{error:?}");
    assert!(
        error.to_string().contains(
            "Unknown sentence-transformers model dimensions for 'acme/bert-tiny'. Pass \
             dimensions=<positive-int> explicitly."
        ),
        "{error}"
    );
    // With explicit dimensions the same bundle builds through the factory.
    let embedder = factory(MODEL, bundle.options()).await.expect("explicit");
    assert_eq!(embedder.dimensions(), HIDDEN);
    assert_eq!(embedder.model(), MODEL);
    assert!(embedder
        .identity()
        .expect("identity")
        .key()
        .contains(&bundle.bundle_id));
}

#[tokio::test]
async fn declared_dimensions_must_equal_hidden_size() {
    // The table says 384; the synthetic bundle has hidden size 8.
    let bundle = Spec::mean()
        .model("sentence-transformers/all-MiniLM-L6-v2")
        .write();
    let options = ProviderOptions {
        dimensions: None,
        ..bundle.options()
    };
    let error = factory_error("sentence-transformers/all-MiniLM-L6-v2", options).await;
    assert!(
        matches!(error, MemoryError::DimensionMismatch(_)),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(
        message.contains("384") && message.contains('8'),
        "{message}"
    );
    let explicit = ProviderOptions {
        dimensions: Some(16),
        ..bundle.options()
    };
    assert!(matches!(
        factory("sentence-transformers/all-MiniLM-L6-v2", explicit).await,
        Err(MemoryError::DimensionMismatch(_))
    ));
}

#[tokio::test]
async fn only_cpu_device_is_accepted() {
    let bundle = Spec::mean().write();
    for device in ["cpu", "CPU"] {
        let options = ProviderOptions {
            device: Some(device.to_owned()),
            ..bundle.options()
        };
        assert!(factory(MODEL, options).await.is_ok(), "{device}");
    }
    for device in ["cuda", "mps", "cuda:0", ""] {
        let options = ProviderOptions {
            device: Some(device.to_owned()),
            ..bundle.options()
        };
        let error = factory_error(MODEL, options).await;
        assert!(matches!(error, MemoryError::InvalidInput(_)), "{error:?}");
        assert!(error.to_string().contains("cpu"), "{error}");
    }
}

#[tokio::test]
async fn missing_bundle_does_not_download() {
    let empty = TempDir::new();
    let missing = empty.path().join("no-bundle-here");
    let model = "sentence-transformers/all-MiniLM-L6-v2";
    for path in [empty.path().to_path_buf(), missing.clone()] {
        let options = ProviderOptions {
            bundle_path: Some(path.clone()),
            bundle_id: Some("0".repeat(64)),
            ..ProviderOptions::default()
        };
        let message = factory_error(model, options).await.to_string();
        assert!(message.contains(model), "{message}");
        assert!(message.contains(&path.display().to_string()), "{message}");
        assert!(message.contains("never downloads"), "{message}");
    }
    // Without a bundle path at all.
    let message = factory_error(model, ProviderOptions::default())
        .await
        .to_string();
    assert!(message.contains(model), "{message}");
    assert!(message.contains("never downloads"), "{message}");
}

#[test]
fn legacy_default_model_and_cpu_only() {
    assert_eq!(LEGACY_DEFAULT_MODEL, "all-MiniLM-L6-v2");
    let bundle = Spec::mean()
        .model("sentence-transformers/all-MiniLM-L6-v2")
        .write();
    let embedder = LocalBertEmbedder::legacy(None, bundle.path(), &bundle.bundle_id, None)
        .expect("legacy default");
    assert_eq!(embedder.model(), LEGACY_DEFAULT_MODEL);
    // After loading, the dimensions are the loaded model's.
    assert_eq!(embedder.dimensions(), HIDDEN);
    assert!(LocalBertEmbedder::legacy(None, bundle.path(), &bundle.bundle_id, Some("cpu")).is_ok());
    let error = LocalBertEmbedder::legacy(None, bundle.path(), &bundle.bundle_id, Some("cuda"))
        .expect_err("cuda");
    assert!(matches!(error, MemoryError::InvalidInput(_)), "{error:?}");
}

#[test]
fn legacy_unknown_model_declares_384() {
    assert_eq!(legacy_declared_dimensions(None), 384);
    assert_eq!(legacy_declared_dimensions(Some("acme-mini")), 384);
    assert_eq!(legacy_declared_dimensions(Some("all-mpnet-base-v2")), 768);
    assert_eq!(
        legacy_declared_dimensions(Some("all-distilroberta-v1")),
        768
    );
}

// ---------------------------------------------------------------------------
// 4.6 Factory routing with the feature on
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sentence_transformers_ids_route_to_the_local_bundle() {
    for (model, id) in [
        ("BAAI/bge-small-en-v1.5", "BAAI/bge-small-en-v1.5"),
        ("all-MiniLM-L6-v2", "sentence-transformers/all-MiniLM-L6-v2"),
        (
            "sentence-transformers/all-MiniLM-L6-v2",
            "sentence-transformers/all-MiniLM-L6-v2",
        ),
    ] {
        let bundle = Spec::mean().model(id).write();
        let embedder = factory(model, bundle.options())
            .await
            .unwrap_or_else(|error| panic!("{model}: {error}"));
        assert_eq!(embedder.model(), model);
        assert_eq!(embedder.dimensions(), HIDDEN);
        let vector = embedder.embed("hello").await.expect("embedding");
        assert_eq!(vector.len(), HIDDEN);
    }
}

#[tokio::test]
async fn embedding_table_models_need_a_bundle_not_a_gateway() {
    // With the feature on, a Hugging Face id never falls through to the
    // gateway: it needs a local bundle.
    let message = factory_error("BAAI/bge-small-en-v1.5", ProviderOptions::default())
        .await
        .to_string();
    assert!(message.contains("never downloads"), "{message}");
    assert!(!message.contains("local-bert"), "{message}");
}

// ---------------------------------------------------------------------------
// 4.4 Optional parity check against the pinned MiniLM candidate
// ---------------------------------------------------------------------------

/// Compares the generic loader with `MiniLmEmbedder` on real local bundles.
/// Opt-in: build with `--features local-bert,minilm-cpu` and set
/// `MUNINN_MINILM_ARTIFACT_ROOT` (the pinned MiniLM cache root),
/// `MUNINN_LOCAL_BERT_MINILM_BUNDLE` (a generic bundle directory for
/// `sentence-transformers/all-MiniLM-L6-v2`) and
/// `MUNINN_LOCAL_BERT_MINILM_BUNDLE_ID` (its manifest SHA-256).
#[cfg(all(feature = "minilm-cpu", any(target_os = "linux", target_os = "macos")))]
#[tokio::test]
#[ignore = "needs local MiniLM bundles; never downloads"]
async fn generic_loader_matches_minilm_candidate() {
    const MINILM_BUNDLE_ID: &str =
        "ee963db150ae720729aebee53794830f1d0e60960c9253e575a049b799758ac1";
    let env = |name: &str| std::env::var_os(name).unwrap_or_else(|| panic!("set {name}"));
    let minilm = muninn_providers::MiniLmEmbedder::load(
        Path::new(&env("MUNINN_MINILM_ARTIFACT_ROOT")),
        MINILM_BUNDLE_ID,
    )
    .expect("pinned MiniLM bundle");
    let generic = LocalBertEmbedder::load(
        &BundleConfig {
            model: "sentence-transformers/all-MiniLM-L6-v2".to_owned(),
            bundle_path: PathBuf::from(env("MUNINN_LOCAL_BERT_MINILM_BUNDLE")),
            bundle_id: env("MUNINN_LOCAL_BERT_MINILM_BUNDLE_ID")
                .to_string_lossy()
                .into_owned(),
            device: None,
        },
        Some(384),
    )
    .expect("generic MiniLM bundle");
    for text in [
        "hello world",
        "Muninn remembers what Huginn saw.",
        "",
        &"long input ".repeat(400),
    ] {
        let expected = minilm.embed(text).await.expect("MiniLM vector");
        let actual = generic.embed(text).await.expect("generic vector");
        assert_eq!(actual.len(), expected.len());
        let worst = actual
            .iter()
            .zip(&expected)
            .map(|(left, right)| (left - right).abs())
            .fold(0.0_f64, f64::max);
        assert!(worst < 1e-5, "max difference {worst} for {text:?}");
    }
}
