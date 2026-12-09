#!/usr/bin/env bash
# Rust coverage gate shared by `just ci-coverage-rust` and `make ci-coverage-rust`.
# The threshold comes from the pipeline manifest so the two interfaces and the
# workflow cannot disagree.
set -euo pipefail

threshold="${CORTEX_RUST_COVERAGE_MIN:-82}"
coverage_parent="${CORTEX_CI_TMPDIR:-${HOME}/.cache/cortex-ci}"
mkdir -p "$coverage_parent"
report="$(mktemp "$coverage_parent/cortex-rust-coverage.XXXXXX")"
trap 'rm -f "$report"' EXIT

cargo llvm-cov clean --workspace
cargo llvm-cov --workspace --all-features \
  --exclude muninn-c1-exporter --exclude muninn-providers --exclude muninn \
  --exclude huginn --no-report
cargo llvm-cov -p muninn-providers -p muninn --no-report

if [[ -n "${MUNINN_FIXTURE_URI:-}" ]]; then
  cargo llvm-cov -p muninn-neo4j --test spatial_locations --no-report -- --ignored
else
  echo "Skipping muninn-neo4j spatial_locations: MUNINN_FIXTURE_URI is not set." >&2
fi

cargo llvm-cov report --fail-under-lines "$threshold" --lcov --output-path "$report"
