"""The browser window's own controls, driven through the AX surface."""

from __future__ import annotations

import collections
import http.server
import pathlib
import sys
import threading
import time
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from AppKit import NSApplicationActivateIgnoringOtherApps  # noqa: E402
from AppKit import NSDate  # noqa: E402
from AppKit import NSRunLoop  # noqa: E402
from AppKit import NSRunningApplication  # noqa: E402
from AppKit import NSWorkspace  # noqa: E402
from ApplicationServices import AXUIElementPerformAction  # noqa: E402
from ApplicationServices import AXValueGetValue  # noqa: E402
from ApplicationServices import kAXChildrenAttribute  # noqa: E402
from ApplicationServices import kAXDescriptionAttribute  # noqa: E402
from ApplicationServices import kAXMenuBarAttribute  # noqa: E402
from ApplicationServices import kAXPositionAttribute  # noqa: E402
from ApplicationServices import kAXRoleAttribute  # noqa: E402
from ApplicationServices import kAXSizeAttribute  # noqa: E402
from ApplicationServices import kAXSubroleAttribute  # noqa: E402
from ApplicationServices import kAXTitleAttribute  # noqa: E402
from ApplicationServices import kAXValueCGPointType  # noqa: E402
from ApplicationServices import kAXValueCGSizeType  # noqa: E402
from ApplicationServices import kAXWindowsAttribute  # noqa: E402
from harness import LadybirdContext  # noqa: E402
from harness import wait_for  # noqa: E402
from harness.ladybird import _ax_attr  # noqa: E402
from Quartz import CGEventCreateMouseEvent  # noqa: E402
from Quartz import CGEventPost  # noqa: E402
from Quartz import kCGEventRightMouseDown  # noqa: E402
from Quartz import kCGEventRightMouseUp  # noqa: E402
from Quartz import kCGHIDEventTap  # noqa: E402
from Quartz import kCGMouseButtonRight  # noqa: E402


class _PageServer(http.server.ThreadingHTTPServer):
    """Serves /<name> as an uncacheable page titled <name>, and counts the requests for each path."""

    def __init__(self):
        self.requests = collections.Counter()
        lock = threading.Lock()
        requests = self.requests

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                with lock:
                    requests[self.path] += 1
                body = f"<!DOCTYPE html><title>{self.path[1:]}</title><p>{self.path[1:]}".encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/html")
                self.send_header("Cache-Control", "no-store")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

        super().__init__(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def url(self, name: str) -> str:
        return f"http://127.0.0.1:{self.server_address[1]}/{name}"

    def count(self, name: str) -> int:
        return self.requests[f"/{name}"]

    def close(self) -> None:
        self.shutdown()
        self.server_close()


def _find_all(element, predicate, depth=0, found=None):
    found = [] if found is None else found
    if element is None or depth > 25:
        return found
    if predicate(element):
        found.append(element)
    # The page's own tree is no part of the browser's controls.
    if _ax_attr(element, kAXRoleAttribute) == "AXWebArea":
        return found
    for child in _ax_attr(element, kAXChildrenAttribute) or []:
        _find_all(child, predicate, depth + 1, found)
    return found


def _windows(app):
    return [
        window
        for window in _ax_attr(app, kAXWindowsAttribute) or []
        if _ax_attr(window, kAXSubroleAttribute) == "AXStandardWindow"
    ]


def _tab(window, title):
    tabs = _find_all(
        window,
        lambda e: _ax_attr(e, kAXRoleAttribute) == "AXRadioButton" and _ax_attr(e, kAXTitleAttribute) == title,
    )
    return tabs[0] if tabs else None


def _buttons_described(window, description):
    return _find_all(
        window,
        lambda e: _ax_attr(e, kAXRoleAttribute) == "AXButton" and _ax_attr(e, kAXDescriptionAttribute) == description,
    )


def _press(element):
    AXUIElementPerformAction(element, "AXPress")


def _press_menu_bar_item(app, title):
    items = _find_all(
        _ax_attr(app, kAXMenuBarAttribute),
        lambda e: _ax_attr(e, kAXRoleAttribute) == "AXMenuItem" and _ax_attr(e, kAXTitleAttribute) == title,
    )
    if not items:
        raise AssertionError(f"No {title!r} item in the menu bar")
    _press(items[0])


def _activate(pid):
    """Brings Ladybird to the front, so that it gets the mouse events posted at its windows."""
    NSRunningApplication.runningApplicationWithProcessIdentifier_(pid).activateWithOptions_(
        NSApplicationActivateIgnoringOtherApps
    )

    # NSWorkspace learns of the change only as this process's run loop runs.
    def is_active():
        NSRunLoop.currentRunLoop().runUntilDate_(NSDate.dateWithTimeIntervalSinceNow_(0.01))
        return NSWorkspace.sharedWorkspace().frontmostApplication().processIdentifier() == pid

    if not wait_for(is_active):
        raise AssertionError("Ladybird couldn't become the active application")


def _frame(element):
    _, position = AXValueGetValue(_ax_attr(element, kAXPositionAttribute), kAXValueCGPointType, None)
    _, size = AXValueGetValue(_ax_attr(element, kAXSizeAttribute), kAXValueCGSizeType, None)
    return position, size


def _choose_from_context_menu(pid, window, element, *item_titles):
    """Right-clicks element, the way a user opens its context menu, and picks the menu's item_titles in turn."""
    position, size = _frame(element)
    _choose_from_context_menu_at(pid, window, (position.x + size.width / 2, position.y + size.height / 2), *item_titles)


def _choose_from_context_menu_at(pid, window, point, *item_titles):
    """Right-clicks at point, and picks the context menu's item_titles in turn: each one before the last opens a
    submenu."""
    _activate(pid)

    def menu_item(title):
        items = _find_all(
            window,
            lambda e: _ax_attr(e, kAXRoleAttribute) == "AXMenuItem" and _ax_attr(e, kAXTitleAttribute) == title,
        )
        return items[0] if items else None

    for event_type in (kCGEventRightMouseDown, kCGEventRightMouseUp):
        CGEventPost(kCGHIDEventTap, CGEventCreateMouseEvent(None, event_type, point, kCGMouseButtonRight))
    for title in item_titles:
        item = wait_for(lambda title=title: menu_item(title), description=f"the context menu's {title!r} item")
        if not item:
            shown = [
                _ax_attr(e, kAXTitleAttribute)
                for e in _find_all(window, lambda e: _ax_attr(e, kAXRoleAttribute) == "AXMenuItem")
            ]
            raise AssertionError(f"The context menu at {point} showed no {title!r} item; menu items: {shown}")
        _press(item)
    wait_for(lambda: menu_item(item_titles[0]) is None, description="the context menu to close")


class _ServedTabsTestCase(unittest.TestCase):
    """Opens a window with a tab for each of TABS, the first one current, all served by a local server."""

    TABS: tuple[str, ...] = ()

    def setUp(self):
        self.server = _PageServer()
        self.addCleanup(self.server.close)
        self.ctx = LadybirdContext(
            self.server.url(self.TABS[0]),
            background_urls=[self.server.url(name) for name in self.TABS[1:]],
            launch_via_launch_services=True,
        )
        self.ctx.start()
        self.addCleanup(self.ctx.stop)
        self.window = _windows(self.ctx.app)[0]
        for name in self.TABS:
            self.assertTrue(
                wait_for(lambda name=name: self.server.count(name) > 0 and _tab(self.window, name) is not None),
                f"the {name!r} tab never loaded",
            )


class TabContextMenuTests(_ServedTabsTestCase):
    TABS = ("current", "background")

    def test_reload_reloads_the_tab_that_was_right_clicked(self):
        current_loads = self.server.count("current")
        background_loads = self.server.count("background")

        _choose_from_context_menu(self.ctx.pid, self.window, _tab(self.window, "background"), "Reload")

        self.assertTrue(
            wait_for(lambda: self.server.count("background") > background_loads),
            "the right-clicked tab didn't reload",
        )
        time.sleep(0.5)
        self.assertEqual(self.server.count("current"), current_loads, "the current tab reloaded instead")


class SidebarTests(unittest.TestCase):
    def setUp(self):
        self.server = _PageServer()
        self.addCleanup(self.server.close)
        self.ctx = LadybirdContext(
            self.server.url("page"), settings={"tabs": {"verticalTabsEnabled": True, "verticalTabsExpanded": True}}
        )
        self.ctx.start()
        self.addCleanup(self.ctx.stop)

    def _sidebar_buttons(self):
        """How many windows offer to hide their sidebar, and how many to show it."""
        windows = _windows(self.ctx.app)
        return (
            sum(len(_buttons_described(window, "Hide Sidebar")) for window in windows),
            sum(len(_buttons_described(window, "Show Sidebar")) for window in windows),
        )

    def test_hiding_one_windows_sidebar_leaves_the_others_open(self):
        app = self.ctx.app
        _press_menu_bar_item(app, "New Window")
        self.assertTrue(wait_for(lambda: self._sidebar_buttons() == (2, 0)), f"got {self._sidebar_buttons()}")

        hide_buttons = _buttons_described(_windows(app)[0], "Hide Sidebar")
        _press(hide_buttons[0])
        self.assertTrue(wait_for(lambda: self._sidebar_buttons() == (1, 1)), f"got {self._sidebar_buttons()}")

        # A new window starts with its sidebar as the user last left one.
        _press_menu_bar_item(app, "New Window")
        self.assertTrue(wait_for(lambda: self._sidebar_buttons() == (1, 2)), f"got {self._sidebar_buttons()}")

    def test_moving_the_sidebar_to_the_other_side_gives_every_window_the_setting(self):
        app = self.ctx.app
        _press_menu_bar_item(app, "New Window")
        self.assertTrue(wait_for(lambda: self._sidebar_buttons() == (2, 0)), f"got {self._sidebar_buttons()}")

        # The windows overlap, so hide the sidebar of the one behind, and right-click the front one's.
        _press(_buttons_described(_windows(app)[1], "Hide Sidebar")[0])
        self.assertTrue(wait_for(lambda: self._sidebar_buttons() == (1, 1)), f"got {self._sidebar_buttons()}")

        # Below the tabs, the sidebar's empty area opens the window's own context menu: Click halfway down it.
        window = _windows(app)[0]
        self.assertTrue(_buttons_described(window, "Hide Sidebar"), "the front window's sidebar isn't open")
        tabs_position, tabs_size = _frame(_find_all(window, lambda e: _ax_attr(e, kAXRoleAttribute) == "AXTabGroup")[0])
        window_position, window_size = _frame(window)
        tabs_bottom = tabs_position.y + tabs_size.height
        point = (tabs_position.x + tabs_size.width / 2, (tabs_bottom + window_position.y + window_size.height) / 2)
        _choose_from_context_menu_at(self.ctx.pid, window, point, "Tab Layout", "Down the Right Side")
        self.assertTrue(wait_for(lambda: self._sidebar_buttons() == (0, 2)), f"got {self._sidebar_buttons()}")


if __name__ == "__main__":
    unittest.main()
