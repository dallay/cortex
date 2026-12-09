#!/usr/bin/env bash
# Run Clippy without blocking on findings.
#
# This is an exploratory aid, not a gate. The blocking gate is `clippy`, which
# passes `-D warnings` and fails the build. Shared by `just clippy-exploratory`
# and `make clippy-exploratory`.
set -uo pipefail

status=0
cargo clippy --workspace --all-targets -- -D warnings || status=$?

if [[ "$status" -eq 0 ]]; then
  printf '\033[0;32m%s\033[0m\n' 'Clippy exploratory run: no findings'
else
  printf '\033[0;33m%s\033[0m\n' \
    'Clippy exploratory run: findings reported; this command does not block.'
fi
exit 0
