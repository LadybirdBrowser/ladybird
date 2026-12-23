#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import json
import os
import runpy
import subprocess
import tempfile
import time

from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("test-webdriver-delete-session.py")))

CONTROL = "\ue009"
SHIFT = "\ue008"
ESCAPE = "\ue00c"


def bookmark(name):
    return {"id": name, "type": "bookmark", "title": name, "url": f"https://{name}.example/"}


def folder(name, *children):
    return {"id": name, "type": "folder", "title": name, "children": list(children)}


BOOKMARKS = [
    bookmark("a"),
    folder("outer", bookmark("b"), folder("inner", bookmark("c")), bookmark("d")),
    bookmark("e"),
    folder("last"),
    bookmark("f"),
]


def describe(items):
    return " ".join(
        f"{item['id']}({describe(item['children'])})" if item["type"] == "folder" else item["id"] for item in items
    )


class BookmarksPage:
    def __init__(self, port, session, bookmarks_path):
        self.port = port
        self.session = session
        self.bookmarks_path = bookmarks_path

    def command(self, path, body):
        status, payload, raw = helpers["request"](self.port, "POST", f"/session/{self.session}/{path}", body)
        assert status == 200, raw
        return payload["value"]

    def script(self, source, *args):
        return self.command("execute/sync", {"script": source, "args": list(args)})

    def answer_question(self, expected_text, answer):
        def text():
            status, payload, _ = helpers["request"](self.port, "GET", f"/session/{self.session}/alert/text")
            return payload["value"] if status == 200 else None

        self.wait_until(text, expected_text)
        self.command(f"alert/{answer}", {})

    def click_later(self, selector):
        """Clicks with no command waiting for it, as pointer actions only complete once the dialog they open is closed."""
        self.script("setTimeout(() => document.querySelector(arguments[0]).click());", selector)

    def receive(self, message):
        """Acts as the native context menu, whose items are for the page to carry out."""
        self.script(
            """
            const event = new CustomEvent('WebUIMessage', { detail: { name: arguments[0] } });
            setTimeout(() => document.dispatchEvent(event));
        """,
            message,
        )

    def wait_until(self, find, expected):
        deadline = time.monotonic() + helpers["EVENT_TIMEOUT_SECONDS"]
        while (found := find()) != expected:
            assert time.monotonic() < deadline, f"Expected {expected!r}, but found {found!r}"
            time.sleep(0.02)

    def open(self):
        self.command("url", {"url": "about:bookmarks"})
        self.wait_until(self.rows, "a outer e last f")
        # The page's own listener comes first, so it has shown the bookmarks by the time they are kept here.
        self.script("""
            document.addEventListener('WebUIMessage', ({ detail }) => {
                if (detail.name === 'loadBookmarks') window.shownBookmarks = detail.data;
            });
        """)

    def expect_bookmarks(self, expected):
        self.wait_until(lambda: describe(self.script("return window.shownBookmarks ?? [];") or BOOKMARKS), expected)
        # The browser saves the bookmarks before it sends them to the page, so the file is complete by now.
        assert describe(json.loads(self.bookmarks_path.read_text())["items"]) == expected

    def import_bookmarks(self, html):
        export = self.bookmarks_path.with_suffix(".html")
        export.write_text(html)
        (picker_id,) = self.command("element", {"using": "css selector", "value": "#import-file"}).values()
        self.command(f"element/{picker_id}/value", {"text": str(export)})
        self.wait_until(lambda: self.script("return window.shownBookmarks?.at(-1).title;"), "Imported Bookmarks")
        return json.loads(self.bookmarks_path.read_text())["items"][-1]["children"]

    def rows(self):
        return self.script("return [...document.querySelectorAll('.row')].map(row => row.dataset.id).join(' ');")

    def selected(self):
        return self.script("""
            return [...document.querySelectorAll('.row.selected')].map(row => row.dataset.id).join(' ');
        """)

    def place(self, selector, vertical=0.5):
        return self.script(
            """
            const rect = document.querySelector(arguments[0]).getBoundingClientRect();
            return [Math.round(rect.x + rect.width / 2), Math.round(rect.y + rect.height * arguments[1])];
        """,
            selector,
            vertical,
        )

    def move_dialog_is_open(self):
        return self.script("return document.querySelector('#move-dialog').open;")

    def choose_folder(self, path):
        """Chooses a folder in the dialog that asks where to move the selected items, and confirms it."""
        self.script(
            """
            const select = document.querySelector('#move-folder');
            select.value = [...select.options].find(option => option.text === arguments[0]).value;
        """,
            path,
        )
        self.click("#move-confirm-button")
        self.wait_until(self.move_dialog_is_open, False)

    def perform(self, pointer_actions, held_keys=()):
        pauses = [{"type": "pause"}] * len(held_keys)
        keys = [{"type": "keyDown", "value": key} for key in held_keys]
        keys += [{"type": "pause"}] * len(pointer_actions)
        keys += [{"type": "keyUp", "value": key} for key in held_keys]
        self.command(
            "actions",
            {
                "actions": [
                    {"type": "key", "id": "keyboard", "actions": keys},
                    {
                        "type": "pointer",
                        "id": "mouse",
                        "parameters": {"pointerType": "mouse"},
                        "actions": pauses + pointer_actions,
                    },
                ]
            },
        )

    def click(self, selector, *held_keys):
        x, y = self.place(selector)
        self.perform(
            [
                {"type": "pointerMove", "x": x, "y": y},
                {"type": "pointerDown", "button": 0},
                {"type": "pointerUp", "button": 0},
            ],
            held_keys,
        )

    def press(self, *keys):
        self.command(
            "actions",
            {
                "actions": [
                    {
                        "type": "key",
                        "id": "keyboard",
                        "actions": [{"type": "keyDown", "value": key} for key in keys]
                        + [{"type": "keyUp", "value": key} for key in reversed(keys)],
                    }
                ]
            },
        )

    def drag(self, source, target, vertical=0.5):
        """Drags to the given part of the target's height, and returns the kind of drop that the page marked there."""
        start_x, start_y = self.place(source)
        end_x, end_y = self.place(target, vertical)
        self.perform(
            [
                {"type": "pointerMove", "x": start_x, "y": start_y},
                {"type": "pointerDown", "button": 0},
                {"type": "pointerMove", "x": start_x + 10, "y": start_y},
                {"type": "pointerMove", "x": end_x - 1, "y": end_y},
                {"type": "pointerMove", "x": end_x, "y": end_y},
            ]
        )
        mark = self.script("""
            const marked = document.querySelector('.drop-above, .drop-below, .drop-inside');
            return marked && `${marked.className.match(/drop-(\\w+)/)[1]} ${marked.dataset.id ?? 'bar'}`;
        """)
        self.perform([{"type": "pointerUp", "button": 0}])
        return mark


def row(name):
    return f'.row[data-id="{name}"]'


def link(name):
    return f'.folder-link[data-id="{name}"]'


ROOT_LINK = ".folder-link:first-child"


def test_dragging_folders_in_the_folder_list(page):
    # A folder can be dragged out of another one, to the place between two others.
    assert page.drag(link("inner"), link("last"), 0.1) == "above last"
    page.expect_bookmarks("a outer(b d) e inner(c) last() f")

    # With no folders below it, the place right below a folder is the one after it.
    assert page.drag(link("outer"), link("last"), 0.9) == "below last"
    page.expect_bookmarks("a e inner(c) last() outer(b d) f")

    assert page.drag(link("inner"), link("outer")) == "inside outer"
    page.expect_bookmarks("a e last() outer(b d inner(c)) f")

    # Right below a folder that shows folders of its own is the place of the first of those.
    assert page.drag(link("last"), link("outer"), 0.9) == "below outer"
    page.expect_bookmarks("a e outer(last() b d inner(c)) f")

    # A folder cannot go into itself or a folder in it.
    assert page.drag(link("outer"), link("inner")) is None
    page.expect_bookmarks("a e outer(last() b d inner(c)) f")

    assert page.drag(link("inner"), ROOT_LINK) == "inside bar"
    page.expect_bookmarks("a e outer(last() b d) f inner(c)")

    # The list does not show bookmarks, so a bookmark only goes inside of the folders in it.
    assert page.drag(row("a"), link("outer"), 0.1) == "inside outer"
    page.expect_bookmarks("e outer(last() b d a) f inner(c)")


def test_selecting_with_modifier_keys(page):
    page.click(row("a"), CONTROL)
    page.click(row("e"), CONTROL)
    assert page.selected() == "a e"
    page.click(row("a"), CONTROL)
    assert page.selected() == "e"

    page.click(row("outer"), CONTROL)
    page.click(row("last"), SHIFT)
    assert page.selected() == "outer e last"
    # A second range starts from the same item, and replaces the first one.
    page.click(row("a"), SHIFT)
    assert page.selected() == "a outer"
    page.click(row("f"), CONTROL)
    assert page.selected() == "a outer f"

    page.press(ESCAPE)
    assert page.selected() == ""
    page.press(CONTROL, "a")
    assert page.selected() == "a outer e last f"

    # With no item to start a range from, only the clicked one is selected.
    page.click(row("e"), SHIFT)
    assert page.selected() == "e"

    # A plain click still opens what it is on, which leaves the selection behind.
    page.click(row("outer"))
    assert page.rows() == "b inner d"
    assert page.selected() == ""
    assert page.script("return location.href.startsWith('about:bookmarks');")

    # Typing in the search field is not about the list.
    page.click("#search-input")
    page.press(CONTROL, "a")
    assert page.selected() == ""

    # A range does not start from an item that was selected before its folder was opened again.
    page.click(row("b"), CONTROL)
    page.click(link("outer"))
    assert page.selected() == ""
    page.click(row("d"), SHIFT)
    assert page.selected() == "d"


def test_dragging_a_selection(page):
    page.click(row("a"), CONTROL)
    page.click(row("e"), CONTROL)
    page.click(row("f"), CONTROL)
    assert page.drag(row("e"), row("last")) == "inside last"
    page.expect_bookmarks("outer(b inner(c) d) last(a e f)")

    page.click(link("last"))
    page.click(row("a"), CONTROL)
    page.click(row("e"), CONTROL)
    assert page.drag(row("a"), row("f"), 0.9) == "below f"
    page.expect_bookmarks("outer(b inner(c) d) last(f a e)")
    assert page.rows() == "f a e"
    assert page.selected() == "a e"

    # An item that is not in the selection moves alone.
    assert page.drag(row("f"), ROOT_LINK) == "inside bar"
    page.expect_bookmarks("outer(b inner(c) d) last(a e) f")
    assert page.selected() == ""


def test_dragging_search_results(page):
    page.script("""
        const input = document.querySelector('#search-input');
        input.value = 'example';
        input.dispatchEvent(new Event('input'));
    """)
    assert page.rows() == "a b c d e f"
    page.click(row("b"), CONTROL)
    page.click(row("d"), SHIFT)
    assert page.selected() == "b c d"

    # There is no place between two search results, which can be in different folders.
    assert page.drag(row("b"), row("f"), 0.9) is None
    page.expect_bookmarks(describe(BOOKMARKS))

    assert page.drag(row("b"), link("last")) == "inside last"
    page.expect_bookmarks("a outer(inner()) e last(b c d) f")


def test_context_menu_of_a_nested_folder(page):
    page.script(
        """
        ladybird.sendMessage = (name, data) => { window.sentMessage = [name, data.id, data.parentFolderId]; };
        const event = new MouseEvent('contextmenu', { bubbles: true, cancelable: true });
        document.querySelector(arguments[0]).dispatchEvent(event);
    """,
        link("inner"),
    )
    assert page.script("return window.sentMessage;") == ["showContextMenu", "inner", "outer"]


def test_deleting_several_items_asks_first(page):
    page.click(row("a"), CONTROL)
    page.click(row("e"), CONTROL)
    page.receive("deleteSelectedItems")
    page.answer_question("Delete 2 items?", "dismiss")
    assert page.rows() == "a outer e last f"
    assert page.selected() == "a e"

    page.receive("deleteSelectedItems")
    page.answer_question("Delete 2 items?", "accept")
    page.expect_bookmarks("outer(b inner(c) d) last() f")

    page.click(row("outer"), CONTROL)
    page.click(row("f"), CONTROL)
    page.receive("deleteSelectedItems")
    page.answer_question("Delete 2 items? Deleting a folder also deletes everything in it.", "accept")
    page.expect_bookmarks("last()")


def test_moving_a_selection_to_a_folder(page):
    page.click(row("a"), CONTROL)
    page.click(row("last"), CONTROL)
    page.receive("moveSelectedItems")
    page.wait_until(page.move_dialog_is_open, True)
    assert page.script("return document.querySelector('#move-dialog-title').textContent;") == "Move 2 items"
    # A folder that moves is not a place to move to.
    folders = page.script("return [...document.querySelector('#move-folder').options].map(({ text }) => text);")
    assert folders == ["Bookmarks bar", "outer", "outer / inner"]

    # Keys in the dialog are not about the list behind it, so Esc only closes the dialog.
    page.press(CONTROL, "a")
    page.press(ESCAPE)
    page.wait_until(page.move_dialog_is_open, False)
    assert page.selected() == "a last"

    page.receive("moveSelectedItems")
    page.wait_until(page.move_dialog_is_open, True)
    page.click("#move-cancel-button")
    page.wait_until(page.move_dialog_is_open, False)
    page.expect_bookmarks(describe(BOOKMARKS))

    page.receive("moveSelectedItems")
    page.wait_until(page.move_dialog_is_open, True)
    page.choose_folder("outer / inner")
    page.expect_bookmarks("outer(b inner(c a last()) d) e f")

    # Items that are in the folder already keep their place in it, and so does what is in them.
    page.script("""
        const input = document.querySelector('#search-input');
        input.value = 'e';
        input.dispatchEvent(new Event('input'));
    """)
    assert page.rows() == "outer b inner c a d e f"
    page.click(row("inner"), CONTROL)
    page.click(row("c"), CONTROL)
    page.click(row("f"), CONTROL)
    page.receive("moveSelectedItems")
    page.wait_until(page.move_dialog_is_open, True)
    page.choose_folder("outer")
    page.expect_bookmarks("outer(b inner(c a last()) d f) e")

    # The folder can be deleted in another window while the dialog is open.
    page.press(ESCAPE)
    page.click(row("d"), CONTROL)
    page.receive("moveSelectedItems")
    page.wait_until(page.move_dialog_is_open, True)
    page.script("ladybird.sendMessage('deleteItems', { ids: ['inner'] });")
    page.expect_bookmarks("outer(b d f) e")
    page.choose_folder("outer / inner")
    page.script("ladybird.sendMessage('deleteItems', { ids: ['f'] });")
    page.expect_bookmarks("outer(b d) e")


def test_editing_multiple_items(page):
    def select_all_state():
        return page.script("""
            const checkbox = document.querySelector('#select-all');
            return checkbox.indeterminate ? 'some' : checkbox.checked ? 'all' : 'none';
        """)

    def buttons_enabled():
        return page.script("return !document.querySelector('#move-button, #delete-button').disabled;")

    assert page.script("return document.querySelectorAll('.row input').length;") == 0
    page.click("#menu-toggle")
    page.click("#edit-multiple-button")
    assert page.script("return document.querySelectorAll('.row input[type=checkbox]').length;") == 5
    assert select_all_state() == "none"
    assert not buttons_enabled()

    # A click anywhere on a row checks it, and does not open it.
    page.click(row("outer"))
    page.click(f"{row('e')} input")
    assert page.selected() == "outer e"
    assert page.rows() == "a outer e last f"
    assert page.script("return document.querySelector('#selection-count').textContent;") == "2 selected"
    assert select_all_state() == "some"
    assert buttons_enabled()

    page.click(row("f"), SHIFT)
    assert page.selected() == "outer e last f"
    page.script("document.querySelector('.row[data-id=outer] input').focus();")
    page.press(" ")
    assert page.selected() == "e last f"

    page.click("#select-all")
    assert page.selected() == "a outer e last f"
    assert select_all_state() == "all"
    page.click("#select-all")
    assert page.selected() == ""

    # A click on a check box is one on its row, so it can select a range as well.
    page.click(f"{row('a')} input")
    page.click(f"{row('e')} input", SHIFT)
    assert page.selected() == "a outer e"
    page.press(ESCAPE)
    assert page.selected() == ""

    # A single item is deleted without a question, as it is from its menu.
    page.click(row("a"))
    page.click("#delete-button")
    page.expect_bookmarks("outer(b inner(c) d) e last() f")
    assert page.rows() == "outer e last f"
    assert select_all_state() == "none"

    # The folder list still opens folders, where the check boxes stay.
    page.click(link("outer"))
    assert page.rows() == "b inner d"
    assert page.script("return document.querySelectorAll('.row input[type=checkbox]').length;") == 3

    page.click(row("b"))
    page.click(row("d"))
    page.click("#move-button")
    page.wait_until(page.move_dialog_is_open, True)
    page.choose_folder("Bookmarks bar")
    page.expect_bookmarks("outer(inner(c)) e last() f b d")

    page.click(ROOT_LINK)
    page.click(row("e"))
    page.click(row("b"))
    page.click_later("#delete-button")
    page.answer_question("Delete 2 items?", "accept")
    page.expect_bookmarks("outer(inner(c)) last() f d")

    page.click("#done-button")
    assert page.script("return document.querySelectorAll('.row input').length;") == 0

    # The menu leaves the mode as well, and a range does not start from an item that was checked before.
    page.click("#menu-toggle")
    page.click("#edit-multiple-button")
    page.click(row("f"))
    page.click("#menu-toggle")
    page.click("#edit-multiple-button")
    assert page.script("return document.querySelectorAll('.row input').length;") == 0
    page.click(row("d"), SHIFT)
    assert page.selected() == "d"


def test_importing_wrapped_bookmark_list(page):
    (bookmark,) = page.import_bookmarks('<div><DL><DT><A HREF="https://a.example/">A</A></DT></DL></div>')
    assert bookmark["url"] == "https://a.example/", bookmark


def test_importing_safari_bookmarks(page):
    def child_urls(folder):
        return [child["url"] for child in folder["children"]]

    folders = page.import_bookmarks("""
        <DT><H3>Empty Folder</H3>
        <DT><H3>Favorites</H3>
        <DL><p><DT><A HREF="https://a.example/">A</A></DL><p>
        <DT><H3>Bookmarks Menu</H3>
        <DL><p><DT><A HREF="https://b.example/">B</A></DL><p>
    """)
    assert all(item["type"] == "folder" for item in folders), folders
    assert [(folder["title"], child_urls(folder)) for folder in folders] == [
        ("Empty Folder", []),
        ("Favorites", ["https://a.example/"]),
        ("Bookmarks Menu", ["https://b.example/"]),
    ], folders


def run_test(webdriver_binary):
    # The browser's UI answers about:bookmarks, so there is no such page without it. The offscreen platform lets the UI
    # run with no display, as on CI, unless the environment names another.
    environment = os.environ.copy()
    environment.setdefault("QT_QPA_PLATFORM", "offscreen")

    for test in (
        test_dragging_folders_in_the_folder_list,
        test_selecting_with_modifier_keys,
        test_dragging_a_selection,
        test_dragging_search_results,
        test_context_menu_of_a_nested_folder,
        test_deleting_several_items_asks_first,
        test_moving_a_selection_to_a_folder,
        test_editing_multiple_items,
        test_importing_wrapped_bookmark_list,
        test_importing_safari_bookmarks,
    ):
        with tempfile.TemporaryDirectory() as directory:
            bookmarks_path = Path(directory) / "config" / "Bookmarks.json"
            bookmarks_path.parent.mkdir()
            bookmarks_path.write_text(json.dumps({"version": 2, "items": BOOKMARKS}))

            process, port = helpers["launch_webdriver"](webdriver_binary, "--profile-path", directory, env=environment)
            try:
                status, payload, raw = helpers["request"](
                    port, "POST", "/session", {"capabilities": {"alwaysMatch": {"ladybird:headless": False}}}
                )
                assert status == 200, raw
                page = BookmarksPage(port, payload["value"]["sessionId"], bookmarks_path)
                page.open()
                test(page)
                print(f"PASS: {test.__name__}")

                status, _, raw = helpers["request"](port, "DELETE", f"/session/{page.session}")
                assert status == 200, raw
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
