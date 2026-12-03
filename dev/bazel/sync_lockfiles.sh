#!/usr/bin/env bash
# Keep Crate Universe's repin out of ordinary, read-only Bazel invocations.
set -euo pipefail

if [[ $# != 1 || ( "$1" != --check && "$1" != --write ) ]]; then
    echo "Usage: bash dev/bazel/sync_lockfiles.sh {--check|--write}" >&2
    exit 2
fi

cd "$(git rev-parse --show-toplevel)"
locks=(Cargo.Bazel.lock MODULE.bazel.lock)
for lock in "${locks[@]}"; do
    if ! git ls-files --error-unmatch -- "$lock" >/dev/null 2>&1 || [[ ! -f "$lock" ]]; then
        echo "Missing or untracked Bazel lockfile: $lock" >&2
        exit 1
    fi
done
unset CARGO_BAZEL_REPIN CARGO_BAZEL_REPIN_ONLY REPIN

if [[ "$1" == --write ]]; then
    # Keep compatible locked crates; do not perform an unrelated dependency upgrade.
    CARGO_BAZEL_REPIN=workspace bazel mod deps --lockfile_mode=update
    # Persist the extension with its normal (non-repin) environment.
    bazel mod deps --lockfile_mode=update
fi

if ! bazel mod deps --lockfile_mode=error; then
    echo "Bazel dependency resolution failed. If the lockfiles are stale, run 'just bazel-sync' and commit the reviewed changes." >&2
    exit 1
fi

if [[ "$1" == --check ]]; then
    git diff --exit-code HEAD -- "${locks[@]}"
fi
