/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024-2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/range.rs.
void* web_dom_range_create(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset);
DocumentFragment* web_rust_dom_range_create_contextual_fragment(Range const&, FlatPtr string, bool run_scripts);
}

GC::Ref<Range> Range::create(Document& document)
{
    return create(document, 0, document, 0);
}

GC::Ref<Range> Range::create(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset)
{
    auto* range = web_dom_range_create(start_container.ptr(), start_offset, end_container.ptr(), end_offset);
    return GC::Ref { *static_cast<Range*>(range) };
}

void Range::set_associated_with_selection(bool is_associated)
{
    auto had_selection = RustFFI::rust_dom_range_set_associated_with_selection(this, is_associated);
    auto& document = start_container()->document();
    if (is_associated) {
        RustRangeHooks::selected_range_changed(&document);
    } else if (had_selection) {
        // The range this selection painted through is no longer its range; take the highlight back.
        document.note_selection_changed();

        // https://w3c.github.io/selection-api/#selectionchange-event
        // When the selection is dissociated with its range, the user agent must schedule a selectionchange event on
        // document. Association with a new range schedules it through that range's update.
        RustFFI::rust_dom_schedule_a_selectionchange_event(&document);
    }
}

void RustRangeHooks::selected_range_changed(Node* document_node)
{
    auto& document = as<Document>(*document_node);

    document.note_selection_changed();

    document.reset_cursor_blink_cycle();
    document.set_cursor_position_needs_repaint();

    // https://w3c.github.io/selection-api/#selectionchange-event
    // When the selection is dissociated with its range, associated with a new range, or the associated range's boundary
    // point is mutated either by the user or the content script, the user agent must schedule a selectionchange event
    // on document.
    RustFFI::rust_dom_schedule_a_selectionchange_event(&document);

    // NB: A selection change ends typing coalescence in the editing history, like Blink closing its open typing
    //     command whenever the frame selection is set.
    if (document.has_editing_history())
        RustFFI::rust_editing_history_selection_changed(&document);
}

GC::Ref<Range> Range::clone_range() const
{
    return Range::create(start_container(), start_offset(), end_container(), end_offset());
}

// https://dom.spec.whatwg.org/#dom-range-intersectsnode
bool Range::intersects_node(GC::Ref<Node> node) const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return RustFFI::rust_dom_range_intersects_node(this, node.ptr());
}

Gfx::DoubleRect Range::bounding_client_rect()
{
    auto rect = RustFFI::rust_dom_range_bounding_client_rect(this);
    return { rect.x, rect.y, rect.width, rect.height };
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-range-createcontextualfragment
GC::Ptr<DocumentFragment> Range::create_contextual_fragment(Utf16String const& string, HTML::ParserScriptingMode scripting_mode)
{
    // NB: Bindings/Rust/src/dom/range.rs runs the steps.
    VERIFY(scripting_mode == HTML::ParserScriptingMode::Inert || scripting_mode == HTML::ParserScriptingMode::Fragment);
    return web_rust_dom_range_create_contextual_fragment(*this, Utf16String { string }.into_raw(), scripting_mode == HTML::ParserScriptingMode::Fragment);
}

}
