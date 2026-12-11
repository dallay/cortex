#!/usr/bin/env bash
# Rust coverage gate shared by `just ci-coverage-rust` and `make ci-coverage-rust`.
# The threshold comes from the pipeline manifest so the two interfaces and the
# workflow cannot disagree.
set -euo pipefail

threshold="${CORTEX_RUST_COVERAGE_MIN:-82}"
huginn_threshold="${CORTEX_HUGINN_COVERAGE_MIN:-93}"
coverage_parent="${CORTEX_CI_TMPDIR:-${HOME}/.cache/cortex-ci}"
mkdir -p "$coverage_parent"
coverage_parent="$(cd "$coverage_parent" && pwd)"
report="$(mktemp "$coverage_parent/cortex-rust-coverage.XXXXXX")"
trap 'rm -f "$report"' EXIT

cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --all-features \
  --exclude muninn-c1-exporter --exclude muninn-providers --exclude muninn \
  --exclude huginn --no-report
cargo llvm-cov -p muninn-providers -p muninn --no-report

spatial_fixture="${MUNINN_SPATIAL_FIXTURE_URI:-}"
if [[ -n "$spatial_fixture" ]]; then
  MUNINN_FIXTURE_URI="$spatial_fixture" cargo llvm-cov -p muninn-neo4j --test spatial_locations --no-report -- --ignored
else
  echo "Skipping muninn-neo4j spatial_locations: MUNINN_SPATIAL_FIXTURE_URI is not set." >&2
fi

cargo llvm-cov report --fail-under-lines "$threshold" --lcov --output-path "$report"

cargo llvm-cov -p huginn --all-targets --all-features \
  --fail-under-lines "$huginn_threshold" --show-missing-lines -- --test-threads=1
