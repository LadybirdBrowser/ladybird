#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import base64
import contextlib
import hashlib
import http.server
import json
import runpy
import subprocess
import tempfile
import threading
import time
import uuid
import zipfile

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))
extension_id = "optional@extensions.tests.ladybird.org"


@contextlib.contextmanager
def install_extension(profile, manifest, *, granted_permissions=()):
    config = profile / "config"
    config.mkdir()
    settings = {"configVariables": {"extensions.allow_unsigned": True}}
    (config / "Settings.json").write_text(json.dumps(settings))
    directory = profile / "data" / "Extensions"
    packages = directory / "Installed"
    packages.mkdir(parents=True)
    identifier = str(uuid.uuid4())
    package = packages / f"{identifier}.xpi"
    with zipfile.ZipFile(package, "w") as archive:
        archive.writestr("manifest.json", json.dumps(manifest))
        yield archive
    entry = {
        "name": manifest["name"],
        "version": manifest["version"],
        "id": manifest["browser_specific_settings"]["gecko"]["id"],
        "uuid": identifier,
        "packageDigest": base64.b64encode(hashlib.sha256(package.read_bytes()).digest()).decode(),
        "grantedPermissions": {"permissions": granted_permissions, "origins": []},
    }
    (directory / "InstalledExtensions.json").write_text(json.dumps({"extensionsV2": [entry]}))


def install(profile, *, startup=False):
    manifest = {
        "manifest_version": 3,
        "name": "Optional",
        "version": "1",
        "browser_specific_settings": {"gecko": {"id": extension_id}},
        "optional_permissions": ["storage", "userScripts"],
    }
    if startup:
        manifest.update(
            permissions=["tabs"],
            host_permissions=["http://127.0.0.1/*"],
            content_scripts=[{"matches": ["http://127.0.0.1/run*"], "js": ["content.js"]}],
            background={"scripts": ["background.js"]},
            options_ui={"page": "options.html", "open_in_tab": True},
            web_accessible_resources=[{"resources": ["status.html"], "matches": ["http://127.0.0.1/*"]}],
        )
    with install_extension(profile, manifest, granted_permissions=manifest["optional_permissions"]) as archive:
        if startup:
            archive.writestr("status.html", '<!doctype html><script src="status.js"></script>')
            archive.writestr("options.html", "<!doctype html><title>Options</title>")
            for name in ("background.js", "status.js", "first.js", "second.js", "content.js"):
                archive.write(Path(__file__).with_name("user-scripts") / name, name)


@contextlib.contextmanager
def browser(webdriver_binary, profile):
    process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", str(profile))
    session = None
    try:
        session = helpers["create_session"](port)

        def command(path, **body):
            status, payload, raw = helpers["request"](port, "POST", f"/session/{session}/{path}", body)
            assert status == 200, raw
            return payload["value"]

        yield command
    finally:
        try:
            if session is not None:
                helpers["request"](port, "DELETE", f"/session/{session}")
        finally:
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def check_permission(webdriver_binary, profile, expected):
    with browser(webdriver_binary, profile) as command:
        command("url", url="about:extensions")
        result = command(
            "execute/async",
            script="""
                const [id, done] = arguments;
                // The page asks for the list once by itself, so an answer to that may still be on its way.
                let answersLeft = document.querySelector(".extension") ? 1 : 2;
                document.addEventListener("WebUIMessage", function loaded({detail}) {
                    if (detail.name !== "loadExtensions" || --answersLeft) return;
                    document.removeEventListener("WebUIMessage", loaded);
                    const row = document.querySelector(".extension");
                    const box = row?.querySelector(".extension-user-scripts-allowed");
                    done([detail.data.find(item => item.id === id)?.loaded, box?.checked,
                          box?.labels[0].textContent.trim(), row?.textContent.includes("nobody may have reviewed")]);
                });
                ladybird.sendMessage("loadExtensions");
            """,
            args=[extension_id],
        )
        assert result == [True, expected, "Allow user scripts", True], result
        if not expected:
            # The browser answers a refused change with the list. Asking for one more would let a late answer replace the
            # checkbox while the test clicks it.
            assert not command(
                "execute/async",
                script="""
                    const [id, done] = arguments;
                    document.addEventListener("WebUIMessage", () =>
                        done(document.querySelector(".extension-user-scripts-allowed").checked), {once: true});
                    ladybird.sendMessage("setUserScriptsAllowed", {id, allowed: true, fromFolder: false});
                """,
                args=[extension_id],
            )
        box = command("element", using="css selector", value=".extension-user-scripts-allowed")
        command(f"element/{next(iter(box.values()))}/click")
        assert command(
            "execute/async",
            script="""
                const [expected, done] = arguments;
                function check() {
                    if (document.querySelector(".extension-user-scripts-allowed").checked !== expected) return;
                    observer.disconnect();
                    done(true);
                }
                const observer = new MutationObserver(check);
                observer.observe(document.querySelector("#extensions"), { childList: true });
                ladybird.sendMessage("loadExtensions");
            """,
            args=[not expected],
        )


def check_launch(webdriver_binary, profile, expected):
    with browser(webdriver_binary, profile) as command:
        identifiers = json.loads((profile / "data/Extensions/ExtensionUUIDs.json").read_text())
        binding = identifiers[extension_id]
        uuid = binding["uuid"] if isinstance(binding, dict) else binding

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.end_headers()
                self.wfile.write(f'<!doctype html><iframe src="moz-extension://{uuid}/status.html"></iframe>'.encode())

        with helpers["LocalHTTPServer"](("127.0.0.1", 0), Handler) as server:
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                command("url", url=f"http://127.0.0.1:{server.server_port}/")

                def read():
                    return command(
                        "execute/async",
                        script="""
                        const done = arguments[0];
                        addEventListener("message", event => done([event.data, document.body.dataset.result ?? null]), { once: true });
                        frames[0].postMessage("status", "*");
                    """,
                        args=[],
                    )

                deadline = time.monotonic() + 10
                while True:
                    state, result = read()
                    if expected != "options" or state[1] or time.monotonic() >= deadline:
                        break
                    time.sleep(0.05)
                assert state == [expected, int(expected == "options")], state
                command("url", url=f"http://127.0.0.1:{server.server_port}/run")
                deadline = time.monotonic() + 10
                while True:
                    state, result = read()
                    if expected == "options" or result or time.monotonic() >= deadline:
                        break
                    time.sleep(0.05)
                assert state == [expected, int(expected == "options")], state
                if expected == "options":
                    assert result is None
                else:
                    assert result and json.loads(result) == [[42, "tab reply", "tab ping"], "user ping", "failed"], (
                        result
                    )
            finally:
                server.shutdown()
                thread.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    binary = parser.parse_args().webdriver_binary
    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory)
        install(profile)
        for allowed in [False, True, False]:
            check_permission(binary, profile, allowed)

    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory)
        install(profile, startup=True)
        check_launch(binary, profile, "options")
        check_launch(binary, profile, "options")
        check_permission(binary, profile, False)
        check_launch(binary, profile, [])
        check_launch(binary, profile, ["first", "second"])
