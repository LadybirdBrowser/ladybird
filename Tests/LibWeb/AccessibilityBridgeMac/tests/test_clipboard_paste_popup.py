"""The "Paste" popup that lets a page read what another application put on the clipboard."""

from __future__ import annotations

import pathlib
import re
import sys
import time
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from AppKit import NSApplicationActivateIgnoringOtherApps  # noqa: E402
from AppKit import NSPasteboard  # noqa: E402
from AppKit import NSPasteboardTypeString  # noqa: E402
from AppKit import NSWorkspace  # noqa: E402
from ApplicationServices import AXUIElementPerformAction  # noqa: E402
from ApplicationServices import AXValueGetValue  # noqa: E402
from ApplicationServices import kAXChildrenAttribute  # noqa: E402
from ApplicationServices import kAXEnabledAttribute  # noqa: E402
from ApplicationServices import kAXPositionAttribute  # noqa: E402
from ApplicationServices import kAXPressAction  # noqa: E402
from ApplicationServices import kAXRoleAttribute  # noqa: E402
from ApplicationServices import kAXSizeAttribute  # noqa: E402
from ApplicationServices import kAXTitleAttribute  # noqa: E402
from ApplicationServices import kAXValueAttribute  # noqa: E402
from ApplicationServices import kAXValueCGPointType  # noqa: E402
from ApplicationServices import kAXValueCGSizeType  # noqa: E402
from harness import find_all_by_role  # noqa: E402
from harness import wait_for  # noqa: E402
from harness.ladybird import FIXTURE_DIR  # noqa: E402
from harness.ladybird import LadybirdContext  # noqa: E402
from harness.ladybird import _ax_attr  # noqa: E402
from Quartz import CGEventCreateKeyboardEvent  # noqa: E402
from Quartz import CGEventCreateMouseEvent  # noqa: E402
from Quartz import CGEventPost  # noqa: E402
from Quartz import CGEventPostToPid  # noqa: E402
from Quartz import kCGEventLeftMouseDown  # noqa: E402
from Quartz import kCGEventLeftMouseUp  # noqa: E402
from Quartz import kCGHIDEventTap  # noqa: E402
from Quartz import kCGMouseButtonLeft  # noqa: E402

from tests.test_native_control_key_editing import activate_fixture  # noqa: E402

ESCAPE_KEY_CODE = 53


def find_all_in(root, role, title):
    found = []

    def visit(element, depth):
        if depth > 12:
            return
        if _ax_attr(element, kAXRoleAttribute) == role and _ax_attr(element, kAXTitleAttribute) == title:
            found.append(element)
        for child in _ax_attr(element, kAXChildrenAttribute) or []:
            visit(child, depth + 1)

    visit(root, 0)
    return found


class ClipboardPastePopupTests(unittest.TestCase):
    def setUp(self):
        super().setUp()
        self._previous_application = NSWorkspace.sharedWorkspace().frontmostApplication()
        self.ctx = LadybirdContext(
            (FIXTURE_DIR / "clipboard-paste-popup.html").as_uri(), launch_via_launch_services=True
        )
        self.addCleanup(self._cleanup_fixture)
        self.ctx.start()
        self.assertTrue(wait_for(lambda: self._result() == "ready"), "fixture did not finish loading")
        activate_fixture(self.ctx.pid)

    def _cleanup_fixture(self):
        self.ctx.stop()
        if self._previous_application:
            self._previous_application.activateWithOptions_(NSApplicationActivateIgnoringOtherApps)

    def _result(self):
        for field in find_all_by_role(self.ctx.web, "AXTextField"):
            value = _ax_attr(field, kAXValueAttribute)
            if isinstance(value, str) and (value in ("loading", "ready") or re.match(r"\d+ ", value)):
                return value
        return None

    def _settled_result(self):
        self.assertTrue(wait_for(lambda: re.match(r"\d+ (resolved|rejected)", self._result() or "")), self._result())
        return self._result().split(" ", 1)[1]

    def _click_page_button(self, name):
        button = next(
            (b for b in find_all_by_role(self.ctx.web, "AXButton") if _ax_attr(b, kAXTitleAttribute) == name), None
        )
        self.assertIsNotNone(button, name)
        _, position = AXValueGetValue(_ax_attr(button, kAXPositionAttribute), kAXValueCGPointType, None)
        _, size = AXValueGetValue(_ax_attr(button, kAXSizeAttribute), kAXValueCGSizeType, None)
        point = (position.x + size.width / 2, position.y + size.height / 2)
        activate_fixture(self.ctx.pid)
        for event_type in (kCGEventLeftMouseDown, kCGEventLeftMouseUp):
            CGEventPost(kCGHIDEventTap, CGEventCreateMouseEvent(None, event_type, point, kCGMouseButtonLeft))

    def _paste_buttons(self):
        # The popup is part of the browser's own interface, not of the page.
        return [button for button in find_all_in(self.ctx.app, "AXButton", "Paste") if not self._is_in_page(button)]

    def _is_in_page(self, element):
        return any(element == candidate for candidate in find_all_by_role(self.ctx.web, "AXButton"))

    def _put_text_on_clipboard(self, text):
        pasteboard = NSPasteboard.generalPasteboard()
        pasteboard.clearContents()
        pasteboard.setString_forType_(text, NSPasteboardTypeString)

    def test_pressing_paste_hands_over_the_clipboard(self):
        self._put_text_on_clipboard("from another application")
        clicked = time.monotonic()
        self._click_page_button("Read")
        self.assertTrue(wait_for(lambda: self._paste_buttons()), "the Paste popup did not open")
        paste = self._paste_buttons()[0]
        enabled = _ax_attr(paste, kAXEnabledAttribute)
        # The button stays disabled for a second after the popup opens, which a slow walk of the tree can outlast.
        if time.monotonic() - clicked < 0.8:
            self.assertFalse(enabled, "the Paste button was enabled at once")
        self.assertEqual(self._result().split(" ", 1)[1], "pending")
        self.assertTrue(wait_for(lambda: _ax_attr(paste, kAXEnabledAttribute)), "the Paste button stayed disabled")
        self.assertEqual(AXUIElementPerformAction(paste, kAXPressAction), 0)
        self.assertEqual(self._settled_result(), "resolved from another application")
        self.assertTrue(wait_for(lambda: not self._paste_buttons()), "the Paste popup stayed open")

    def test_escape_dismisses_the_popup(self):
        self._put_text_on_clipboard("from another application")
        self._click_page_button("Read")
        self.assertTrue(wait_for(lambda: self._paste_buttons()), "the Paste popup did not open")
        for down in (True, False):
            CGEventPostToPid(self.ctx.pid, CGEventCreateKeyboardEvent(None, ESCAPE_KEY_CODE, down))
        self.assertEqual(self._settled_result(), "rejected NotAllowedError")
        self.assertTrue(wait_for(lambda: not self._paste_buttons()), "the Paste popup stayed open")

    def test_the_page_reads_its_own_text_without_the_popup(self):
        self._put_text_on_clipboard("from another application")
        self._click_page_button("Write then read")
        self.assertEqual(self._settled_result(), "resolved written by the page")
        time.sleep(0.5)
        self.assertEqual(self._paste_buttons(), [])


if __name__ == "__main__":
    unittest.main()
