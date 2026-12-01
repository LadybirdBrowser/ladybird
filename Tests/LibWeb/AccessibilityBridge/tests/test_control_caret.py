"""Focused text-control caret offsets exposed through AT-SPI."""

import gi

from harness import AccessibilityBridgeTestCase
from harness import EventCollector
from harness import find_all_by_role
from harness import wait_for

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


class ControlCaretTests(AccessibilityBridgeTestCase):
    FIXTURE = "control-caret.html"

    def test_caret_offset(self):
        (button,) = find_all_by_role(self.doc, "button")
        (field,) = find_all_by_role(self.doc, "text")
        collector = EventCollector("object:text-caret-moved")
        self.addCleanup(collector.close)
        collector.pump(0.3)
        index = next(
            i
            for i in range(Atspi.Action.get_n_actions(button))
            if Atspi.Action.get_action_name(button, i).lower() in ("press", "click")
        )
        self.assertTrue(Atspi.Action.do_action(button, index))
        self.assertTrue(wait_for(lambda: field.get_state_set().contains(Atspi.StateType.FOCUSED)))
        self.assertTrue(wait_for(lambda: Atspi.Text.get_caret_offset(field) == 3))
        collector.pump(0.3)
        self.assertIn(("object:text-caret-moved", 3, "text", "Depot tag"), collector.events)
