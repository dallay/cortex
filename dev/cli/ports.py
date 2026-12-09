#!/usr/bin/env python3
"""Cross-platform port inspection and process termination utility.

Works on Linux, macOS, and Windows.
Replaces shell pipelines like `lsof -ti :3773 | xargs kill -9`.
"""

from __future__ import annotations

import os
import re
import shutil
import signal
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "dev" / "cli"))

try:
    from console import paint
except ImportError:
    from dev.cli.console import paint


def _pids_from_lsof(port: int) -> set[int]:
    if not shutil.which("lsof"):
        return set()
    try:
        output = subprocess.check_output(
            ["lsof", "-ti", f":{port}"],
            text=True,
            stderr=subprocess.DEVNULL,
        )
        return {int(pid.strip()) for pid in output.splitlines() if pid.strip().isdigit()}
    except (subprocess.SubprocessError, OSError):
        return set()


def _pids_from_ss(port: int) -> set[int]:
    if not shutil.which("ss"):
        return set()
    try:
        output = subprocess.check_output(
            ["ss", "-lptn", f"sport = :{port}"],
            text=True,
            stderr=subprocess.DEVNULL,
        )
        pids: set[int] = set()
        for match in re.finditer(r"pid=(\d+)", output):
            pids.add(int(match.group(1)))
        return pids
    except (subprocess.SubprocessError, OSError):
        return set()


def _pids_from_netstat(port: int) -> set[int]:
    if not shutil.which("netstat"):
        return set()
    try:
        output = subprocess.check_output(
            ["netstat", "-ano"],
            text=True,
            stderr=subprocess.DEVNULL,
        )
        pids: set[int] = set()
        port_pattern = re.compile(rf":{port}\s+")
        for line in output.splitlines():
            line = line.strip()
            if not line or not port_pattern.search(line):
                continue
            parts = line.split()
            if parts and parts[-1].isdigit():
                pid = int(parts[-1])
                if pid > 0:
                    pids.add(pid)
        return pids
    except (subprocess.SubprocessError, OSError):
        return set()


def find_pids(port: int) -> set[int]:
    """Find all process IDs listening on or connected to `port`."""
    if os.name == "nt":
        return _pids_from_netstat(port)

    # POSIX preference: lsof -> ss -> netstat
    pids = _pids_from_lsof(port)
    if not pids:
        pids = _pids_from_ss(port)
    if not pids:
        pids = _pids_from_netstat(port)
    return pids


def kill_pids(pids: set[int], force: bool = True) -> int:
    """Kill given PIDs across platforms. Returns count of terminated processes."""
    killed = 0
    for pid in pids:
        if os.name == "nt":
            try:
                cmd = ["taskkill", "/PID", str(pid)]
                if force:
                    cmd.insert(1, "/F")
                res = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, check=False)
                if res.returncode == 0:
                    killed += 1
            except OSError:
                pass
        else:
            try:
                sig = getattr(signal, "SIGKILL", signal.SIGTERM) if force else signal.SIGTERM
                os.kill(pid, sig)
                killed += 1
            except ProcessLookupError:
                pass
            except PermissionError as error:
                print(paint(f"Permission denied killing PID {pid}: {error}", "red"), file=sys.stderr)
    return killed


def kill_port(port: int) -> bool | None:
    """Kill any process occupying `port`.

    Returns True if killed, None if nothing was running, False if kill failed.
    """
    pids = find_pids(port)
    if not pids:
        print(paint(f"Nothing running on :{port}", "yellow"))
        return None

    killed = kill_pids(pids, force=True)
    pid_str = ", ".join(str(p) for p in sorted(pids))
    if killed > 0:
        print(paint(f"Killed process on :{port} (PID {pid_str})", "green"))
        return True
    print(paint(f"Failed to kill process on :{port} (PID {pid_str})", "red"), file=sys.stderr)
    return False


def main(argv: list[str] | None = None) -> int:
    args = argv if argv is not None else sys.argv[1:]
    action = args[0] if args else "kill"

    if len(args) > 1:
        try:
            port = int(args[1])
            if not (1 <= port <= 65535):
                raise ValueError
        except ValueError:
            print(f"Invalid port: {args[1]}. Must be 1-65535", file=sys.stderr)
            return 2
    else:
        port = 3773

    if action == "kill":
        result = kill_port(port)
        return 0 if result is not False else 1
    elif action == "find":
        pids = find_pids(port)
        if pids:
            print(" ".join(str(p) for p in sorted(pids)))
            return 0
        return 1
    elif action == "check":
        pids = find_pids(port)
        return 0 if pids else 1
    else:
        print(f"Unknown action: {action}. Usage: ports.py [kill|find|check] [port]", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
