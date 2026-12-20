#!/usr/bin/env bash
# Package the verified release archives without running npm lifecycle scripts.
set -euo pipefail

version="$1"
archives="$2"
out="$3"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
mkdir -p "$out"
out="$(cd "$out" && pwd -P)"
archives="$(cd "$archives" && pwd -P)"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

for package in rook rook-darwin-arm64 rook-darwin-x64 rook-linux-x64 rook-windows-x64; do
  target=''
  binary='rook'
  extension='tar.gz'
  case "$package" in
    rook) ;;
    rook-darwin-arm64) target='aarch64-apple-darwin' ;;
    rook-darwin-x64) target='x86_64-apple-darwin' ;;
    rook-linux-x64) target='x86_64-unknown-linux-gnu' ;;
    rook-windows-x64) target='x86_64-pc-windows-msvc'; binary='rook.exe'; extension='zip' ;;
  esac
  work="$stage/$package"
  cp -R "apps/rook/npm/$package" "$work"
  actual="$(node -p 'require(process.argv[1]).version' "$work/package.json")"
  test "$actual" = "$version"
  if [[ -z "$target" ]]; then
    node --check "$work/lib/index.js"
    node -e '
      const dependencies = require(process.argv[1]).optionalDependencies;
      const expected = ["darwin-arm64", "darwin-x64", "linux-x64", "windows-x64"];
      const required = expected.map((platform) => "@dallay/rook-" + platform);
      if (Object.keys(dependencies).length !== required.length ||
          required.some((name) => dependencies[name] !== process.argv[2])) process.exit(1);
    ' "$work/package.json" "$version"
  else
    stem="rook-$version-$target"
    archive="$stem.$extension"
    # Check only the expected archive, accepting either Unix LF or Windows CRLF.
    record="$(< "$archives/$archive.sha256")"
    record="${record%$'\r'}"
    expected="${record%% *}"
    if [[ ! "$expected" =~ ^[0-9a-f]{64}$ || "$record" != "$expected  $archive" ]]; then
      printf 'Invalid checksum record for %s\n' "$archive" >&2
      exit 1
    fi
    actual_hash="$(shasum -a 256 "$archives/$archive" | cut -d ' ' -f 1)"
    if [[ "$actual_hash" != "$expected" ]]; then
      printf 'Checksum mismatch for %s\n' "$archive" >&2
      exit 1
    fi
    mkdir -p "$work/bin"
    if [[ "$extension" == zip ]]; then
      unzip -p "$archives/$archive" "$stem/$binary" > "$work/bin/$binary"
    else
      tar -xOf "$archives/$archive" "$stem/$binary" > "$work/bin/$binary"
    fi
    test -s "$work/bin/$binary"
    chmod +x "$work/bin/$binary"
  fi
  # npm provenance and trusted-publishing checks require the canonical GitHub URL.
  node -e '
    const fs = require("node:fs");
    const file = process.argv[1];
    const pkg = JSON.parse(fs.readFileSync(file, "utf8"));
    if (pkg.name !== "@dallay/" + process.argv[2]) process.exit(1);
    pkg.repository = {type: "git", url: "git+https://github.com/dallay/cortex.git"};
    fs.writeFileSync(file, JSON.stringify(pkg, null, 2) + "\n");
  ' "$work/package.json" "$package"
  (cd "$stage" && npm pack --ignore-scripts --json --pack-destination "$out" "$work") > "$out/$package.json"
  jq -e --arg version "$version" --arg name "@dallay/$package" '
    length == 1 and .[0].version == $version and .[0].name == $name and
    (.[0].integrity | startswith("sha512-"))
  ' "$out/$package.json" >/dev/null
done
