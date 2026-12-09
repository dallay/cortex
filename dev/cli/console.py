"""Shared terminal formatting for the Cortex developer CLI.

The helpers honor ``NO_COLOR`` and only emit ANSI escapes when the target
stream is a terminal, so redirected output stays clean.
"""

from __future__ import annotations

import os
import sys
from typing import IO

RESET = "\033[0m"

STYLES = {
    "green": "\033[0;32m",
    "yellow": "\033[0;33m",
    "red": "\033[0;31m",
    "blue": "\033[0;34m",
    "cyan": "\033[0;36m",
    "magenta": "\033[0;35m",
    "bold": "\033[1m",
    "dim": "\033[2m",
}


def color_enabled(stream: IO[str] | None = None) -> bool:
    """Return whether ANSI styling should be emitted for ``stream``."""
    if os.environ.get("NO_COLOR"):
        return False
    force = os.environ.get("CLICOLOR_FORCE", "")
    if force and force != "0":
        return True
    target = stream or sys.stdout
    return bool(getattr(target, "isatty", lambda: False)())


def paint(text: str, *styles: str, stream: IO[str] | None = None) -> str:
    """Wrap ``text`` in the requested styles when color is enabled."""
    if not styles or not color_enabled(stream):
        return text
    prefix = "".join(STYLES[style] for style in styles if style in STYLES)
    if not prefix:
        return text
    return f"{prefix}{text}{RESET}"


def safe_char(char: str, fallback: str, stream: IO[str] | None = None) -> str:
    """Return ``char`` if ``stream`` can encode it, otherwise ``fallback``."""
    target = stream or sys.stdout
    encoding = getattr(target, "encoding", None) or "utf-8"
    try:
        char.encode(encoding)
        return char
    except (UnicodeEncodeError, LookupError):
        return fallback
