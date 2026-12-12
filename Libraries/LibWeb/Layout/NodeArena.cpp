/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/HTML/HTMLEmbedElement.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/NodeArena.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

namespace Web::Layout {

NodeArena::NodeArena(RenderDocument& render_document)
    : m_render_document(render_document)
{
    Painting::register_geometry_host(*this);
}

NodeArena::~NodeArena() = default;

// The right and bottom edges of the margin box of an absolutely positioned box, where no ancestor that clips its
// overflow cuts it off. Only the chain of containing blocks from its own up to the root or the viewport counts, as an
// ancestor that clips its overflow clips no box whose containing block is outside it, and the root's overflow and that
// of the viewport are those of the page itself.
static CSSPixelPoint far_edges_of_positioned_box(NodeWithStyle const& box, Node const& root)
{
    auto border_box = Painting::absolute_border_box_rect(box);
    auto const& margin = Painting::box_model(box).margin;
    auto right = border_box.right() + margin.right;
    auto bottom = border_box.bottom() + margin.bottom;
    auto clipped_right = right;
    auto clipped_bottom = bottom;
    for (auto const* ancestor = box.containing_block(); ancestor; ancestor = ancestor->containing_block()) {
        if (ancestor == &root || ancestor->is_viewport())
            break;
        if (!Painting::has_committed_box(*ancestor))
            continue;
        auto padding_box = Painting::absolute_padding_box_rect(*ancestor);
        if (ancestor->overflow_x() != CSS::Overflow::Visible)
            clipped_right = min(clipped_right, padding_box.right());
        if (ancestor->overflow_y() != CSS::Overflow::Visible)
            clipped_bottom = min(clipped_bottom, padding_box.bottom());
    }
    return { clipped_right, clipped_bottom };
}

Optional<CSSPixelSize> NodeArena::size_of_content() const
{
    if (!m_document)
        return {};
    ForcedReadScope read { *m_document };
    i32 raw_max_content_width = 0;
    if (!RustFFI::render_state_max_content_inline_size(host(), read, &raw_max_content_width))
        return {};
    auto const* document_element = m_document->document_element();
    auto const* root = document_element ? document_element->layout_node(read) : nullptr;
    if (!root || !Painting::has_committed_box(*root))
        return {};

    // NB: The content's height is that of the document element's margin box, and of what overflows it, which is in the
    //     coordinates of the document as well. The viewport is not part of it, so that a page whose content shrinks
    //     asks for less.
    auto border_box = Painting::absolute_border_box_rect(*root);
    auto bottom = border_box.bottom() + Painting::box_model(*root).margin.bottom;
    if (auto overflow = Painting::scrollable_overflow_rect(*root); overflow.has_value())
        bottom = max(bottom, overflow->bottom());

    // NB: The max-content width and the overflow leave out some absolutely positioned boxes, so the content reaches at
    //     least as far as their margin boxes do in the document, as far as they show. The document element's own box
    //     is not part of the width, as that is as wide as the viewport.
    auto width = CSSPixels::from_raw(raw_max_content_width);
    root->for_each_in_inclusive_subtree([&](Node const& node) {
        auto const* box = as_if<NodeWithStyle>(node);
        if (box && box->is_absolutely_positioned() && Painting::has_committed_box(*box)) {
            auto edges = far_edges_of_positioned_box(*box, *root);
            // NB: A fixed box that the viewport contains is placed in the viewport, whose size this is to give, so it
            //     counts by where it would be in a viewport of no size: by its own size, after an inset at the top or
            //     the left that does not depend on the size of the viewport. One held at the bottom or the right only
            //     counts by its own size, and one held at both sides by nothing, as it grows with the viewport. Any
            //     other place would feed the size of the viewport back into the size of the popup, which could then
            //     never shrink, or grow with each resize.
            auto const* containing_block = box->containing_block();
            if (box->is_fixed_position() && containing_block && containing_block->is_viewport()) {
                auto const& inset = box->style_group<CSS::ComputedValues::SurroundValues>().inset;
                auto const& margin = Painting::box_model(*box).margin;
                auto border_box = Painting::absolute_border_box_rect(*box);
                auto const* element = as_if<DOM::Element>(box->dom_node());
                auto style_depends_on_viewport = !element || element->style_depends_on_viewport_metrics();
                auto extent = [&](auto const& start, auto const& end, CSSPixels own_size, CSSPixels far_edge) -> CSSPixels {
                    if (start.is_auto)
                        return end.is_auto ? far_edge : own_size;
                    if (!end.is_auto)
                        return 0;
                    if (style_depends_on_viewport)
                        return own_size;
                    return max(CSSPixels(0), CSS::LengthPercentage::view(start.value).to_px(0)) + own_size;
                };
                edges.set_y(extent(inset.top, inset.bottom, margin.top + border_box.height() + margin.bottom, edges.y()));
                edges.set_x(extent(inset.left, inset.right, margin.left + border_box.width() + margin.right, edges.x()));
            }
            width = max(width, edges.x());
            bottom = max(bottom, edges.y());
        }
        return TraversalDecision::Continue;
    });
    return CSSPixelSize { width, bottom };
}

Node* NodeArena::node_if_live(Layout::BegunRead const& read, Compositing::RustFFI::NodeSlotId slot) const
{
    return static_cast<Node*>(RustFFI::render_state_node_shell_if_live(host(), &read, slot));
}

void NodeArena::visit_edges(GC::Cell::Visitor& visitor) const
{
    visitor.visit(m_document);
}

void NodeArena::start_reporting_box_presence(Badge<DOM::Document>)
{
    RustFFI::render_state_set_box_presence_host(host(), this, [](void* context, u32 style_node, u8 bits) {
        auto& document = *static_cast<NodeArena*>(context)->m_document;
        // The document has no StyleNodeID; it is named by 0.
        GC::Ptr<DOM::Node> node = &document;
        if (style_node != 0)
            node = document.style_computer().node_for_style_node(CSS::StyleNodeID { style_node });
        if (node) {
            bool has_layout_box = bits & RustFFI::BOX_PRESENCE_HAS_LAYOUT_BOX;
            bool changed = node->has_layout_box() != has_layout_box;
            node->set_box_presence({}, has_layout_box, bits & RustFFI::BOX_PRESENCE_HAS_COMMITTED_BOX);
            if (changed && is<HTML::HTMLEmbedElement>(*node))
                as<HTML::HTMLEmbedElement>(*node).rendering_changed();
        }
    });
}

void NodeArena::stop_reporting_box_presence(Badge<DOM::Document>)
{
    RustFFI::render_state_clear_box_presence_host(host());
}

void NodeArena::commit_box_presence(DOM::Node& node)
{
    Layout::ForcedReadScope read { node.document() };
    auto const* layout_node = node.unsafe_layout_node(read);
    node.set_box_presence({}, layout_node, layout_node && Painting::has_committed_box(*layout_node));
}

}
