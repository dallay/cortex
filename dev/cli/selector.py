"""Interactive terminal menu / selector for Cortex commands.

Kotlin Multiplatform style:
- Arrows up / down to navigate
- '/' to filter options
- Enter to select
- Esc or Ctrl-C to cancel
- In non-interactive contexts, returns None or default
"""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass
from typing import Sequence

try:
    from console import paint
except ImportError:
    from dev.cli.console import paint


@dataclass(frozen=True)
class Option:
    key: str
    label: str
    description: str = ""
    command: Sequence[str] = ()


def _read_char() -> str:
    """Read a single keypress or escape sequence from standard input."""
    if os.name == "nt":
        import msvcrt

        char = msvcrt.getch()
        if char in (b"\x00", b"\xe0"):
            next_char = msvcrt.getch()
            if next_char == b"H":
                return "\x1b[A"
            if next_char == b"P":
                return "\x1b[B"
            return f"\x1b[{next_char.decode('latin1', errors='ignore')}"
        return char.decode("latin1", errors="ignore")

    import termios
    import tty

    fd = sys.stdin.fileno()
    old_settings = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        ch1 = os.read(fd, 1).decode("utf-8", errors="ignore")
        if ch1 == "\x1b":
            import select

            r, _, _ = select.select([fd], [], [], 0.05)
            if r:
                rest = os.read(fd, 8).decode("utf-8", errors="ignore")
                return f"\x1b{rest}"
            return "\x1b"
        return ch1
    finally:
        termios.tcsetattr(fd, termios.TCSADRAIN, old_settings)


def select_menu(
    options: Sequence[Option],
    prompt: str = "Multiple modules are available to run, please choose:",
    stream=sys.stdout,
) -> Option | None:
    """Display an interactive selector and return the selected Option.

    Returns None if cancelled (Esc or Ctrl+C) or if stdin is not a TTY.
    """
    if not sys.stdin.isatty():
        return None

    selected_index = 0
    filter_text = ""
    is_filtering = False

    def filtered_options() -> list[Option]:
        if not filter_text:
            return list(options)
        query = filter_text.lower()
        return [
            opt
            for opt in options
            if query in opt.key.lower()
            or query in opt.label.lower()
            or query in opt.description.lower()
        ]

    # Save cursor, hide cursor
    stream.write("\033[?25l")
    stream.flush()

    rendered_lines = 0

    try:
        while True:
            current = filtered_options()
            if not current:
                selected_index = 0
            else:
                selected_index = max(0, min(selected_index, len(current) - 1))

            # Build buffer
            buf: list[str] = []
            buf.append(paint(prompt, "bold", "magenta", stream=stream))

            if is_filtering:
                buf.append(
                    f"Filter: {paint(filter_text, 'bold', 'yellow', stream=stream)}█"
                )

            for i, opt in enumerate(current):
                is_sel = i == selected_index
                prefix = paint("❯ ", "bold", "cyan", stream=stream) if is_sel else "  "
                label = (
                    paint(opt.label, "bold", "green", stream=stream)
                    if is_sel
                    else opt.label
                )
                desc = (
                    paint(f" ({opt.description})", "dim", stream=stream)
                    if opt.description
                    else ""
                )
                buf.append(f"{prefix}{label}{desc}")

            footer = paint(
                "↑ up  •  ↓ down  •  / filter  •  enter select  •  esc exit",
                "dim",
                stream=stream,
            )
            buf.append(footer)

            # Clear previous render
            if rendered_lines > 0:
                # Move up and clear lines
                stream.write(f"\033[{rendered_lines}A\r")
                for _ in range(rendered_lines):
                    stream.write("\033[2K\n")
                stream.write(f"\033[{rendered_lines}A\r")

            # Write new frame
            for line in buf:
                stream.write(line + "\n")
            stream.flush()
            rendered_lines = len(buf)

            # Read user input
            key = _read_char()

            if is_filtering:
                if key in ("\r", "\n"):
                    is_filtering = False
                elif key in ("\x1b", "\x03"):
                    # Esc cancels filter
                    filter_text = ""
                    is_filtering = False
                elif key in ("\x7f", "\x08", "\x1b[3~"):  # Backspace
                    filter_text = filter_text[:-1]
                elif len(key) == 1 and key.isprintable():
                    filter_text += key
                continue

            if key in ("\x1b[A", "k", "P"):  # Up arrow
                selected_index = (
                    (selected_index - 1) if selected_index > 0 else (len(current) - 1)
                )
            elif key in ("\x1b[B", "j", "N"):  # Down arrow
                selected_index = (
                    (selected_index + 1) if selected_index < (len(current) - 1) else 0
                )
            elif key == "/":
                is_filtering = True
            elif key in ("\r", "\n"):  # Enter
                if current:
                    return current[selected_index]
                return None
            elif key in ("\x1b", "\x03", "q"):  # Esc, Ctrl-C, q
                return None

    finally:
        # Show cursor again
        stream.write("\033[?25h")
        stream.flush()
