#!/usr/bin/env bash
# Build and verify a single source archive. No publishing or registry credentials.
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 || ( $# -eq 2 && "$2" != --fetch-registry ) ]]; then
    echo 'Usage: verify_rook_source_package.sh NEW_ABSOLUTE_STAGING_DIR [--fetch-registry]' >&2
    exit 2
fi
root=$(git rev-parse --show-toplevel)
# Cargo commands run outside the checkout: pin the same toolchain explicitly
# rather than inheriting the runner's older default Rust installation.
toolchain=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["toolchain"]["channel"])' "$root/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN="$toolchain"
staging=$1
if [[ "$staging" != /* || -e "$staging" || -L "$staging" ]]; then
    echo 'Staging directory must be a new absolute path outside the source checkout.' >&2
    exit 2
fi
python3 - "$root" "$staging" <<'PY'
from pathlib import Path
import sys
if Path(sys.argv[2]).resolve().is_relative_to(Path(sys.argv[1]).resolve()):
    raise SystemExit('Staging directory cannot be in the source checkout')
PY
mkdir "$staging"
export CARGO_TARGET_DIR="$staging/target"
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"
if [[ $# == 2 ]]; then
    python3 "$root/dev/ci/package_rook_source.py" --output "$staging/source" --fetch-registry
else
    python3 "$root/dev/ci/package_rook_source.py" --output "$staging/source"
fi
(
    cd "$staging/source"
    cargo package --locked --offline 2>&1 | tee "$staging/package.log"
)
if grep -F 'is yanked in registry' "$staging/package.log"; then
    echo '::error::Source distribution has a yanked dependency; update the workspace lock before release.' >&2
    exit 1
fi
version=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["package"]["version"])' "$staging/source/Cargo.toml")
mkdir "$staging/extract"
tar -xzf "$CARGO_TARGET_DIR/package/dallay-rook-$version.crate" -C "$staging/extract"
archive_root="$staging/extract/dallay-rook-$version"
(
    cd "$staging"
    cargo install --locked --offline --path "$archive_root" --root "$staging/install"
    python3 "$root/dev/ci/smoke_rook_source_package.py" --staging "$staging"
)
