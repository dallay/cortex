#!/usr/bin/env python3
"""Tests for the interactive runner, logger, and menu dispatcher."""

from __future__ import annotations

import io
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "dev" / "cli"))

import logs
import run
import selector


class LogsTests(unittest.TestCase):
    def test_strip_ansi_removes_escape_codes(self) -> None:
        raw = "\033[0;32mHello\033[0m \033[1mWorld\033[0m"
        self.assertEqual(logs.strip_ansi(raw), "Hello World")

    def test_session_logger_writes_clean_files(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            session_path = Path(temp_dir)
            with logs.SessionLogger(session_dir=session_path) as logger:
                logger.write_line("backend", "\033[31mError message\033[0m")
                logger.write_line("dashboard", "Vite ready")

            backend_log = session_path / "backend.log"
            dashboard_log = session_path / "dashboard.log"

            self.assertTrue(backend_log.exists())
            self.assertTrue(dashboard_log.exists())
            self.assertEqual(backend_log.read_text(), "Error message\n")
            self.assertEqual(dashboard_log.read_text(), "Vite ready\n")


class RunDispatcherTests(unittest.TestCase):
    def test_explicit_valid_target_dispatches_direct(self) -> None:
        with patch("subprocess.run") as mock_run:
            mock_run.return_value.returncode = 0
            code = run.main(["backend"])
            self.assertEqual(code, 0)
            mock_run.assert_called_once()
            called_cmd = mock_run.call_args[0][0]
            self.assertEqual(called_cmd, ["cargo", "run", "-p", "rook"])

    def test_explicit_unknown_target_returns_error(self) -> None:
        output = io.StringIO()
        with patch("sys.stderr", output):
            code = run.main(["non-existent-app"])
        self.assertEqual(code, 2)
        self.assertIn("Unknown target", output.getvalue())

    def test_non_interactive_defaults_to_backend(self) -> None:
        with (
            patch("sys.stdin.isatty", return_value=False),
            patch("subprocess.run") as mock_run,
        ):
            mock_run.return_value.returncode = 0
            code = run.main([])
            self.assertEqual(code, 0)
            mock_run.assert_called_once()
            self.assertEqual(mock_run.call_args[0][0], ["cargo", "run", "-p", "rook"])

    def test_interactive_choice_dispatches(self) -> None:
        dummy_choice = selector.Option(
            key="custom",
            label="Custom",
            command=["echo", "hi"],
        )
        with (
            patch("sys.stdin.isatty", return_value=True),
            patch("run.select_menu", return_value=dummy_choice),
            patch("subprocess.run") as mock_run,
        ):
            mock_run.return_value.returncode = 0
            code = run.main([])
            self.assertEqual(code, 0)
            mock_run.assert_called_once_with(["echo", "hi"], cwd=ROOT)

    def test_interactive_cancellation_exits_cleanly(self) -> None:
        with (
            patch("sys.stdin.isatty", return_value=True),
            patch("run.select_menu", return_value=None),
        ):
            code = run.main([])
            self.assertEqual(code, 0)


if __name__ == "__main__":
    unittest.main()
