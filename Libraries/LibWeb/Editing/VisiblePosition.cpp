/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/Editing/VisiblePosition.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>

namespace Web::Editing {

VisiblePosition::VisiblePosition(DOM::Document& document, DOM::RustFFI::CaretLocation boundary, DOM::RustFFI::CaretLocation deep_equivalent)
    : m_document(document)
    , m_boundary(boundary)
    , m_deep_equivalent(deep_equivalent)
{
}

static DOM::BoundaryPoint boundary_point(DOM::RustFFI::CaretLocation const& location)
{
    return { *location.node, static_cast<WebIDL::UnsignedLong>(location.offset) };
}

static DOM::RustFFI::CaretLocation deep_equivalent_of(DOM::Document& document, DOM::RustFFI::CaretLocation const& location)
{
    Layout::ForcedReadScope read { document };
    DOM::RustFFI::CaretLocation deep_equivalent {};
    DOM::RustFFI::rust_selection_deep_equivalent_location(&document, document.layout_node_arena().host(), read, &location, &deep_equivalent);
    return deep_equivalent;
}

VisiblePosition VisiblePosition::create(DOM::Document& document, DOM::BoundaryPoint boundary, TextAffinity affinity)
{
    DOM::RustFFI::CaretLocation location { boundary.node, boundary.offset, affinity == TextAffinity::Downstream };
    return { document, location, deep_equivalent_of(document, location) };
}

static Optional<DOM::RustFFI::CaretLocation> move_caret(DOM::Document& document, DOM::RustFFI::CaretLocation const& location, DOM::RustFFI::SelectionAlteration alteration, DOM::RustFFI::SelectionDirection direction, DOM::RustFFI::SelectionGranularity granularity, Optional<CSSPixels> preferred_inline_coordinate = {})
{
    // NB: A move by page is at most as tall as the viewport.
    i32 viewport_height = 0;
    if (granularity == DOM::RustFFI::SelectionGranularity::Page) {
        if (auto window = document.window())
            viewport_height = window->inner_height();
    }
    Layout::ForcedReadScope read { document };
    DOM::RustFFI::CaretLocation destination {};
    if (!DOM::RustFFI::rust_selection_move_caret(&document, document.layout_node_arena().host(), read, &location, alteration, direction, granularity,
            preferred_inline_coordinate.has_value(), preferred_inline_coordinate.value_or(0).raw_value(), viewport_height, &destination))
        return {};
    return destination;
}

Optional<VisiblePosition> VisiblePosition::move(DOM::RustFFI::SelectionAlteration alteration, DOM::RustFFI::SelectionDirection direction, DOM::RustFFI::SelectionGranularity granularity, Optional<CSSPixels> preferred_inline_coordinate) const
{
    auto destination = move_caret(m_document, m_boundary, alteration, direction, granularity, preferred_inline_coordinate);
    if (!destination.has_value())
        return {};
    auto deep_equivalent = deep_equivalent_of(m_document, *destination);

    // INTEROP: A character move from a DOM boundary between elements, such as before an inline element after text,
    //          can land on another representation of the same rendered caret. Other engines move by a visible
    //          position, so move once more from there. A move to another block is never one of these, even when the
    //          equivalent of its destination is upstream across the block boundary.
    auto is_same_location = [](DOM::RustFFI::CaretLocation const& a, DOM::RustFFI::CaretLocation const& b) {
        return a.node.ptr() == b.node.ptr() && a.offset == b.offset && a.downstream == b.downstream;
    };
    if (granularity == DOM::RustFFI::SelectionGranularity::Character && is_same_location(deep_equivalent, m_deep_equivalent)
        && DOM::RustFFI::rust_editing_block_node_of_node(&*m_boundary.node) == DOM::RustFFI::rust_editing_block_node_of_node(&*destination->node)) {
        if (auto next_destination = move_caret(m_document, *destination, alteration, direction, granularity, preferred_inline_coordinate); next_destination.has_value()) {
            destination = next_destination;
            deep_equivalent = deep_equivalent_of(m_document, *destination);
        }
    }
    return VisiblePosition { m_document, *destination, deep_equivalent };
}

static Optional<VisiblePosition> adjacent_visible_position(DOM::Document& document, DOM::RustFFI::CaretLocation const& deep_equivalent, DOM::RustFFI::SelectionDirection direction)
{
    auto destination = move_caret(document, deep_equivalent, DOM::RustFFI::SelectionAlteration::Move, direction, DOM::RustFFI::SelectionGranularity::Character);
    if (!destination.has_value())
        return {};
    return VisiblePosition::create(document, boundary_point(*destination), destination->downstream ? TextAffinity::Downstream : TextAffinity::Upstream);
}

Optional<VisiblePosition> VisiblePosition::next() const
{
    // INTEROP: Blink and WebKit find the next visually distinct position from the canonical deep equivalent. Starting
    //          at the DOM boundary instead can count another representation of the same rendered caret as a move.
    return adjacent_visible_position(m_document, m_deep_equivalent, DOM::RustFFI::SelectionDirection::Forward);
}

Optional<VisiblePosition> VisiblePosition::previous() const
{
    return adjacent_visible_position(m_document, m_deep_equivalent, DOM::RustFFI::SelectionDirection::Backward);
}

Optional<CSSPixels> VisiblePosition::inline_coordinate() const
{
    Layout::ForcedReadScope read { *m_document };
    i32 coordinate = 0;
    if (!DOM::RustFFI::rust_selection_caret_inline_coordinate(m_document.ptr(), m_document->layout_node_arena().host(), read, &m_boundary, &coordinate))
        return {};
    return CSSPixels::from_raw(coordinate);
}

Optional<DOM::BoundaryPoint> VisiblePosition::canonical_boundary_for_extension(DOM::RustFFI::SelectionDirection direction) const
{
    Layout::ForcedReadScope read { *m_document };
    DOM::RustFFI::CaretLocation location {};
    if (!DOM::RustFFI::rust_selection_canonical_location_for_extension(m_document.ptr(), m_document->layout_node_arena().host(), read, &m_boundary, direction, &location))
        return {};
    return boundary_point(location);
}

// What comes first next to the location within the block that holds it, if a block holds it.
static Optional<DOM::RustFFI::AdjacentContent> adjacent_content(DOM::Document& document, DOM::RustFFI::CaretLocation const& location, bool forward)
{
    Layout::ForcedReadScope read { document };
    document.update_layout_if_needed_for_node(*location.node, DOM::UpdateLayoutReason::CursorLineNavigation);
    DOM::RustFFI::AdjacentContent content {};
    if (!DOM::RustFFI::rust_selection_adjacent_content(&document, document.layout_node_arena().host(), read, &location, forward, &content))
        return {};
    return content;
}

bool VisiblePosition::is_start_of_paragraph() const
{
    auto content = adjacent_content(m_document, m_boundary, false);
    return content.has_value() && *content != DOM::RustFFI::AdjacentContent::RenderedContent;
}

bool VisiblePosition::is_end_of_paragraph() const
{
    auto content = adjacent_content(m_document, m_boundary, true);
    return content.has_value() && *content != DOM::RustFFI::AdjacentContent::RenderedContent;
}

bool VisiblePosition::is_start_of_containing_block() const
{
    auto content = adjacent_content(m_document, m_boundary, false);
    return content.has_value() && *content == DOM::RustFFI::AdjacentContent::BlockBoundary;
}

bool VisiblePosition::is_end_of_containing_block() const
{
    auto content = adjacent_content(m_document, m_boundary, true);
    return content.has_value() && *content == DOM::RustFFI::AdjacentContent::BlockBoundary;
}

bool VisiblePosition::is_before_or_after_containing_block() const
{
    // NB: This reads whatever layout it finds, without updating it first.
    Layout::ForcedReadScope read { *m_document };
    return DOM::RustFFI::rust_selection_is_before_or_after_containing_block(m_document.ptr(), m_document->layout_node_arena().host(), read, &m_deep_equivalent);
}

}
