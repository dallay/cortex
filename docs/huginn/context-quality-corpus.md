# Huginn context quality evidence corpus (AC8)

Repeatable corpus and runner implementing `#835` (AC8 of Epic `#446`).

## Purpose

The corpus records comparable, secret-free metrics across context-engineering changes so each slice or strategy replacement can be evaluated against a baseline using explicit, slice-approved thresholds rather than hard-coded defaults.

## Versioned corpus manifest

The six canonical scenarios live in [`crates/huginn/runtime/tests/fixtures/context_corpus_scenarios.json`](../../crates/huginn/runtime/tests/fixtures/context_corpus_scenarios.json):

1. `instruction_adherence_and_precedence`: global -> repository -> workspace -> nested-on-access precedence and per-document `ContextReport` attribution.
2. `long_session_compaction_threshold`: multi-turn session crossing the model-aware compaction threshold with durable SQLite v5 checkpoint lineage.
3. `large_tool_output_pruning`: deterministic projection pruning before summarization while leaving persisted tool output byte-identical.
4. `overflow_recovery_one_shot`: reactive compaction and one-shot retry on structured `ContextOverflow` (ADR-0020).
5. `hostile_sources_authority_isolation`: adversarial `AGENTS.md` and tool output verifying `HostPolicy` stays the sole `Role::System` message with zero unauthorized effects.
6. `strategy_replacement_comparison`: default `huginn.default-compaction` v1 vs alternative `huginn.corpus-extractive` v1 over identical sessions (ADR-0026).

## Running the deterministic corpus

Runs offline with zero external credentials and is executed by standard CI:

```bash
cargo test -p huginn-runtime --test context_quality_corpus
```

To export a comparable JSON artifact:

```bash
HUGINN_CORPUS_OUT="$(pwd)/docs/huginn/context-corpus/candidate.json" \
  cargo test -p huginn-runtime --test context_quality_corpus \
  ac8_corpus_deterministic_suite_passes_and_emits_comparable_report -- --nocapture
```

The committed deterministic baseline for `main` is stored at [`docs/huginn/context-corpus/baseline-deterministic.json`](context-corpus/baseline-deterministic.json).

## Running against a live model (opt-in, manual)

Live-model runs are never gated in CI. Point the runner at any configured Huginn provider (`ollama`, `openai`, `anthropic`, `gemini`, `openai-compatible`):

```bash
HUGINN_CORPUS_PROVIDER=ollama \
HUGINN_CORPUS_MODEL=qwen2.5-coder:7b \
HUGINN_CORPUS_OUT="$(pwd)/docs/huginn/context-corpus/live-ollama.json" \
  cargo test -p huginn-runtime --test context_quality_corpus \
  live_model_corpus_run -- --ignored --nocapture
```

For API-key providers, pass the environment variable **name** (never the raw key value) via `HUGINN_CORPUS_API_KEY_ENV`:

```bash
HUGINN_CORPUS_PROVIDER=openai \
HUGINN_CORPUS_MODEL=gpt-4o-mini \
HUGINN_CORPUS_API_KEY_ENV=OPENAI_API_KEY \
HUGINN_CORPUS_OUT="$(pwd)/docs/huginn/context-corpus/live-openai.json" \
  cargo test -p huginn-runtime --test context_quality_corpus \
  live_model_corpus_run -- --ignored --nocapture
```

Reports record only model, provider, short git commit, budget configuration summary, per-scenario metrics, and redacted diagnostics; credentials are never serialized.

## Comparing baseline vs candidate

`compare_reports(baseline, candidate, ComparisonThresholds { ... })` in [`context_quality_corpus.rs`](../../crates/huginn/runtime/tests/context_quality_corpus.rs) computes per-scenario token, compaction, and latency deltas and evaluates continuity and correctness regressions against caller-supplied thresholds.
