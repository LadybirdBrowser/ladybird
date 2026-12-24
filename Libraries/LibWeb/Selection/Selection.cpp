/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Position.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/Scrolling.h>
#include <LibWeb/Selection/Selection.h>

namespace Web::Selection {

extern "C" {

// Defined in Bindings/Rust/src/selection/selection.rs.
void* web_selection_create(void* document);
void* web_selection_range(Selection const*);
void* web_selection_document(Selection const*);
void* web_selection_anchor_node(Selection const*);
u32 web_selection_anchor_offset(Selection const*);
void* web_selection_focus_node(Selection const*);
u32 web_selection_focus_offset(Selection const*);
bool web_selection_is_collapsed(Selection const*);
void web_selection_collapse(Selection*, void* node, u32 offset);
bool web_selection_contains_node(Selection const*, void* node, bool allow_partial_containment);
u8 web_selection_focus_affinity(Selection const*);

// Defined in Bindings/Rust/src/page/find_in_page.rs.
void web_page_find_in_page_clear_active_match(GC::ForeignCell const*);
}

static DOM::Document& document_from_abi(void* document)
{
    return *static_cast<DOM::Document*>(static_cast<GC::Cell*>(document));
}

static GC::Ptr<DOM::Range> range_from_abi(void* range)
{
    return static_cast<DOM::Range*>(range);
}

static GC::Ptr<DOM::Node> node_from_abi(void* node)
{
    return static_cast<DOM::Node*>(static_cast<GC::Cell*>(node));
}

static void* to_abi(DOM::Node& node)
{
    return static_cast<GC::Cell*>(&node);
}

void RustSelectionHooks::selection_range_changed(DOM::Node* document_node, DOM::AbstractRange* old_abstract_range, DOM::AbstractRange* new_abstract_range)
{
    auto& document = as<DOM::Document>(*document_node);
    GC::Ptr<DOM::Range> old_range = static_cast<DOM::Range*>(old_abstract_range);
    GC::Ptr<DOM::Range> range = static_cast<DOM::Range*>(new_abstract_range);

    // NB: The old range is no longer the selection's.
    if (old_range)
        old_range->set_associated_with_selection(false);

    if (auto find_in_page_session = document.page().find_in_page_session())
        web_page_find_in_page_clear_active_match(find_in_page_session.ptr());

    if (range)
        range->set_associated_with_selection(true);

    // https://w3c.github.io/editing/docs/execCommand/#state-override
    // Whenever the number of ranges in the selection changes to something different, and whenever a boundary point of
    // the range at a given index in the selection changes to something different, the state override and value override
    // must be unset for every command.
    if (document.has_command_overrides() && (((old_range == nullptr) != (range == nullptr)) || (old_range && *old_range != *range)))
        DOM::RustFFI::rust_editing_reset_command_overrides(&document);

    // NB: Removing the selection ends typing coalescence in the editing history; changes to an associated range are
    //     handled in RustRangeHooks::selected_range_changed().
    if (!range) {
        if (document.has_editing_history())
            DOM::RustFFI::rust_editing_history_selection_changed(&document);
    }

    // https://developer.mozilla.org/en-US/docs/Web/API/Selection#behavior_of_selection_api_in_terms_of_editing_host_focus_changes
    // AD-HOC: Focus editing host if the previous selection was outside of it. There seems to be no spec for this.
    if (range) {
        auto* new_editing_host = const_cast<DOM::Node*>(DOM::RustFFI::rust_dom_editing_host(range->start_container().ptr()));
        if (new_editing_host && document.focused_area().ptr() != new_editing_host) {
            // FIXME: Determine and propagate the right focus trigger.
            DOM::RustFFI::rust_html_run_focusing_steps(new_editing_host, nullptr, DOM::RustFFI::FocusTrigger::Other, DOM::RustFFI::ScrollIntoViewOnFocus::Yes, DOM::RustFFI::RequestedFocusVisibility::Unspecified);
        }
    }
}

void RustSelectionHooks::selection_moved_by_user(DOM::Node* document_node, bool reset_cursor_blink_cycle)
{
    auto& document = as<DOM::Document>(*document_node);
    if (reset_cursor_blink_cycle)
        document.reset_cursor_blink_cycle();
    document.set_cursor_position_needs_repaint();
    if (auto selection = document.selection_object())
        selection->scroll_focus_into_view();
}

i32 RustSelectionHooks::window_inner_height(DOM::Node* document_node)
{
    auto window = as<DOM::Document>(*document_node).window();
    return window ? window->inner_height() : 0;
}

// https://w3c.github.io/selection-api/#dom-selection-modify
GC::Ref<Selection> Selection::create(GC::Ref<DOM::Document> document)
{
    auto* selection = web_selection_create(to_abi(*document));
    return GC::Ref { *static_cast<Selection*>(selection) };
}

GC::Ptr<DOM::Node> Selection::anchor_node() const { return node_from_abi(web_selection_anchor_node(this)); }
unsigned Selection::anchor_offset() const { return web_selection_anchor_offset(this); }
GC::Ptr<DOM::Node> Selection::focus_node() const { return node_from_abi(web_selection_focus_node(this)); }
unsigned Selection::focus_offset() const { return web_selection_focus_offset(this); }
bool Selection::is_collapsed() const { return web_selection_is_collapsed(this); }
void Selection::collapse(DOM::Node& node, unsigned offset) { web_selection_collapse(this, to_abi(node), offset); }
bool Selection::contains_node(GC::Ref<DOM::Node> node, bool allow_partial_containment) const { return web_selection_contains_node(this, to_abi(*node), allow_partial_containment); }
GC::Ptr<DOM::Range> Selection::range() const { return range_from_abi(web_selection_range(this)); }
GC::Ref<DOM::Document> Selection::document() const { return document_from_abi(web_selection_document(this)); }
TextAffinity Selection::focus_affinity() const { return static_cast<TextAffinity>(web_selection_focus_affinity(this)); }

GC::Ptr<DOM::Position> Selection::cursor_position() const
{
    auto range = this->range();
    if (!range || !is_collapsed())
        return nullptr;

    return DOM::Position::create(*range->start_container(), range->start_offset(), focus_affinity());
}

void Selection::scroll_focus_into_view()
{
    auto focus = focus_node();
    if (!focus)
        return;

    auto document = this->document();
    Layout::ForcedReadScope read { *document };
    document->update_layout(DOM::UpdateLayoutReason::ScrollCursorIntoView);

    if (auto* text = as_if<DOM::Text>(*focus))
        Painting::scroll_text_offset_into_view(read, *text, focus_offset(), focus_affinity());
}

}
