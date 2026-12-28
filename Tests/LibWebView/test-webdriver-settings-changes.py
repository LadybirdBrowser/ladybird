#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import http.server
import json
import runpy
import subprocess
import tempfile
import threading

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))


def run_test(webdriver_binary):
    release_download = threading.Event()

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            release_download.wait(30)
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b"! Test filter list\n")

        def log_message(self, format, *args):
            pass

    server = helpers["LocalHTTPServer"](("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()

    with tempfile.TemporaryDirectory() as directory:
        config = Path(directory) / "config"
        config.mkdir()
        (config / "Settings.json").write_text(json.dumps({"contentBlockers": {"enabled": True}}))
        process, port = helpers["launch_webdriver"](webdriver_binary, "--headless", "--profile-path", directory)
        session = None
        try:
            session = helpers["create_session"](port)

            def command(path, body):
                status, payload, raw = helpers["request"](port, "POST", f"/session/{session}/{path}", body)
                assert status == 200, raw
                return payload["value"]

            def script(source, *args):
                return command("execute/sync", {"script": source, "args": list(args)})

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

            command("url", {"url": "data:text/html,Site"})
            system_dark = script("return matchMedia('(prefers-color-scheme: dark)').matches")
            command("url", {"url": "about:settings#advanced"})
            command(
                "execute/async",
                {
                    "script": """
                    const done = arguments[0];
                    function ready() { return document.querySelector('#config-list input[type=number]'); }
                    if (ready()) return done();
                    const observer = new MutationObserver(() => {
                        if (!ready()) return;
                        observer.disconnect();
                        done();
                    });
                    observer.observe(document.documentElement, {childList: true, subtree: true});
                """,
                    "args": [],
                },
            )
            script("""
                window.draftInput = document.querySelector('#config-list input[type=number]');
                draftInput.value = '999';
                draftInput.focus();
                document.querySelector('#dns-server').value = 'unfinished.example';
            """)

            changes = change("setAppearance", {"showBookmarksBar": "onNewTabPage"})
            assert set(changes) == {"appearance"}, changes
            assert changes["appearance"]["showBookmarksBar"] == "onNewTabPage"
            assert script("return document.querySelector('#show-bookmarks-bar').value;") == "onNewTabPage"
            saved_appearance = json.loads((config / "Settings.json").read_text())["appearance"]
            assert saved_appearance["showBookmarksBar"] == "onNewTabPage"
            assert script("""
                return draftInput === document.getElementById(draftInput.id)
                    && draftInput === document.activeElement && draftInput.value === '999'
                    && document.querySelector('#dns-server').value === 'unfinished.example';
            """), "An unrelated update replaced an unfinished edit"

            assert script("""
                return [...document.querySelectorAll('#horizontal-tab-min-width-preset option')].map(option => option.label);
            """) == ["Small", "Medium", "Large"], "Unexpected minimum tab width presets"
            assert script("return document.querySelector('#horizontal-tab-min-width-preset').value;") == "small"
            for preset in ("medium", "large", "small"):
                saved_preset = script(
                    """
                    const saved = new Promise(resolve => {
                        document.addEventListener('WebUIMessage', function onSettings({ detail }) {
                            if (detail.name !== 'loadSettings' || !detail.data.tabs) return;
                            document.removeEventListener('WebUIMessage', onSettings);
                            resolve(detail.data.tabs.horizontalTabSize);
                        });
                    });
                    const select = document.querySelector('#horizontal-tab-min-width-preset');
                    select.value = arguments[0];
                    select.dispatchEvent(new Event('change'));
                    return saved;
                """,
                    preset,
                )
                assert saved_preset == preset
                assert json.loads((config / "Settings.json").read_text())["tabs"]["horizontalTabSize"] == preset

            # No enabled lists means no download starts, and no loadSettings message is needed.
            assert command(
                "execute/async",
                {
                    "script": """
                    const done = arguments[0];
                    const button = document.querySelector('#update-content-blocker-lists');
                    button.click();
                    setTimeout(() => done(!button.disabled && button.textContent === 'Update enabled lists'), 100);
                """,
                    "args": [],
                },
            ), "An update with no eligible lists left the button waiting for a notification"

            variable = script("""
                const input = document.querySelector('#config-list input[type=checkbox]');
                return {name: input.id, value: !input.checked};
            """)
            changes = change("setConfigVariable", variable)
            assert set(changes) == {"configVariables", "configVariableDefinitions"}, changes
            assert script("return draftInput === document.getElementById(draftInput.id) && draftInput.value === '999';")

            # A false boolean must update its own section without clearing any other controls.
            assert change("setGlobalPrivacyControl", True) == {"globalPrivacyControl": True}
            assert change("setGlobalPrivacyControl", False) == {"globalPrivacyControl": False}
            assert script("return !document.querySelector('#global-privacy-control-toggle').checked;")

            engine = {"name": "Test custom engine", "url": "https://example.com/search?q=%s"}
            changes = change("addCustomSearchEngine", engine)
            assert set(changes) == {"searchEngine"}, changes
            assert engine in changes["searchEngine"]["custom"]
            changes = change("removeCustomSearchEngine", engine)
            assert set(changes) == {"searchEngine"}, changes
            assert not changes["searchEngine"].get("custom")

            changes = change("addCustomContentBlockerSubscription", f"http://127.0.0.1:{server.server_port}/list")
            assert set(changes) == {
                "contentBlockers",
                "contentBlockerLists",
                "contentBlockerListUpdateInProgress",
            }, changes
            assert changes["contentBlockerListUpdateInProgress"] is True
            assert script("return document.querySelector('#update-content-blocker-lists').disabled;")
            script("""
                window.finalSettingsChanges = new Promise(resolve => {
                    document.addEventListener('WebUIMessage', function listener(event) {
                        if (event.detail.name !== 'loadSettings') return;
                        if (event.detail.data.contentBlockerListUpdateInProgress !== false) return;
                        document.removeEventListener('WebUIMessage', listener);
                        resolve(event.detail.data);
                    });
                });
            """)
            release_download.set()
            final_changes = command(
                "execute/async",
                {"script": "window.finalSettingsChanges.then(arguments[0]);", "args": []},
            )
            assert set(final_changes) == {"contentBlockerLists", "contentBlockerListUpdateInProgress"}, final_changes
            assert any(item["lastUpdatedAt"] is not None for item in final_changes["contentBlockerLists"])
            assert script("return draftInput === document.getElementById(draftInput.id) && draftInput.value === '999';")

            # Sticky elements move with elastic overscroll. Keep the sidebar fixed to the viewport,
            # with its own scroll range when the sections do not all fit.
            command("window/rect", {"width": 1000, "height": 300})
            assert script("""
                const sidebar = document.querySelector('.settings-sidebar');
                window.scrollTo(0, 100);
                sidebar.scrollTop = sidebar.scrollHeight;
                const rect = sidebar.getBoundingClientRect();
                return getComputedStyle(sidebar).position === 'fixed'
                    && rect.top === 0 && rect.bottom === innerHeight
                    && scrollY === 100 && sidebar.scrollTop > 0;
            """), "The settings sidebar should scroll independently of the form"

            # The compact picker and the sidebar share a selection, even across a search of other sections.
            command("window/rect", {"width": 380, "height": 720})
            assert script("""
                const picker = document.querySelector('#section-picker');
                if (!picker.offsetWidth || picker.value !== 'advanced') return false;
                picker.value = 'memory';
                picker.dispatchEvent(new Event('change'));
                const search = document.querySelector('#settings-search');
                search.value = 'accent color';
                search.dispatchEvent(new Event('input'));
                if (!document.querySelector('#color-theme-title').offsetWidth || document.querySelector('#discard-hidden-tabs-after').offsetWidth)
                    return false;
                search.value = '';
                search.dispatchEvent(new Event('input'));
                return document.querySelector('#discard-hidden-tabs-after').offsetWidth > 0
                    && !document.querySelector('#color-theme-title').offsetWidth
                    && document.documentElement.scrollWidth <= innerWidth;
            """), "Clearing a search should return to Memory"

            # Extensions is a separate page accessible even when the sidebar is collapsed.
            link = script("""return document.querySelector('.settings-sidebar a[href="about:extensions"]');""")
            command(f"element/{next(iter(link.values()))}/click", {})
            assert script("return location.href") == "about:extensions"
            command("back", {})
            assert script("return location.href") == "about:settings#memory"

            # A website following the system keeps its preference when the browser takes the opposite theme.
            change(
                "setAppearance", {"interfaceTheme": "light" if system_dark else "dark", "websiteColorScheme": "system"}
            )
            command("url", {"url": "data:text/html,Site"})
            assert script("return matchMedia('(prefers-color-scheme: dark)').matches") == system_dark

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
            assert script("return matchMedia('(prefers-color-scheme: dark)').matches") != system_dark
            assert (
                script("return document.querySelector('.tab-options').classList.contains('dark-sample')") == system_dark
            )
            assert script("""
                // Headless Ladybird hides the layout choices.
                document.querySelector('#tab-layout-section').classList.remove('hidden');
                const side = document.querySelector('input[value="vertical"] + .tab-preview');
                const toolbar = side.querySelector('.preview-toolbar');
                const sidebar = document.querySelector('input[value="sidebar"] + .tab-preview');
                return side.clientWidth > 0 && toolbar.offsetWidth === side.clientWidth
                    && sidebar.querySelector('.preview-sidebar').offsetHeight === sidebar.clientHeight
                    && sidebar.querySelector('.preview-main').offsetHeight === sidebar.clientHeight;
            """), "Only Tabs on the side should reserve space for a full-width toolbar"
            changes = change("setSearchEngineSettings", {"engine": "Google", "suggestions": True})
            assert set(changes) == {"searchEngine"}, changes
            assert script("""
                return document.querySelector('input[name="search-engine"]:checked')?.value === 'Google'
                    && !document.querySelector('#start-browsing').disabled;
            """), "The welcome page did not apply a partial search setting"
            changes = change("setContentBlockerEnabled", False)
            assert set(changes) == {"contentBlockers"}, changes
            assert script("return !document.querySelector('#enable-content-blocking').checked;")

            # The same setting appears in both forms. Its description on Welcome can make the row taller.
            group_style = """
                const label = document.querySelector('label[for="enable-content-blocking"]');
                const title = label.querySelector('#ad-blocking-title') ?? label;
                const card = getComputedStyle(label.closest('.card'));
                const body = getComputedStyle(label.closest('.card-body'));
                return [card.backgroundColor, card.borderRadius, body.paddingLeft, getComputedStyle(title).fontWeight];
            """
            welcome_group = script(group_style)
            command("url", {"url": "about:settings#blocking"})
            settings_group = script(group_style)
            assert welcome_group == settings_group, (welcome_group, settings_group)
            print("PASS: settings changes contain only changed fields, preserve edits, and track downloads")
        finally:
            release_download.set()
            if session is not None:
                helpers["request"](port, "DELETE", f"/session/{session}")
            process.terminate()
            try:
                process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("webdriver_binary")
    run_test(parser.parse_args().webdriver_binary)
