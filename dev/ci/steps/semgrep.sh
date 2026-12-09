#!/usr/bin/env bash
# Semgrep gate shared by `just ci-semgrep` and `make ci-semgrep`.
set -euo pipefail

mkdir -p tmp/ci-reports/semgrep
report=tmp/ci-reports/semgrep/semgrep-local.sarif
export TMPDIR="${CORTEX_CI_TMPDIR:-${HOME}/.cache/cortex-ci}"
mkdir -p "$TMPDIR"
evidence_dir="$(mktemp -d "${TMPDIR}/semgrep-gate.XXXXXX")"
trap 'rm -rf "$evidence_dir"; rm -f "$report"' EXIT

TMPDIR="$TMPDIR" python3 .github/scripts/test-semgrep-path-exceptions.py
uv run --no-project --python 3.11 --with semgrep==1.126.0 --with 'setuptools<81' -- semgrep --version
uv run --no-project --python 3.11 --with semgrep==1.126.0 --with 'setuptools<81' -- python3 .github/scripts/check-semgrep-path-exceptions.py --output-dir "$evidence_dir"
uv run --no-project --python 3.11 --with semgrep==1.126.0 --with 'setuptools<81' -- semgrep scan --config p/rust --config p/dockerfile --config p/github-actions --severity ERROR --sarif --output "$report" .
jq -es -f .github/scripts/filter-semgrep-sarif.jq "$report" | jq -e '[.runs[].results[]] | length == 0'
