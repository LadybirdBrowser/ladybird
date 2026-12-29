#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import contextlib
import http.server
import json
import os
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

            def clear_data(*categories, reopen=False):
                return command(
                    "execute/async",
                    {
                        "script": """
                        const [categories, reopen, done] = arguments;
                        const dialog = document.querySelector('#browsing-data-settings-dialog');
                        const remove = document.querySelector('#clear-browsing-data-remove-data');
                        if (!dialog.open) dialog.showModal();
                        for (const box of dialog.querySelectorAll('input[type=checkbox]')) {
                            const selected = categories.some(category => box.id === 'clear-browsing-data-' + category);
                            if (box.checked !== selected) box.click();
                        }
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
                        if (reopen) {
                            dialog.close();
                            dialog.showModal();
                        }
                    """,
                        "args": [categories, reopen],
                    },
                )

            failure = ["browsingDataRemovalFailed", True, True, False]
            success = ["clearedBrowsingData", False, False, False]

            # Finish a removal while the user is making a new selection.
            reopened = clear_data("history", reopen=True)
            assert reopened == ["clearedBrowsingData", False, True, False], reopened

            # A headless browser has no Qt history store to wait for. It still clears
            # websites saved with crash reports and leaves the reports themselves alone.
            reports = Path(directory) / "data" / "CrashReports"
            reports.mkdir(parents=True, exist_ok=True)
            report = reports / "2026-03-04T05-06-07Z-ladybird-render-abc12.txt"
            report.write_text("A report")
            website = report.with_suffix(".txt.website")
            website.write_text("https://example.test/")
            cleared = clear_data("history")
            assert cleared == success, cleared
            assert not website.exists()
            assert report.read_text() == "A report"

            # A file in place of the site cache directory makes the cache impossible to enumerate.
            sites = Path(directory) / "cache" / "RequestServer" / "Sites"
            sites.parent.mkdir(parents=True, exist_ok=True)
            sites.touch()
            failed = clear_data("cached-files")
            assert failed == failure, failed
            sites.unlink()
            retried = clear_data("cached-files")
            assert retried == success, retried

            # Removing a dormant site cache can fail after its newest file is already gone.
            # The retry should finish that directory, without clearing a new cache at the old path.
            script("""
                const range = document.querySelector('#clear-browsing-data-time-range');
                range.value = 'lastHour';
                range.dispatchEvent(new Event('change', {bubbles: true}));
            """)
            site = sites / ("a" * 64)
            cache = site / "Cache"
            cache.mkdir(parents=True)
            # A blocked subdirectory must not strand the responses or their index in the set-aside cache.
            cache_files = [cache / name for name in ("b" * 32, "INDEX.db", "INDEX.db-wal", "INDEX.db-shm")]
            # Distinguish the saved last use from the time the cleanup marker is created.
            last_use = int(time.time()) - 120
            for file in cache_files:
                file.touch()
                os.utime(file, (last_use, last_use))
            blocked = cache / "blocked"
            blocked.mkdir()
            older = blocked / "older"
            older.touch()
            os.utime(older, (1, 1))
            blocked.chmod(0o555)
            try:
                # A privileged process can still unlink the old file.
                if os.access(blocked, os.W_OK):
                    assert clear_data("cached-files") == success
                else:
                    assert clear_data("cached-files") == failure
                    # Older builds uninstall an extension by removing only its site directory.
                    (pending,) = site.glob("removing-*")
                    assert not cache.exists()
                    for file in cache_files:
                        assert not list(site.rglob(file.name)), file
                    older = pending / "cache" / "Cache" / "blocked" / "older"
                    assert older.exists()
                    # Older builds look at regular file times on retry, even if the newest file is gone.
                    assert max(int(path.stat().st_mtime) for path in pending.rglob("*") if path.is_file()) == last_use
            finally:
                for folder in sites.glob("**/blocked"):
                    folder.chmod(0o755)
            cache.mkdir(parents=True, exist_ok=True)
            replacement = cache / "replacement"
            replacement.touch()
            os.utime(replacement, (1, 1))
            assert clear_data("cached-files") == success
            assert not older.exists()
            assert not any(site.glob("removing-*"))
            assert replacement.exists()

            # A time-limited clear cannot decide whether to skip an unreadable directory.
            hidden = site / "unreadable"
            hidden.mkdir()
            (hidden / "recent").touch()
            hidden.chmod(0)
            try:
                if not os.access(hidden, os.R_OK):
                    assert clear_data("cached-files") == failure
            finally:
                hidden.chmod(0o755)
            assert clear_data("cached-files") == success
            assert not site.exists()

            class Handler(http.server.BaseHTTPRequestHandler):
                def do_GET(self):
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html")
                    self.end_headers()
                    self.wfile.write(b"<!doctype html>")

                def log_message(self, format, *args):
                    pass

            @contextlib.contextmanager
            def block_unlink(path):
                # Block unlink even when the tests run with elevated privileges.
                saved = path.rename(path.with_suffix(".saved"))
                path.mkdir()
                try:
                    yield
                finally:
                    path.rmdir()
                    saved.rename(path)

            def check_site_data(database, table, reconnect_url=None):
                open_settings()

                # A failed site data removal must also warn when HTTP cache removal succeeds or is off.
                with contextlib.closing(sqlite3.connect(Path(directory) / "data" / database)) as db:

                    def stored_items():
                        return db.execute(f"SELECT COUNT(*) FROM {table}").fetchone()[0]

                    initial = stored_items()
                    assert initial > 0, table
                    # Leave other files editable between the failed clear and its retry.
                    condition = "WHEN OLD.name = 'file'" if table == "FileSystemEntries" else ""
                    db.execute(
                        f"CREATE TRIGGER refuse_clear BEFORE DELETE ON {table} {condition} "
                        "BEGIN SELECT RAISE(ABORT, 'test'); END"
                    )
                    path = None
                    paths = {}
                    if reconnect_url:
                        # Set the stored time and the first clear two hours ahead of the page's clock.
                        later = time.time_ns() // 1_000_000 + 7_200_000
                        if table == "WebStorage":
                            with db:
                                db.execute("UPDATE WebStorage SET last_access_time = ?", (later,))
                        elif table == "FileSystemEntries":
                            files = Path(directory) / "data" / "FileSystem" / "files"
                            rows = db.execute("SELECT name, id FROM FileSystemEntries WHERE kind = 0")
                            paths = {name: files / str(file_id) for name, file_id in rows}
                            path = paths["file"]
                            os.utime(path, (later / 1000, later / 1000))
                        script("""
                            const later = Temporal.Now.zonedDateTimeISO().add({hours: 2});
                            Temporal.Now.zonedDateTimeISO = () => later;
                        """)
                    if table == "HSTSPolicies" or reconnect_url:
                        script("""
                            const range = document.querySelector('#clear-browsing-data-time-range');
                            range.value = 'lastHour';
                            range.dispatchEvent(new Event('change', {bubbles: true}));
                        """)
                    for selection in [("site-data",), ("site-data", "cached-files")]:
                        failed = clear_data(*selection)
                        assert failed == failure, (table, selection, failed)
                        assert stored_items() == initial, table
                    if reconnect_url:
                        # Reconnect at the earlier time without closing the Settings dialog.
                        status, payload, raw = helpers["request"](port, "GET", f"/session/{session}/window")
                        assert status == 200, raw
                        tab = command("window/new", {"type": "tab"})["handle"]
                        command("window", {"handle": tab})
                        command("url", {"url": reconnect_url})
                        if table == "WebStorage":
                            assert script("return localStorage.getItem('key')") == "value"
                            script("""
                                localStorage.setItem('same', 'value');
                                localStorage.setItem('changed', 'updated');
                                localStorage.setItem('new', 'earlier');
                            """)
                        elif table == "Cookies":
                            assert script("return document.cookie.split('; ').sort()") == ["reused=1", "stored=1"]
                            assert script("""
                                document.cookie = 'stored=2; Max-Age=3600; Path=/';
                                document.cookie = 'reused=; Max-Age=0; Path=/';
                                document.cookie = 'reused=2; Max-Age=3600; Path=/';
                                return document.cookie.split('; ').sort();
                            """) == ["reused=2", "stored=2"]
                        else:
                            assert path is not None
                            contents = script("""
                                return (async () => {
                                    const root = await navigator.storage.getDirectory();
                                    const file = await root.getFileHandle('file');
                                    const stream = await file.createWritable({keepExistingData: true});
                                    await stream.close();
                                    return (await file.getFile()).text();
                                })();
                            """)
                            assert contents == "saved"
                            assert path.stat().st_mtime < time.time() + 3600
                            # Ordinary edits can drop the rows but fail to unlink the selected files.
                            with block_unlink(paths["removed"]), block_unlink(paths["replaced"]):
                                script("""
                                    return (async () => {
                                        const root = await navigator.storage.getDirectory();
                                        await root.removeEntry('removed');
                                        const source = await root.getFileHandle('source');
                                        await source.move('replaced');
                                    })();
                                """)
                            initial -= 2
                            assert stored_items() == initial
                            assert paths["removed"].exists() and paths["replaced"].exists()
                            assert (
                                db.execute("SELECT COUNT(*) FROM PendingFileRemovals WHERE store = 1").fetchone()[0]
                                == 2
                            )
                        helpers["request"](port, "DELETE", f"/session/{session}/window")
                        command("window", {"handle": payload["value"]})
                    if table == "HSTSPolicies":
                        # A lookup can evict an expired policy before the next database sync.
                        # After clock rollback, that row can appear unexpired on disk alone.
                        with db:
                            db.execute(
                                "INSERT INTO HSTSPolicies (domain, expiry_time, include_sub_domains, last_observed_time) "
                                "SELECT 'evicted.test', expiry_time, include_sub_domains, last_observed_time "
                                "FROM HSTSPolicies WHERE domain = 'example.test'"
                            )
                        # Make the saved policy too old for a new "Last hour" request.
                        assert script("""
                            const later = Temporal.Now.zonedDateTimeISO().add({hours: 2});
                            Temporal.Now.zonedDateTimeISO = () => later;
                            return !document.querySelector('#clear-browsing-data-retry').hidden;
                        """)
                    if path is not None or table == "Cookies":
                        # Overwriting an item with the earlier clock must leave it in range.
                        failed = clear_data("site-data")
                        assert failed == failure, (table, failed)
                        assert stored_items() == initial, table
                    db.execute("DROP TRIGGER refuse_clear")
                    if path is not None:
                        with block_unlink(path):
                            for _ in range(2):
                                failed = clear_data("site-data", "cached-files")
                                assert failed == failure, (table, failed)
                                assert stored_items() == 0, table
                    retried = clear_data("site-data", "cached-files")
                    assert retried == success, (table, retried)
                    if table == "WebStorage":
                        # Only the key first written at the earlier time is outside the range.
                        items = db.execute("SELECT bottle_key, bottle_value FROM WebStorage").fetchall()
                        assert items == [("new", "earlier")], items
                    elif table == "Cookies":
                        # Only the cookie created after an explicit deletion is new. It may still await a sync.
                        items = db.execute("SELECT name, value FROM Cookies").fetchall()
                        assert items in ([], [("reused", "2")]), items
                    else:
                        assert stored_items() == 0, table
                    if path is not None:
                        assert not any(file.exists() for file in paths.values()), paths
                        assert db.execute("SELECT COUNT(*) FROM PendingFileRemovals WHERE store = 1").fetchone()[0] == 0
                    assert script("return document.querySelector('#clear-browsing-data-retry').hidden")
                    if table == "Cookies":
                        command("url", {"url": reconnect_url})
                        assert script("return document.cookie") == "reused=2"

            # Start with a saved cookie or HSTS policy. Settings must wait for the deletion
            # to reach disk even though the stores normally synchronize on a timer.
            def check_saved_item(table, insert, reconnect_url=None):
                nonlocal session
                status, _, raw = helpers["request"](port, "DELETE", f"/session/{session}")
                assert status == 200, raw
                session = None
                now = time.time_ns() // 1_000_000
                if reconnect_url:
                    now += 7_200_000
                with contextlib.closing(sqlite3.connect(Path(directory) / "data" / "Ladybird.db")) as db, db:
                    db.execute(insert, {"now": now, "expiry": now + 3_600_000})
                session = helpers["create_session"](port)
                check_site_data("Ladybird.db", table, reconnect_url)

            with helpers["LocalHTTPServer"](("127.0.0.1", 0), Handler) as server:
                threading.Thread(target=server.serve_forever, daemon=True).start()
                try:
                    url = f"http://127.0.0.1:{server.server_port}/"
                    command("url", {"url": url})
                    script("""
                        for (const key of ['key', 'same', 'changed'])
                            localStorage.setItem(key, 'value');
                    """)
                    check_site_data("Ladybird.db", "WebStorage", reconnect_url=url)
                    command("url", {"url": url})
                    script("""
                        return (async () => {
                            const root = await navigator.storage.getDirectory();
                            for (const name of ['file', 'removed', 'replaced', 'source']) {
                                const file = await root.getFileHandle(name, {create: true});
                                const stream = await file.createWritable();
                                await stream.write('saved');
                                await stream.close();
                            }
                        })();
                    """)
                    check_site_data("FileSystem/Index.db", "FileSystemEntries", reconnect_url=url)
                    check_saved_item(
                        "Cookies",
                        "INSERT INTO Cookies (name, value, same_site, creation_time, last_access_time, expiry_time, "
                        "domain, path, secure, http_only, host_only, persistent) "
                        "VALUES ('stored', '1', 0, :now, :now, :expiry, '127.0.0.1', '/', 0, 0, 1, 1), "
                        "('reused', '1', 0, :now, :now, :expiry, '127.0.0.1', '/', 0, 0, 1, 1)",
                        reconnect_url=url,
                    )
                finally:
                    server.shutdown()

            check_saved_item(
                "HSTSPolicies",
                "INSERT INTO HSTSPolicies (domain, expiry_time, include_sub_domains, last_observed_time) "
                "VALUES ('example.test', :expiry, 0, :now)",
            )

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
