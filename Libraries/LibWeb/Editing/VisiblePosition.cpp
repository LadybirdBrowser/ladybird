/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/Editing/Internal/Algorithms.h>
#include <LibWeb/Editing/VisiblePosition.h>
#include <LibWeb/HTML/HTMLBRElement.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/TextNode.h>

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
        && block_node_of_node(*m_boundary.node) == block_node_of_node(*destination->node)) {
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

static bool has_rendered_text_before(Layout::BegunRead const& read, DOM::Text const& text, size_t offset)
{
    auto const* layout_node = text.layout_node(read);
    if (!layout_node)
        return false;
    return Layout::RustFFI::render_state_text_has_rendered_text_before(layout_node->document_host(), Layout::Node::slot_id(layout_node), offset);
}

static bool has_rendered_text_after(Layout::BegunRead const& read, DOM::Text const& text, size_t offset)
{
    auto const* layout_node = text.layout_node(read);
    if (!layout_node)
        return false;
    return Layout::RustFFI::render_state_text_has_rendered_text_after(layout_node->document_host(), Layout::Node::slot_id(layout_node), offset);
}

static bool is_rendered_atomic_inline(Layout::BegunRead const& read, DOM::Node const& node)
{
    // NB: is_before_or_after_containing_block() reaches this without updating layout first, so it
    //     has to read whatever layout it finds.
    auto const* layout_node = node.unsafe_layout_node(read);
    return layout_node && layout_node->is_atomic_inline();
}

enum class AdjacentContent : u8 {
    BlockBoundary,
    ParagraphBoundary,
    RenderedContent,
};

enum class ScanDirection : u8 {
    Backward,
    Forward,
};

static bool has_sibling_toward(DOM::Node const& node, DOM::Node const& block, ScanDirection direction)
{
    for (auto const* ancestor = &node; ancestor != &block; ancestor = ancestor->parent()) {
        if (!ancestor)
            return false;
        if (direction == ScanDirection::Forward ? ancestor->next_sibling() : ancestor->previous_sibling())
            return true;
    }
    return false;
}

static AdjacentContent scan_adjacent_content(Layout::BegunRead const& read, DOM::RustFFI::CaretLocation const& position, DOM::Node& block, ScanDirection direction)
{
    auto scan_backward = direction == ScanDirection::Backward;
    if (auto const* text = as_if<DOM::Text>(*position.node)) {
        if ((scan_backward && has_rendered_text_before(read, *text, position.offset))
            || (!scan_backward && has_rendered_text_after(read, *text, position.offset)))
            return AdjacentContent::RenderedContent;
    }

    GC::Ptr<DOM::Node> node;
    if (!is<DOM::Text>(*position.node)) {
        if (scan_backward && position.offset > 0) {
            node = position.node->child_at_index(position.offset - 1);
            while (node && node->last_child())
                node = node->last_child();
        } else if (!scan_backward && position.offset < position.node->child_count()) {
            node = position.node->child_at_index(position.offset);
        }
    }
    if (!node && scan_backward) {
        node = position.node->previous_in_pre_order();
    } else if (!node) {
        // A boundary at the end of an element is after that element's subtree. next_in_pre_order() would enter its
        // first child and rescan content which is before the boundary, so climb until a following sibling is found.
        for (auto* ancestor = position.node.ptr(); ancestor && ancestor != &block; ancestor = ancestor->parent()) {
            if (ancestor->next_sibling()) {
                node = ancestor->next_sibling();
                break;
            }
        }
    }

    while (node && node.ptr() != &block && block.is_inclusive_ancestor_of(*node)) {
        if (is<HTML::HTMLBRElement>(*node)) {
            // INTEROP: A br at the outer edge of its containing block is a caret placeholder, not an internal
            //          paragraph boundary. Blink and WebKit therefore treat the position before a trailing br as the
            //          end of both the paragraph and its block when planning a rich selection replacement.
            if (!has_sibling_toward(*node, block, direction))
                return AdjacentContent::BlockBoundary;
            return AdjacentContent::ParagraphBoundary;
        }
        if (is_block_node(*node))
            return AdjacentContent::ParagraphBoundary;
        if (auto const* text = as_if<DOM::Text>(*node); text
            && (scan_backward ? has_rendered_text_before(read, *text, text->length()) : has_rendered_text_after(read, *text, 0)))
            return AdjacentContent::RenderedContent;
        if (is_rendered_atomic_inline(read, *node))
            return AdjacentContent::RenderedContent;
        node = scan_backward ? node->previous_in_pre_order() : node->next_in_pre_order(&block);
    }
    return AdjacentContent::BlockBoundary;
}

bool VisiblePosition::is_start_of_paragraph() const
{
    Layout::ForcedReadScope read { *m_document };
    m_document->update_layout_if_needed_for_node(*m_boundary.node, DOM::UpdateLayoutReason::CursorLineNavigation);
    auto block = block_node_of_node(*m_boundary.node);
    if (!block)
        return false;

    return scan_adjacent_content(read, m_boundary, *block, ScanDirection::Backward) != AdjacentContent::RenderedContent;
}

bool VisiblePosition::is_end_of_paragraph() const
{
    Layout::ForcedReadScope read { *m_document };
    m_document->update_layout_if_needed_for_node(*m_boundary.node, DOM::UpdateLayoutReason::CursorLineNavigation);
    auto block = block_node_of_node(*m_boundary.node);
    if (!block)
        return false;

    return scan_adjacent_content(read, m_boundary, *block, ScanDirection::Forward) != AdjacentContent::RenderedContent;
}

bool VisiblePosition::is_start_of_containing_block() const
{
    Layout::ForcedReadScope read { *m_document };
    m_document->update_layout_if_needed_for_node(*m_boundary.node, DOM::UpdateLayoutReason::CursorLineNavigation);
    auto block = block_node_of_node(*m_boundary.node);
    if (!block)
        return false;

    return scan_adjacent_content(read, m_boundary, *block, ScanDirection::Backward) == AdjacentContent::BlockBoundary;
}

bool VisiblePosition::is_end_of_containing_block() const
{
    Layout::ForcedReadScope read { *m_document };
    m_document->update_layout_if_needed_for_node(*m_boundary.node, DOM::UpdateLayoutReason::CursorLineNavigation);
    auto block = block_node_of_node(*m_boundary.node);
    if (!block)
        return false;

    return scan_adjacent_content(read, m_boundary, *block, ScanDirection::Forward) == AdjacentContent::BlockBoundary;
}

bool VisiblePosition::is_before_or_after_containing_block() const
{
    auto block = block_node_of_node(*m_deep_equivalent.node);
    if (!block || m_deep_equivalent.node.ptr() != block.ptr())
        return false;

    Layout::ForcedReadScope read { block->document() };

    // INTEROP: Blink and WebKit Positions retain whether a block-owned offset is anchored before or after an atomic
    //          inline. DOM::BoundaryPoint has no anchor type, but an adjacent rendered atomic child proves that the
    //          position is inside the paragraph rather than outside its containing block.
    auto* child_after = block->child_at_index(m_deep_equivalent.offset);
    auto* child_before = m_deep_equivalent.offset > 0 ? block->child_at_index(m_deep_equivalent.offset - 1) : nullptr;
    auto is_adjacent_atomic = [&read](DOM::Node const* child) {
        return child && is_rendered_atomic_inline(read, *child);
    };
    return !is_adjacent_atomic(child_before) && !is_adjacent_atomic(child_after);
}

}
