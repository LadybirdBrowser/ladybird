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
#include <LibWeb/CSS/HighlightRegistry.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/SelectionchangeEventDispatching.h>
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

void RustRangeHooks::highlighted_range_changed(Node* document_node, AbstractRange* range)
{
    auto& document = as<Document>(*document_node);
    auto* registry = document.highlight_registry_if_exists();
    if (registry && registry->contains_range(*range))
        document.invalidate_custom_highlights();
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
        schedule_a_selectionchange_event(document, document);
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
    schedule_a_selectionchange_event(document, document);

    // NB: A selection change ends typing coalescence in the editing history, like Blink closing its open typing
    //     command whenever the frame selection is set.
    if (document.has_editing_history())
        RustFFI::rust_editing_history_selection_changed(&document);
}

// NB: libweb_rust compares the boundary points, see Rust/src/dom/range.rs.
Optional<RelativeBoundaryPointPosition> position_of_boundary_point_relative_to_other_boundary_point_in_flat_tree(BoundaryPoint a, BoundaryPoint b)
{
    a.node->document().assign_slottables_if_needed();
    RelativeBoundaryPointPosition position {};
    if (!RustFFI::rust_dom_position_of_boundary_point_in_flat_tree(a.node.ptr(), a.offset, b.node.ptr(), b.offset, &position))
        return {};
    return position;
}

WebIDL::ExceptionOr<void> throw_range_exception(RustFFI::RangeException exception, u32 argument)
{
    switch (exception) {
    case RustFFI::RangeException::None:
        return {};
    case RustFFI::RangeException::InvalidNodeTypeError:
        return WebIDL::InvalidNodeTypeError::create("Node cannot be a DocumentType."_utf16);
    case RustFFI::RangeException::IndexSizeError:
        return WebIDL::IndexSizeError::create(Utf16String::formatted("Node does not contain a child at offset {}", argument));
    case RustFFI::RangeException::NotSupportedError:
        return WebIDL::NotSupportedError::create(Utf16String::formatted("Expected 'how' to be one of START_TO_START (0), START_TO_END (1), END_TO_END (2) or END_TO_START (3), got {}", argument));
    case RustFFI::RangeException::WrongDocumentError:
        return WebIDL::WrongDocumentError::create("Given node is not in the same tree as the range."_utf16);
    case RustFFI::RangeException::NodeHasNoParent:
        return WebIDL::InvalidNodeTypeError::create("Given node has no parent."_utf16);
    case RustFFI::RangeException::ContainedChildIsADoctype:
        return WebIDL::HierarchyRequestError::create("Contained child is a DocumentType"_utf16);
    case RustFFI::RangeException::InappropriateStartNodeForInsertion:
        return WebIDL::HierarchyRequestError::create("Range has inappropriate start node for insertion"_utf16);
    case RustFFI::RangeException::NonTextNodeIsPartiallyContained:
        return WebIDL::InvalidStateError::create("Non-Text node is partially contained in range."_utf16);
    case RustFFI::RangeException::InvalidNewParentType:
        return WebIDL::InvalidNodeTypeError::create("Invalid parent node type"_utf16);
    case RustFFI::RangeException::SubstringOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Substring offset out of range."_utf16);
    case RustFFI::RangeException::ReplacementOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Replacement offset out of range."_utf16);
    case RustFFI::RangeException::SplitOffsetOutOfRange:
        return WebIDL::IndexSizeError::create("Split offset is greater than length"_utf16);
    case RustFFI::RangeException::PreInsertValidity:
        return throw_if_not_valid(static_cast<RustFFI::PreInsertValidity>(argument));
    case RustFFI::RangeException::CloneThrew:
        // NB: The clone scope holds the exception, which the caller throws.
        break;
    }
    VERIFY_NOT_REACHED();
}

// https://dom.spec.whatwg.org/#dom-range-setstart
WebIDL::ExceptionOr<void> Range::set_start(GC::Ref<Node> node, WebIDL::UnsignedLong offset)
{
    // The setStart(node, offset) method steps are to set the start of this to boundary point (node, offset).
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return throw_range_exception(RustFFI::rust_dom_range_set_start_or_end(this, node.ptr(), offset, RustFFI::StartOrEnd::Start), offset);
}

// https://dom.spec.whatwg.org/#dom-range-setend
WebIDL::ExceptionOr<void> Range::set_end(GC::Ref<Node> node, WebIDL::UnsignedLong offset)
{
    // The setEnd(node, offset) method steps are to set the end of this to boundary point (node, offset).
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return throw_range_exception(RustFFI::rust_dom_range_set_start_or_end(this, node.ptr(), offset, RustFFI::StartOrEnd::End), offset);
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

// https://dom.spec.whatwg.org/#dom-range-stringifier
Utf16String Range::to_string() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return Utf16String::adopt_raw(RustFFI::rust_dom_range_stringify(this));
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
