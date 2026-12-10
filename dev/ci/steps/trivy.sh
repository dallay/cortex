#!/usr/bin/env bash
# Trivy gate shared by `just ci-trivy` and `make ci-trivy`.
set -euo pipefail

if ! command -v trivy >/dev/null 2>&1; then
  echo "Trivy is required for the local CI security gate. Install Trivy and retry." >&2
  exit 127
fi

mkdir -p tmp/ci-reports/trivy
report=tmp/ci-reports/trivy/trivy-local.sarif
trap 'rm -f "$report"' EXIT
trivy fs --scanners vuln,misconfig --severity HIGH,CRITICAL --ignore-unfixed \
  --skip-dirs target --skip-dirs tmp --skip-dirs .opencode --skip-dirs .claude/worktrees \
  --skip-dirs node_modules --format sarif --output "$report" --exit-code 1 .
