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
            # The browser answers a refused change with the list.
            assert command(
                "execute/async",
                script="""
                    const [id, done] = arguments;
                    const box = document.querySelector(".extension-user-scripts-allowed");
                    document.addEventListener("WebUIMessage", () => done(box.isConnected && !box.checked), {once: true});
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
                document.addEventListener("WebUIMessage", function check({detail}) {
                    if (!detail.data.some(item => item.userScriptsAllowed === expected)) return;
                    document.removeEventListener("WebUIMessage", check);
                    done(document.querySelector(".extension-user-scripts-allowed").checked === expected);
                });
                ladybird.sendMessage("loadExtensions");
            """,
            args=[not expected],
        )


def check_change_during_press(webdriver_binary, profile):
    with browser(webdriver_binary, profile) as command:

        def point(*actions):
            mouse = {"type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"}, "actions": actions}
            command("actions", actions=[mouse])

        def space(action):
            command("actions", actions=[{"type": "key", "id": "keyboard", "actions": [{"type": action, "value": " "}]}])

        def allow_private_during_press():
            # Answers with what the checkbox shows once the page has got the changed list.
            return command(
                "execute/async",
                script="""
                    const [id, done] = arguments;
                    document.addEventListener("WebUIMessage", function check({detail}) {
                        if (!detail.data.some(item => item.id === id && item.privateBrowsingAllowed)) return;
                        document.removeEventListener("WebUIMessage", check);
                        done(document.querySelector(".extension-private-allowed").checked);
                    });
                    ladybird.sendMessage("setPrivateBrowsingAllowed", {id, allowed: true, fromFolder: false});
                """,
                args=[extension_id],
            )

        def is_private_allowed():
            return command(
                "execute/async",
                script="""
                    const done = arguments[0];
                    document.addEventListener("WebUIMessage", () =>
                        done(document.querySelector(".extension-private-allowed").checked), {once: true});
                    ladybird.sendMessage("loadExtensions");
                """,
                args=[],
            )

        command("url", url="about:extensions")
        x, y = command(
            "execute/async",
            script="""
                const done = arguments[0];
                (function check() {
                    const box = document.querySelector(".extension-private-allowed");
                    if (!box) return requestAnimationFrame(check);
                    const { x, y, width, height } = box.getBoundingClientRect();
                    done([Math.round(x + width / 2), Math.round(y + height / 2)]);
                })();
            """,
            args=[],
        )
        assert not is_private_allowed()
        point({"type": "pointerMove", "x": x, "y": y})
        presses = [
            (lambda: point({"type": "pointerDown", "button": 0}), lambda: point({"type": "pointerUp", "button": 0})),
            (lambda: space("keyDown"), lambda: space("keyUp")),
        ]
        for press, release in presses:
            press()
            assert not allow_private_during_press()
            release()
            assert is_private_allowed()

            # The first press left the focus on the checkbox, for the Space key.
            press()
            release()
            assert not is_private_allowed()

        point({"type": "pointerDown", "button": 0}, {"type": "pointerMove", "x": 1, "y": 1})
        assert not allow_private_during_press()
        point({"type": "pointerUp", "button": 0})
        command(
            "execute/async",
            script="""
                const done = arguments[0];
                (function check() {
                    if (document.querySelector(".extension-private-allowed").checked) done();
                    else requestAnimationFrame(check);
                })();
            """,
            args=[],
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
        check_change_during_press(binary, profile)

    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory)
        install(profile, startup=True)
        check_launch(binary, profile, "options")
        check_launch(binary, profile, "options")
        check_permission(binary, profile, False)
        check_launch(binary, profile, [])
        check_launch(binary, profile, ["first", "second"])
