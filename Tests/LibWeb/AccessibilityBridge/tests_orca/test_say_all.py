"""Layer-2 tests for Orca Say All (KP+ / Orca+Semicolon) on Ladybird.

Guards against regressing the problem fixed by the Orca-side hypertext-fallback patch: previously, our code made Say All
jump link-to-link across a paragraph — silently dropping link text *and* the post-link prose. The fixed code restores
Say All to read the whole paragraph in visual order: pre-link text, link text (announced as a link), post-link text."""

from __future__ import annotations

import pathlib
import sys
import unittest

from unittest.mock import patch

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402
from harness import LadybirdOrcaTestCase  # noqa: E402
from harness import find_all_by_role  # noqa: E402


def _full_text(obj):
    try:
        count = Atspi.Text.get_character_count(obj)
    except Exception:
        return ""
    return Atspi.Text.get_text(obj, 0, count) if count else ""


class SayAllSentenceContentsTests(LadybirdOrcaTestCase):
    """What Orca's sentence-extension code produces for a paragraph with inline links.

    Rather than drive Orca's full Say All iterator (which pulls in speech dispatcher and async machinery), we exercise
    the one function inside that drives the behavior: web.Utilities.get_sentence_contents_at_offset. If it returns the
    right tuples, Say All will speak them correctly."""

    FIXTURE = "paragraphs.html"

    def test_paragraph_with_one_link_contents_include_pre_and_post_prose(self):
        """Ensure Say All doesn't entirely drop post-link prose.

        A fix in our code makes _find_next_caret_in_order_internal, on exiting a link, ascend back to the paragraph at
        offset fffc+1 — where pre-link and post-link prose are stitched into the sentence contents."""
        ps = find_all_by_role(self.doc, "paragraph")
        p = next((p for p in ps if _full_text(p).startswith("A paragraph with")), None)
        self.assertIsNotNone(p, "fixture missing one-link paragraph")

        utils = self.orca.script.utilities
        contents = utils.get_sentence_contents_at_offset(p, 0)
        # Contents is a list of (obj, start, end, string) tuples in visual order.
        self.assertGreater(len(contents), 1, f"expected multiple tuples in sentence contents; got {contents!r}")

        strings = [text for (_o, _s, _e, text) in contents]
        joined = " ".join(strings)
        self.assertIn("A paragraph with", joined, f"pre-link prose missing from sentence contents: {strings!r}")
        self.assertIn("link embedded", joined, f"post-link prose missing from sentence contents: {strings!r}")
        self.assertIn("one", joined, f"link text 'one' missing from sentence contents: {strings!r}")

    def test_paragraph_with_two_links_reads_in_dom_order(self):
        """Two inline links: Orca must walk pre, link1, between, link2, after — in order."""
        ps = find_all_by_role(self.doc, "paragraph")
        p = next((p for p in ps if _full_text(p).startswith("Paragraph with")), None)
        self.assertIsNotNone(p, "fixture missing two-link paragraph")

        utils = self.orca.script.utilities
        contents = utils.get_sentence_contents_at_offset(p, 0)
        strings = [text for (_o, _s, _e, text) in contents]
        joined = " ".join(strings)

        # The segments must appear in DOM order: pre-prose, first link, between-prose, second link, post-prose.
        order = ["Paragraph with", "first", "and", "second", "links."]
        positions = [joined.find(seg) for seg in order]
        self.assertNotIn(-1, positions, f"missing segment {list(zip(order, positions))} in {strings!r}")
        self.assertEqual(positions, sorted(positions), f"segments out of DOM order: {strings!r}")

        # Confirm Orca sees exactly the two named link objects, in order, so they're announced with the 'link' role.
        link_texts = [t for (obj, _s, _e, t) in contents if obj.get_role_name() == "link"]
        self.assertEqual(
            [t.strip() for t in link_texts],
            ["first", "second"],
            f"expected the two named links in order; got {link_texts!r}",
        )


class ReadingTests(LadybirdOrcaTestCase):
    def _start(self):
        from orca import focus_manager

        start = find_all_by_role(self.doc, "paragraph")[0]
        manager = focus_manager.get_manager()
        manager.set_locus_of_focus(None, start, notify_script=False)
        if hasattr(manager, "set_caret_position"):
            manager.set_caret_position(self.orca.script, start, 0, root=self.doc)
        else:
            self.orca.script.utilities.set_caret_context(start, 0)
        return start

    def _say_all(self):
        from orca import say_all_presenter
        from orca import speech_presenter

        spoken = []

        def capture(iterator, _callback):
            for context, _voice in iterator:
                spoken.append(context.utterance)
                self.assertLess(len(spoken), 100, spoken)

        with patch.object(speech_presenter.get_presenter(), "say_all", capture):
            say_all_presenter.get_presenter().say_all(self.orca.script, obj=self._start(), offset=0)
        return " ".join(" ".join(spoken).split())


class MixedContentTests(ReadingTests):
    FIXTURE = "listitems.html"

    def test_mixed_say_all(self):
        self.assertEqual(
            self._say_all(),
            "Before List with 1 item Item leaving list. Hello there world heading 2 "
            "List with 1 item Plain bold tail leaving list. Spanned heading heading 2 "
            "List with 1 item Block after leaving list. Logo image Title heading 2 "
            "Text with a link link inside heading 2 After",
        )

    def test_mixed_navigation(self):
        from orca import caret_navigator
        from orca import structural_navigator

        nav = structural_navigator.get_navigator()
        items = ["Item", "Plain bold tail", "Block after"]
        headings = ["Hello there world", "Spanned heading", "Logo Title", "Text with a link link inside"]
        lines = [
            "Item",
            "Hello there world heading 2",
            "Plain bold tail",
            "Spanned heading heading 2",
            "Block after",
            "Logo image Title heading 2",
            "Text with a link link inside heading 2",
            "After",
        ]
        for command, expected in (
            (nav.next_heading, headings),
            (nav.next_list, items),
            (nav.next_list_item, items),
            (caret_navigator.get_navigator().next_line, lines),
        ):
            self._start()
            for text in expected:
                with self.subTest(command=command.__name__, text=text):
                    self.orca.clear_captured()
                    command(self.orca.script)
                    spoken = " ".join(" ".join(self.orca.captured_strings()).split())
                    if command == nav.next_heading:
                        spoken = spoken.removesuffix(" heading 2")
                        if text == "Logo Title":
                            self.assertIn(spoken, (text, "Logo image Title"))
                            continue
                    self.assertEqual(spoken, text)


class ConsecutiveHeadingTests(ReadingTests):
    FIXTURE = "consecutive-headings.html"

    def test_sentence_stops_at_heading(self):
        utils = self.orca.script.utilities
        links = find_all_by_role(self.doc, "link")
        with patch.object(utils, "_get_contents_for_obj", wraps=utils._get_contents_for_obj) as collect:
            for link in links:
                contents = utils.get_sentence_contents_at_offset(link, 0)
                self.assertEqual([obj for obj, *_ in contents], [link])
        self.assertEqual([call.args[0] for call in collect.call_args_list if call.args[0]], links)

    def test_say_all(self):
        self.assertEqual(
            self._say_all(),
            "Before First link heading 2 Second link heading 2 Between Third link heading 2 After",
        )


class InlineSectionTests(ReadingTests):
    FIXTURE = "inline-sections.html"

    def test_sentence_boundaries(self):
        utils = self.orca.script.utilities
        for role in ("heading", "list item"):
            objects = find_all_by_role(self.doc, role)
            expected = ["Hello there"] * 3 + ["Hello Go", "Hello there", "Hello Go"]
            expected.append("Hello Go there" if role == "heading" else "Title")
            for obj, sentence in zip(objects, expected, strict=True):
                with self.subTest(role=role, text=_full_text(obj)):
                    contents = utils.get_sentence_contents_at_offset(obj, 0, use_cache=False)
                    self.assertEqual("".join(text or child.get_name() for child, _, _, text in contents), sentence)
        for paragraph in find_all_by_role(self.doc, "paragraph")[1:]:
            contents = utils.get_sentence_contents_at_offset(paragraph, 0, use_cache=False)
            self.assertEqual("".join(text for *_, text in contents), "After")

    def test_say_all(self):
        self.assertEqual(
            self._say_all(),
            "Before Hello there heading 2 After List with 1 item Hello there leaving list. After "
            "Hello there heading 2 After List with 1 item Hello there leaving list. After "
            "Hello there image heading 2 After List with 1 item Hello there image leaving list. After "
            "Hello Go button heading 2 After List with 1 item Hello Go button leaving list. After "
            "Hello there link heading 2 After List with 1 item Hello there link leaving list. After "
            "Hello Go button heading 2 After List with 1 item Hello Go button leaving list. After "
            "List with 1 item Title button leaving list. After Hello Go button there heading 2 After",
        )


class SharedLineTests(ReadingTests):
    FIXTURE = "shared-lines.html"

    def check_lines(self, layout_mode, expected):
        from orca import caret_navigator

        nav = caret_navigator.get_navigator()
        self.addCleanup(nav.set_layout_mode, nav.get_layout_mode())
        nav.set_layout_mode(layout_mode)
        self._start()
        for line in expected:
            with self.subTest(line=line):
                self.orca.clear_captured()
                nav.next_line(self.orca.script)
                self.assertEqual(" ".join(" ".join(self.orca.captured_strings()).split()), line)

    def test_layout_mode(self):
        from orca.ax_utilities import AXUtilities

        if hasattr(AXUtilities, "get_nearest_block_ancestor"):
            lines = ["News heading 2", "Sports heading 3", "More link", "Hello there link heading 2", "Go button"]
        else:
            lines = ["News heading 2 Sports heading 3 More link", "Hello there link heading 2 Go button"]
        self.check_lines(True, [*lines, "See this link", "Next link", "After"])

    def test_object_mode(self):
        self.check_lines(
            False,
            [
                "News heading 2",
                "Sports heading 3",
                "More link",
                "Hello",
                "there link heading 2",
                "Go button",
                "See",
                "this link",
                "Next link",
                "After",
            ],
        )

    def test_say_all(self):
        self.assertEqual(
            self._say_all(),
            "Before News heading 2 Sports heading 3 More link Hello there link heading 2 Go button "
            "List with 1 item See this link leaving list. Next link After",
        )


class LinkRowTests(ReadingTests):
    FIXTURE = "link-rows.html"
    ITEMS = (
        "Before Ant Bee Cat Dog Eel Fox Gnu Hen Ibis Jay Kiwi Lark Mole Newt Owl Pig Vole Wasp Yak Zebu After"
    ).split()

    def _read(self, move, last):
        lines = []
        while len(lines) < len(self.ITEMS) and last not in " ".join(lines):
            self.orca.clear_captured()
            move(self.orca.script)
            lines.append(" ".join(self.orca.captured_strings()))
        return lines

    def test_each_item_is_read_once(self):
        from orca import caret_navigator

        nav = caret_navigator.get_navigator()
        self.addCleanup(nav.set_layout_mode, nav.get_layout_mode())
        for layout_mode in (True, False):
            nav.set_layout_mode(layout_mode)
            self._start()
            down = self._read(nav.next_line, "After")
            up = self._read(nav.previous_line, "Before")
            for lines, expected in ((down, self.ITEMS[1:]), (up[::-1], self.ITEMS[:-1])):
                with self.subTest(layout_mode=layout_mode, lines=lines):
                    items = [word for word in " ".join(lines).split() if word in self.ITEMS]
                    self.assertEqual(items, expected)


class LinkOnlyTests(ReadingTests):
    FIXTURE = "link-only.html"

    def test_say_all(self):
        self.assertEqual(
            self._say_all(),
            "Before Only link link heading 1 Between List with 1 item Only link link leaving list. After",
        )

    def test_say_all_repeated(self):
        for _ in range(3):
            self.assertEqual(self._say_all().count("Only link"), 2)

    def test_heading_and_list_navigation(self):
        from orca import structural_navigator

        script = self.orca.script
        navigator = structural_navigator.get_navigator()
        for command in (navigator.next_heading, navigator.next_list, navigator.next_list_item):
            with self.subTest(command=command.__name__):
                self._start()
                self.orca.clear_captured()
                command(script)
                spoken = self.orca.captured_text()
                self.assertEqual(spoken.count("Only link"), 1, spoken)


if __name__ == "__main__":
    unittest.main()
