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
  # Authentication may use a dedicated collaborator, not the namespace owner.
  dockerhub) name=docker.io/dallay/rook ;;
  *) fail 'Unsupported Rook registry' ;;
esac
architectures=(amd64 arm64)

# Verify BOTH checksum-bound artifacts, image identities and labels
# before contacting the registry or writing any architecture staging tag.
image_ids=()
layer_counts=()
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
  metadata="$(docker image inspect --platform "linux/$arch" --format '{{json .}}' "$image")"
  image_id="$(jq -er --arg arch "$arch" --arg sha "$SHA" --arg version "$VERSION" '
    select(.Os == "linux" and .Architecture == $arch and .Config.User == "rook" and
      .Config.Labels["org.opencontainers.image.revision"] == $sha and
      .Config.Labels["org.opencontainers.image.version"] == $version and
      .Config.Labels["org.opencontainers.image.source"] == "https://github.com/dallay/cortex")
    | .Id' <<< "$metadata")" || fail "Tested $arch image metadata mismatch"
  valid_digest "$image_id" || fail "Invalid $arch image identity digest"
  image_ids+=("$image_id")
  layer_count="$(jq -er '.RootFS.Layers | select(type == "array" and length > 0) | length' <<< "$metadata")" ||
    fail "Missing tested $arch root filesystem layers"
  layer_counts+=("$layer_count")
done
# Ensure the second load has not replaced the first image tag.
for i in 0 1; do
  image="rook:release-validation-${architectures[i]}"
  test "$(docker image inspect --platform "linux/${architectures[i]}" --format '{{json .}}' "$image" | jq -er .Id)" = "${image_ids[i]}" ||
    fail "Tested ${architectures[i]} image was replaced during load"
done
test "${image_ids[0]}" != "${image_ids[1]}" || fail 'Both platforms have an identical image identity digest'

# Exit 3 means the registry explicitly reported a missing manifest.
# Never infer absence from auth, rate-limit, connection or other errors.
# Append a sentinel before command substitution so terminal LF bytes survive.
# Callers retaining the JSON must remove exactly that one final sentinel.
inspect_manifest() {
  local reference="$1" raw status
  if raw="$(docker buildx imagetools inspect --raw "$reference" 2>&1; status=$?; printf '.'; exit "$status")"; then
    printf '%s' "$raw"
    return 0
  fi
  raw="${raw%.}"
  if ! grep -Eiq 'denied|unauthorized|forbidden|rate.?limit|too many requests|timeout|connection|TLS|certificate' <<< "$raw" &&
     grep -Eiq 'manifest unknown|name unknown|: not found[[:space:]]*$|404 Not Found' <<< "$raw"; then
    return 3
  fi
  printf '%s\n' "$raw" >&2
  return 1
}
manifest_digest() {
  local result
  result="$(docker buildx imagetools inspect "$1" --format '{{.Manifest.Digest}}')" || return 1
  valid_digest "$result" || return 1
  printf '%s\n' "$result"
}
verify_child() {
  local raw="$1" expected="$2" layer_count="$3" digest="$4" manifest_verified=false
  # The classic image store returns the config hash as ImageInspect.Id; the
  # containerd store can return the requested platform's manifest hash instead.
  # In the latter case prove the complete immutable manifest bytes, not merely
  # the registry's claimed digest, before passing the same layer-count check.
  if [[ "$expected" == "$digest" ]]; then
    test "sha256:$(printf '%s' "$raw" | sha256sum | awk '{print $1}')" = "$expected" ||
      fail 'Existing architecture manifest bytes do not match the tested digest'
    manifest_verified=true
  fi
  jq -e --arg config "$expected" --argjson manifest_verified "$manifest_verified" --argjson layer_count "$layer_count" '
    .schemaVersion == 2 and
    (.mediaType == "application/vnd.oci.image.manifest.v1+json" or
     .mediaType == "application/vnd.docker.distribution.manifest.v2+json") and
    (.config.digest | type == "string" and test("^sha256:[0-9a-f]{64}$")) and
    ($manifest_verified or .config.digest == $config) and
    (.layers | type == "array" and length == $layer_count)' <<< "$raw" >/dev/null ||
    fail 'Existing architecture manifest has different contents (image identity or layer count mismatch)'
}
# BuildKit may put provenance in separate non-runnable unknown/unknown
# manifests. Accept only the documented attestation descriptors linked to a
# runnable child of this same index. Reject every other platform or descriptor.
verify_index_shape() {
  local raw="$1" platforms="$2"
  jq -e --argjson platforms "$platforms" '
    def digest: type == "string" and test("^sha256:[0-9a-f]{64}$");
    def image: .platform.os == "linux" and
      ((.platform.architecture == "arm64" and
        ((.platform.variant // "") == "" or .platform.variant == "v8")) or
       (.platform.architecture == "amd64" and
        ((.platform.variant // "") == "" or .platform.variant == "v1"))) and
      (.mediaType == "application/vnd.oci.image.manifest.v1+json" or
       .mediaType == "application/vnd.docker.distribution.manifest.v2+json");
    .schemaVersion == 2 and
    (.mediaType == "application/vnd.oci.image.index.v1+json" or
     .mediaType == "application/vnd.docker.distribution.manifest.list.v2+json") and
    (.manifests | type == "array") and
    ([.manifests[] | select(image) | .platform.architecture] | sort == $platforms) and
    (([.manifests[].digest] | unique | length) == (.manifests | length)) and
    ([.manifests[] | select(image) | .digest] as $images |
      all(.manifests[]; . as $m | (.digest | digest) and
        (image or
         (.platform.os == "unknown" and .platform.architecture == "unknown" and
          (.platform.variant // "") == "" and
          .mediaType == "application/vnd.oci.image.manifest.v1+json" and
          .annotations["vnd.docker.reference.type"] == "attestation-manifest" and
          ($images | index($m.annotations["vnd.docker.reference.digest"]) != null)))))' \
    <<< "$raw" >/dev/null || fail 'Image index has unexpected platforms or unassociated attestation descriptors'
}

# Check the actual digest-pinned attestation manifests too: association,
# documented artifact/legacy schema, and non-executable in-toto JSON layers.
verify_attestations() {
  local raw="$1" rows digest association manifest
  rows="$(jq -r '.manifests[] | select(.platform.os == "unknown") |
    [.digest, .annotations["vnd.docker.reference.digest"]] | @tsv' <<< "$raw")"
  while IFS=$'\t' read -r digest association; do
    [[ -n "$digest" ]] || continue
    manifest="$(inspect_manifest "$name@$digest")" || fail "Cannot read attestation manifest: $digest"
    manifest="${manifest%.}"
    jq -e --arg association "$association" '
      def digest: type == "string" and test("^sha256:[0-9a-f]{64}$");
      .schemaVersion == 2 and
      .mediaType == "application/vnd.oci.image.manifest.v1+json" and
      (.config.digest | digest) and
      (if .artifactType == "application/vnd.docker.attestation.manifest.v1+json" then
         .config.mediaType == "application/vnd.oci.empty.v1+json" and .subject.digest == $association
       else
         .artifactType == null and .config.mediaType == "application/vnd.oci.image.config.v1+json" and
         (.subject == null or .subject.digest == $association)
       end) and
      (.layers | type == "array" and length > 0) and
      all(.layers[]; .mediaType == "application/vnd.in-toto+json" and
        (.digest | digest) and (.size | type == "number" and . > 0) and
        (.annotations["in-toto.io/predicate-type"] | type == "string" and length > 0))' \
      <<< "$manifest" >/dev/null || fail "Invalid non-runnable attestation manifest: $digest"
  done <<< "$rows"
}
index_entries() {
  jq -r '.manifests[] | if .platform.os == "linux" then
    "image|\(.platform.architecture)|\(.digest)"
    else "attestation|\(.annotations["vnd.docker.reference.digest"])|\(.digest)" end' \
    <<< "$1" | sort
}

# A staging tag may be a single platform manifest or an index with that
# platform and its verified BuildKit provenance. Retain the whole staging
# index as an immutable source; selecting only its runtime child would
# discard the original provenance.
verified_stage() {
  local ref="$1" arch="$2" expected="$3" layer_count="$4" digest raw platform child child_raw entries
  digest="$(manifest_digest "$ref")" || fail "Cannot resolve architecture manifest digest: $ref"
  raw="$(inspect_manifest "$name@$digest")" || fail "Cannot read immutable architecture manifest: $digest"
  raw="${raw%.}"
  if jq -e '.manifests | type == "array"' <<< "$raw" >/dev/null; then
    platform="$(jq -cn --arg arch "$arch" '[$arch]')"
    verify_index_shape "$raw" "$platform"
    child="$(jq -er --arg arch "$arch" '.manifests[] | select(.platform.os == "linux" and .platform.architecture == $arch) | .digest' <<< "$raw")"
    child_raw="$(inspect_manifest "$name@$child")" || fail "Cannot read architecture child manifest: $child"
    child_raw="${child_raw%.}"
    verify_child "$child_raw" "$expected" "$layer_count" "$child"
    verify_attestations "$raw"
    entries="$(index_entries "$raw")"
  else
    verify_child "$raw" "$expected" "$layer_count" "$digest"
    entries="image|$arch|$digest"
  fi
  test "$(manifest_digest "$ref")" = "$digest" || fail 'Architecture tag changed during verification'
  jq -cn --arg source "$digest" --arg entries "$entries" '{source:$source, entries:$entries}'
}

# Existing version tags are immutable. Verify both runnable children against
# the tested configs and every linked attestation. On both creation and
# retry, require the exact verified union of both staging descriptor sets.
verify_index() {
  local ref="$1" expected_entries="${2:?verified staging union required}" raw i child child_raw actual_entries
  index_digest="$(manifest_digest "$ref")" || fail 'Cannot resolve Rook version index digest'
  raw="$(inspect_manifest "$name@$index_digest")" || fail 'Cannot read immutable Rook version index'
  raw="${raw%.}"
  verify_index_shape "$raw" '["amd64","arm64"]'
  index_children=()
  for i in 0 1; do
    child="$(jq -er --arg arch "${architectures[i]}" '.manifests[] | select(.platform.os == "linux" and .platform.architecture == $arch) | .digest' <<< "$raw")"
    child_raw="$(inspect_manifest "$name@$child")" || fail "Cannot read index child manifest: $child"
    child_raw="${child_raw%.}"
    verify_child "$child_raw" "${image_ids[i]}" "${layer_counts[i]}" "$child"
    index_children+=("$child")
  done
  verify_attestations "$raw"
  actual_entries="$(index_entries "$raw")"
  test "$actual_entries" = "$expected_entries" ||
    fail 'Published index digests or attestation links do not match both verified staging sources'
  test "$(manifest_digest "$ref")" = "$index_digest" || fail 'Version reference changed during verification'
}

version_image="$name:$VERSION"
if inspect_manifest "$version_image" >/dev/null; then
  # A retry cannot accept a partially composed index: both original stages
  # must still exist, and their full descriptor union must match exactly.
  stages=()
  for i in 0 1; do
    arch="${architectures[i]}"
    arch_image="$name:$VERSION-$arch"
    stage="$(verified_stage "$arch_image" "$arch" "${image_ids[i]}" "${layer_counts[i]}")" ||
      fail "Cannot verify $arch staging source for existing version index"
    stages+=("$stage")
  done
  expected_entries="$({ jq -er .entries <<< "${stages[0]}"; jq -er .entries <<< "${stages[1]}"; } | sort)"
  verify_index "$version_image" "$expected_entries"
else
  [[ "$?" == 3 ]] || fail 'Could not establish that the version is absent'
  # Preflight BOTH existing immutable architecture tags before any push.
  # A retry reuses any verified child manifest/index already uploaded.
  missing=()
  stages=()
  for i in 0 1; do
    arch="${architectures[i]}"
    arch_image="$name:$VERSION-$arch"
    if inspect_manifest "$arch_image" >/dev/null; then
      stages+=("$(verified_stage "$arch_image" "$arch" "${image_ids[i]}" "${layer_counts[i]}")")
      missing+=(false)
    else
      [[ "$?" == 3 ]] || fail "Could not establish that $arch architecture tag is absent"
      stages+=("")
      missing+=(true)
    fi
  done
  for i in 0 1; do
    arch="${architectures[i]}"
    arch_image="$name:$VERSION-$arch"
    if [[ "${missing[i]}" == true ]]; then
      # Recheck absence immediately before a write; do not overwrite a tag
      # that appeared since preflight.
      if inspect_manifest "$arch_image" >/dev/null; then
        stages[i]="$(verified_stage "$arch_image" "$arch" "${image_ids[i]}" "${layer_counts[i]}")"
        continue
      else
        [[ "$?" == 3 ]] || fail "Could not establish that $arch architecture tag is absent"
        docker tag "rook:release-validation-$arch" "$arch_image"
        docker push "$arch_image"
      fi
      stages[i]="$(verified_stage "$arch_image" "$arch" "${image_ids[i]}" "${layer_counts[i]}")"
    fi
  done
  source_amd64="$(jq -er .source <<< "${stages[0]}")"
  source_arm64="$(jq -er .source <<< "${stages[1]}")"
  expected_entries="$({ jq -er .entries <<< "${stages[0]}"; jq -er .entries <<< "${stages[1]}"; } | sort)"
  # The canonical tag is created only after both pushed/staged manifests
  # and their attestations have been read back. Never replace an existing
  # version. Compose from digest-pinned sources including their provenance.
  if inspect_manifest "$version_image" >/dev/null; then
    verify_index "$version_image" "$expected_entries"
  else
    [[ "$?" == 3 ]] || fail 'Could not establish that the version is absent'
    docker buildx imagetools create --tag "$version_image" \
      "$name@$source_amd64" "$name@$source_arm64"
    verify_index "$version_image" "$expected_entries"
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
