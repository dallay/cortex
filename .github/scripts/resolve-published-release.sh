#!/usr/bin/env bash
# Resolve a published stable release from the current canonical checkout.
set -euo pipefail

tag="${1:-}"
pattern='^(rook|muninn)@v((0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*))$'
if [[ ! "$tag" =~ $pattern ]]; then
  echo 'Unsupported release tag (expected rook@vX.Y.Z or muninn@vX.Y.Z)' >&2
  exit 1
fi
product="${BASH_REMATCH[1]}"
version="${BASH_REMATCH[2]}"
encoded_tag="$(jq -rn --arg tag "$tag" '$tag | @uri')"
release="$(gh api "repos/dallay/cortex/releases/tags/$encoded_tag")"
if ! jq -e --arg tag "$tag" '
  .tag_name == $tag and .draft == false and .prerelease == false and
  (.published_at | type == "string" and length > 0)
' <<< "$release" >/dev/null; then
  echo 'Recovery requires a published stable release' >&2
  exit 1
fi

sha="$(git rev-parse --verify "refs/tags/$tag^{commit}")"
recorded="$(jq -r '.target_commitish // ""' <<< "$release")"
if [[ "$recorded" =~ ^[0-9a-f]{40}$ && "$recorded" != "$sha" ]]; then
  echo 'Release tag does not match the recorded target' >&2
  exit 1
fi
if ! git merge-base --is-ancestor "$sha" refs/remotes/origin/main; then
  echo 'Release commit is not reachable from main' >&2
  exit 1
fi
manifest_version="$(git show "$sha:apps/$product/Cargo.toml" |
  awk '/^\[/{package=($0=="[package]")}
       package && /^version = "/ {split($0,fields,"\""); print fields[2]}')"
if [[ "$manifest_version" != "$version" ]]; then
  echo 'Tag version does not match the manifest version' >&2
  exit 1
fi
jq -cn --arg product "$product" --arg version "$version" --arg tag "$tag" --arg sha "$sha" \
  '{product:$product, version:$version, tag:$tag, sha:$sha}'
