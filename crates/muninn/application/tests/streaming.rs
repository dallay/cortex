//! Streaming extraction for long documents (agent-memory 0.9.0
//! `extraction/streaming.py` and `test_streaming_extraction.py`).
//!
//! Expected chunk boundaries were produced by running the upstream chunkers.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::StreamExt;
use muninn_application::streaming::{
    chunk_text_by_chars, chunk_text_by_tokens, create_streaming_extractor, deduplicate_entities,
    deduplicate_relations, ChunkInfo, StreamingChunkResult, StreamingExtractionResult,
    StreamingExtractor, StreamingOptions, DEFAULT_CHUNK_SIZE, DEFAULT_OVERLAP,
    DEFAULT_TOKEN_CHUNK_SIZE, DEFAULT_TOKEN_OVERLAP,
};
use muninn_core::extraction::{
    EntityExtractor, ExtractOptions, ExtractedEntity, ExtractedPreference, ExtractedRelation,
    ExtractionResult,
};
use muninn_core::{MemoryError, MemoryResult};

type Bounds = (usize, usize, usize, bool, bool);

fn bounds(chunks: &[ChunkInfo]) -> Vec<Bounds> {
    chunks
        .iter()
        .map(|c| (c.index, c.start_char, c.end_char, c.is_first, c.is_last))
        .collect()
}

fn entity(name: &str, entity_type: &str, confidence: f64) -> ExtractedEntity {
    ExtractedEntity {
        name: name.to_owned(),
        entity_type: entity_type.to_owned(),
        confidence,
        ..ExtractedEntity::default()
    }
}

fn relation(source: &str, target: &str, rel_type: &str, confidence: f64) -> ExtractedRelation {
    ExtractedRelation {
        source: source.to_owned(),
        target: target.to_owned(),
        relation_type: rel_type.to_owned(),
        confidence,
        ..ExtractedRelation::default()
    }
}

// -- chunking -------------------------------------------------------------------

#[test]
fn defaults_match_upstream() {
    assert_eq!(DEFAULT_CHUNK_SIZE, 4000);
    assert_eq!(DEFAULT_OVERLAP, 200);
    assert_eq!(DEFAULT_TOKEN_CHUNK_SIZE, 1000);
    assert_eq!(DEFAULT_TOKEN_OVERLAP, 50);
}

#[test]
fn empty_and_short_texts() {
    assert!(chunk_text_by_chars("", 1000, 0, true).is_empty());
    assert!(chunk_text_by_tokens("", 100, 0).is_empty());

    let text = "Short text here.";
    let chunks = chunk_text_by_chars(text, 1000, 200, true);
    assert_eq!(bounds(&chunks), [(0, 0, text.len(), true, true)]);
    assert_eq!(chunks[0].text, text);

    let chunks = chunk_text_by_tokens("Just a few words here.", 100, 50);
    assert_eq!(chunks.len(), 1);
    assert!(chunks[0].is_first && chunks[0].is_last);
}

#[test]
fn long_text_is_chunked_with_overlap() {
    let text = "x".repeat(9000);
    let chunks = chunk_text_by_chars(&text, DEFAULT_CHUNK_SIZE, DEFAULT_OVERLAP, true);
    assert_eq!(
        bounds(&chunks),
        [
            (0, 0, 4000, true, false),
            (1, 3800, 7800, false, false),
            (2, 7600, 9000, false, true)
        ]
    );
}

#[test]
fn character_chunks_match_upstream_vectors() {
    let sentences = "First sentence. Second sentence. Third sentence. Fourth sentence.";
    assert_eq!(
        bounds(&chunk_text_by_chars(sentences, 40, 10, true)),
        [
            (0, 0, 33, true, false),
            (1, 23, 49, false, false),
            (2, 39, 65, false, true)
        ]
    );
    let words = "Word1 Word2 Word3 Word4 Word5 Word6 Word7 Word8 Word9 Word10";
    assert_eq!(
        bounds(&chunk_text_by_chars(words, 30, 10, false)),
        [
            (0, 0, 30, true, false),
            (1, 20, 50, false, false),
            (2, 40, 60, false, true)
        ]
    );
    let blocks = format!(
        "{} {} {}",
        "A".repeat(100),
        "B".repeat(100),
        "C".repeat(100)
    );
    assert_eq!(
        bounds(&chunk_text_by_chars(&blocks, 120, 20, true)),
        [
            (0, 0, 120, true, false),
            (1, 100, 220, false, false),
            (2, 200, 302, false, true)
        ]
    );
}

#[test]
fn offsets_count_characters_not_bytes() {
    let text = format!("{}. {}", "é".repeat(50), "ñ".repeat(60));
    let chunks = chunk_text_by_chars(&text, 80, 10, true);
    assert_eq!(
        bounds(&chunks),
        [(0, 0, 52, true, false), (1, 42, 112, false, true)]
    );
    assert_eq!(chunks[0].text, format!("{}. ", "é".repeat(50)));
    assert_eq!(chunks[0].char_count(), 52);
    assert_eq!(chunks[1].text.chars().count(), 70);
}

#[test]
fn token_chunks_match_upstream_vectors() {
    let words: Vec<String> = (0..25).map(|i| format!("w{i}")).collect();
    assert_eq!(
        bounds(&chunk_text_by_tokens(&words.join(" "), 10, 3)),
        [
            (0, 0, 29, true, false),
            (1, 21, 57, false, false),
            (2, 46, 85, false, false),
            (3, 74, 89, false, true)
        ]
    );
    let sentences = "One two three. Four five six seven. Eight nine ten eleven twelve.";
    assert_eq!(
        bounds(&chunk_text_by_tokens(sentences, 4, 1)),
        [
            (0, 0, 36, true, false),
            (1, 15, 35, false, false),
            (2, 29, 50, false, false),
            (3, 47, 65, false, true)
        ]
    );
}

#[test]
fn chunking_always_makes_forward_progress() {
    let text = "abcdefghijklmnopqrstuvwxyz".repeat(4);
    for overlap in [10, 11, 50] {
        let chunks = chunk_text_by_chars(&text, 10, overlap, true);
        assert!(chunks.windows(2).all(|w| w[1].start_char > w[0].start_char));
        assert_eq!(chunks.last().unwrap().end_char, 104);
    }
    // A sentence boundary right after the start used to move `start` backwards.
    let dense = "a. ".repeat(80);
    let chunks = chunk_text_by_chars(&dense, 120, 110, true);
    assert!(chunks.windows(2).all(|w| w[1].start_char > w[0].start_char));
    assert!(chunks.last().unwrap().is_last);

    let words: Vec<String> = (0..30).map(|i| format!("w{i}")).collect();
    let chunks = chunk_text_by_tokens(&words.join(" "), 5, 5);
    assert!(chunks.windows(2).all(|w| w[1].start_char > w[0].start_char));
    assert!(chunks.last().unwrap().is_last);
    assert!(!chunk_text_by_chars("abc", 0, 0, true).is_empty());
}

#[test]
fn chunk_info_counts() {
    let chunk = ChunkInfo {
        index: 0,
        start_char: 0,
        end_char: 33,
        text: "The quick brown fox jumps over it".to_owned(),
        is_first: true,
        is_last: true,
    };
    assert_eq!(chunk.char_count(), 33);
    assert_eq!(chunk.approx_token_count(), 7);
}

// -- dedup ------------------------------------------------------------------------

#[test]
fn entities_deduplicate_by_name_and_type_keeping_the_highest() {
    assert!(deduplicate_entities(Vec::new()).is_empty());
    let deduped = deduplicate_entities(vec![
        entity("John", "PERSON", 0.7),
        entity("Acme", "ORGANIZATION", 0.8),
        entity("john ", "PERSON", 0.9),
        entity("JOHN", "PERSON", 0.9),
        entity("John", "ORGANIZATION", 0.5),
    ]);
    let summary: Vec<(&str, &str, f64)> = deduped
        .iter()
        .map(|e| (e.name.as_str(), e.entity_type.as_str(), e.confidence))
        .collect();
    assert_eq!(
        summary,
        [
            ("john ", "PERSON", 0.9),
            ("Acme", "ORGANIZATION", 0.8),
            ("John", "ORGANIZATION", 0.5)
        ]
    );
}

#[test]
fn relations_deduplicate_case_insensitively_on_endpoints() {
    assert!(deduplicate_relations(Vec::new()).is_empty());
    let deduped = deduplicate_relations(vec![
        relation("John", "Acme", "WORKS_AT", 0.7),
        relation("john", "ACME", "WORKS_AT", 0.9),
        relation("John", "Acme", "works_at", 0.5),
    ]);
    assert_eq!(deduped.len(), 2);
    assert!((deduped[0].confidence - 0.9).abs() < 1e-9);
}

#[test]
fn chunk_result_and_result_conversion() {
    let chunk = ChunkInfo {
        index: 0,
        start_char: 0,
        end_char: 4,
        text: "test".to_owned(),
        is_first: true,
        is_last: true,
    };
    let chunk_result = StreamingChunkResult {
        chunk,
        result: ExtractionResult {
            entities: vec![entity("John", "PERSON", 0.9)],
            relations: vec![relation("John", "Acme", "WORKS_AT", 0.9)],
            ..ExtractionResult::default()
        },
        success: true,
        error: None,
        duration_ms: 0.0,
    };
    assert_eq!(chunk_result.entity_count(), 1);
    assert_eq!(chunk_result.relation_count(), 1);

    let streamed = StreamingExtractionResult {
        entities: chunk_result.result.entities.clone(),
        relations: chunk_result.result.relations.clone(),
        chunk_results: vec![chunk_result],
        ..StreamingExtractionResult::default()
    };
    let result = streamed.to_extraction_result(Some("test".to_owned()));
    assert_eq!(result.entity_count(), 1);
    assert_eq!(result.relation_count(), 1);
    assert!(result.preferences.is_empty());
    assert_eq!(result.source_text.as_deref(), Some("test"));
}

// -- extractor ----------------------------------------------------------------------

/// Finds "Ada" at offset 10 of each chunk, fails on chunks containing "boom",
/// and records the options it saw.
#[derive(Default)]
struct Probe {
    calls: AtomicUsize,
    preferences_requested: Mutex<Vec<Option<bool>>>,
}

#[async_trait]
impl EntityExtractor for Probe {
    async fn extract(
        &self,
        text: &str,
        options: &ExtractOptions,
    ) -> MemoryResult<ExtractionResult> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.preferences_requested
            .lock()
            .unwrap()
            .push(options.extract_preferences);
        if text.contains("boom") {
            return Err(MemoryError::provider("chunk failed: SYNTH-SECRET body"));
        }
        Ok(ExtractionResult {
            entities: vec![ExtractedEntity {
                start_pos: Some(10),
                end_pos: Some(13),
                ..entity("Ada", "PERSON", 0.9)
            }],
            relations: vec![relation("Ada", "Acme", "WORKS_AT", 0.8)],
            preferences: vec![ExtractedPreference::default()],
            source_text: Some(text.to_owned()),
        })
    }
}

#[test]
fn streaming_extractor_defaults() {
    let streamer = StreamingExtractor::new(Arc::new(Probe::default()));
    assert_eq!(streamer.chunk_size, 4000);
    assert_eq!(streamer.overlap, 200);
    assert!(!streamer.chunk_by_tokens);
    assert!(streamer.split_on_sentences);

    let tokens = create_streaming_extractor(Arc::new(Probe::default()), None, None, true);
    assert_eq!((tokens.chunk_size, tokens.overlap), (1000, 50));
    let custom = create_streaming_extractor(Arc::new(Probe::default()), Some(10), Some(2), false);
    assert_eq!(
        (custom.chunk_size, custom.overlap, custom.chunk_by_tokens),
        (10, 2, false)
    );
    let options = StreamingOptions::default();
    assert!(options.extract_relations && options.deduplicate);
}

#[test]
fn chunk_document_follows_the_settings() {
    let mut streamer = StreamingExtractor::new(Arc::new(Probe::default()));
    streamer.chunk_size = 100;
    streamer.overlap = 10;
    let chunks = streamer.chunk_document(&"A".repeat(250));
    assert!(chunks.len() > 1);
    assert!(chunks[0].is_first && chunks.last().unwrap().is_last);

    streamer.chunk_by_tokens = true;
    streamer.chunk_size = 10;
    streamer.overlap = 2;
    let words: Vec<String> = (0..50).map(|i| format!("word{i}")).collect();
    assert!(streamer.chunk_document(&words.join(" ")).len() > 1);
}

#[tokio::test]
async fn offsets_shift_by_the_chunk_start() {
    let probe = Arc::new(Probe::default());
    let streamer = StreamingExtractor::new(probe.clone());
    let text = "x".repeat(9000);
    let results: Vec<StreamingChunkResult> = streamer
        .extract_streaming(&text, &StreamingOptions::default())
        .collect()
        .await;
    assert_eq!(results.len(), 3);
    let starts: Vec<Option<i64>> = results
        .iter()
        .map(|r| r.result.entities[0].start_pos)
        .collect();
    assert_eq!(starts, [Some(10), Some(3810), Some(7610)]);
    assert_eq!(results[1].result.entities[0].end_pos, Some(3813));
    assert!(results[0].chunk.is_first && results[2].chunk.is_last);
    assert!(probe
        .preferences_requested
        .lock()
        .unwrap()
        .iter()
        .all(|requested| *requested == Some(false)));
}

#[tokio::test]
async fn streaming_reports_each_chunk_to_the_callback() {
    let seen: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let options = StreamingOptions {
        on_chunk_complete: Some(Arc::new(move |r: &StreamingChunkResult| {
            sink.lock().unwrap().push(r.chunk.index);
        })),
        ..StreamingOptions::default()
    };
    let mut streamer = StreamingExtractor::new(Arc::new(Probe::default()));
    streamer.chunk_size = 60;
    streamer.overlap = 10;
    let text = "This is a test sentence. ".repeat(10);
    let results: Vec<_> = streamer.extract_streaming(&text, &options).collect().await;
    assert_eq!(
        *seen.lock().unwrap(),
        (0..results.len()).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn extract_collects_stats_deduplicates_and_survives_failed_chunks() {
    let probe = Arc::new(Probe::default());
    let mut streamer = StreamingExtractor::new(probe.clone());
    streamer.chunk_size = 30;
    streamer.overlap = 5;
    streamer.split_on_sentences = false;
    let text = format!("{} boom {}", "a".repeat(40), "b".repeat(60));
    let progress: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = progress.clone();
    let options = StreamingOptions {
        on_progress: Some(Arc::new(move |done, total| {
            sink.lock().unwrap().push((done, total))
        })),
        ..StreamingOptions::default()
    };
    let result = streamer.extract(&text, &options).await;
    let stats = &result.stats;
    let chunks = streamer.chunk_document(&text).len();
    assert_eq!(stats.total_chunks, chunks);
    assert_eq!(stats.total_characters, text.chars().count());
    assert_eq!(stats.total_tokens_approx, 3);
    assert!(stats.failed_chunks > 0);
    assert_eq!(stats.successful_chunks + stats.failed_chunks, chunks);
    assert_eq!(stats.total_entities, stats.successful_chunks);
    assert_eq!(stats.total_relations, stats.successful_chunks);
    assert_eq!(stats.deduplicated_entities, 1);
    assert_eq!(result.entities.len(), 1);
    assert_eq!(result.relations.len(), 1);
    assert_eq!(result.chunk_results.len(), chunks);
    assert!(stats.total_duration_ms >= 0.0);
    let reported = progress.lock().unwrap().clone();
    assert_eq!(reported.len(), chunks);
    assert_eq!(*reported.last().unwrap(), (chunks, chunks));
    let failed = result.chunk_results.iter().find(|r| !r.success).unwrap();
    assert_eq!(failed.error.as_deref(), Some("provider error"));
    assert_eq!(
        failed.result.source_text.as_deref(),
        Some(failed.chunk.text.as_str())
    );

    let raw = streamer
        .extract(
            &text,
            &StreamingOptions {
                deduplicate: false,
                ..StreamingOptions::default()
            },
        )
        .await;
    assert_eq!(raw.entities.len(), raw.stats.successful_chunks);
    assert_eq!(raw.stats.deduplicated_entities, raw.entities.len());
}

#[tokio::test]
async fn extract_to_result_keeps_the_text_and_drops_preferences() {
    let streamer = StreamingExtractor::new(Arc::new(Probe::default()));
    let text = "This is a test sentence. ".repeat(10);
    let result = streamer
        .extract_to_result(&text, &StreamingOptions::default())
        .await;
    assert_eq!(result.source_text.as_deref(), Some(text.as_str()));
    assert!(result.preferences.is_empty());
    assert_eq!(result.entity_count(), 1);
}
