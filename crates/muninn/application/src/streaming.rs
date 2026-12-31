//! Streaming extraction for long documents (agent-memory 0.9.0
//! `extraction/streaming.py`).
//!
//! Documents are chunked by characters or approximate tokens, chunks are
//! extracted one after the other, and the results are merged with
//! cross-chunk deduplication.
//!
//! Every offset here counts characters (Unicode scalar values, as Python
//! counts code points), never UTF-8 bytes.
//!
//! Deviation from upstream: the chunkers always make forward progress. Upstream
//! loops forever when the overlap is at least the chunk length (or when a
//! sentence boundary shortens a chunk below the overlap), and with a chunk size
//! of zero. Here the next chunk starts at least one character (or token) after
//! the previous one, and a zero chunk size counts as one.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use futures::stream::{self, Stream, StreamExt};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedRelation, ExtractionResult,
};
use muninn_core::extraction_rules::is_py_space;

use crate::pipeline::ProgressCallback;

/// Default chunk size, in characters.
pub const DEFAULT_CHUNK_SIZE: usize = 4000;
/// Default overlap, in characters.
pub const DEFAULT_OVERLAP: usize = 200;
/// Default chunk size, in tokens.
pub const DEFAULT_TOKEN_CHUNK_SIZE: usize = 1000;
/// Default overlap, in tokens.
pub const DEFAULT_TOKEN_OVERLAP: usize = 50;

/// How far back from a chunk's end a sentence boundary is searched, and how
/// far forward a token chunk may extend to end its sentence.
const SENTENCE_WINDOW: usize = 100;

/// Callback for each completed chunk.
pub type ChunkCallback = Arc<dyn Fn(&StreamingChunkResult) + Send + Sync>;

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// A text indexed by character, sliceable by character offsets.
struct CharText<'a> {
    text: &'a str,
    chars: Vec<char>,
    /// Byte offset of each character, plus the text length.
    bytes: Vec<usize>,
}

impl<'a> CharText<'a> {
    fn new(text: &'a str) -> Self {
        let mut chars = Vec::new();
        let mut bytes = Vec::new();
        for (offset, c) in text.char_indices() {
            bytes.push(offset);
            chars.push(c);
        }
        bytes.push(text.len());
        Self { text, chars, bytes }
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    fn slice(&self, start: usize, end: usize) -> &'a str {
        &self.text[self.bytes[start]..self.bytes[end]]
    }

    /// Character spans of every `\S+` run.
    fn tokens(&self) -> Vec<(usize, usize)> {
        let mut spans = Vec::new();
        let mut start = None;
        for (i, &c) in self.chars.iter().enumerate() {
            match (is_py_space(c), start) {
                (false, None) => start = Some(i),
                (true, Some(s)) => {
                    spans.push((s, i));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            spans.push((s, self.chars.len()));
        }
        spans
    }

    /// End of the last `[.!?]\s+` match inside `[from, to)`.
    fn last_sentence_end(&self, from: usize, to: usize) -> Option<usize> {
        let mut last = None;
        let mut i = from;
        while i < to {
            if matches!(self.chars[i], '.' | '!' | '?')
                && i + 1 < to
                && is_py_space(self.chars[i + 1])
            {
                let mut end = i + 1;
                while end < to && is_py_space(self.chars[end]) {
                    end += 1;
                }
                last = Some(end);
                i = end;
            } else {
                i += 1;
            }
        }
        last
    }

    /// End of the first `[.!?]\s` match inside `[from, to)`.
    fn first_sentence_end(&self, from: usize, to: usize) -> Option<usize> {
        (from..to.saturating_sub(1))
            .find(|&i| matches!(self.chars[i], '.' | '!' | '?') && is_py_space(self.chars[i + 1]))
            .map(|i| i + 2)
    }
}

fn count_tokens(text: &str) -> usize {
    text.split(is_py_space).filter(|t| !t.is_empty()).count()
}

/// One chunk of a document (`ChunkInfo`). Offsets count characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkInfo {
    pub index: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub text: String,
    pub is_first: bool,
    pub is_last: bool,
}

impl ChunkInfo {
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    /// Approximate token count (`\S+` runs).
    pub fn approx_token_count(&self) -> usize {
        count_tokens(&self.text)
    }
}

fn single_chunk(text: &str, length: usize) -> Vec<ChunkInfo> {
    vec![ChunkInfo {
        index: 0,
        start_char: 0,
        end_char: length,
        text: text.to_owned(),
        is_first: true,
        is_last: true,
    }]
}

/// Split a text by character count (`chunk_text_by_chars`).
///
/// With `split_on_sentences`, a non-final chunk ends at the last `[.!?]\s+`
/// boundary in its final 100 characters.
pub fn chunk_text_by_chars(
    text: &str,
    chunk_size: usize,
    overlap: usize,
    split_on_sentences: bool,
) -> Vec<ChunkInfo> {
    if text.is_empty() {
        return Vec::new();
    }
    let indexed = CharText::new(text);
    let length = indexed.len();
    if length <= chunk_size {
        return single_chunk(text, length);
    }
    let chunk_size = chunk_size.max(1);

    let mut chunks: Vec<ChunkInfo> = Vec::new();
    let mut start = 0;
    while start < length {
        let mut end = (start + chunk_size).min(length);
        if end < length && split_on_sentences {
            let region_start = end.saturating_sub(SENTENCE_WINDOW).max(start);
            if let Some(boundary) = indexed.last_sentence_end(region_start, end) {
                end = boundary;
            }
        }
        chunks.push(ChunkInfo {
            index: chunks.len(),
            start_char: start,
            end_char: end,
            text: indexed.slice(start, end).to_owned(),
            is_first: chunks.is_empty(),
            is_last: end >= length,
        });
        start = if end < length {
            end.saturating_sub(overlap).max(start + 1)
        } else {
            end
        };
    }
    if let Some(last) = chunks.last_mut() {
        last.is_last = true;
    }
    chunks
}

/// Split a text by approximate token count (`chunk_text_by_tokens`).
///
/// Tokens are `\S+` runs. A non-final chunk extends to the end of the first
/// `[.!?]\s` found within the next 100 characters.
pub fn chunk_text_by_tokens(text: &str, chunk_size: usize, overlap: usize) -> Vec<ChunkInfo> {
    if text.is_empty() {
        return Vec::new();
    }
    let indexed = CharText::new(text);
    let tokens = indexed.tokens();
    if tokens.len() <= chunk_size {
        return single_chunk(text, indexed.len());
    }
    let chunk_size = chunk_size.max(1);

    let mut chunks: Vec<ChunkInfo> = Vec::new();
    let mut token_index = 0;
    while token_index < tokens.len() {
        let start_char = tokens[token_index].0;
        let end_token = (token_index + chunk_size).min(tokens.len());
        let mut end_char = tokens[end_token - 1].1;
        if end_token < tokens.len() {
            let window_end = (end_char + SENTENCE_WINDOW).min(indexed.len());
            if let Some(boundary) = indexed.first_sentence_end(end_char, window_end) {
                end_char = boundary;
            }
        }
        chunks.push(ChunkInfo {
            index: chunks.len(),
            start_char,
            end_char,
            text: indexed.slice(start_char, end_char).to_owned(),
            is_first: chunks.is_empty(),
            is_last: end_token >= tokens.len(),
        });
        token_index = if end_token < tokens.len() {
            end_token.saturating_sub(overlap).max(token_index + 1)
        } else {
            end_token
        };
    }
    if let Some(last) = chunks.last_mut() {
        last.is_last = true;
    }
    chunks
}

fn entity_key(entity: &ExtractedEntity) -> String {
    format!("{}::{}", entity.normalized_name(), entity.entity_type)
}

/// Keep the strictly highest-confidence copy per key, in first-seen order.
fn keep_highest<T>(
    items: Vec<T>,
    key: impl Fn(&T) -> String,
    confidence: impl Fn(&T) -> f64,
) -> Vec<T> {
    let mut best: Vec<T> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for item in items {
        let item_key = key(&item);
        match index.get(&item_key) {
            Some(&i) => {
                if confidence(&item) > confidence(&best[i]) {
                    best[i] = item;
                }
            }
            None => {
                index.insert(item_key, best.len());
                best.push(item);
            }
        }
    }
    best
}

/// Deduplicate entities by `normalized_name::type`, keeping the highest
/// confidence (`deduplicate_entities`).
pub fn deduplicate_entities(entities: Vec<ExtractedEntity>) -> Vec<ExtractedEntity> {
    keep_highest(entities, entity_key, |e| e.confidence)
}

/// Deduplicate relations by `(source lowercased, relation_type, target
/// lowercased)`, keeping the highest confidence (`deduplicate_relations`).
pub fn deduplicate_relations(relations: Vec<ExtractedRelation>) -> Vec<ExtractedRelation> {
    keep_highest(
        relations,
        |r| {
            format!(
                "{}\u{0}{}\u{0}{}",
                r.source.to_lowercase(),
                r.relation_type,
                r.target.to_lowercase()
            )
        },
        |r| r.confidence,
    )
}

/// The result of one chunk (`StreamingChunkResult`).
#[derive(Debug, Clone, PartialEq)]
pub struct StreamingChunkResult {
    pub chunk: ChunkInfo,
    pub result: ExtractionResult,
    pub success: bool,
    pub error: Option<String>,
    pub duration_ms: f64,
}

impl StreamingChunkResult {
    pub const fn entity_count(&self) -> usize {
        self.result.entity_count()
    }

    pub const fn relation_count(&self) -> usize {
        self.result.relation_count()
    }
}

/// Statistics of a complete streaming extraction
/// (`StreamingExtractionStats`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamingExtractionStats {
    pub total_chunks: usize,
    pub successful_chunks: usize,
    pub failed_chunks: usize,
    /// Raw entity count across successful chunks, before deduplication.
    pub total_entities: usize,
    /// Raw relation count across successful chunks, before deduplication.
    pub total_relations: usize,
    pub deduplicated_entities: usize,
    pub total_duration_ms: f64,
    pub total_characters: usize,
    pub total_tokens_approx: usize,
}

/// A complete streaming extraction (`StreamingExtractionResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamingExtractionResult {
    pub entities: Vec<ExtractedEntity>,
    pub relations: Vec<ExtractedRelation>,
    pub chunk_results: Vec<StreamingChunkResult>,
    pub stats: StreamingExtractionStats,
}

impl StreamingExtractionResult {
    /// The standard result, without preferences.
    pub fn to_extraction_result(&self, source_text: Option<String>) -> ExtractionResult {
        ExtractionResult {
            entities: self.entities.clone(),
            relations: self.relations.clone(),
            preferences: Vec::new(),
            source_text,
        }
    }
}

/// Per-call options for [`StreamingExtractor`].
#[derive(Clone)]
pub struct StreamingOptions {
    pub entity_types: Option<Vec<String>>,
    pub extract_relations: bool,
    /// Deduplicate entities and relations across chunks ([`StreamingExtractor::extract`]).
    pub deduplicate: bool,
    /// `(completed_chunks, total_chunks)` ([`StreamingExtractor::extract`]).
    pub on_progress: Option<ProgressCallback>,
    /// Each completed chunk ([`StreamingExtractor::extract_streaming`]).
    pub on_chunk_complete: Option<ChunkCallback>,
}

impl Default for StreamingOptions {
    fn default() -> Self {
        Self {
            entity_types: None,
            extract_relations: true,
            deduplicate: true,
            on_progress: None,
            on_chunk_complete: None,
        }
    }
}

impl fmt::Debug for StreamingOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingOptions")
            .field("entity_types", &self.entity_types)
            .field("extract_relations", &self.extract_relations)
            .field("deduplicate", &self.deduplicate)
            .field("on_progress", &self.on_progress.is_some())
            .field("on_chunk_complete", &self.on_chunk_complete.is_some())
            .finish()
    }
}

/// Chunks long documents and extracts each chunk (`StreamingExtractor`).
#[derive(Clone)]
pub struct StreamingExtractor {
    extractor: Arc<dyn EntityExtractor>,
    /// Chunk size, in characters or tokens.
    pub chunk_size: usize,
    /// Overlap between chunks, in characters or tokens.
    pub overlap: usize,
    pub chunk_by_tokens: bool,
    pub split_on_sentences: bool,
}

impl fmt::Debug for StreamingExtractor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingExtractor")
            .field("chunk_size", &self.chunk_size)
            .field("overlap", &self.overlap)
            .field("chunk_by_tokens", &self.chunk_by_tokens)
            .field("split_on_sentences", &self.split_on_sentences)
            .finish_non_exhaustive()
    }
}

impl StreamingExtractor {
    /// Character chunking with the defaults (4000 characters, 200 overlap,
    /// sentence splitting on).
    pub fn new(extractor: Arc<dyn EntityExtractor>) -> Self {
        Self {
            extractor,
            chunk_size: DEFAULT_CHUNK_SIZE,
            overlap: DEFAULT_OVERLAP,
            chunk_by_tokens: false,
            split_on_sentences: true,
        }
    }

    pub fn chunk_document(&self, text: &str) -> Vec<ChunkInfo> {
        if self.chunk_by_tokens {
            chunk_text_by_tokens(text, self.chunk_size, self.overlap)
        } else {
            chunk_text_by_chars(text, self.chunk_size, self.overlap, self.split_on_sentences)
        }
    }

    /// Extract chunk by chunk, yielding each result as it completes.
    ///
    /// Chunks run sequentially and without preferences, which need the full
    /// context. Entity offsets are shifted to document offsets. A failed chunk
    /// is yielded as unsuccessful; it does not stop the stream.
    pub fn extract_streaming<'a>(
        &'a self,
        text: &str,
        options: &'a StreamingOptions,
    ) -> impl Stream<Item = StreamingChunkResult> + Send + 'a {
        let chunks = self.chunk_document(text);
        tracing::info!(
            chunks = chunks.len(),
            characters = text.chars().count(),
            "streaming extraction"
        );
        let extract_options = ExtractOptions {
            entity_types: options.entity_types.clone(),
            extract_relations: Some(options.extract_relations),
            extract_preferences: Some(false),
        };
        stream::iter(chunks).then(move |chunk| {
            let extract_options = extract_options.clone();
            async move {
                let start = Instant::now();
                let chunk_result = match self.extractor.extract(&chunk.text, &extract_options).await
                {
                    Ok(mut result) => {
                        let shift = i64::try_from(chunk.start_char).unwrap_or(i64::MAX);
                        for entity in &mut result.entities {
                            entity.start_pos = entity.start_pos.map(|p| p.saturating_add(shift));
                            entity.end_pos = entity.end_pos.map(|p| p.saturating_add(shift));
                        }
                        StreamingChunkResult {
                            chunk,
                            result,
                            success: true,
                            error: None,
                            duration_ms: elapsed_ms(start),
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            chunk = chunk.index,
                            error = error.category(),
                            "chunk extraction failed"
                        );
                        StreamingChunkResult {
                            result: ExtractionResult {
                                source_text: Some(chunk.text.clone()),
                                ..ExtractionResult::default()
                            },
                            chunk,
                            success: false,
                            error: Some(error.category().to_owned()),
                            duration_ms: elapsed_ms(start),
                        }
                    }
                };
                if let Some(callback) = &options.on_chunk_complete {
                    callback(&chunk_result);
                }
                chunk_result
            }
        })
    }

    /// Extract the whole document, with stats and, unless disabled,
    /// cross-chunk deduplication.
    pub async fn extract(
        &self,
        text: &str,
        options: &StreamingOptions,
    ) -> StreamingExtractionResult {
        let start = Instant::now();
        let total_chunks = self.chunk_document(text).len();
        let mut stats = StreamingExtractionStats {
            total_chunks,
            total_characters: text.chars().count(),
            total_tokens_approx: count_tokens(text),
            ..StreamingExtractionStats::default()
        };
        let mut entities = Vec::new();
        let mut relations = Vec::new();
        let mut chunk_results = Vec::with_capacity(total_chunks);

        let stream_options = StreamingOptions {
            on_chunk_complete: None,
            ..options.clone()
        };
        let mut results = std::pin::pin!(self.extract_streaming(text, &stream_options));
        while let Some(chunk_result) = results.next().await {
            if chunk_result.success {
                stats.successful_chunks += 1;
                entities.extend(chunk_result.result.entities.iter().cloned());
                relations.extend(chunk_result.result.relations.iter().cloned());
            } else {
                stats.failed_chunks += 1;
            }
            chunk_results.push(chunk_result);
            if let Some(on_progress) = &options.on_progress {
                on_progress(chunk_results.len(), total_chunks);
            }
        }

        stats.total_entities = entities.len();
        stats.total_relations = relations.len();
        if options.deduplicate {
            entities = deduplicate_entities(entities);
            relations = deduplicate_relations(relations);
        }
        stats.deduplicated_entities = entities.len();
        stats.total_duration_ms = elapsed_ms(start);
        tracing::info!(
            successful = stats.successful_chunks,
            chunks = stats.total_chunks,
            entities = stats.deduplicated_entities,
            raw_entities = stats.total_entities,
            duration_ms = stats.total_duration_ms,
            "streaming extraction complete"
        );
        StreamingExtractionResult {
            entities,
            relations,
            chunk_results,
            stats,
        }
    }

    /// [`Self::extract`] as a standard result whose `source_text` is the text.
    pub async fn extract_to_result(
        &self,
        text: &str,
        options: &StreamingOptions,
    ) -> ExtractionResult {
        self.extract(text, options)
            .await
            .to_extraction_result(Some(text.to_owned()))
    }
}

/// A streaming extractor with defaults for the chunking mode
/// (`create_streaming_extractor`): 4000/200 characters or 1000/50 tokens.
pub fn create_streaming_extractor(
    extractor: Arc<dyn EntityExtractor>,
    chunk_size: Option<usize>,
    overlap: Option<usize>,
    chunk_by_tokens: bool,
) -> StreamingExtractor {
    let (default_size, default_overlap) = if chunk_by_tokens {
        (DEFAULT_TOKEN_CHUNK_SIZE, DEFAULT_TOKEN_OVERLAP)
    } else {
        (DEFAULT_CHUNK_SIZE, DEFAULT_OVERLAP)
    };
    StreamingExtractor {
        chunk_size: chunk_size.unwrap_or(default_size),
        overlap: overlap.unwrap_or(default_overlap),
        chunk_by_tokens,
        ..StreamingExtractor::new(extractor)
    }
}
