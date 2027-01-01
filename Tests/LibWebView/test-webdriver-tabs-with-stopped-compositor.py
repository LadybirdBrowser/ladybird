#!/usr/bin/env python3
#
# Copyright (c) 2027-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import contextlib
import importlib
import os
import signal
import subprocess
import sys
import tempfile
import threading

webdriver = importlib.import_module("test-webdriver-delete-session")
compositor = importlib.import_module("test-webdriver-compositor-reconnect")
navigation = importlib.import_module("test-webdriver-compositor-dies-as-a-process-connects")
png_pixel = importlib.import_module("test-webdriver-force-dark").png_pixel


def timed_out(signum, frame):
    raise TimeoutError("The browser stopped answering while the Compositor was stopped")


def process_state(pid):
    return subprocess.run(
        ["ps", "-o", "stat=", "-p", str(pid)], check=False, capture_output=True, text=True
    ).stdout.strip()


def running(pid):
    state = process_state(pid)
    return bool(state) and not state.startswith("Z")


@contextlib.contextmanager
def stopped(pid, driver, *, expect_exit=False):
    # A separate session hears EOF even if the test runner kills this process and its process group.
    resume = """
import contextlib, os, signal, sys
if not sys.stdin.read(1):
    with contextlib.suppress(ProcessLookupError):
        os.kill(int(sys.argv[1]), signal.SIGCONT)
    with contextlib.suppress(ProcessLookupError):
        os.killpg(int(sys.argv[2]), signal.SIGKILL)
"""
    with subprocess.Popen(
        [sys.executable, "-c", resume, str(pid), str(driver.pid)], stdin=subprocess.PIPE, start_new_session=True
    ) as guard:
        try:
            signal.alarm(30)
            os.kill(pid, signal.SIGSTOP)
            navigation.wait_until(lambda: process_state(pid).startswith("T"), "Compositor did not stop")
            yield
            if expect_exit:
                navigation.wait_until(lambda: not running(pid), "Stopped Compositor did not exit")
            else:
                assert process_state(pid).startswith("T"), "Compositor resumed or was replaced"
        finally:
            signal.alarm(0)
            with contextlib.suppress(ProcessLookupError):
                os.kill(pid, signal.SIGCONT)
            guard.communicate(b"done")


def exercise_tabs(driver, port, server, headless):
    capabilities = {"ladybird:headless": headless}
    status, payload, raw = webdriver.request(port, "POST", "/session", {"capabilities": {"alwaysMatch": capabilities}})
    assert status == 200, raw
    session = payload["value"]["sessionId"]

    def command(method, path, body=None):
        status, payload, raw = webdriver.request(port, method, f"/session/{session}/{path}", body)
        assert status == 200, raw
        return payload["value"]

    def switch(handle):
        command("POST", "window", {"handle": handle})

    def open_tab():
        return command("POST", "window/new", {"type": "tab"})["handle"]

    first = command("GET", "window")
    command("POST", "url", {"url": f"http://127.0.0.1:{server.server_port}/"})
    second = open_tab()
    switch(second)
    command("POST", "url", {"url": f"http://localhost:{server.server_port}/"})
    webdriver.wait_for_compositor(port, session)
    (gpu,) = compositor.descendants_named(driver.pid, "ladybird-gpu")
    with stopped(gpu, driver):
        new_tab = open_tab()
        switch(new_tab)
        compositor.execute(
            port,
            session,
            """
            document.documentElement.style.background = 'lime';
            const frame = document.createElement('iframe');
            frame.style.cssText = 'position:absolute;left:0;top:0;width:60px;height:60px;border:none';
            document.body.append(frame);
            frame.contentDocument.documentElement.style.background = 'blue';
        """,
        )
        switch(first)
        assert compositor.execute(port, session, "return document.title;") == "127.0.0.1"
        switch(open_tab())
        assert set(command("DELETE", "window")) == {first, second, new_tab}
        switch(first)
        assert set(command("DELETE", "window")) == {second, new_tab}
        switch(new_tab)

    image = compositor.take_screenshot(port, session)
    assert png_pixel(image, 20, 20) == (0, 0, 255)
    assert png_pixel(image, 20, 175) == (0, 255, 0)
    assert command("DELETE", "window") == [second]
    switch(second)
    with stopped(gpu, driver, expect_exit=True):
        switch(open_tab())
        compositor.execute(port, session, "document.documentElement.style.background = 'red';")
        os.kill(gpu, signal.SIGKILL)
    assert png_pixel(compositor.take_screenshot(port, session), 20, 20) == (255, 0, 0)
    (replacement,) = compositor.descendants_named(driver.pid, "ladybird-gpu")
    assert replacement != gpu
    assert command("DELETE", "window") == [second]
    switch(second)
    helpers = [
        pid
        for name in ("ladybird-render", "ladybird-net", "ladybird-image")
        for pid in compositor.descendants_named(driver.pid, name)
    ]
    with stopped(replacement, driver, expect_exit=True):
        assert command("DELETE", "window") == []
        navigation.wait_until(lambda: not any(map(running, helpers)), "Helpers outlived the last tab")


def main():
    signal.signal(signal.SIGALRM, timed_out)
    signal.signal(signal.SIGTERM, timed_out)
    headless = sys.platform != "linux"
    arguments = ["--headless"] if headless else []
    with (
        tempfile.TemporaryDirectory() as profile,
        webdriver.LocalHTTPServer(("127.0.0.1", 0), navigation.Handler) as server,
    ):
        driver, port = webdriver.launch_webdriver(
            sys.argv[1],
            *arguments,
            "--profile-path",
            profile,
            env=dict(os.environ, QT_QPA_PLATFORM="offscreen"),
            start_new_session=True,
        )
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            exercise_tabs(driver, port, server, headless)
        finally:
            driver.terminate()
            try:
                driver.wait(timeout=5)
            except subprocess.TimeoutExpired:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(driver.pid, signal.SIGKILL)
                driver.wait()
            server.shutdown()


if __name__ == "__main__":
    main()
