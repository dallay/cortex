//! `ExtractionConfig` deserializes missing fields to the upstream defaults
//! (agent-memory 0.9.0 `config/settings.py`).

use muninn_core::{ExtractionConfig, ExtractorType, MergeStrategy};

#[test]
fn an_empty_extraction_section_matches_the_defaults() {
    let parsed: ExtractionConfig = serde_json::from_str("{}").expect("empty section parses");
    assert_eq!(parsed, ExtractionConfig::default());
    assert_eq!(parsed.extractor_type, ExtractorType::Pipeline);
    assert_eq!(parsed.merge_strategy, MergeStrategy::Confidence);
}

#[test]
fn explicit_values_still_win() {
    let parsed: ExtractionConfig =
        serde_json::from_str(r#"{"extractor_type": "llm", "merge_strategy": "union"}"#)
            .expect("parses");
    assert_eq!(parsed.extractor_type, ExtractorType::Llm);
    assert_eq!(parsed.merge_strategy, MergeStrategy::Union);
}
