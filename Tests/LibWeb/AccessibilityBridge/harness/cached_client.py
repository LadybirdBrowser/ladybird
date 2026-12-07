"""A client that caches what it's told, as a screen reader's main loop has libatspi do, for added_results.html.

Run in a process of its own, since libatspi can't turn its cache off again once a process turns it on. It presses each
of the page's buttons in turn, keeping its cached tree up to date from the events alone, and prints what it then finds,
as JSON.

libatspi caches an object's parent, but caches its children only when the application lists its objects up front, which
Qt's bridge doesn't do. So for the lists whose order it checks, this keeps its own copy of their children, applying each
children-changed event at the index it gives, as libatspi does for its cache."""

from __future__ import annotations

import json
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi  # noqa: E402
from gi.repository import GLib  # noqa: E402


def pump(seconds: float) -> None:
    context = GLib.MainContext.default()
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        while context.iteration(False):
            pass
        time.sleep(0.02)


def walk(obj):
    yield obj
    for i in range(obj.get_child_count()):
        child = obj.get_child_at_index(i)
        if child is not None:
            yield from walk(child)


def label(obj) -> str:
    """An object's name, or the start of its text for an unnamed one, such as a list item."""
    if obj is None:
        return ""
    name = obj.get_name()
    if name:
        return name
    if obj.get_text_iface() is not None:
        return Atspi.Text.get_text(obj, 0, -1).replace("￼", "").strip()
    return ""


def find(root, role: Atspi.Role, name: str):
    return next((obj for obj in walk(root) if obj.get_role() == role and label(obj) == name), None)


def press(doc, name: str) -> None:
    button = find(doc, Atspi.Role.PUSH_BUTTON, name)
    actions = [Atspi.Action.get_action_name(button, i) for i in range(Atspi.Action.get_n_actions(button))]
    index = next(i for i, action in enumerate(actions) if action.lower() in ("press", "click"))
    Atspi.Action.do_action(button, index)
    pump(2.0)


class ChildrenCopies:
    def __init__(self):
        self.children = {}
        self.errors = []

    def keep(self, parent) -> None:
        self.children[parent] = [parent.get_child_at_index(i) for i in range(parent.get_child_count())]

    def apply(self, event) -> None:
        children = self.children.get(event.source)
        child = event.any_data
        if children is None or not isinstance(child, Atspi.Accessible):
            return
        if child in children:
            children.remove(child)
        if event.type.startswith("object:children-changed:add"):
            if not 0 <= event.detail1 <= len(children):
                self.errors.append(f"{event.type} at {event.detail1} into {len(children)} children")
                return
            children.insert(event.detail1, child)

    def labels(self, parent) -> list[str]:
        return [label(child) for child in self.children[parent]]


def main() -> None:
    pid = int(sys.argv[1])
    desktop = Atspi.get_desktop(0)
    app = next(
        child
        for child in (desktop.get_child_at_index(i) for i in range(desktop.get_child_count()))
        if child is not None and child.get_process_id() == pid
    )
    app.set_cache_mask(Atspi.Cache.ALL)
    copies = ChildrenCopies()
    listener = Atspi.EventListener.new(copies.apply)
    for event_type in ("object:children-changed", "object:state-changed", "object:property-change"):
        listener.register(event_type)
    pump(0.5)

    doc = next(obj for obj in walk(app) if obj.get_role_name() == "document web")
    # Walking the page once fills the cache with every object's children, and asking each heading for its parent fills
    # that in too.
    for heading in (obj for obj in walk(doc) if obj.get_role_name() == "heading"):
        heading.get_parent()
    lists = {name: find(doc, Atspi.Role.LIST, name) for name in ("Order", "Source", "Target", "Mixed")}
    for parent in lists.values():
        copies.keep(parent)

    results = {}
    press(doc, "Search")
    results["after_search"] = [label(obj) for obj in walk(doc) if obj.get_role_name() == "heading"]
    press(doc, "Clear")
    results["after_clear"] = [label(obj) for obj in walk(doc) if obj.get_role_name() == "heading"]
    press(doc, "Unname")
    results["boxed_parent"] = label(find(doc, Atspi.Role.HEADING, "Boxed").get_parent()) or "document web"
    press(doc, "Move")
    moved = find(doc, Atspi.Role.HEADING, "Moved")
    results["moved_parent"] = label(moved.get_parent()) if moved is not None else None
    press(doc, "Reverse")
    results["order"] = copies.labels(lists["Order"])
    press(doc, "Gather")
    results["source"] = copies.labels(lists["Source"])
    results["target"] = copies.labels(lists["Target"])
    press(doc, "Swap")
    results["mixed"] = copies.labels(lists["Mixed"])
    results["errors"] = copies.errors
    print(json.dumps(results))


if __name__ == "__main__":
    main()
