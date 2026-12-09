#!/usr/bin/env bash
# Report the largest top-level Cargo artifact directories before cleaning.
# Shared by `just target-size` and `make target-size`.
set -euo pipefail

if [[ ! -d target ]]; then
  echo "target/ does not exist — no local Cargo artifacts to measure"
  exit 0
fi

shopt -s nullglob
paths=(target target/*)
printf 'Cargo target size by directory (GiB):\n'
du -sk "${paths[@]}" | sort -n | tail -20 | awk '{ printf "%7.2f GiB  %s\n", $1 / 1048576, $2 }'
