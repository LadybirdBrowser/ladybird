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

Optional<CSSPixelSize> NodeArena::size_of_content() const
{
    if (!m_document)
        return {};
    auto const* document_element = m_document->document_element();
    if (!document_element)
        return {};
    ForcedReadScope read { *m_document };
    CSSPixelSize size;
    if (!RustFFI::render_state_size_of_content(host(), read, document_element->style_node_id().value(), &size))
        return {};
    return size;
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
        // Rust writes the flags on ordinary nodes. The document has no style node ID,
        // and an embed element may need to run its rendering change steps here.
        GC::Ptr<DOM::Node> node = &document;
        if (style_node != 0)
            node = document.style_computer().node_for_style_node(CSS::StyleNodeID { style_node });
        if (node) {
            bool has_layout_box = bits & RustFFI::BOX_PRESENCE_HAS_LAYOUT_BOX;
            bool changed = node->has_layout_box() != has_layout_box;
            node->set_box_presence({}, has_layout_box, bits & RustFFI::BOX_PRESENCE_HAS_COMMITTED_BOX);
            if (changed && is<HTML::HTMLEmbedElement>(*node))
                DOM::RustFFI::rust_html_embed_element_rendering_changed(node.ptr());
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
