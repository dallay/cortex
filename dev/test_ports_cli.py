#!/usr/bin/env python3
"""Tests for the cross-platform ports utility."""

from __future__ import annotations

import io
import sys
import unittest
from pathlib import Path
from unittest.mock import MagicMock, patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "dev" / "cli"))

import ports


class PortsParserTests(unittest.TestCase):
    def test_lsof_parsing(self) -> None:
        output = "1234\n5678\n"
        with (
            patch("shutil.which", return_value="/usr/bin/lsof"),
            patch("subprocess.check_output", return_value=output),
        ):
            pids = ports._pids_from_lsof(3773)
            self.assertEqual(pids, {1234, 5678})

    def test_ss_parsing(self) -> None:
        output = """LISTEN 0 128 127.0.0.1:3773 0.0.0.0:* users:(("rook",pid=9988,fd=3))"""
        with (
            patch("shutil.which", return_value="/usr/bin/ss"),
            patch("subprocess.check_output", return_value=output),
        ):
            pids = ports._pids_from_ss(3773)
            self.assertEqual(pids, {9988})

    def test_netstat_windows_parsing(self) -> None:
        output = """
  Active Connections

  Proto  Local Address          Foreign Address        State           PID
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       840
  TCP    127.0.0.1:3773         0.0.0.0:0              LISTENING       4321
  TCP    127.0.0.1:4747         0.0.0.0:0              LISTENING       7788
"""
        with (
            patch("shutil.which", return_value="netstat.exe"),
            patch("subprocess.check_output", return_value=output),
        ):
            pids = ports._pids_from_netstat(3773)
            self.assertEqual(pids, {4321})


class KillPortTests(unittest.TestCase):
    def test_kill_port_when_nothing_running(self) -> None:
        out = io.StringIO()
        with (
            patch("ports.find_pids", return_value=set()),
            patch("sys.stdout", out),
        ):
            success = ports.kill_port(3773)
            self.assertFalse(success)
            self.assertIn("Nothing running on :3773", out.getvalue())

    def test_kill_port_posix_kills_pid(self) -> None:
        out = io.StringIO()
        with (
            patch("ports.find_pids", return_value={4321}),
            patch("os.name", "posix"),
            patch("os.kill") as mock_kill,
            patch("sys.stdout", out),
        ):
            success = ports.kill_port(3773)
            self.assertTrue(success)
            mock_kill.assert_called_once()
            self.assertIn("Killed process on :3773 (PID 4321)", out.getvalue())

    def test_kill_port_windows_calls_taskkill(self) -> None:
        out = io.StringIO()
        with (
            patch("ports.find_pids", return_value={4321}),
            patch("os.name", "nt"),
            patch("subprocess.run") as mock_run,
            patch("sys.stdout", out),
        ):
            mock_run.return_value.returncode = 0
            success = ports.kill_port(3773)
            self.assertTrue(success)
            mock_run.assert_called_once()
            cmd = mock_run.call_args[0][0]
            self.assertEqual(cmd, ["taskkill", "/F", "/PID", "4321"])
            self.assertIn("Killed process on :3773 (PID 4321)", out.getvalue())


class PortsCliTests(unittest.TestCase):
    def test_cli_dispatch_kill(self) -> None:
        with patch("ports.kill_port", return_value=True) as mock_kill:
            code = ports.main(["kill", "3773"])
            self.assertEqual(code, 0)
            mock_kill.assert_called_once_with(3773)

    def test_cli_dispatch_check_found(self) -> None:
        with patch("ports.find_pids", return_value={123}):
            code = ports.main(["check", "3773"])
            self.assertEqual(code, 0)

    def test_cli_dispatch_check_not_found(self) -> None:
        with patch("ports.find_pids", return_value=set()):
            code = ports.main(["check", "3773"])
            self.assertEqual(code, 1)

    def test_cli_dispatch_kill_failed(self) -> None:
        with patch("ports.kill_port", return_value=False):
            code = ports.main(["kill", "3773"])
            self.assertEqual(code, 1)

    def test_cli_invalid_port(self) -> None:
        err = io.StringIO()
        with patch("sys.stderr", err):
            code = ports.main(["kill", "not-a-port"])
            self.assertEqual(code, 2)
            self.assertIn("Invalid port", err.getvalue())


if __name__ == "__main__":
    unittest.main()
