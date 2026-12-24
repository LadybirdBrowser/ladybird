#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import fcntl
import os
import select
import signal
import struct
import subprocess
import sys
import termios
import time

from contextlib import contextmanager
from pathlib import Path


def set_pane_size(fd, rows, *, columns=80, pixels=True):
    width, height = (columns * 8, rows * 16) if pixels else (0, 0)
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, width, height))


def wait_for(fd, *parts):
    deadline = time.monotonic() + 20
    output = bytearray()
    offset = 0
    for part in parts:
        while (index := output.find(part, offset)) < 0:
            remaining = deadline - time.monotonic()
            assert remaining > 0 and select.select([fd], [], [], remaining)[0], (part, output[-1024:])
            data = os.read(fd, 4096)
            assert data, output[-1024:]
            output.extend(data)
        offset = index + len(part)
    return output


def wait_for_frame(fd, height):
    return wait_for(fd, f"a=T,f=24,s=640,v={height},".encode())


def log_paths(process):
    # A process ID can be the start of another one.
    return list(Path("/tmp").glob(f"ladybird-terminal-{process.pid}[.-]*log"))


@contextmanager
def terminal(binary, hidden, *, rows=24, columns=80, pixels=True, url="about:blank"):
    master, slave = os.openpty()
    try:
        set_pane_size(slave, rows, columns=columns, pixels=pixels)
        command = [binary, "--temporary-profile", "--headless=terminal"]
        if hidden:
            command.append("--hide-status-line")
        process = subprocess.Popen([*command, url], stdin=slave, stdout=slave, stderr=slave)
        try:
            yield master, process
            os.write(master, b"\x11")
            assert process.wait(timeout=10) == 0
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            for log in log_paths(process):
                log.unlink(missing_ok=True)
            for frame in Path("/tmp").glob(f"tty-graphics-protocol-ladybird-{process.pid}-*.rgb"):
                frame.unlink(missing_ok=True)
    finally:
        os.close(slave)
        os.close(master)


def test_status_line(binary, hidden):
    with terminal(binary, hidden) as (master, process):
        output = wait_for_frame(master, 384 if hidden else 368)
        assert (b"\x1b[24;1H" in output) == (not hidden), output

        set_pane_size(master, 30)
        process.send_signal(signal.SIGWINCH)
        output = wait_for_frame(master, 480 if hidden else 464)
        assert (b"\x1b[30;1H" in output) == (not hidden), output

        if hidden:
            for key in (b"\x1b", b"\r"):
                os.write(master, b"\x0c")
                output = wait_for_frame(master, 464)
                assert b"\x1b[30;1H" in output and b"Go to:" in output, output
                os.write(master, key)
                output = wait_for_frame(master, 480)
                assert b"\x1b[30;1H" not in output, output


def test_invalid_url(binary):
    with terminal(binary, hidden=True) as (master, process):
        wait_for_frame(master, 384)
        for key in (b"x", b"\x0c", None):
            os.write(master, b"\x0c")
            wait_for_frame(master, 368)
            os.write(master, b"\x7f" * len("about:blank") + b"not a url\r")
            wait_for(master, b"not a URL: not a url")
            start = time.monotonic()
            if key:
                os.write(master, key)
            if key == b"\x0c":
                wait_for(master, b"Go to: about:blank")
                os.write(master, b"\x1b")
            wait_for_frame(master, 384)
            assert (time.monotonic() - start < 4) == (key is not None)

        os.write(master, b"\x1b_ladybird;open;bad command url\x1b\\\x1b_ladybird;frames;whole\x1b\\")
        # A frame of the page's last size change can still arrive here, so a frame doesn't show that the commands ran.
        (log_path,) = log_paths(process)
        messages = (b"logging to ", b"not a URL: bad command url", b"sending whole frames")
        deadline = time.monotonic() + 20
        while not all(message in (log := log_path.read_bytes()) for message in messages):
            assert time.monotonic() < deadline, log
            time.sleep(0.01)
        output = wait_for_frame(master, 384)
        assert b"\x1b[24;1H" not in output, output


def test_one_row_prompt(binary, *, pixels):
    frame = b"a=T,f=24,s=640,v=16," if pixels else b"a=T,f=24,s=800,v=600,"
    with terminal(binary, hidden=True, rows=1, pixels=pixels) as (master, _):
        wait_for(master, frame)
        os.write(master, b"\x0cx")
        wait_for(master, b"Go to: about:blankx")
        os.write(master, b"\x1b[<0;1;1M\x1b[<0;1;1my")
        wait_for(master, b"Go to: about:blanky")
        os.write(master, b"\x1b")
        wait_for(master, frame)


def test_unknown_pixel_size(binary):
    with terminal(binary, hidden=True, pixels=False) as (master, process):
        frame = b"a=T,f=24,s=800,v=600,"
        wait_for(master, frame)
        os.write(master, b"\x0c")
        wait_for(master, b"Go to:", frame)
        os.write(master, b"\x1b")
        wait_for(master, b"\x1b[2J", frame)
        set_pane_size(master, 30, pixels=False)
        process.send_signal(signal.SIGWINCH)
        wait_for(master, b"\x1b[14t", frame)


def wait_for_new_url(fd, old_url, ending):
    deadline = time.monotonic() + 20
    while True:
        os.write(fd, b"\x0c")
        output = wait_for(fd, b"Go to: ", "\u2588".encode())
        url = output.split(b"Go to: ")[1].split("\u2588".encode())[0]
        os.write(fd, b"\x1b")
        wait_for(fd, b"\x1b[2J")
        if url != old_url and url.endswith(ending):
            return url
        assert time.monotonic() < deadline, url


def test_mouse_with_unknown_pixel_size(binary):
    handlers = "onload=location.hash=0 onmousedown=location.hash+=event.x onwheel=location.hash+=event.x"
    url = f"data:text/html,<body {handlers}>"
    with terminal(binary, hidden=True, columns=200, pixels=False, url=url) as (master, _):
        page_url = wait_for_new_url(master, None, b"#0")
        for report in ("\x1b[<0;{0};101M\x1b[<0;{0};101m", "\x1b[<65;{0};101M"):
            os.write(master, b"\x0c")
            wait_for(master, b"Go to:")
            # A lone ESC would run into the report before it.
            os.write(master, report.format(101).encode() + b"\x1b[27u")
            wait_for(master, b"\x1b[2J")
            os.write(master, report.format(201).encode())
            new_url = wait_for_new_url(master, page_url, b"200")
            assert new_url == page_url + b"200", new_url
            page_url = new_url


if __name__ == "__main__":
    test_status_line(sys.argv[1], hidden=False)
    test_status_line(sys.argv[1], hidden=True)
    test_invalid_url(sys.argv[1])
    test_one_row_prompt(sys.argv[1], pixels=True)
    test_one_row_prompt(sys.argv[1], pixels=False)
    test_unknown_pixel_size(sys.argv[1])
    test_mouse_with_unknown_pixel_size(sys.argv[1])
