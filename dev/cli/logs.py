"""Session-based execution logging for Cortex processes.

Logs are written under ``tmp/dev-logs/<session>/``, which is gitignored.
Log files contain plain text without ANSI color escapes.
"""

from __future__ import annotations

import os
import re
from datetime import UTC, datetime
from pathlib import Path
from typing import IO

ROOT = Path(__file__).resolve().parents[2]
ANSI_ESCAPE = re.compile(r"\x1B(?:[@-Z\\-_]|\[[0-?]*[ -/]*[@-~])")


def strip_ansi(text: str) -> str:
    """Strip ANSI terminal escape sequences."""
    return ANSI_ESCAPE.sub("", text)


def create_session_dir(session_name: str | None = None) -> Path:
    """Create a new session directory in tmp/dev-logs/ and return its path."""
    stamp = datetime.now(UTC).strftime("%Y%m%dT%H%M%SZ")
    name = session_name or f"dev-{stamp}-{os.getpid()}"
    directory = ROOT / "tmp" / "dev-logs" / name
    directory.mkdir(parents=True, exist_ok=True)
    return directory


class SessionLogger:
    """Manages log files for child processes within a development session."""

    def __init__(self, session_dir: Path | None = None) -> None:
        self.session_dir = session_dir or create_session_dir()
        self._handles: dict[str, IO[str]] = {}

    def get_log_file(self, service_name: str) -> Path:
        return self.session_dir / f"{service_name}.log"

    def write_line(self, service_name: str, line: str) -> None:
        if service_name not in self._handles:
            path = self.get_log_file(service_name)
            self._handles[service_name] = path.open("a", encoding="utf-8")
        handle = self._handles[service_name]
        handle.write(strip_ansi(line) + ("\n" if not line.endswith("\n") else ""))
        handle.flush()

    def close(self) -> None:
        for handle in self._handles.values():
            try:
                handle.close()
            except OSError:
                pass
        self._handles.clear()

    def __enter__(self) -> SessionLogger:
        return self

    def __exit__(self, exc_type, exc_val, exc_tb) -> None:
        self.close()
