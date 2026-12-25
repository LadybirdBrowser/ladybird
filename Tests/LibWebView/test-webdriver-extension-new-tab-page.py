#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import base64
import hashlib
import json
import runpy
import subprocess
import sys
import tempfile
import time
import uuid
import zipfile

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))
extension_id = "new-tab@example.test"
page_text = "The extension's new tab page"


def install(profile):
    config = profile / "config"
    config.mkdir()
    (config / "Settings.json").write_text(json.dumps({"configVariables": {"extensions.allow_unsigned": True}}))
    directory = profile / "data" / "Extensions"
    packages = directory / "Installed"
    packages.mkdir(parents=True)
    identifier = str(uuid.uuid4())
    package = packages / f"{identifier}.xpi"
    manifest = {
        "manifest_version": 3,
        "name": "New tab page",
        "version": "1",
        "browser_specific_settings": {"gecko": {"id": extension_id}},
        "chrome_url_overrides": {"newtab": "tab.html"},
    }
    with zipfile.ZipFile(package, "w") as archive:
        archive.writestr("manifest.json", json.dumps(manifest))
        archive.writestr("tab.html", f"<!doctype html>{page_text}")
    entry = {
        "name": manifest["name"],
        "version": manifest["version"],
        "id": extension_id,
        "uuid": identifier,
        "packageDigest": base64.b64encode(hashlib.sha256(package.read_bytes()).digest()).decode(),
        "grantedPermissions": {"permissions": [], "origins": []},
    }
    (directory / "InstalledExtensions.json").write_text(json.dumps({"extensionsV2": [entry]}))


def check_headless(browser_binary, profile):
    browser = [browser_binary, "--profile-path", str(profile), "--headless=text"]
    for urls in ([], ["about:newtab"]):
        output = subprocess.check_output([*browser, *urls], timeout=30, text=True)
        assert output == f"{page_text}\n", output


def check_welcome_page(webdriver_binary, profile):
    process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", str(profile))
    session = None
    try:
        session = helpers["create_session"](port)

        def command(path, **body):
            status, payload, raw = helpers["request"](port, "POST", f"/session/{session}/{path}", body)
            assert status == 200, raw
            return payload["value"]

        command("url", url="about:welcome")
        command(
            "execute/async",
            script="""
                const done = arguments[0];
                const options = document.querySelector("#setup-options");
                if (!options.disabled) return done();
                const observer = new MutationObserver(() => {
                    if (options.disabled) return;
                    observer.disconnect();
                    done();
                });
                observer.observe(options, {attributes: true, attributeFilter: ["disabled"]});
            """,
            args=[],
        )
        command("execute/sync", script="document.querySelector('form').requestSubmit()", args=[])
        deadline = time.monotonic() + 30
        while (text := command("execute/sync", script="return document.body.innerText", args=[])) != page_text:
            assert time.monotonic() < deadline, text
            time.sleep(0.05)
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


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        profile = Path(directory)
        install(profile)
        check_headless(sys.argv[2], profile)
        check_welcome_page(sys.argv[1], profile)
    print("PASS: about:newtab shows the new tab page of an extension")
