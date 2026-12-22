#!/usr/bin/env bash
# Publish only the two native smoke-tested images from this release run.
# Run under the per-registry concurrency queue with registry login already configured.
set -euo pipefail

fail() { printf '%s\n' "$*" >&2; exit 1; }
valid_digest() { [[ "$1" =~ ^sha256:[0-9a-f]{64}$ ]]; }

[[ "${VERSION:-}" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && "${TAG:-}" == "rook@v$VERSION" &&
   "${SHA:-}" =~ ^[0-9a-f]{40}$ ]] || fail 'Invalid verified Rook release context'
case "${REGISTRY:-}" in
  ghcr) name=ghcr.io/dallay/rook ;;
  dockerhub)
    [[ "${DOCKERHUB_USER:-}" =~ ^[a-z0-9][a-z0-9_-]*$ ]] || fail 'Invalid Docker Hub owner'
    name="docker.io/$DOCKERHUB_USER/rook"
    ;;
  *) fail 'Unsupported Rook registry' ;;
esac
architectures=(amd64 arm64)

# Verify BOTH checksum-bound artifacts, image config identities and labels
# before contacting the registry or writing any architecture staging tag.
configs=()
for arch in "${architectures[@]}"; do
  archive="images/container-rook-$arch/rook-$arch.tar"
  sidecar="$archive.sha256"
  [[ -f "$archive" && ! -L "$archive" && -f "$sidecar" && ! -L "$sidecar" ]] ||
    fail "Missing regular tested $arch image archive or checksum"
  expected="$(cat "$sidecar")"
  [[ "$expected" =~ ^[0-9a-f]{64}$ ]] || fail "Invalid $arch image checksum record"
  test "$(sha256sum "$archive" | awk '{print $1}')" = "$expected" ||
    fail "Tested $arch image archive checksum mismatch"
  image="rook:release-validation-$arch"
  docker load --input "$archive"
  metadata="$(docker image inspect --format '{{json .}}' "$image")"
  config="$(jq -er --arg arch "$arch" --arg sha "$SHA" --arg version "$VERSION" '
    select(.Os == "linux" and .Architecture == $arch and .Config.User == "rook" and
      .Config.Labels["org.opencontainers.image.revision"] == $sha and
      .Config.Labels["org.opencontainers.image.version"] == $version and
      .Config.Labels["org.opencontainers.image.source"] == "https://github.com/dallay/cortex")
    | .Id' <<< "$metadata")" || fail "Tested $arch image metadata mismatch"
  valid_digest "$config" || fail "Invalid $arch image config digest"
  configs+=("$config")
done
# Ensure the second load has not replaced the first image tag.
for i in 0 1; do
  image="rook:release-validation-${architectures[i]}"
  test "$(docker image inspect --format '{{json .}}' "$image" | jq -er .Id)" = "${configs[i]}" ||
    fail "Tested ${architectures[i]} image was replaced during load"
done
test "${configs[0]}" != "${configs[1]}" || fail 'Both platforms have an identical image config digest'

# Exit 3 means the registry explicitly reported a missing manifest.
# Never infer absence from auth, rate-limit, connection or other errors.
inspect_manifest() {
  local reference="$1" raw
  if raw="$(docker buildx imagetools inspect --raw "$reference" 2>&1)"; then
    printf '%s\n' "$raw"
  elif ! grep -Eiq 'denied|unauthorized|forbidden|rate.?limit|too many requests|timeout|connection|TLS|certificate' <<< "$raw" &&
       grep -Eiq 'manifest unknown|name unknown|: not found$|404 Not Found' <<< "$raw"; then
    return 3
  else
    printf '%s\n' "$raw" >&2
    return 1
  fi
}
manifest_digest() {
  local result
  result="$(docker buildx imagetools inspect "$1" --format '{{.Manifest.Digest}}')" || return 1
  valid_digest "$result" || return 1
  printf '%s\n' "$result"
}
verify_child() {
  local raw="$1" expected="$2"
  jq -e --arg config "$expected" '
    .schemaVersion == 2 and
    (.mediaType == "application/vnd.oci.image.manifest.v1+json" or
     .mediaType == "application/vnd.docker.distribution.manifest.v2+json") and
    .config.digest == $config and (.layers | type == "array")' <<< "$raw" >/dev/null ||
    fail 'Existing architecture manifest has different contents (config digest mismatch)'
}
verified_child_digest() {
  local reference="$1" expected="$2" digest raw
  digest="$(manifest_digest "$reference")" || fail "Cannot resolve architecture manifest digest: $reference"
  raw="$(inspect_manifest "$name@$digest")" || fail "Cannot read immutable child manifest: $digest"
  verify_child "$raw" "$expected"
  printf '%s\n' "$digest"
}

# Existing version tags are immutable. Verify the index itself and both
# digest-pinned child manifests against the tested configs, never tag a
# platform child as the version, and never permit extra/unknown platforms.
verify_index() {
  local ref="$1" expected_amd64="${2:-}" expected_arm64="${3:-}" raw i child child_raw
  index_digest="$(manifest_digest "$ref")" || fail 'Cannot resolve Rook version index digest'
  raw="$(inspect_manifest "$name@$index_digest")" || fail 'Cannot read immutable Rook version index'
  jq -e '
    .schemaVersion == 2 and
    (.mediaType == "application/vnd.oci.image.index.v1+json" or
     .mediaType == "application/vnd.docker.distribution.manifest.list.v2+json") and
    (.manifests | type == "array" and length == 2) and
    ([.manifests[].platform.architecture] | sort == ["amd64","arm64"]) and
    all(.manifests[]; .platform.os == "linux" and
      ((.platform.architecture == "arm64" and
        ((.platform.variant // "") == "" or .platform.variant == "v8")) or
       (.platform.architecture == "amd64" and
        ((.platform.variant // "") == "" or .platform.variant == "v1"))) and
      (.mediaType == "application/vnd.oci.image.manifest.v1+json" or
       .mediaType == "application/vnd.docker.distribution.manifest.v2+json") and
      (.digest | type == "string" and test("^sha256:[0-9a-f]{64}$"))) and
    (([.manifests[].digest] | unique | length) == 2)' <<< "$raw" >/dev/null ||
    fail 'Existing version is not an exact linux/amd64 + linux/arm64 index'
  index_children=()
  for i in 0 1; do
    child="$(jq -er --arg arch "${architectures[i]}" '.manifests[] | select(.platform.architecture == $arch) | .digest' <<< "$raw")"
    child_raw="$(inspect_manifest "$name@$child")" || fail "Cannot read index child manifest: $child"
    verify_child "$child_raw" "${configs[i]}"
    index_children+=("$child")
  done
  if [[ -n "$expected_amd64" || -n "$expected_arm64" ]]; then
    [[ "${index_children[0]}" == "$expected_amd64" && "${index_children[1]}" == "$expected_arm64" ]] ||
      fail 'Published index children do not match the two verified digest references'
  fi
  test "$(manifest_digest "$ref")" = "$index_digest" || fail 'Version reference changed during verification'
}

version_image="$name:$VERSION"
if inspect_manifest "$version_image" >/dev/null; then
  verify_index "$version_image"
else
  [[ "$?" == 3 ]] || fail 'Could not establish that the version is absent'
  # Preflight BOTH existing immutable architecture tags before any push.
  # A retry reuses any verified child manifest already uploaded.
  missing=()
  child_digests=()
  for i in 0 1; do
    arch="${architectures[i]}"
    arch_image="$name:$VERSION-$arch"
    if raw="$(inspect_manifest "$arch_image")"; then
      verify_child "$raw" "${configs[i]}"
      child_digests+=("$(verified_child_digest "$arch_image" "${configs[i]}")")
      missing+=(false)
    else
      [[ "$?" == 3 ]] || fail "Could not establish that $arch architecture tag is absent"
      child_digests+=("")
      missing+=(true)
    fi
  done
  for i in 0 1; do
    arch="${architectures[i]}"
    arch_image="$name:$VERSION-$arch"
    if [[ "${missing[i]}" == true ]]; then
      # Recheck absence immediately before a write; do not overwrite a tag
      # that appeared since preflight.
      if raw="$(inspect_manifest "$arch_image")"; then
        verify_child "$raw" "${configs[i]}"
      else
        [[ "$?" == 3 ]] || fail "Could not establish that $arch architecture tag is absent"
        docker tag "rook:release-validation-$arch" "$arch_image"
        docker push "$arch_image"
      fi
      child_digests[i]="$(verified_child_digest "$arch_image" "${configs[i]}")"
    fi
  done
  # The canonical tag is created only after both pushed/staged manifests
  # have been read back and checked against the exact local image configs.
  # Do not recreate an existing canonical tag, even on a retry.
  if inspect_manifest "$version_image" >/dev/null; then
    verify_index "$version_image" "${child_digests[0]}" "${child_digests[1]}"
  else
    [[ "$?" == 3 ]] || fail 'Could not establish that the version is absent'
    docker buildx imagetools create --tag "$version_image" \
      "$name@${child_digests[0]}" "$name@${child_digests[1]}"
    verify_index "$version_image" "${child_digests[0]}" "${child_digests[1]}"
  fi
fi

# Aliases must copy the complete immutable index, not the publisher host's
# image or the first child. The alias helper reads fresh remote Git tags.
aliases="$(bash "$(dirname "${BASH_SOURCE[0]}")/rook-docker-aliases.sh" "$TAG" "$VERSION")"
while IFS= read -r alias; do
  [[ -n "$alias" ]] || continue
  [[ "$alias" == latest || "$alias" == "${VERSION%.*}" ]] || fail 'Unexpected release alias'
  test "$(manifest_digest "$version_image")" = "$index_digest" || fail 'Version reference changed before alias update'
  docker buildx imagetools create --tag "$name:$alias" "$name@$index_digest"
  test "$(manifest_digest "$name:$alias")" = "$index_digest" || fail 'Alias does not reference the verified image index'
done <<< "$aliases"

printf 'Rook OCI index: %s@%s\nlinux/amd64: %s\nlinux/arm64: %s\n' \
  "$name" "$index_digest" "${index_children[0]}" "${index_children[1]}" | tee -a "${GITHUB_STEP_SUMMARY:?}"
