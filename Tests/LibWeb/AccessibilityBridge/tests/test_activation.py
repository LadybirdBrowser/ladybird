"""Browse-mode activation through AT-SPI without first tabbing to the target."""

import unittest

import gi

from harness import AccessibilityBridgeTestCase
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


class ClickListenerTests(AccessibilityBridgeTestCase):
    FIXTURE = "click-listener.html"

    def _press_and_check(self, obj, name, count=1):
        self.assertEqual(Atspi.Action.get_action_name(obj, 0), "Press")
        self.assertTrue(Atspi.Action.do_action(obj, 0))
        self.assertIsNotNone(wait_for_descendant_by_role(self.doc, "heading", name=f"{name} {count}"))

    def test_click_listeners_on_unnamed_elements(self):
        for name in ("Inline", "Listener"):
            with self.subTest(name=name):
                target = wait_for_descendant_by_role(
                    self.doc, "section", pred=lambda obj, name=name: Atspi.Text.get_text(obj, 0, -1) == name
                )
                self.assertIsNotNone(target)
                self._press_and_check(target, name)

    def test_empty_alt_images_with_click_listeners(self):
        inline = wait_for_descendant_by_role(self.doc, "image")
        self.assertIsNotNone(inline)
        self.assertEqual(find_all_by_role(self.doc, "image"), [inline])
        self._press_and_check(inline, "Inline image")

        install = wait_for_descendant_by_role(self.doc, Atspi.Role.PUSH_BUTTON, name="Install image listener")
        self.assertTrue(Atspi.Action.do_action(install, 0))
        dynamic = wait_for_descendant_by_role(self.doc, "image", pred=lambda obj: obj != inline)
        self.assertIsNotNone(dynamic)
        self.assertEqual(find_all_by_role(self.doc, "image"), [inline, dynamic])
        self._press_and_check(dynamic, "Dynamic image")
        self.assertTrue(wait_for(lambda: find_all_by_role(self.doc, "image") == [inline]))

    def test_clickable_grid_wrappers(self):
        table = wait_for_descendant_by_role(self.doc, "table")
        self.assertIsNotNone(table)
        self._press_and_check(table.get_child_at_index(0), "Wrapper")
        self.assertEqual((Atspi.Table.get_n_rows(table), Atspi.Table.get_n_columns(table)), (2, 1))
        for row, name in enumerate(("First", "Second")):
            cell = Atspi.Table.get_accessible_at(table, row, 0)
            self.assertEqual(cell.get_name(), name)
            self.assertEqual(Atspi.TableCell.get_position(cell), (True, row, 0))

    def test_listeners_added_while_disconnected(self):
        def top(obj):
            return Atspi.Component.get_extents(obj, Atspi.CoordType.SCREEN).y

        names = ("Root", "Descendant")
        for name in names:
            group = wait_for_descendant_by_role(self.doc, "panel", name=name)
            self.assertIsNotNone(group, name)
            self.assertNotEqual(Atspi.Action.get_action_name(group, 0), "Press")

        reconnect = wait_for_descendant_by_role(self.doc, Atspi.Role.PUSH_BUTTON, name="Reconnect")
        self.assertTrue(Atspi.Action.do_action(reconnect, 0))
        groups = []
        for name in names:
            with self.subTest(name=name):
                group = wait_for_descendant_by_role(
                    self.doc, "panel", name=name, pred=lambda obj: Atspi.Action.get_action_name(obj, 0) == "Press"
                )
                self.assertIsNotNone(group)
                self._press_and_check(group, name)
                groups.append((group, name, top(group)))

        move = wait_for_descendant_by_role(self.doc, Atspi.Role.PUSH_BUTTON, name="Move groups")
        self.assertTrue(Atspi.Action.do_action(move, 0))
        for group, name, position in groups:
            with self.subTest(moved=name):
                self.assertTrue(wait_for(lambda group=group, position=position: top(group) > position))
                self._press_and_check(group, name, 2)

    def test_listener_added_and_removed(self):
        heading = wait_for_descendant_by_role(self.doc, "heading", name="Dynamic")
        self.assertNotEqual(Atspi.Action.get_action_name(heading, 0), "Press")
        install = wait_for_descendant_by_role(self.doc, Atspi.Role.PUSH_BUTTON, name="Install")
        self.assertTrue(Atspi.Action.do_action(install, 0))
        self.assertTrue(wait_for(lambda: Atspi.Action.get_action_name(heading, 0) == "Press"))
        self._press_and_check(heading, "Dynamic")
        self.assertTrue(wait_for(lambda: Atspi.Action.get_action_name(heading, 0) != "Press"))


class FocusTests(AccessibilityBridgeTestCase):
    FIXTURE = "activation.html"

    def test_grab_focus_from_address_bar(self):
        bar = address_bar(self.ctx)
        field = wait_for_descendant_by_role(self.doc, "text", name="Other field")
        self.assertTrue(Atspi.Component.grab_focus(bar))
        self.assertTrue(wait_for(lambda: focused(bar)))
        self.assertTrue(Atspi.Component.grab_focus(field))
        self.assertTrue(wait_for(lambda: focused(field) and not focused(bar)))
        self.assertTrue(Atspi.Component.grab_focus(bar))
        self.assertTrue(wait_for(lambda: focused(bar) and not focused(field)))

    def test_set_focus_from_address_bar(self):
        bar = address_bar(self.ctx)
        button = wait_for_descendant_by_role(self.doc, Atspi.Role.PUSH_BUTTON, name="Add")
        self.assertTrue(Atspi.Component.grab_focus(bar))
        self.assertTrue(wait_for(lambda: focused(bar)))
        self.assertEqual(Atspi.Action.get_action_name(button, 1), "SetFocus")
        self.assertTrue(Atspi.Action.do_action(button, 1))
        self.assertTrue(wait_for(lambda: focused(button) and not focused(bar)))
