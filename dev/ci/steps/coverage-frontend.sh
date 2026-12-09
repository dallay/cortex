#!/usr/bin/env bash
# Frontend coverage gate shared by `just ci-coverage-frontend` and
# `make ci-coverage-frontend`. Thresholds come from the pipeline manifest.
set -euo pipefail

coverage_parent="${CORTEX_CI_TMPDIR:-${HOME}/.cache/cortex-ci}"
mkdir -p "$coverage_parent"
coverage_parent="$(cd "$coverage_parent" && pwd)"
coverage_dir="$(mktemp -d "$coverage_parent/cortex-frontend-coverage.XXXXXX")"
trap 'rm -rf "$coverage_dir"' EXIT

cd apps/rook/dashboard
pnpm exec vitest run --coverage --coverage.provider=v8 \
  --coverage.thresholds.statements="${CORTEX_FRONTEND_STATEMENTS:-83}" \
  --coverage.thresholds.branches="${CORTEX_FRONTEND_BRANCHES:-72}" \
  --coverage.thresholds.functions="${CORTEX_FRONTEND_FUNCTIONS:-79}" \
  --coverage.thresholds.lines="${CORTEX_FRONTEND_LINES:-84}" \
  --coverage.reporter=lcov --coverage.reporter=json \
  --coverage.reportsDirectory="$coverage_dir"
