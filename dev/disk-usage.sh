#!/usr/bin/env bash
# Report local disk usage of build artifacts, Git objects, and tool caches.
# Shared by `just disk-usage` and `make disk-usage`.
set -euo pipefail

printf 'Filesystem:\n'
df -h . | tail -n 1
printf '\nRepository directories:\n'
du -sh .git target node_modules 2>/dev/null || true
printf '\nTool caches:\n'
du -sh "$HOME/.cache" "$HOME/.cargo/registry" "$HOME/.gradle" "$HOME/.local/share/pnpm" "$HOME/.rustup" 2>/dev/null || true
