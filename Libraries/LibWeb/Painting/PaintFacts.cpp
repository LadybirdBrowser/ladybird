/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/RemoteNavigable.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/PaintFacts.h>

namespace Web::Painting {

static Optional<u64> composited_context_id_for_navigable_container(HTML::NavigableContainer const& navigable_container)
{
    auto content_navigable = HTML::content_navigable(navigable_container);
    if (!content_navigable || content_navigable->has_been_destroyed())
        return {};
    Optional<Web::CompositorContextId> context_id;
    if (auto const* remote_navigable = as_if<HTML::RemoteNavigable>(*content_navigable)) {
        // The content is composited by the process hosting it.
        context_id = remote_navigable->compositor_context_id();
    } else {
        auto const& local_navigable = as<HTML::LocalNavigable>(*content_navigable);
        if (local_navigable.has_compositor_context()) {
            auto const* hosted_document = HTML::content_document_without_origin_check(navigable_container);
            if (!hosted_document || !hosted_document->is_render_blocked())
                context_id = local_navigable.compositor_context().id();
        }
    }
    if (!context_id.has_value())
        return {};
    return context_id->value();
}

bool reconcile_navigable_container_paint_facts(Layout::BegunRead const& read, DOM::Document const& document)
{
    bool has_composited_context = false;
    for (auto navigable_container : HTML::all_navigable_containers()) {
        if (&navigable_container->document() != &document)
            continue;
        auto const* layout_node = navigable_container->layout_node(read);
        if (!layout_node || !is_navigable_container_viewport_paintable(*layout_node))
            continue;
        Layout::RustFFI::FfiNavigableContainerPaintFacts facts {};
        DOM::RustFFI::rust_html_navigable_container_natural_size_of_shown_content_document(navigable_container.ptr(), &facts.natural_size);
        if (auto context_id = composited_context_id_for_navigable_container(*navigable_container); context_id.has_value()) {
            facts.has_composited_context = true;
            facts.composited_context_id = *context_id;
            has_composited_context = true;
        }
        // Where the facts changed, the container's paint cache goes with them.
        Layout::RustFFI::render_state_set_navigable_container_paint_facts(layout_node->document_host(), Layout::Node::slot_id(layout_node), facts);
    }
    return has_composited_context;
}

static void queue_box_image_paint_facts(Layout::Node const& layout_node, DOM::Node const* dom_node)
{
    Layout::RustFFI::render_state_set_row_shown_image_paint_facts(layout_node.document_host(), Layout::Node::slot_id(&layout_node), as_if<DOM::Element>(dom_node));
}

void push_paint_facts_after_style_attach(Layout::NodeWithStyle& layout_node, DOM::Node* dom_node)
{
    // NB: An image with no map has no image map areas to write: a row starts out with no areas, and when an image loses
    //     its map, the document's publication pass clears what its row had.
    if (auto* image_element = as_if<HTML::HTMLImageElement>(dom_node); image_element && image_element->has_attribute(HTML::AttributeNames::usemap))
        DOM::RustFFI::rust_html_publish_associated_image_map_areas(layout_node.document_host(), Layout::Node::slot_id(&layout_node), image_element);
    // NB: A box a layout built beside the removal of its element has no DOM node left to take facts from. It paints from
    //     its style until the removal takes it away.
    // NB: kind_takes_paint_facts_from_element() in Rust/src/layout/node_facts.rs lists the kinds this switch takes
    //     facts for, and the two must stay in sync.
    switch (layout_node.kind()) {
    case Layout::RustFFI::NodeKind::CheckBox:
    case Layout::RustFFI::NodeKind::RadioButton:
        if (dom_node)
            DOM::RustFFI::rust_html_queue_form_control_paint_facts(dom_node);
        break;
    case Layout::RustFFI::NodeKind::CanvasBox:
        if (dom_node)
            DOM::RustFFI::rust_html_canvas_queue_paint_facts(dom_node);
        break;
    case Layout::RustFFI::NodeKind::ImageBox:
    case Layout::RustFFI::NodeKind::SVGImageBox:
        queue_box_image_paint_facts(layout_node, dom_node);
        request_document_repaint(layout_node.document(), InvalidateDisplayList::PaintCommands);
        break;
    case Layout::RustFFI::NodeKind::VideoBox:
        if (!dom_node)
            break;
        DOM::RustFFI::rust_html_video_element_queue_paint_facts(dom_node);
        request_document_repaint(layout_node.document(), InvalidateDisplayList::PaintCommands);
        break;
    default:
        break;
    }
}

}
