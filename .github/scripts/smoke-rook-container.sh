#!/usr/bin/env bash
# Verify the actual product image on a native Linux Docker engine without network access.
set -euo pipefail

image="${1:?image required}"
arch="${2:?architecture required}"
version="${3:?version required}"
[[ "$arch" == amd64 || "$arch" == arm64 ]]
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
test "$(docker version --format '{{.Server.Os}}/{{.Server.Arch}}')" = "linux/$arch"
test "$(docker image inspect --format '{{.Os}}/{{.Architecture}}' "$image")" = "linux/$arch"
test "$(docker image inspect --format '{{.Config.User}}' "$image")" = rook
test "$(docker run --rm --network none "$image" --version)" = "rook $version"

# The same synthetic fixture used in CI; never use real providers, credentials,
# persistent volumes, or a published host port.
test -f dev/test-configs/rook-minimal.toml
container="$(docker run --detach --network none \
  --mount "type=bind,source=$PWD/dev/test-configs/rook-minimal.toml,target=/app/config/rook.toml,readonly" \
  "$image")"
trap 'docker rm --force "$container" >/dev/null 2>&1 || true' EXIT
ready=false
for _ in {1..30}; do
  if health="$(docker exec "$container" curl --fail --silent --show-error --connect-timeout 2 --max-time 5 \
    --header 'Host: localhost' http://127.0.0.1:3773/health)"; then
    ready=true
    break
  fi
  sleep 1
done
if [[ "$ready" != true ]]; then
  docker logs "$container"
  exit 1
fi
jq -e --arg version "$version" '.app_name == "Rook" and .version == $version' <<< "$health" >/dev/null

dashboard_status="$(docker exec "$container" curl --silent --show-error --connect-timeout 2 --max-time 5 --output /dev/null \
  --write-out '%{http_code}' --header 'Host: localhost' http://127.0.0.1:3773/dashboard/)"
test "$dashboard_status" = 200
api_status="$(docker exec "$container" curl --silent --show-error --connect-timeout 2 --max-time 5 --output /dev/null \
  --write-out '%{http_code}' --header 'Host: localhost' http://127.0.0.1:3773/api/ci-unknown)"
test "$api_status" = 404
printf 'Rook %s linux/%s: non-root, health 200, dashboard 200, unknown API 404\n' "$version" "$arch"
