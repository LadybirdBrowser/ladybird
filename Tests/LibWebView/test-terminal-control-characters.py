#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import fcntl
import json
import os
import select
import struct
import subprocess
import sys
import tempfile
import termios
import time

from pathlib import Path

COLUMNS = 400
REPLACEMENT_CHARACTER = "\ufffd"
CONTROL_CHARACTERS = [chr(code_point) for code_point in [*range(0x01, 0x20), *range(0x7F, 0xA0)]]
# The line and paragraph separators, and the bidirectional embeddings, overrides, and isolates.
FORMATTING_CHARACTERS = [chr(code_point) for code_point in [*range(0x2028, 0x202F), *range(0x2066, 0x206A)]]
# A document's title has its ASCII whitespace collapsed.
TITLE_CHARACTERS = [c for c in CONTROL_CHARACTERS + FORMATTING_CHARACTERS if c not in "\t\n\f\r"]
# HTML's character references for 0x80 to 0x9F name other characters, so these are the ones markup can name.
MARKUP_CHARACTERS = [c for c in TITLE_CHARACTERS if not 0x80 <= ord(c) < 0xA0]
# ESC ends a paste or a command early, so it can't be part of one.
INPUT_CHARACTERS = [c for c in CONTROL_CHARACTERS + FORMATTING_CHARACTERS if c != "\x1b"]


def text_with(label, characters):
    return f"{label}-start " + "".join(f"{character}." for character in characters) + f" {label}-end"


def wait_for(fd, part):
    deadline = time.monotonic() + 20
    output = bytearray()
    while part not in output:
        remaining = deadline - time.monotonic()
        assert remaining > 0 and select.select([fd], [], [], remaining)[0], (part, output[-1024:])
        data = os.read(fd, 4096)
        assert data, output[-1024:]
        output.extend(data)
    return output


def check_shown(fd, label, characters):
    output = wait_for(fd, f"{label}-end".encode())
    shown = output[output.index(f"{label}-start".encode()) :].decode(errors="backslashreplace")
    expected = text_with(label, [REPLACEMENT_CHARACTER] * len(characters))
    assert shown.startswith(expected), (label, shown)


def run(binary, html, check):
    # The status line shows the URL too, so the page is a file, whose URL has none of its text.
    page = tempfile.NamedTemporaryFile("w", encoding="utf-8", suffix=".html")
    page.write(f"<!doctype html><meta charset=utf-8>{html}")
    page.flush()
    master, slave = os.openpty()
    process = None
    try:
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, COLUMNS, COLUMNS * 8, 24 * 16))
        command = [binary, "--temporary-profile", "--headless=terminal", Path(page.name).as_uri()]
        process = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave)
        check(master)
        os.write(master, b"\x11")
        assert process.wait(timeout=10) == 0
    finally:
        if process:
            if process.poll() is None:
                process.kill()
                process.wait()
            for pattern in (
                f"ladybird-terminal-{process.pid}*.log",
                f"tty-graphics-protocol-ladybird-{process.pid}-*.rgb",
            ):
                for path in Path("/tmp").glob(pattern):
                    path.unlink(missing_ok=True)
        os.close(slave)
        os.close(master)
        page.close()


def check_title_from_script(binary):
    title = json.dumps(text_with("script", TITLE_CHARACTERS))
    run(
        binary,
        f"<body><script>document.title = {title}</script>",
        lambda fd: check_shown(fd, "script", TITLE_CHARACTERS),
    )


def check_title_from_markup(binary):
    title = text_with("markup", [f"&#{ord(character)};" for character in MARKUP_CHARACTERS])
    run(binary, f"<title>{title}</title>", lambda fd: check_shown(fd, "markup", MARKUP_CHARACTERS))


def check_text_in_other_scripts(binary):
    title = "~ caf\u00e9 \u65e5\u672c \u05e9\u05dc\u05d5\u05dd \U0001f41e"
    run(binary, f"<title>{title}</title>", lambda fd: wait_for(fd, f" {title} \u2014 file:".encode()))


def check_notice(binary):
    def check(fd):
        wait_for(fd, b"ready \xe2\x80\x94 file:")
        os.write(fd, f"\x1b_ladybird;{text_with('notice', INPUT_CHARACTERS)}\x1b\\".encode())
        check_shown(fd, "notice", INPUT_CHARACTERS)

    run(binary, "<title>ready</title>", check)


def check_url_prompt(binary):
    def check(fd):
        wait_for(fd, b"ready \xe2\x80\x94 file:")
        os.write(fd, b"\x0c")
        wait_for(fd, b"Go to: ")
        os.write(fd, b"\x7f" * 200)
        os.write(fd, f"\x1b[200~{text_with('prompt', INPUT_CHARACTERS)}\x1b[201~".encode())
        check_shown(fd, "prompt", INPUT_CHARACTERS)
        os.write(fd, b"\x1b[27u")

    run(binary, "<title>ready</title>", check)


def main():
    for check in (
        check_title_from_script,
        check_title_from_markup,
        check_text_in_other_scripts,
        check_notice,
        check_url_prompt,
    ):
        check(sys.argv[1])


if __name__ == "__main__":
    main()
