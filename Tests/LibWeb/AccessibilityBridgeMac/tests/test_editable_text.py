"""Read and edit native text controls through AXUIElement."""

from __future__ import annotations

import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

from ApplicationServices import AXUIElementIsAttributeSettable
from ApplicationServices import AXUIElementSetAttributeValue
from ApplicationServices import AXValueCreate
from ApplicationServices import AXValueGetValue
from ApplicationServices import kAXValueCFRangeType
from ApplicationServices import kAXValueCGPointType
from ApplicationServices import kAXValueCGRectType
from ApplicationServices import kAXValueCGSizeType
from harness import AccessibilityBridgeMacTestCase
from harness import NotificationCollector
from harness import get_attribute_names
from harness import get_parameterized_attribute_names
from harness import get_parameterized_attribute_value
from harness import wait_for
from harness import wait_for_descendant_by_role
from harness.ladybird import _ax_attr


def ax_range(start, length):
    return AXValueCreate(kAXValueCFRangeType, (start, length))


def read_range(field, attribute="AXSelectedTextRange"):
    value = _ax_attr(field, attribute)
    if value is None:
        return None
    ok, result = AXValueGetValue(value, kAXValueCFRangeType, None)
    return tuple(result) if ok else None


class EditableTextTests(AccessibilityBridgeMacTestCase):
    FIXTURE = "editable-text.html"

    def field(self, title, role="AXTextField"):
        field = wait_for_descendant_by_role(self.web, role, title=title)
        self.assertIsNotNone(field, title)
        return field

    def set_attribute(self, field, attribute, value):
        self.assertEqual(AXUIElementIsAttributeSettable(field, attribute, None), (0, True))
        self.assertEqual(AXUIElementSetAttributeValue(field, attribute, value), 0)

    def test_empty_value(self):
        field = self.field("Empty")
        self.assertEqual(_ax_attr(field, "AXValue"), "")
        self.assertEqual(_ax_attr(field, "AXNumberOfCharacters"), 0)
        self.assertEqual(read_range(field, "AXVisibleCharacterRange"), (0, 0))

    def test_selection_and_caret(self):
        field = self.field("Sample")
        report = self.field("Report")
        self.set_attribute(field, "AXFocused", True)
        self.assertTrue(wait_for(lambda: _ax_attr(field, "AXFocused")))
        names = get_attribute_names(field)
        for name in ("AXSelectedTextRange", "AXSelectedText", "AXNumberOfCharacters", "AXVisibleCharacterRange"):
            self.assertIn(name, names)
        self.assertEqual(read_range(field), (6, 5))
        self.assertEqual(_ax_attr(field, "AXSelectedText"), "world")
        self.assertEqual(_ax_attr(field, "AXNumberOfCharacters"), 11)
        self.assertEqual(read_range(field, "AXVisibleCharacterRange"), (0, 11))
        self.assertIn("AXStringForRange", get_parameterized_attribute_names(field))
        self.assertEqual(get_parameterized_attribute_value(field, "AXStringForRange", ax_range(0, 5)), "hello")
        self.assertIsNone(get_parameterized_attribute_value(field, "AXStringForRange", ax_range(10, 2)))

        self.set_attribute(field, "AXSelectedTextRange", ax_range(0, 5))
        self.assertTrue(wait_for(lambda: _ax_attr(report, "AXValue") == "0,5"))
        self.assertTrue(wait_for(lambda: _ax_attr(field, "AXSelectedText") == "hello"))
        self.set_attribute(field, "AXSelectedTextRange", ax_range(5, 0))
        self.assertTrue(wait_for(lambda: read_range(field) == (5, 0)))
        self.assertEqual(_ax_attr(field, "AXSelectedText"), "")

    def test_email(self):
        field = self.field("Email")
        with self.subTest("ranges"):
            self.assertEqual(_ax_attr(field, "AXNumberOfCharacters"), 13)
            self.assertEqual(
                get_parameterized_attribute_value(field, "AXStringForRange", ax_range(2, 11)), "example.com"
            )
        with self.subTest("selection"):
            self.set_attribute(field, "AXSelectedTextRange", ax_range(2, 7))
            self.assertTrue(wait_for(lambda: read_range(field) == (2, 7)))
            self.assertEqual(_ax_attr(field, "AXSelectedText"), "example")
        with self.subTest("value"):
            self.set_attribute(field, "AXValue", "b@example.org")
            self.assertTrue(wait_for(lambda: _ax_attr(field, "AXValue") == "b@example.org"))

    def test_textarea_utf16(self):
        field = self.field("Notes", "AXTextArea")
        self.assertEqual(_ax_attr(field, "AXNumberOfCharacters"), 10)
        self.assertEqual(get_parameterized_attribute_value(field, "AXStringForRange", ax_range(1, 2)), chr(0x1F600))
        self.set_attribute(field, "AXSelectedTextRange", ax_range(4, 6))
        self.assertTrue(wait_for(lambda: read_range(field) == (4, 6)))
        self.assertEqual(_ax_attr(field, "AXSelectedText"), "second")
        self.set_attribute(field, "AXSelectedText", "line")
        self.assertTrue(wait_for(lambda: _ax_attr(field, "AXValue") == "A" + chr(0x1F600) + "\nline"))

    def test_value_edit(self):
        field = self.field("Replacement")
        report = self.field("Report")
        self.set_attribute(field, "AXValue", "after")
        self.assertTrue(wait_for(lambda: _ax_attr(report, "AXValue") == "insertReplacementText:after"))
        self.assertEqual(_ax_attr(field, "AXValue"), "after")
        self.set_attribute(field, "AXValue", "")
        self.assertTrue(wait_for(lambda: _ax_attr(field, "AXValue") == ""))

    def test_canceled_edit(self):
        field = self.field("Canceled")
        report = self.field("Report")

        def check_edit(text, initial, expected):
            with self.subTest(text):
                self.set_attribute(field, "AXSelectedTextRange", ax_range(*initial))
                self.assertTrue(wait_for(lambda: read_range(field) == initial))
                self.set_attribute(field, "AXValue", text)
                self.assertTrue(wait_for(lambda: _ax_attr(report, "AXValue") == text))
                self.assertEqual(_ax_attr(field, "AXValue"), "keep")
                self.assertEqual(read_range(field), expected)

        check_edit("caret", (2, 0), (2, 0))
        check_edit("selection", (1, 2), (1, 2))
        check_edit("move", (2, 0), (3, 0))
        check_edit("readonly", (2, 0), (2, 0))

    def test_text_notifications(self):
        field = self.field("Observed")
        collector = NotificationCollector(self.ctx.pid, field, ["AXValueChanged", "AXSelectedTextChanged"])
        self.addCleanup(collector.close)

        self.set_attribute(field, "AXSelectedTextRange", ax_range(3, 0))
        self.assertTrue(wait_for(lambda: read_range(field) == (3, 0)))
        collector.collect(0.3)
        with self.subTest("caret"):
            self.assertEqual(collector.names(), ["AXSelectedTextChanged"])

        collector.clear()
        self.set_attribute(field, "AXValue", "changed")
        self.assertTrue(wait_for(lambda: _ax_attr(field, "AXValue") == "changed"))
        collector.collect(0.3)
        with self.subTest("edit"):
            self.assertCountEqual(collector.names(), ["AXValueChanged", "AXSelectedTextChanged"])

        collector.clear()
        other = self.field("Other")
        self.set_attribute(other, "AXValue", "other")
        self.assertTrue(wait_for(lambda: _ax_attr(other, "AXValue") == "other"))
        collector.collect(0.3)
        self.assertEqual(collector.names(), [])

    def bounds(self, field, start, length):
        self.assertIn("AXBoundsForRange", get_parameterized_attribute_names(field))
        value = get_parameterized_attribute_value(field, "AXBoundsForRange", ax_range(start, length))
        self.assertIsNotNone(value)
        ok, rect = AXValueGetValue(value, kAXValueCGRectType, None)
        self.assertTrue(ok)
        self.assertGreater(rect.size.height, 0)
        return rect

    def test_input_bounds(self):
        field = self.field("Sample")
        rect = self.bounds(field, 0, 5)
        _, position = AXValueGetValue(_ax_attr(field, "AXPosition"), kAXValueCGPointType, None)
        _, size = AXValueGetValue(_ax_attr(field, "AXSize"), kAXValueCGSizeType, None)
        self.assertGreaterEqual(rect.origin.x, position.x)
        self.assertGreaterEqual(rect.origin.y, position.y)
        self.assertLessEqual(rect.origin.x + rect.size.width, position.x + size.width)
        self.assertLessEqual(rect.origin.y + rect.size.height, position.y + size.height)
        self.assertGreater(rect.size.width, self.bounds(field, 0, 1).size.width)
        caret = self.bounds(field, 5, 0)
        self.assertAlmostEqual(caret.origin.x, rect.origin.x + rect.size.width, delta=1)
        self.assertLessEqual(caret.size.width, 2)
        self.assertIsNone(get_parameterized_attribute_value(field, "AXBoundsForRange", ax_range(10, 2)))
        self.assertNotIn("AXBoundsForRange", get_parameterized_attribute_names(self.field("Secret")))

    def test_empty_bounds(self):
        caret = self.bounds(self.field("Empty"), 0, 0)
        self.assertLessEqual(caret.size.width, 2)

    def test_textarea_bounds(self):
        field = self.field("Notes", "AXTextArea")
        first = self.bounds(field, 0, 1)
        second = self.bounds(field, 4, 6)
        self.assertGreater(second.origin.y, first.origin.y)
        self.assertAlmostEqual(second.origin.x, first.origin.x, delta=1)
        self.assertGreater(second.size.width, first.size.width)

    def test_scrolled_bounds(self):
        field = self.field("Scroll", "AXTextArea")
        report = self.field("Report")
        before = self.bounds(field, 8, 5)
        self.set_attribute(self.field("Scroll to end"), "AXFocused", True)
        self.assertTrue(wait_for(lambda: _ax_attr(report, "AXValue") == "scrolled"))
        self.assertTrue(wait_for(lambda: self.bounds(field, 8, 5).origin.y < before.origin.y))
        _, position = AXValueGetValue(_ax_attr(field, "AXPosition"), kAXValueCGPointType, None)
        self.assertLess(self.bounds(field, 0, 3).origin.y, position.y)

    def test_redirected_focus(self):
        field = self.field("Redirect")
        sample = self.field("Sample")
        report = self.field("Report")
        self.set_attribute(field, "AXValue", "ignored")
        self.assertTrue(wait_for(lambda: _ax_attr(report, "AXValue") == "redirected"))
        self.assertTrue(_ax_attr(sample, "AXFocused"))
        self.assertEqual(_ax_attr(field, "AXValue"), "keep")
        self.assertEqual(_ax_attr(sample, "AXValue"), "hello world")

    def test_readonly_selection(self):
        def check_selection(title, role, value, start, selected):
            with self.subTest(title):
                field = self.field(title, role)
                self.set_attribute(field, "AXSelectedTextRange", ax_range(start, len(selected)))
                self.assertTrue(wait_for(lambda: read_range(field) == (start, len(selected))))
                self.assertEqual(_ax_attr(field, "AXSelectedText"), selected)
                for name in ("AXValue", "AXSelectedText"):
                    self.assertEqual(AXUIElementIsAttributeSettable(field, name, None), (0, False))
                    AXUIElementSetAttributeValue(field, name, "replacement")
                self.set_attribute(field, "AXSelectedTextRange", ax_range(0, 0))
                self.assertTrue(wait_for(lambda: read_range(field) == (0, 0)))
                self.assertEqual(_ax_attr(field, "AXValue"), value)

        check_selection("Read only", "AXTextField", "unchanged", 2, "change")
        check_selection("Read only notes", "AXTextArea", "first\nsecond", 6, "second")

    def test_protected_controls(self):
        for field in (self.field("Disabled", "AXTextArea"), self.field("Secret")):
            for name in ("AXValue", "AXSelectedTextRange", "AXSelectedText"):
                self.assertEqual(AXUIElementIsAttributeSettable(field, name, None), (0, False))
        password = self.field("Secret")
        self.assertNotIn("AXStringForRange", get_parameterized_attribute_names(password))
        self.assertNotIn("AXSelectedText", get_attribute_names(password))
