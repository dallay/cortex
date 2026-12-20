#!/usr/bin/env bash
# Compute floating aliases from current canonical tags. Run inside the
# publisher's per-registry concurrency group, immediately before writing.
set -euo pipefail

tag="${1:?release tag required}"
version="${2:?release version required}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "$tag" == "rook@v$version" ]]

tags="$(git ls-remote --exit-code --tags --refs --sort=-version:refname origin 'refs/tags/rook@v*')"
series="${version%.*}"
awk -v prefix="refs/tags/rook@v$series." -v series="$series" -v current="refs/tags/$tag" '
  $2 ~ /^refs\/tags\/rook@v[0-9]+\.[0-9]+\.[0-9]+$/ {
    if (index($2, prefix) == 1 && !seen_series++ && $2 == current) print series
    if (!seen_global++ && $2 == current) print "latest"
  }
' <<< "$tags"
