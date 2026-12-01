#!/usr/bin/env bash
set -euo pipefail

jq -es -f .github/scripts/filter-semgrep-sarif.jq \
  reports/semgrep/semgrep-pr.sarif > reports/semgrep/semgrep-pr-filtered.tmp
mv reports/semgrep/semgrep-pr-filtered.tmp reports/semgrep/semgrep-pr-filtered.sarif
FINDINGS_COUNT=$(jq -e '[.runs[].results[]] | length' reports/semgrep/semgrep-pr-filtered.sarif)
if [ "$FINDINGS_COUNT" -eq 0 ]; then
  echo "No high-severity findings"
else
  echo "High-severity Semgrep findings detected: $FINDINGS_COUNT finding(s)"
  exit 1
fi