#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# With no system facts cached in its profile, the browser launches the Compositor only once the system probe reports.
# A canvas that a page draws on and reads back before then has to wait for the Compositor, not lose what it drew.

import argparse
import importlib
import os
import shutil
import stat
import subprocess
import sys
import tempfile

from pathlib import Path

webdriver_helpers = importlib.import_module("test-webdriver-delete-session")

PROBE_DELAY_SECONDS = 2

SCRIPT = """
const canvas = document.createElement("canvas");
const context = canvas.getContext("2d");
context.fillStyle = "rgb(0, 128, 0)";
context.fillRect(0, 0, 1, 1);
const pixelOf2DCanvas = Array.from(context.getImageData(0, 0, 1, 1).data).join(",");
const gl = document.createElement("canvas").getContext("webgl");
if (!gl)
    return [pixelOf2DCanvas, "no WebGL context"];
gl.clearColor(0, 0, 1, 1);
gl.clear(gl.COLOR_BUFFER_BIT);
const pixel = new Uint8Array(4);
gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, pixel);
return [pixelOf2DCanvas, pixel.join(",")];
"""

WORKER_SCRIPT = """
const source = `
    const context = new OffscreenCanvas(1, 1).getContext("2d");
    const pixel = context.createImageData(1, 1);
    pixel.data.set([32, 112, 208, 255]);
    context.putImageData(pixel, 0, 0);
    postMessage(Array.from(context.getImageData(0, 0, 1, 1).data));
`;
return new Promise((resolve, reject) => {
    const worker = new Worker(URL.createObjectURL(new Blob([source], { type: "text/javascript" })));
    worker.onmessage = event => resolve(event.data);
    worker.onerror = event => reject(event.message);
});
"""


def link_or_copy(source, destination):
    # On macOS, deleting a hard link to a binary can make a program that's just starting from that binary take the
    # link's path as its own, and not find its libraries. Other tests start the browser meanwhile, so clone it instead.
    if sys.platform == "darwin":
        subprocess.run(["/bin/cp", "-c", source, destination], check=True)
        return
    try:
        os.link(source, destination)
    except OSError:
        shutil.copy2(source, destination)


def install_with_slow_probe(webdriver_binary, directory):
    # The browser finds its helpers next to the binary that launched it, so a copy of the install whose probe reports
    # late slows down only the browsers it launches. On Linux, a process knows its binary by its resolved path, so the
    # executables are linked rather than symlinked.
    executable_directory = Path(webdriver_binary).resolve().parent
    if executable_directory.parent.name == "Contents":
        source_root = executable_directory.parent.parent
        copied_directories = {Path("Contents"), Path("Contents/MacOS")}
    else:
        source_root = executable_directory.parent
        copied_directories = {Path("bin"), Path("libexec")}
    install = Path(directory) / source_root.name

    def mirror(relative):
        (install / relative).mkdir()
        for entry in (source_root / relative).iterdir():
            entry_relative = relative / entry.name
            if entry_relative in copied_directories:
                mirror(entry_relative)
            elif relative in copied_directories and relative.name != "Contents" and entry.name.startswith("ladybird"):
                link_or_copy(entry, install / entry_relative)
            else:
                (install / entry_relative).symlink_to(entry)

    mirror(Path("."))

    probes = [path for directory in copied_directories for path in [install / directory / "ladybird-probe"]]
    probes = [path for path in probes if path.exists()]
    assert probes, f"No ladybird-probe in {source_root}"
    for probe in probes:
        real_probe = source_root / probe.relative_to(install)
        probe.unlink()
        probe.write_text(f'#!/bin/sh\nsleep {PROBE_DELAY_SECONDS}\nexec "{real_probe}" "$@"\n')
        probe.chmod(probe.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return install / executable_directory.relative_to(source_root) / Path(webdriver_binary).name


def run_test(webdriver_binary, script, expected):
    with tempfile.TemporaryDirectory(prefix="ladybird-canvas-before-compositor-") as temporary:
        slow_webdriver_binary = install_with_slow_probe(webdriver_binary, temporary)
        # NB: Painting on the CPU decides the Compositor's features without the probe, so it doesn't wait for it.
        webdriver, port = webdriver_helpers.launch_webdriver(slow_webdriver_binary, "--headless", gpu_painting=True)
        try:
            session = webdriver_helpers.create_session(port)
            status, _, body = webdriver_helpers.request(port, "POST", f"/session/{session}/url", {"url": "about:blank"})
            assert status == 200, body
            status, payload, body = webdriver_helpers.request(
                port, "POST", f"/session/{session}/execute/sync", {"script": script, "args": []}
            )
            assert status == 200, body
            assert payload["value"] == expected, payload["value"]
            webdriver_helpers.request(port, "DELETE", f"/session/{session}")
        finally:
            webdriver.terminate()
            try:
                webdriver.wait(timeout=5)
            except subprocess.TimeoutExpired:
                webdriver.kill()
                webdriver.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    args = parser.parse_args()
    run_test(args.webdriver_binary, SCRIPT, ["0,128,0,255", "0,0,255,255"])
    run_test(args.webdriver_binary, WORKER_SCRIPT, [32, 112, 208, 255])
