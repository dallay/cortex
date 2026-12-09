#!/usr/bin/env bash
# Gitleaks gate shared by `just ci-gitleaks` and `make ci-gitleaks`.
set -euo pipefail

if ! command -v gitleaks >/dev/null 2>&1; then
  echo "Gitleaks is required for the local CI security gate. Install Gitleaks and retry." >&2
  exit 127
fi

base_ref="${CI_BASE_REF:-origin/main}"
if git rev-parse --verify --quiet "${base_ref}^{commit}" >/dev/null; then
  base_sha="$(git merge-base "$base_ref" HEAD)"
  log_opts="$base_sha..HEAD"
else
  echo "Required base ref '$base_ref' is unavailable. Set CI_BASE_REF to the PR target ref; refusing an incomplete Gitleaks range scan." >&2
  exit 2
fi

mkdir -p tmp/ci-reports/gitleaks
report=tmp/ci-reports/gitleaks/gitleaks-local.sarif
trap 'rm -f "$report"' EXIT
gitleaks git --config .gitleaks.toml --log-opts="$log_opts" \
  --report-format sarif --report-path "$report" --exit-code 1 .
