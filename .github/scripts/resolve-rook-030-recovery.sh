#!/usr/bin/env bash
# Resolve the one-off verified Rook 0.3.0 recovery context.
set -euo pipefail

output() {
  printf '%s=%s\n' "$1" "$2" >> "$GITHUB_OUTPUT"
}

if [[ "$EVENT_NAME" != "workflow_dispatch" || "$GITHUB_REPOSITORY" != "dallay/cortex" ||
      "$GITHUB_REF" != "refs/heads/main" || "$INPUT_RELEASE_TAG" != "rook@v0.3.0" ]]; then
  echo 'Recovery is limited to the original Rook 0.3.0 tag on canonical main.' >&2
  exit 1
fi
verified="$(bash .github/scripts/resolve-published-release.sh "$INPUT_RELEASE_TAG")"
test "$(jq -r .sha <<< "$verified")" = '0e8331f24e96f3b4e11892790020f2792f4a3186'
output recover_rook_030 true
output release_pipeline_requested false
case "$DRY_RUN" in
  true) output publish_requested false ;;
  false) output publish_requested true ;;
  *) echo 'Invalid recovery dry-run mode' >&2; exit 1 ;;
esac
output rook_release_created true
output rook_release_version 0.3.0
output rook_release_tag "$INPUT_RELEASE_TAG"
output rook_release_sha "$(jq -r .sha <<< "$verified")"
output muninn_release_created false
output huginn_release_created false
