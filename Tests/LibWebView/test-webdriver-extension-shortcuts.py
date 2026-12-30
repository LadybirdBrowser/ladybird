#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import importlib
import sys
import tempfile

from pathlib import Path
from urllib.parse import quote

extensions = importlib.import_module("test-webdriver-user-scripts")


def check_shortcuts(driver, profile):
    manifest = {
        "manifest_version": 3,
        "name": "Shortcuts",
        "version": "1",
        "browser_specific_settings": {"gecko": {"id": "shortcuts@extensions.tests.ladybird.org"}},
        "commands": {"first": {"description": "First"}, "second": {"description": "Second"}},
        "options_ui": {"page": "options.html", "open_in_tab": True},
    }
    with extensions.install_extension(profile, manifest) as archive:
        archive.writestr("options.html", '<!doctype html><script src="options.js"></script>')
        archive.writestr(
            "options.js",
            """
                const { commands } = browser;
                Promise.all([commands.openShortcutSettings(), commands.openShortcutSettings()]).then(results => {
                    if (results.every(result => result === undefined))
                        chrome.commands.openShortcutSettings(() => {});
                });
            """,
        )
    with extensions.browser(driver, profile) as command:
        identifier = manifest["browser_specific_settings"]["gecko"]["id"]
        command("url", url=f"about:extensions#shortcuts/{quote(identifier)}")
        result = command(
            "execute/async",
            script="""
                const done = arguments[0];
                function edit(input, value) {
                    input.focus();
                    input.value = value;
                    input.dispatchEvent(new Event("input"));
                }
                function start() {
                    const shortcuts = document.querySelector(".extension-shortcuts");
                    if (!shortcuts || !shortcuts.querySelector("input")) return requestAnimationFrame(start);
                    const first = shortcuts.querySelector('form[data-name="first"] input');
                    const second = shortcuts.querySelector('form[data-name="second"] input');
                    if (!shortcuts.open || document.activeElement !== first) return done("Shortcut field not focused");
                    function state(input) {
                        const error = document.getElementById(input.getAttribute("aria-describedby"));
                        if (!error || error !== input.form.querySelector(".shortcut-error")) return "No associated error";
                        return [input.value, input.defaultValue, input.form.querySelector("button").disabled,
                                input.getAttribute("aria-invalid"), !!input.form.querySelector(".shortcut-error").textContent];
                    }

                    // Submit both commands in one turn. The first reply lists both commands, but
                    // must neither overwrite the next edit nor hide the second command's error.
                    const replies = [];
                    document.addEventListener("WebUIMessage", function changed({ detail }) {
                        if (detail.name !== "shortcutResult") return;
                        replies.push([detail.data.name, !!detail.data.error]);
                        if (replies.length !== 2) return;
                        document.removeEventListener("WebUIMessage", changed);
                        done([replies, state(first), state(second),
                              document.activeElement === first, first.selectionStart, first.selectionEnd]);
                    });
                    edit(first, "Alt + Shift + Y");
                    first.form.requestSubmit();
                    edit(second, "Alt+Shift+Y");
                    second.form.requestSubmit();
                    edit(first, "Alt+Shift+K");
                    first.setSelectionRange(4, 9);
                }
                start();
            """,
            args=[],
        )
        assert result == [
            [["first", False], ["second", True]],
            ["Alt+Shift+K", "Alt+Shift+Y", False, None, False],
            ["Alt+Shift+Y", "", False, "true", True],
            True,
            4,
            9,
        ], result

        result = command(
            "execute/async",
            script="""
                const done = arguments[0];
                const input = document.querySelector('form[data-name="first"] input');
                // All three calls by the options page should focus the same editor without
                // navigating away, even when the fragment hasn't changed.
                let calls = 0;
                document.addEventListener("WebUIMessage", function focused({ detail }) {
                    if (detail.name !== "focusShortcuts" || detail.data !== location.href) return;
                    if (++calls < 3) return;
                    document.removeEventListener("WebUIMessage", focused);
                    done([document.activeElement === input, input.value, input.defaultValue]);
                });
                const install = document.querySelector("#install");
                install.focus();
                const stale = new CustomEvent("WebUIMessage", {
                    detail: { name: "focusShortcuts", data: "about:extensions#shortcuts/other" },
                });
                document.dispatchEvent(stale);
                if (document.activeElement !== install) return done("Stale focus request");
                document.querySelector(".extension-options").click();
            """,
            args=[],
        )
        assert result == [True, "Alt+Shift+K", "Alt+Shift+Y"], result

        result = command(
            "execute/async",
            script="""
                const done = arguments[0];
                const input = document.querySelector('form[data-name="first"] input');
                const save = input.form.querySelector("button");
                input.value = "Alt + Shift + Y";
                input.dispatchEvent(new Event("input"));
                const unchanged = save.disabled;
                input.value = "";
                input.dispatchEvent(new Event("input"));
                document.addEventListener("WebUIMessage", function changed({ detail }) {
                    if (detail.name !== "shortcutResult") return;
                    document.removeEventListener("WebUIMessage", changed);
                    done([unchanged, input.value, input.defaultValue, save.disabled]);
                });
                input.form.requestSubmit();
            """,
            args=[],
        )
        assert result == [True, "", "", True], result

        result = command(
            "execute/async",
            script=r"""
                const done = arguments[0];
                const first = document.querySelector('form[data-name="first"] input');
                const second = document.querySelector('form[data-name="second"] input');
                function submit(input, shortcut) {
                    input.value = shortcut;
                    input.dispatchEvent(new Event("input"));
                    input.form.requestSubmit();
                }
                const replies = [];
                document.addEventListener("WebUIMessage", function changed({ detail }) {
                    if (detail.name !== "shortcutResult") return;
                    replies.push(!!detail.data.error);
                    if (replies.length !== 4) return;
                    document.removeEventListener("WebUIMessage", changed);
                    done([replies, first.value, first.defaultValue, first.getAttribute("aria-invalid"),
                          first.form.querySelector("button").disabled, !!first.form.querySelector(".shortcut-error").textContent,
                          second.value]);
                });
                // The first and last saves have identical text. Only the last one
                // conflicts, since the second command has taken the binding by then.
                submit(first, "Alt+Shift+Y");
                submit(first, "Alt+Shift+K");
                submit(second, "Alt+\u0085Shift+Y");
                submit(first, "Alt+Shift+Y");
            """,
            args=[],
        )
        assert result == [
            [False, False, False, True],
            "Alt+Shift+Y",
            "Alt+Shift+K",
            "true",
            False,
            True,
            "Alt+Shift+Y",
        ], result

        check_reload_during_press(command, identifier)


def check_reload_during_press(command, identifier):
    def point(*actions):
        mouse = {"type": "pointer", "id": "mouse", "parameters": {"pointerType": "mouse"}, "actions": actions}
        command("actions", actions=[mouse])

    x, y = command(
        "execute/async",
        script="""
            const [id, done] = arguments;
            ladybird.sendMessage("setEnabled", { id, enabled: false });
            (function disabled() {
                if (document.querySelector(".extension-shortcuts input")) return requestAnimationFrame(disabled);
                const box = document.querySelector(".extension-enabled");
                box.scrollIntoView({ block: "center" });
                const { x, y, width, height } = box.getBoundingClientRect();
                done([Math.round(x + width / 2), Math.round(y + height / 2)]);
            })();
        """,
        args=[identifier],
    )
    point({"type": "pointerMove", "x": x, "y": y}, {"type": "pointerDown", "button": 0})
    result = command(
        "execute/async",
        script="""
            const [id, done] = arguments;
            // Keep the old row under the pointer while a new load requests focus and changes a binding.
            document.addEventListener("WebUIMessage", function enabled({ detail }) {
                if (detail.name !== "loadExtensions") return;
                const extension = detail.data.find(item => item.id === id && item.commands?.length);
                if (!extension) return;
                document.removeEventListener("WebUIMessage", enabled);
                document.dispatchEvent(new CustomEvent("WebUIMessage", {
                    detail: { name: "focusShortcuts", data: location.href },
                }));
                ladybird.sendMessage("setShortcut", {
                    id, loadSerial: extension.loadSerial, name: "first", shortcut: "Alt+Shift+U", requestId: 100,
                });
            });
            document.addEventListener("WebUIMessage", function saved({ detail }) {
                if (detail.name !== "shortcutResult") return;
                document.removeEventListener("WebUIMessage", saved);
                done(detail.data.error ?? !document.querySelector(".extension-shortcuts input"));
            });
            ladybird.sendMessage("setEnabled", { id, enabled: true });
        """,
        args=[identifier],
    )
    assert result is True, result
    point({"type": "pointerMove", "x": 1, "y": 1}, {"type": "pointerUp", "button": 0})
    result = command(
        "execute/async",
        script="""
            const done = arguments[0];
            (function rendered() {
                const input = document.querySelector('form[data-name="first"] input');
                if (!input) return requestAnimationFrame(rendered);
                done([input.value, document.activeElement === input]);
            })();
        """,
        args=[],
    )
    assert result == ["Alt+Shift+U", True], result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as directory:
        check_shortcuts(sys.argv[1], Path(directory))
