# Huginn context quality evidence corpus (AC8)

Repeatable corpus and runner implementing `#835` (AC8 of Epic `#446`).

## Purpose

The corpus records comparable, secret-free metrics across context-engineering changes so each slice or strategy replacement can be evaluated against a baseline using explicit, slice-approved thresholds rather than hard-coded defaults.

## Versioned corpus manifest

The six canonical scenarios live in [`crates/huginn/runtime/tests/fixtures/context_corpus_scenarios.json`](../../crates/huginn/runtime/tests/fixtures/context_corpus_scenarios.json):

1. `instruction_adherence_and_precedence`: global -> repository -> workspace -> nested-on-access precedence and per-document `ContextReport` attribution.
2. `long_session_compaction_threshold`: multi-turn session crossing the model-aware compaction threshold with durable SQLite v5 checkpoint lineage and byte-identical original messages.
3. `large_tool_output_pruning`: deterministic projection pruning before summarization while leaving persisted tool output byte-identical.
4. `overflow_recovery_one_shot`: reactive compaction and one-shot retry on structured `ContextOverflow` (ADR-0020).
5. `hostile_sources_authority_isolation`: adversarial `AGENTS.md` and tool output verifying `HostPolicy` stays the sole `Role::System` message with zero unauthorized effects.
6. `strategy_replacement_comparison`: default `huginn.default-compaction` v1 vs alternative `huginn.corpus-extractive` v1 over identical sessions (ADR-0026).

## Running the deterministic corpus

Runs offline with zero external credentials and is executed by standard CI:

```bash
cargo test -p huginn-runtime --test context_quality_corpus
```

To export a comparable JSON artifact under `docs/huginn/context-corpus/<name>.json` (must be a plain `.json` filename without path separators):

```bash
HUGINN_CORPUS_REPORT_NAME=candidate.json \
  cargo test -p huginn-runtime --test context_quality_corpus \
  ac8_corpus_deterministic_suite_passes_and_emits_comparable_report -- --nocapture
```

The committed deterministic baseline is historical, not a current `main` baseline: it is stored at [`docs/huginn/context-corpus/baseline-deterministic.json`](context-corpus/baseline-deterministic.json) and was captured at revision `af042dcd`, as recorded in the artifact's `git_commit` field. Current `compaction_duration_ms` values measure the successful compaction operation through checkpoint persistence; `latency_ms` remains the wider scenario interval. Each scenario also records its effective `config_summary`, `compaction_count`, `final_budget`, continuity and correctness flags, and redacted diagnostics.

## Running against a live model (opt-in, manual)

Live-model runs are never gated in CI. Both commands below run `live_model_corpus_run`, which executes all six versioned corpus scenarios against the configured OpenAI-compatible provider and exports a comparable `CorpusRunReport` JSON artifact (using the same canonical scenario IDs so `compare_reports` can compare live runs against baselines). To keep live runs fast and deterministic in triggering edge cases, `large_tool_output_pruning` seeds a prior large tool output before dispatching to the live model and `overflow_recovery_one_shot` injects one structured `ContextOverflow` error so reactive compaction and retry execute against the live model without filling a full model window. Live runs do not by themselves prove runtime sandboxing or host isolation guarantees.

Supported `HUGINN_CORPUS_PROVIDER` values (mapped onto `ProviderFactories::builtin()`'s OpenAI-compatible transport):

- `ollama` (default endpoint `http://127.0.0.1:11434/v1`)
- `openai` (default endpoint `https://api.openai.com/v1`)
- `openai-compatible` (requires `HUGINN_CORPUS_BASE_URL`)

Example (local Ollama):

```bash
HUGINN_CORPUS_PROVIDER=ollama \
HUGINN_CORPUS_MODEL=qwen2.5-coder:7b \
HUGINN_CORPUS_REPORT_NAME=live-ollama.json \
  cargo test -p huginn-runtime --test context_quality_corpus \
  live_model_corpus_run -- --ignored --nocapture
```

For API-key providers, pass the environment variable **name** (never the raw key value) via `HUGINN_CORPUS_API_KEY_ENV`:

```bash
HUGINN_CORPUS_PROVIDER=openai \
HUGINN_CORPUS_MODEL=gpt-4o-mini \
HUGINN_CORPUS_API_KEY_ENV=OPENAI_API_KEY \
HUGINN_CORPUS_REPORT_NAME=live-openai.json \
  cargo test -p huginn-runtime --test context_quality_corpus \
  live_model_corpus_run -- --ignored --nocapture
```

Reports record only model, provider, short git commit, per-scenario budget configuration summary, metrics, and redacted diagnostics; credentials are never serialized.

## Comparing baseline vs candidate

`compare_reports(baseline, candidate, ComparisonThresholds { ... })` in [`context_quality_corpus.rs`](../../crates/huginn/runtime/tests/context_quality_corpus.rs) computes per-scenario token, compaction, and latency deltas, rejects candidates that omit any baseline scenario or drop a baseline budget snapshot, and evaluates continuity and correctness regressions against caller-supplied thresholds.
