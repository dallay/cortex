#!/usr/bin/env python3
"""Run dispatcher for Cortex.

Supports:
- Interactive selector when run in a TTY without arguments (Kotlin Multiplatform style).
- Direct execution when passed an argument (e.g. `python3 dev/cli/run.py rook`).
- Defaulting to `cargo run -p rook` in non-interactive (script/CI) environments.
"""

from __future__ import annotations

import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "dev" / "cli"))

from console import paint
from selector import Option, select_menu

OPTIONS = [
    Option(
        key="rook",
        label="Rook full stack",
        description="Backend + Dashboard with Hot Reload",
        command=[sys.executable, "dev/rook-dev.py"],
    ),
    Option(
        key="backend",
        label="Rook backend only",
        description="Cargo watch / API on :3773",
        command=["cargo", "run", "-p", "rook"],
    ),
    Option(
        key="dashboard",
        label="Rook dashboard only",
        description="Vue 3 + Vite dev server on :4747",
        command=["pnpm", "--filter", "@dallay/rook-dashboard", "run", "dev"],
    ),
    Option(
        key="huginn",
        label="Huginn coding agent",
        description="Interactive TUI / CLI",
        command=["cargo", "run", "-p", "huginn"],
    ),
    Option(
        key="website",
        label="Cortex website",
        description="Astro dev server",
        command=["pnpm", "--filter", "@dallay/cortex-website", "run", "dev"],
    ),
]

OPTIONS_BY_KEY = {opt.key: opt for opt in OPTIONS}
# Add handy aliases
OPTIONS_BY_KEY["all"] = OPTIONS_BY_KEY["rook"]
OPTIONS_BY_KEY["tui"] = OPTIONS_BY_KEY["huginn"]
OPTIONS_BY_KEY["web"] = OPTIONS_BY_KEY["website"]


def dispatch(option: Option) -> int:
    cmd = list(option.command)
    # Validate the primary executable exists
    if not shutil.which(cmd[0]) and not Path(cmd[0]).exists():
        print(paint(f"Error: command '{cmd[0]}' not found.", "red"), file=sys.stderr)
        return 127
    print(paint(f"Starting {option.label}...", "bold", "cyan"))
    try:
        return subprocess.run(cmd, cwd=ROOT).returncode
    except KeyboardInterrupt:
        return 130


def main(argv: list[str] | None = None) -> int:
    args = argv if argv is not None else sys.argv[1:]

    # Explicit argument dispatch
    if args:
        target = args[0].lower()
        if target in OPTIONS_BY_KEY:
            return dispatch(OPTIONS_BY_KEY[target])
        # If unknown, print usage
        available = ", ".join(sorted(set(OPTIONS_BY_KEY.keys())))
        print(
            paint(
                f"Unknown target: '{target}'. Available targets: {available}", "red"
            ),
            file=sys.stderr,
        )
        return 2

    # No argument: check if interactive TTY
    if sys.stdin.isatty():
        choice = select_menu(OPTIONS)
        if choice is None:
            print(paint("\nCancelled.", "dim"))
            return 0
        return dispatch(choice)

    # Non-interactive fallback: preserve backward compatibility (Rook backend)
    print(
        paint(
            "Non-interactive terminal detected: defaulting to Rook backend ('cargo run -p rook').",
            "dim",
        )
    )
    return dispatch(OPTIONS_BY_KEY["backend"])


if __name__ == "__main__":
    sys.exit(main())
