#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import contextlib
import http.server
import json
import runpy
import sqlite3
import subprocess
import tempfile
import threading
import time

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))


def run_test(webdriver_binary):
    with tempfile.TemporaryDirectory() as directory:
        config = Path(directory) / "config"
        config.mkdir()
        # Settings.json can't be written while a directory has its name.
        settings_path = config / "Settings.json"
        settings_path.mkdir()

        process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", directory)
        session = None
        try:
            session = helpers["create_session"](port)

            def command(path, body):
                status, payload, raw = helpers["request"](port, "POST", f"/session/{session}/{path}", body)
                assert status == 200, raw
                return payload["value"]

            def script(source):
                return command("execute/sync", {"script": source, "args": []})

            def open_settings():
                command("url", {"url": "about:blank"})
                command("url", {"url": "about:settings#privacy"})
                command(
                    "execute/async",
                    {
                        "script": """
                        const done = arguments[0];
                        function loaded() { return document.querySelector('#config-list input'); }
                        if (loaded()) return done();
                        const observer = new MutationObserver(() => {
                            if (!loaded()) return;
                            observer.disconnect();
                            done();
                        });
                        observer.observe(document.documentElement, {childList: true, subtree: true});
                    """,
                        "args": [],
                    },
                )

            def change(name, data):
                return command(
                    "execute/async",
                    {
                        "script": """
                        const [name, data, done] = arguments;
                        document.addEventListener('WebUIMessage', function listener(event) {
                            if (event.detail.name !== 'loadSettings') return;
                            document.removeEventListener('WebUIMessage', listener);
                            done(event.detail.data);
                        });
                        ladybird.sendMessage(name, data);
                    """,
                        "args": [name, data],
                    },
                )

            def note_shown():
                return script(
                    "const note = document.querySelector('#save-failed-note'); return !!note && !note.hidden;"
                )

            open_settings()
            assert not note_shown(), "The page warned of a failed save before any save"

            assert script("window.scrollTo(0, document.documentElement.scrollHeight); return window.scrollY > 0;")
            changes = change("setGlobalPrivacyControl", True)
            assert changes == {"globalPrivacyControl": True, "saveFailed": True}, changes
            assert note_shown(), "The page didn't warn that the change wasn't saved"
            assert script("""
                const rect = document.querySelector('#save-failed-note').getBoundingClientRect();
                return rect.top >= 0 && rect.bottom <= window.innerHeight;
            """), "The warning was out of view on a scrolled page"

            open_settings()
            assert note_shown(), "A page opened after the failed save didn't warn of it"

            settings_path.rmdir()
            changes = change("setGlobalPrivacyControl", False)
            assert changes == {"globalPrivacyControl": False, "saveFailed": False}, changes
            assert not note_shown(), "The warning stayed after the settings were saved"
            assert json.loads(settings_path.read_text())["globalPrivacyControl"] is False

            settings_path.unlink()
            settings_path.mkdir()
            changes = change("setGlobalPrivacyControl", True)
            assert changes == {"globalPrivacyControl": True, "saveFailed": True}, changes

            settings_path.rmdir()
            command("url", {"url": "about:welcome"})
            command(
                "execute/async",
                {
                    "script": """
                    const done = arguments[0];
                    const options = document.querySelector('#setup-options');
                    if (!options.disabled) return done();
                    const observer = new MutationObserver(() => {
                        if (options.disabled) return;
                        observer.disconnect();
                        done();
                    });
                    observer.observe(options, {attributes: true, attributeFilter: ['disabled']});
                """,
                    "args": [],
                },
            )
            script("ladybird.sendMessage('completeFirstRun');")
            deadline = time.monotonic() + 30
            while (page := script("return location.href;")) != "about:newtab":
                assert time.monotonic() < deadline, page
                time.sleep(0.05)
            open_settings()
            assert not note_shown(), "The warning stayed after the first-run setup saved the settings"

            def clear_data(*categories):
                return command(
                    "execute/async",
                    {
                        "script": """
                        const [categories, done] = arguments;
                        const dialog = document.querySelector('#browsing-data-settings-dialog');
                        const remove = document.querySelector('#clear-browsing-data-remove-data');
                        if (!dialog.open) dialog.showModal();
                        for (const box of dialog.querySelectorAll('input[type=checkbox]'))
                            box.checked = categories.some(category => box.id === 'clear-browsing-data-' + category);
                        let warned = false;
                        const alert = window.alert;
                        window.alert = () => { warned = true; };
                        document.addEventListener('WebUIMessage', function listener(event) {
                            const name = event.detail.name;
                            if (name !== 'clearedBrowsingData' && name !== 'browsingDataRemovalFailed') return;
                            document.removeEventListener('WebUIMessage', listener);
                            window.alert = alert;
                            done([name, warned, dialog.open, remove.disabled]);
                        });
                        remove.click();
                    """,
                        "args": [categories],
                    },
                )

            failure = ["browsingDataRemovalFailed", True, True, False]
            success = ["clearedBrowsingData", False, False, False]

            # A file in place of the site cache directory makes the cache impossible to enumerate.
            sites = Path(directory) / "cache" / "RequestServer" / "Sites"
            sites.parent.mkdir(parents=True, exist_ok=True)
            sites.touch()
            failed = clear_data("cached-files")
            assert failed == failure, failed
            sites.unlink()
            retried = clear_data("cached-files")
            assert retried == success, retried

            class Handler(http.server.BaseHTTPRequestHandler):
                def do_GET(self):
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html")
                    self.end_headers()
                    self.wfile.write(b"<!doctype html>")

                def log_message(self, format, *args):
                    pass

            def check_site_data(url, setup, database, table):
                command("url", {"url": url})
                script(setup)
                open_settings()

                # A failed site data removal must also warn when HTTP cache removal succeeds or is off.
                with contextlib.closing(sqlite3.connect(Path(directory) / "data" / database)) as db:

                    def stored_items():
                        return db.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]

                    initial = stored_items()
                    assert initial > 0
                    db.execute(
                        f"CREATE TRIGGER refuse_clear BEFORE DELETE ON {table} BEGIN SELECT RAISE(ABORT, 'test'); END"
                    )
                    for selection in [("site-data",), ("site-data", "cached-files")]:
                        failed = clear_data(*selection)
                        assert failed == failure, failed
                        assert stored_items() == initial
                    db.execute("DROP TRIGGER refuse_clear")
                    retried = clear_data("site-data", "cached-files")
                    assert retried == success, retried
                    assert stored_items() == 0

            with helpers["LocalHTTPServer"](("127.0.0.1", 0), Handler) as server:
                threading.Thread(target=server.serve_forever, daemon=True).start()
                try:
                    url = f"http://127.0.0.1:{server.server_port}/"
                    check_site_data(url, "localStorage.setItem('key', 'value')", "Ladybird.db", "WebStorage")
                    check_site_data(
                        url,
                        "return navigator.storage.getDirectory().then(d => d.getFileHandle('file', {create: true})).then(() => true)",
                        "FileSystem/Index.db",
                        "FileSystemEntries",
                    )
                finally:
                    server.shutdown()

            print("PASS: the settings page warns while settings can't be saved")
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
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    run_test(parser.parse_args().webdriver_binary)
