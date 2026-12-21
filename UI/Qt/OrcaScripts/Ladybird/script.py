"""Custom Orca script for Ladybird browser."""

from __future__ import annotations

from orca import document_presenter
from orca import structural_navigator
from orca.ax_text import AXText
from orca.ax_utilities import AXUtilities
from orca.generator import Generator
from orca.scripts import default
from orca.scripts import web

from .script_utilities import Utilities


# Orca 50's speech generator appends a voice to the list this returns, and the list is Orca's cached copy, so each
# read would add another voice (Orca 51 copies the list itself). Listed after web.SpeechGenerator, this runs below it
# in the MRO and hands it a copy.
# https://gitlab.gnome.org/GNOME/orca/-/work_items/795
class _CopyTextBeforeVoicing(Generator):
    def _generate_text_substring(self, obj, **args):
        return super()._generate_text_substring(obj, **args).copy()


class SpeechGenerator(web.SpeechGenerator, _CopyTextBeforeVoicing):
    def _generate_accessible_role(self, obj, **args):
        end = self._get_end_offset(obj) if hasattr(self, "_get_end_offset") else args.get("endOffset")
        if end is not None and AXUtilities.is_heading(obj) and end < AXText.get_character_count(obj):
            return []
        return super()._generate_accessible_role(obj, **args)

    def _get_ancestor_with_usable_role(self, obj, **args):
        ancestor = super()._get_ancestor_with_usable_role(obj, **args)
        end = self._get_end_offset(obj) if hasattr(self, "_get_end_offset") else args.get("endOffset")
        if end is None or (ancestor and not AXUtilities.is_heading(ancestor)):
            return ancestor
        heading = AXUtilities.find_ancestor(obj, AXUtilities.is_heading)
        if heading and self._script.utilities.ends_heading_or_list_item(obj, end - 1):
            return heading
        return None


try:
    from orca.scripts.toolkits.Qt.script import Script as _QtToolkitScript
except ImportError:
    _QtToolkitScript = None

if _QtToolkitScript is not None:

    class Script(web.Script, _QtToolkitScript):
        pass
else:

    class Script(web.Script):
        pass


class Script(Script):
    def _create_speech_generator(self):
        return SpeechGenerator(self)

    def get_toolkit_name(self):
        return "Ladybird"

    def get_utilities(self) -> Utilities:
        return Utilities(self)

    def activate(self):
        # A document-root focus event can return early from web.Script._on_focused_changed. Register H/K/L here
        # so they're available before the user tabs to a focusable element in the page.
        super().activate()
        structural_navigator.get_navigator().set_mode(self, self._default_sn_mode)

    # _on_focused_changed delegates to default.Script for any event web.Script didn't handle — so Orca still announces
    # focus changes on chrome widgets (back/forward buttons, tab strip), and enters focus mode for text entries like the
    # address bar. Without the delegation, tabbing through chrome is silent.
    #
    # The leading underscore in the method name is required: Orca 50+ dispatches "object:state-changed:focused" events
    # to self._on_focused_changed. The pre-50 spelling "on_focused_changed" (no underscore) is dead code under Orca 50 —
    # the dispatcher never invokes it, so any override using the old name is silently ignored.
    def _on_focused_changed(self, event):
        # Ladybird posts a document-root focus event on page load, even when the address bar still has focus.
        # suspend_navigators() resumes both structural and caret navigation for that event.
        if self.utilities.in_document_content(event.source):
            reason = "Ladybird: focus in document content"
            structural_navigator.get_navigator().set_mode(self, self._default_sn_mode)
            document_presenter.get_presenter().suspend_navigators(self, suspended=False, reason=reason)
        if super()._on_focused_changed(event):
            return True
        if (AXUtilities.is_entry(event.source) or AXUtilities.is_editable(event.source)) and event.detail1:
            # Suspend browse-mode commands — so keys like H/I/K pass through to the text entry for typing.
            reason = "Ladybird: focus on editable chrome widget"
            document_presenter.get_presenter().suspend_navigators(self, suspended=True, reason=reason)
        return default.Script._on_focused_changed(self, event)
