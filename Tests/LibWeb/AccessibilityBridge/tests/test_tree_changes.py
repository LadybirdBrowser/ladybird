"""Children-changed events for the objects a change to the page adds and removes."""

from __future__ import annotations

import json
import pathlib
import subprocess
import sys

import gi

from harness import AccessibilityBridgeTestCase
from harness import EventCollector
from harness import find_all_by_role
from harness import wait_for
from harness import wait_for_all_by_role
from harness import wait_for_descendant_by_role

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402
from gi.repository import GLib  # noqa: E402


class ChildrenChangedCollector:
    """Collects children-changed events as (add or remove, source role, child role, child name) tuples.

    It listens for state changes as well, as every screen reader does: Qt's adaptor sends the children-changed event for
    a removed object only while some client listens for those."""

    EVENT_TYPES = ("object:children-changed", "object:state-changed")

    def __init__(self):
        self.events: list[tuple[str, str | None, str | None, str | None]] = []
        # The same events as (add or remove, source name, child name, index in the source).
        self.indexes: list[tuple[str, str | None, str | None, int]] = []
        self._listener = Atspi.EventListener.new(self._on_event)
        for event_type in self.EVENT_TYPES:
            if not self._listener.register(event_type):
                raise RuntimeError(f"could not register an AT-SPI2 listener for {event_type!r}")

    def _on_event(self, event: Atspi.Event) -> None:
        if not event.type.startswith("object:children-changed"):
            return
        kind = event.type.split(":")[-1]
        source_role = source_name = child_role = child_name = None
        try:
            source_role = event.source.get_role_name()
            source_name = event.source.get_name()
        except GLib.GError:
            pass
        child = event.any_data
        if isinstance(child, Atspi.Accessible):
            try:
                child_role = child.get_role_name()
                child_name = child.get_name()
            except GLib.GError:
                pass
        self.events.append((kind, source_role, child_role, child_name))
        self.indexes.append((kind, source_name, child_name, event.detail1))

    def pump(self, seconds: float) -> None:
        context = GLib.MainContext.default()
        deadline = GLib.get_monotonic_time() + int(seconds * 1_000_000)
        while GLib.get_monotonic_time() < deadline:
            while context.iteration(False):
                pass
            GLib.usleep(20_000)

    def close(self) -> None:
        for event_type in self.EVENT_TYPES:
            self._listener.deregister(event_type)


class TreeChangeEventTests(AccessibilityBridgeTestCase):
    """A screen reader that keeps its own copy of the page learns of a change only from children-changed events.

    added_results.html adds headings inside unnamed divs, which have no objects of their own, so each heading's event
    comes from the document."""

    FIXTURE = "added_results.html"

    def _press(self, name: str) -> None:
        button = wait_for_descendant_by_role(self.doc, Atspi.Role.PUSH_BUTTON, name=name)
        self.assertIsNotNone(button, f"no {name!r} button in the tree")
        actions = [Atspi.Action.get_action_name(button, i) for i in range(Atspi.Action.get_n_actions(button))]
        index = next((i for i, action in enumerate(actions) if action.lower() in ("press", "click")), None)
        self.assertIsNotNone(index, f"the {name!r} button has no press action; actions: {actions}")
        self.assertTrue(Atspi.Action.do_action(button, index), f"pressing {name!r} failed")

    def _result_headings(self):
        return [
            heading.get_name()
            for heading in find_all_by_role(self.doc, "heading")
            if heading.get_name().endswith(" result")
        ]

    def _collect_indexes_while(self, action, until, description):
        collector = ChildrenChangedCollector()
        self.addCleanup(collector.close)
        collector.pump(0.5)
        action()
        self._list_error = None
        reached = wait_for(until, description=description)
        error = f" (the last list read failed: {self._list_error.message})" if self._list_error else ""
        self.assertTrue(reached, f"timed out waiting for {description}{error}")
        collector.pump(1.0)
        return collector.indexes

    def _list_items(self, list_name: str) -> list[str] | None:
        try:
            list_obj = wait_for_descendant_by_role(self.doc, "list", name=list_name)
            items = [list_obj.get_child_at_index(i) for i in range(list_obj.get_child_count())]
            texts = [Atspi.Text.get_text(item, 0, -1).strip() for item in items]
        except GLib.GError as error:
            self._list_error = error
            return None
        self._list_error = None
        return texts

    def test_reordered_siblings_are_moved(self):
        # Of three items that reverse, only one can keep its place: The other two leave and arrive again.
        events = self._collect_indexes_while(
            lambda: self._press("Reverse"),
            lambda: self._list_items("Order") == ["Three", "Two", "One"],
            "the list to reverse",
        )
        kinds = sorted(kind for kind, source, _child, _index in events if source == "Order")
        self.assertEqual(kinds, ["add", "add", "remove", "remove"], f"events: {events}")

    def test_sibling_passed_by_an_object_changing_containers_is_moved(self):
        # A leaves one unnamed box for another, which puts it after X, an item the change didn't touch.
        self.assertEqual(self._list_items("Mixed"), ["A", "X"])
        events = self._collect_indexes_while(
            lambda: self._press("Swap"),
            lambda: self._list_items("Mixed") == ["X", "A"],
            "A to pass X",
        )
        kinds = sorted(kind for kind, source, _child, _index in events if source == "Mixed")
        self.assertEqual(kinds, ["add", "remove"], f"events: {events}")

    def test_arrivals_go_out_in_the_order_of_their_indexes(self):
        events = self._collect_indexes_while(
            lambda: self._press("Gather"),
            lambda: self._list_items("Target") == ["B", "A", "X", "Y"],
            "B and A to reach the target list",
        )
        added = [(child, index) for kind, source, child, index in events if kind == "add" and source == "Target"]
        self.assertEqual([index for _child, index in added], [0, 1], f"events: {events}")

    def _collect_while(self, action, until, description):
        collector = ChildrenChangedCollector()
        self.addCleanup(collector.close)
        collector.pump(0.5)
        action()
        self.assertTrue(wait_for(until, description=description), f"timed out waiting for {description}")
        collector.pump(1.0)
        return collector.events

    def test_added_and_removed_headings_send_children_changed(self):
        events = self._collect_while(
            lambda: self._press("Search"),
            lambda: self._result_headings() == ["First result", "Second result"],
            "the result headings to appear",
        )
        added = [(source, name) for kind, source, role, name in events if kind == "add" and role == "heading"]
        self.assertEqual(
            added,
            [("document web", "First result"), ("document web", "Second result")],
            f"children-changed:add events: {events}",
        )

        # Seen once by the walk above, the headings are objects the screen reader knows, so their removal is announced.
        self.assertTrue(wait_for_all_by_role(self.doc, "heading"))
        events = self._collect_while(
            lambda: self._press("Clear"),
            lambda: self._result_headings() == [],
            "the result headings to go away",
        )
        removed = [source for kind, source, _role, _name in events if kind == "remove"]
        self.assertEqual(removed, ["document web", "document web"], f"children-changed:remove events: {events}")

    def test_container_losing_its_name_hands_its_children_to_its_parent(self):
        # Once unnamed, the box has no object of its own, so its heading becomes the document's child.
        box = wait_for_descendant_by_role(self.doc, "section", name="Box") or wait_for_descendant_by_role(
            self.doc, "panel", name="Box"
        )
        self.assertIsNotNone(box, "the named box has no object of its own")
        events = self._collect_while(
            lambda: self._press("Unname"),
            lambda: self._parent_role_of("heading", "Boxed") == "document web",
            "the Boxed heading to move up to the document",
        )
        # The box's object is gone by the time its removal arrives, so that event names no child.
        removed = [source for kind, source, _child_role, _name in events if kind == "remove"]
        added = [
            (source, name) for kind, source, child_role, name in events if kind == "add" and child_role == "heading"
        ]
        self.assertEqual(removed, ["document web"], f"events: {events}")
        self.assertEqual(added, [("document web", "Boxed")], f"events: {events}")

    def test_moving_an_unnamed_wrapper_moves_its_heading(self):
        events = self._collect_while(
            lambda: self._press("Move"),
            lambda: self._parent_name_of_heading("Moved").startswith("Destination"),
            "the Moved heading to reach the second list item",
        )
        # The heading's old object is gone by the time its removal arrives, so that event names no child.
        removed = [source for kind, source, _role, _name in events if kind == "remove"]
        added = [(source, name) for kind, source, _role, name in events if kind == "add"]
        self.assertEqual(removed, ["list item"], f"events: {events}")
        self.assertEqual(added, [("list item", "Moved")], f"events: {events}")

    def test_focused_object_with_a_new_identity_gets_the_focus_again(self):
        # Once its box loses its name, the field has a new parent, and so a new identity.
        collector = EventCollector("object:state-changed:focused")
        self.addCleanup(collector.close)
        collector.pump(0.5)
        self._press("Refocus")
        renamed = wait_for(
            lambda: self._parent_role_of("text", "Field") == "document web",
            description="the field to move up to the document",
        )
        self.assertTrue(renamed, "the field's box never lost its object")
        collector.pump(1.0)
        gained = [role for _type, detail1, role, name in collector.events if detail1 == 1 and name == "Field"]
        self.assertEqual(gained, ["text", "text"], f"focus events: {collector.events}")

    def test_focused_object_with_a_new_identity_leaves_the_focus_alone_once_the_view_loses_it(self):
        page_fields = find_all_by_role(self.doc, Atspi.Role.TEXT)
        address_bar = next(o for o in find_all_by_role(self.app, Atspi.Role.TEXT) if o not in page_fields)
        collector = EventCollector("object:state-changed:focused")
        self.addCleanup(collector.close)
        collector.pump(0.5)
        self._press("Refocus later")
        field_focused = wait_for(
            lambda: (
                collector.pump(0.1) or any(d == 1 and name == "Later field" for _t, d, _r, name in collector.events)
            ),
            description="the later field to get the focus",
        )
        self.assertTrue(field_focused, f"focus events: {collector.events}")
        self.addCleanup(self._restore_page_focus)
        self.assertTrue(Atspi.Component.grab_focus(address_bar))
        renamed = wait_for(
            lambda: self._parent_role_of("text", "Later field") == "document web",
            description="the later field to move up to the document",
        )
        self.assertTrue(renamed, "the later field's box never lost its object")
        collector.pump(1.0)
        gained = [name for _type, detail1, _role, name in collector.events if detail1 == 1]
        self.assertEqual(gained[-1], address_bar.get_name(), f"focus events: {collector.events}")

    def _restore_page_focus(self):
        field = wait_for_descendant_by_role(self.doc, Atspi.Role.TEXT, name="Later field")
        self.assertTrue(Atspi.Component.grab_focus(field))
        self.assertTrue(wait_for(lambda: field.get_state_set().contains(Atspi.StateType.FOCUSED)))

    def test_removing_the_focused_field_gives_the_document_the_focus(self):
        collector = EventCollector("object:state-changed:focused")
        self.addCleanup(collector.close)
        collector.pump(0.5)
        self._press("Remove focused")
        removed = wait_for(
            lambda: not any(o.get_name() == "Removable" for o in find_all_by_role(self.doc, Atspi.Role.TEXT)),
            description="the field to go",
        )
        self.assertTrue(removed, "the field never went")
        collector.pump(1.0)
        gained = [role for _type, detail1, role, _name in collector.events if detail1 == 1]
        self.assertEqual(gained[-1:], ["document web"], f"focus events: {collector.events}")

    def test_link_held_across_its_section_moving_goes_defunct(self):
        # Only the section gets a removal, so a client holding the link learns from the link itself that it's gone.
        link = next(o for o in find_all_by_role(self.doc, "link") if o.get_name() == "Held link")
        self._press("Move section")
        moved = wait_for(
            lambda: any(o.get_name() == "Held link" and o != link for o in find_all_by_role(self.doc, "link")),
            description="the link to arrive in its new place",
        )
        self.assertTrue(moved, "the link never arrived in its new place")
        self.assertTrue(link.get_state_set().contains(Atspi.StateType.DEFUNCT))

    def test_object_inside_a_moved_object_arrives_with_it(self):
        collector = EventCollector("object:children-changed")
        self.addCleanup(collector.close)
        collector.pump(0.5)
        self._press("Move and fill")
        filled = wait_for(
            lambda: any(o.get_name() == "Filled" for o in find_all_by_role(self.doc, "heading")),
            description="the heading to arrive",
        )
        self.assertTrue(filled, "the heading never arrived")
        collector.pump(1.0)
        adds = [name for event_type, _detail1, _role, name in collector.events if event_type.endswith(":add")]
        self.assertIn("Outer destination", adds, f"events: {collector.events}")
        self.assertNotIn("Inner keep", adds, f"events: {collector.events}")

    def _parent_of(self, role: str, name: str):
        obj = next((o for o in find_all_by_role(self.doc, role) if o.get_name() == name), None)
        return obj.get_parent() if obj is not None else None

    def _parent_role_of(self, role: str, name: str) -> str | None:
        try:
            parent = self._parent_of(role, name)
            return parent.get_role_name() if parent is not None else None
        except GLib.GError:
            return None

    def _parent_name_of_heading(self, name: str) -> str:
        try:
            parent = self._parent_of("heading", name)
            if parent is None:
                return ""
            text = Atspi.Text.get_text(parent, 0, -1) if parent.get_text_iface() else ""
            return parent.get_name() or text
        except GLib.GError:
            return ""


class CachingClientTests(AccessibilityBridgeTestCase):
    """A client with libatspi's cache on keeps every object's children and parent until an event says otherwise."""

    FIXTURE = "added_results.html"

    def test_cached_tree_follows_every_change(self):
        script = pathlib.Path(__file__).resolve().parents[1] / "harness" / "cached_client.py"
        result = subprocess.run(
            [sys.executable, str(script), str(self.app.get_process_id())], capture_output=True, text=True, timeout=60
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        found = json.loads(result.stdout)
        self.assertEqual(found["after_search"], ["Search", "First result", "Second result", "Boxed", "Moved"])
        self.assertEqual(found["after_clear"], ["Search", "Boxed", "Moved"])
        self.assertEqual(found["boxed_parent"], "document web")
        self.assertTrue(found["moved_parent"].startswith("Destination"), found)
        self.assertEqual(found["order"], ["Three", "Two", "One"])
        self.assertEqual(found["source"], [])
        self.assertEqual(found["target"], ["B", "A", "X", "Y"])
        self.assertEqual(found["mixed"], ["X", "A"])
        self.assertEqual(found["errors"], [])
