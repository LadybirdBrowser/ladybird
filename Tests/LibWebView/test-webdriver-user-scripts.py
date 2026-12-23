#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import base64
import hashlib
import json
import runpy
import subprocess
import tempfile
import uuid
import zipfile

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))
extension_id = "optional@extensions.tests.ladybird.org"


def install(profile):
    config = profile / "config"
    config.mkdir()
    settings = {"configVariables": {"extensions.allow_unsigned": True}}
    (config / "Settings.json").write_text(json.dumps(settings))
    directory = profile / "data" / "Extensions"
    packages = directory / "Installed"
    packages.mkdir(parents=True)
    identifier = str(uuid.uuid4())
    package = packages / f"{identifier}.xpi"
    manifest = {
        "manifest_version": 3,
        "name": "Optional",
        "version": "1",
        "browser_specific_settings": {"gecko": {"id": extension_id}},
        "optional_permissions": ["storage", "userScripts"],
    }
    with zipfile.ZipFile(package, "w") as archive:
        archive.writestr("manifest.json", json.dumps(manifest))
    entry = {
        "name": manifest["name"],
        "version": manifest["version"],
        "id": extension_id,
        "uuid": identifier,
        "packageDigest": base64.b64encode(hashlib.sha256(package.read_bytes()).digest()).decode(),
        "grantedPermissions": {"permissions": ["storage", "userScripts"], "origins": []},
    }
    (directory / "InstalledExtensions.json").write_text(json.dumps({"extensionsV2": [entry]}))


def check_permission(webdriver_binary, profile, expected):
    process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", str(profile))
    session = None
    try:
        session = helpers["create_session"](port)

        def command(path, **body):
            status, payload, raw = helpers["request"](port, "POST", f"/session/{session}/{path}", body)
            assert status == 200, raw
            return payload["value"]

        command("url", url="about:extensions")
        result = command(
            "execute/async",
            script="""
                const [id, done] = arguments;
                document.addEventListener("WebUIMessage", function loaded({detail}) {
                    if (detail.name !== "loadExtensions") return;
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
            command(
                "execute/sync",
                script='ladybird.sendMessage("setUserScriptsAllowed", {id: arguments[0], allowed: true, fromFolder: false});',
                args=[extension_id],
            )
            assert not command(
                "execute/async",
                script="""
                    const done = arguments[0];
                    document.addEventListener("WebUIMessage", () =>
                        done(document.querySelector(".extension-user-scripts-allowed").checked), {once: true});
                    ladybird.sendMessage("loadExtensions");
                """,
                args=[],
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
    finally:
        if session is not None:
            helpers["request"](port, "DELETE", f"/session/{session}")
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    binary = parser.parse_args().webdriver_binary
    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory)
        install(profile)
        for allowed in [False, True, False]:
            check_permission(binary, profile, allowed)
