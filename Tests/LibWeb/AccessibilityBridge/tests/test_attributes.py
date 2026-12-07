"""Object-attribute invariants: "tag", "xml-roles", "level", "display".

These are what Orca's landmark navigation and heading navigation depend on."""

from __future__ import annotations

import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

import gi  # noqa: E402

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402
from harness import AccessibilityBridgeTestCase  # noqa: E402
from harness import find_all_by_role  # noqa: E402
from harness import find_first_by_role  # noqa: E402
from harness import get_attributes_dict  # noqa: E402
from harness import wait_for_descendant_by_role  # noqa: E402
from harness import walk  # noqa: E402


class TagAttributeTests(AccessibilityBridgeTestCase):
    FIXTURE = "roles.html"

    def test_every_role_exposes_tag(self):
        """Every exposed node has a "tag" object attribute."""
        missing = []
        errors = []

        def visit(obj, _depth):
            try:
                role = obj.get_role_name()
                attrs = get_attributes_dict(obj)
            except Exception as e:
                # Do not swallow accessor failures: a genuinely broken node must surface, not be dropped.
                errors.append(repr(e))
                return
            if role in ("document web", "filler"):
                return
            if "tag" not in attrs:
                try:
                    name = obj.get_name()
                except Exception:
                    name = "<name unavailable>"
                missing.append((role, name))

        walk(self.doc, visit)
        self.assertEqual(errors, [], f"errors while inspecting nodes: {errors[:5]}")
        self.assertEqual(missing, [], f"nodes missing 'tag': {missing[:5]}")

    def test_paragraph_tag_is_p(self):
        ps = find_all_by_role(self.doc, "paragraph")
        self.assertGreater(len(ps), 0)
        for p in ps:
            self.assertEqual(get_attributes_dict(p).get("tag"), "p")

    def test_button_tag_is_button(self):
        btn = find_first_by_role(self.doc, Atspi.Role.PUSH_BUTTON)
        self.assertIsNotNone(btn)
        self.assertEqual(get_attributes_dict(btn).get("tag"), "button")

    def test_heading_tags_are_hN(self):
        for h in find_all_by_role(self.doc, "heading"):
            attrs = get_attributes_dict(h)
            level = attrs.get("level")
            self.assertIsNotNone(level)
            self.assertEqual(attrs.get("tag"), f"h{level}")

    def test_list_tag_is_ul(self):
        lst = find_first_by_role(self.doc, "list")
        self.assertIsNotNone(lst)
        self.assertEqual(get_attributes_dict(lst).get("tag"), "ul")

    def test_listitem_tag_is_li(self):
        li = find_first_by_role(self.doc, "list item")
        self.assertIsNotNone(li)
        self.assertEqual(get_attributes_dict(li).get("tag"), "li")

    def test_link_tag_is_a(self):
        link = find_first_by_role(self.doc, "link")
        self.assertIsNotNone(link)
        self.assertEqual(get_attributes_dict(link).get("tag"), "a")

    def test_image_tag_is_img(self):
        img = find_first_by_role(self.doc, "image")
        self.assertIsNotNone(img)
        self.assertEqual(get_attributes_dict(img).get("tag"), "img")


class XmlRolesAttributeTests(AccessibilityBridgeTestCase):
    FIXTURE = "roles.html"

    def _all_xml_roles(self):
        out = {}

        def visit(obj, _depth):
            # Do not swallow accessor failures: a node whose xml-roles can't be read must surface, not be dropped.
            attrs = get_attributes_dict(obj)
            xr = attrs.get("xml-roles")
            if xr:
                out.setdefault(xr, []).append(obj.get_name())

        walk(self.doc, visit)
        return out

    def test_nav_xml_role_navigation(self):
        """<nav> → xml-roles:navigation."""
        self.assertIn("navigation", self._all_xml_roles())

    def test_main_xml_role_main(self):
        self.assertIn("main", self._all_xml_roles())

    def test_top_level_header_xml_role_banner(self):
        self.assertIn("banner", self._all_xml_roles())

    def test_top_level_footer_xml_role_contentinfo(self):
        self.assertIn("contentinfo", self._all_xml_roles())

    def test_article_xml_role_article(self):
        self.assertIn("article", self._all_xml_roles())

    def test_aside_xml_role_complementary(self):
        self.assertIn("complementary", self._all_xml_roles())


class LevelAttributeTests(AccessibilityBridgeTestCase):
    FIXTURE = "roles.html"

    def test_headings_have_correct_level(self):
        """<h1>..<hN> expose "level" attribute 1..N."""
        hs = find_all_by_role(self.doc, "heading")
        levels = {get_attributes_dict(h).get("level"): h.get_name() for h in hs}
        self.assertEqual(levels.get("1"), "First heading")
        self.assertEqual(levels.get("2"), "Second heading")
        self.assertEqual(levels.get("3"), "Third heading")

    def test_non_heading_has_no_level(self):
        """Non-heading elements have no "level" attribute."""
        ps = find_all_by_role(self.doc, "paragraph")
        self.assertGreater(len(ps), 0)
        for p in ps:
            self.assertNotIn("level", get_attributes_dict(p))


class TreeRowLevelTests(AccessibilityBridgeTestCase):
    """aria-level on a row is the row's depth. It reaches Orca as the "level" object attribute, like a heading's level
    (grid.html's treegrid rows carry aria-level 1 and 2), and never as the row's value."""

    FIXTURE = "grid.html"

    def test_treegrid_rows_expose_their_level(self):
        # Wait for the deepest row, so the collection below can't run against a tree that's still filling in.
        row = wait_for_descendant_by_role(
            self.doc, Atspi.Role.TABLE_ROW, pred=lambda obj: get_attributes_dict(obj).get("level") == "2"
        )
        self.assertIsNotNone(row, "grid.html must expose the level-2 treegrid row")
        rows = find_all_by_role(self.doc, Atspi.Role.TABLE_ROW)
        levels = sorted(level for level in (get_attributes_dict(row).get("level") for row in rows) if level)
        self.assertEqual(levels, ["1", "2"], f"the treegrid rows' levels are off; rows: {len(rows)}")

    def test_cells_have_no_level(self):
        cell = wait_for_descendant_by_role(self.doc, Atspi.Role.TABLE_CELL, pred=lambda obj: obj.get_name() == "file")
        self.assertIsNotNone(cell, "grid.html must expose the treegrid's file cell, the one with the stray aria-level")
        cells = find_all_by_role(self.doc, Atspi.Role.TABLE_CELL)
        self.assertTrue(cells, "grid.html must expose its cells")
        for cell in cells:
            self.assertNotIn("level", get_attributes_dict(cell))


class DisplayAttributeTests(AccessibilityBridgeTestCase):
    """Every element's object carries its computed display, which browse modes in the NVDA family use to decide which
    objects start a line of their own."""

    FIXTURE = "display.html"

    def _display_of(self, role: str | Atspi.Role, name: str | None = None) -> str | None:
        obj = wait_for_descendant_by_role(self.doc, role, name=name)
        self.assertIsNotNone(obj, f"no {role} named {name!r}")
        return get_attributes_dict(obj).get("display")

    def test_display_is_the_computed_display(self):
        self.assertEqual(self._display_of("list item"), "list-item")
        self.assertEqual(self._display_of("link", "Inline link"), "inline")
        self.assertEqual(self._display_of(Atspi.Role.PUSH_BUTTON, "Inline-block button"), "inline-block")
        self.assertEqual(self._display_of("link", "Block link"), "block")
        self.assertEqual(self._display_of("link", "Flex item link"), "block")
        self.assertEqual(self._display_of("heading", "Inline heading"), "inline")


if __name__ == "__main__":
    unittest.main()
