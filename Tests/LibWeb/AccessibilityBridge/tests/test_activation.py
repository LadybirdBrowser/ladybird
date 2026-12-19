"""Browse-mode activation through AT-SPI without first tabbing to the target."""

import unittest

import gi

from harness import find_all_by_role
from harness import ladybird_for_fixture
from harness import wait_for
from harness import wait_for_descendant_by_role

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402


def focused(obj):
    obj.clear_cache()
    return obj.get_state_set().contains(Atspi.StateType.FOCUSED)


def address_bar(ctx):
    page_fields = find_all_by_role(ctx.document, Atspi.Role.TEXT)
    return next(obj for obj in find_all_by_role(ctx.app, Atspi.Role.TEXT) if obj not in page_fields)


class ActivationTests(unittest.TestCase):
    def _focus_elsewhere(self, ctx, chrome):
        target = address_bar(ctx) if chrome else wait_for_descendant_by_role(ctx.document, "text", name="Other field")
        self.assertTrue(Atspi.Component.grab_focus(target))
        self.assertTrue(wait_for(lambda: focused(target)))

    def _embedded(self, parent, expected, names):
        self.assertIsNotNone(parent)
        self.assertNotEqual(Atspi.Action.get_action_name(parent, 0), "Press")
        self.assertEqual(Atspi.Text.get_text(parent, 0, -1), expected)
        self.assertEqual(Atspi.Text.get_character_count(parent), len(expected))
        self.assertEqual(parent.get_child_count(), len(names))
        children = []
        for offset, char in enumerate(expected):
            if char != chr(0xFFFC):
                continue
            child = parent.get_child_at_index(len(children))
            marker = Atspi.Text.get_character_extents(parent, offset, Atspi.CoordType.SCREEN)
            bounds = Atspi.Component.get_extents(child, Atspi.CoordType.SCREEN)
            self.assertGreater(marker.width, 0)
            self.assertEqual(
                (marker.x, marker.y, marker.width, marker.height), (bounds.x, bounds.y, bounds.width, bounds.height)
            )
            children.append(child)
        self.assertEqual([obj.get_name() for obj in children], names)
        return children

    def _press(self, target):
        self.assertFalse(focused(target))
        self.assertEqual(Atspi.Action.get_action_name(target, 0), "Press")
        self.assertTrue(Atspi.Action.do_action(target, 0))

    def _follow(self, ctx, link):
        self._press(link)
        self.assertIsNotNone(wait_for_descendant_by_role(ctx.app, "heading", name="Link followed"))

    def test_second_heading_link(self):
        with ladybird_for_fixture("activation.html") as ctx:
            self._focus_elsewhere(ctx, chrome=False)
            heading = wait_for_descendant_by_role(ctx.document, "heading", name="Choose first or second now")
            _, second = self._embedded(heading, "Choose \ufffc or \ufffc now", ["first", "second"])
            self._follow(ctx, second)

    def test_link_only_heading_with_address_bar_focused(self):
        with ladybird_for_fixture("activation.html") as ctx:
            self._focus_elsewhere(ctx, chrome=True)
            heading = wait_for_descendant_by_role(ctx.document, "heading", name="Only link")
            (link,) = self._embedded(heading, "\ufffc", ["Only link"])
            self._follow(ctx, link)

    def test_block_heading_link(self):
        with ladybird_for_fixture("activation.html") as ctx:
            heading = wait_for_descendant_by_role(ctx.document, "heading", name="Before After")
            (link,) = self._embedded(heading, "Before \ufffc", ["After"])
            self._follow(ctx, link)

    def test_list_item_link(self):
        with ladybird_for_fixture("activation.html") as ctx:
            item = wait_for_descendant_by_role(ctx.document, "list item")
            (link,) = self._embedded(item, "See \ufffc here", ["details"])
            self._follow(ctx, link)

    def test_heading_button(self):
        for chrome in (False, True):
            with self.subTest(chrome=chrome), ladybird_for_fixture("activation.html") as ctx:
                self._focus_elsewhere(ctx, chrome)
                heading = wait_for_descendant_by_role(ctx.document, "heading", name="Count Add clicks")
                (button,) = self._embedded(heading, "Count \ufffc clicks", ["Add"])
                disabled = wait_for_descendant_by_role(ctx.document, Atspi.Role.PUSH_BUTTON, name="Disabled")
                self._press(disabled)
                self._press(button)
                self.assertIsNotNone(wait_for_descendant_by_role(ctx.document, "heading", name="Clicks 1"))
