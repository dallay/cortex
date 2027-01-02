#!/usr/bin/env bash
# Build and verify a single source archive. No publishing or registry credentials.
set -euo pipefail

usage() {
    echo 'Usage: verify_rook_source_package.sh NEW_ABSOLUTE_STAGING_DIR [--fetch-registry] [--target-dir ABSOLUTE_TARGET_DIR]' >&2
    exit 2
}

if [[ $# -lt 1 ]]; then
    usage
fi
staging=$1
shift

fetch_registry=0
target_dir=''
while [[ $# -gt 0 ]]; do
    case "$1" in
        --fetch-registry)
            if [[ $fetch_registry -ne 0 ]]; then
                usage
            fi
            fetch_registry=1
            shift
            ;;
        --target-dir)
            if [[ $# -lt 2 || -n "$target_dir" || -z "$2" ]]; then
                usage
            fi
            target_dir=$2
            shift 2
            ;;
        *)
            usage
            ;;
    esac
done

root=$(git rev-parse --show-toplevel)
# Cargo commands run outside the checkout: pin the same toolchain explicitly
# rather than inheriting the runner's older default Rust installation.
toolchain=$(python3 -c 'import sys,tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["toolchain"]["channel"])' "$root/rust-toolchain.toml")
export RUSTUP_TOOLCHAIN="$toolchain"
if [[ "$staging" != /* || -e "$staging" || -L "$staging" ]]; then
    echo 'Staging directory must be a new absolute path outside the source checkout.' >&2
    exit 2
fi
python3 - "$root" "$staging" "$target_dir" <<'PY'
from pathlib import Path
import sys
root = Path(sys.argv[1]).resolve()
staging = Path(sys.argv[2]).resolve()
if staging.is_relative_to(root):
    raise SystemExit('Staging directory cannot be in the source checkout')
if sys.argv[3]:
    target = Path(sys.argv[3]).resolve()
    if target == Path('/'):
        raise SystemExit('Target directory cannot be filesystem root')
    if target.is_relative_to(staging) or staging.is_relative_to(target):
        raise SystemExit('Target directory must be disjoint from the staging directory')
PY
if [[ -n "$target_dir" ]]; then
    if [[ "$target_dir" != /* || -L "$target_dir" || ( -e "$target_dir" && ! -d "$target_dir" ) ]]; then
        echo 'Target directory must be an absolute non-symlink directory path.' >&2
        exit 2
    fi
fi
mkdir -m 700 "$staging"
if [[ -n "$target_dir" ]]; then
    mkdir -p "$target_dir"
    export CARGO_TARGET_DIR="$target_dir"
else
    export CARGO_TARGET_DIR="$staging/target"
fi
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0
export RUSTFLAGS="${RUSTFLAGS:-} -D warnings"
if [[ $fetch_registry -eq 1 ]]; then
    python3 "$root/dev/ci/package_rook_source.py" --output "$staging/source" --fetch-registry
else
    python3 "$root/dev/ci/package_rook_source.py" --output "$staging/source"
fi
# Clean any stale .crate archives or unpacked verification directories from a
# cached target directory so artifact upload only captures the current commit.
rm -rf "${CARGO_TARGET_DIR%/}/package"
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
    python3 "$root/dev/ci/smoke_rook_source_package.py"
)
