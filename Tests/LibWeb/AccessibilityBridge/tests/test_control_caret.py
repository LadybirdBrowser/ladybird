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

    def _named(self, role, name):
        return next(node for node in find_all_by_role(self.doc, role) if node.get_name() == name)

    def _check_move(self, field_name, button_name, expected):
        button = self._named("button", button_name)
        field = self._named("text", field_name)
        collector = EventCollector("object:text-caret-moved")
        self.addCleanup(collector.close)
        collector.pump(0.3)

        self.assertTrue(Atspi.Component.grab_focus(field))
        self.assertTrue(wait_for(lambda: Atspi.Text.get_caret_offset(field) == 1))
        self.assertTrue(wait_for(lambda: field.get_state_set().contains(Atspi.StateType.FOCUSED)))
        index = next(
            i
            for i in range(Atspi.Action.get_n_actions(button))
            if Atspi.Action.get_action_name(button, i).lower() in ("press", "click")
        )
        self.assertTrue(Atspi.Action.do_action(button, index))
        self.assertTrue(wait_for(lambda: Atspi.Text.get_caret_offset(field) == expected))

        def received_caret_move():
            collector.pump(0.02)
            return ("object:text-caret-moved", expected, "text", field_name) in collector.events

        self.assertTrue(wait_for(received_caret_move), collector.events)

    def test_caret_offset(self):
        self._check_move("Depot tag", "Move caret", 3)
        field = self._named("text", "Depot tag")
        self.assertEqual(Atspi.Text.get_character_count(field), 6)
        self.assertEqual(Atspi.Text.get_text(field, 3, 4), "C")
        result = Atspi.Text.get_string_at_offset(field, 3, Atspi.TextGranularity.CHAR)
        self.assertEqual((result.content, result.start_offset, result.end_offset), ("C", 3, 4))
        self.assertEqual(Atspi.Text.get_text(field, 1, 2), chr(0x1F642))
        before = Atspi.Text.get_text_before_offset(field, 2, Atspi.TextBoundaryType.CHAR)
        self.assertEqual((before.content, before.start_offset, before.end_offset), (chr(0x1F642), 1, 2))
        after = Atspi.Text.get_text_after_offset(field, 1, Atspi.TextBoundaryType.CHAR)
        self.assertEqual((after.content, after.start_offset, after.end_offset), ("B", 2, 3))
        result = Atspi.Text.get_string_at_offset(field, 1, Atspi.TextGranularity.LINE)
        self.assertEqual((result.start_offset, result.end_offset), (0, 6))

    def test_textarea_line_offsets(self):
        field = self._named("text", "Lines")
        current = Atspi.Text.get_string_at_offset(field, 1, Atspi.TextGranularity.LINE)
        self.assertEqual((current.content, current.start_offset, current.end_offset), ("A" + chr(0x1F642) + "\n", 0, 3))
        after = Atspi.Text.get_text_after_offset(field, 0, Atspi.TextBoundaryType.LINE_START)
        self.assertEqual((after.content, after.start_offset, after.end_offset), ("two", 3, 6))
        before = Atspi.Text.get_text_before_offset(field, 4, Atspi.TextBoundaryType.LINE_START)
        self.assertEqual((before.content, before.start_offset, before.end_offset), ("A" + chr(0x1F642) + "\n", 0, 3))

    def test_readonly_caret(self):
        self._check_move("Read-only tag", "Move read-only caret", 2)
        field = self._named("text", "Read-only tag")
        self.assertEqual(Atspi.Text.get_character_at_offset(field, 2), 0x301)

    def test_email_caret_uses_editing_text(self):
        field = self._named("text", "Email")
        self.assertTrue(Atspi.Component.grab_focus(field))
        self.assertTrue(wait_for(lambda: Atspi.Text.get_caret_offset(field) == 7))
        self.assertEqual(Atspi.Text.get_text(field, 0, -1), " a@b.c ")
        self.assertEqual(Atspi.Text.get_character_count(field), 7)

    def test_wrapped_line_offsets_after_emoji(self):
        (paragraph,) = find_all_by_role(self.doc, "paragraph")
        text = Atspi.Text.get_text(paragraph, 0, -1)
        self.assertEqual(text, "A" + chr(0x1F642) + "B CDEF")
        line = Atspi.Text.get_string_at_offset(paragraph, text.index("F"), Atspi.TextGranularity.LINE)
        self.assertGreater(line.start_offset, 0)
        self.assertEqual(line.end_offset, len(text))
        self.assertEqual(line.content, text[line.start_offset :])
        last = Atspi.Text.get_character_extents(paragraph, len(text) - 1, Atspi.CoordType.SCREEN)
        past_end = Atspi.Text.get_character_extents(paragraph, len(text), Atspi.CoordType.SCREEN)
        self.assertGreater(last.width, 0)
        self.assertEqual((past_end.width, past_end.height), (0, 0))
