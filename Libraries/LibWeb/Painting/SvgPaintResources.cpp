/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/Layout/Box.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/SvgPaintResources.h>
#include <LibWeb/SVG/SVGFilterElement.h>
#include <LibWeb/SVG/SVGGradientElement.h>
#include <LibWeb/SVG/SVGGraphicsElement.h>
#include <LibWeb/SVG/SVGPatternElement.h>

namespace Web::Painting {

bool svg_filter_fits_primitive_budget(SVG::SVGFilterElement const& filter_element, size_t& primitives_used)
{
    // INTEROP: Other engines treat a filter with more than a few hundred primitives as an error, which also keeps a
    //          chain of thousands of primitives from overflowing the stack of the painter that applies them one by one,
    //          and from taking seconds to apply.
    static constexpr size_t max_primitives = 256;
    for (auto const* child = filter_element.first_child(); child; child = child->next_sibling()) {
        if (is<DOM::Element>(*child) && ++primitives_used > max_primitives)
            return false;
    }
    return true;
}

using Layout::RustFFI::FfiSvgPaintResourceResolution;

// FIXME: A style update that stops at MAX_STYLE_UPDATE_PASSES can leave a resource in a hidden subtree without the style
//        it restores to it, so such a resource waits for a later frame.
static bool has_style(DOM::Element const& element)
{
    return static_cast<bool>(element.computed_style());
}

FfiSvgPaintResourceResolution push_svg_filter_reference(Layout::BegunRead const& read, DOM::Document& document, Compositing::RustFFI::NodeSlotId slot, void const* url_value, void* sink)
{
    // A frame whose layout flew beside the event loop is painted as its style and layout saw the DOM, while the URLs
    // resolve in the DOM as it is now. So once script has changed an SVG paint resource since, the frame keeps the
    // resources resolved for it before.
    if (!document.svg_paint_resources_are_as_painted_frame_saw_them())
        return FfiSvgPaintResourceResolution::NotYet;
    auto const& layout_node = as<Layout::NodeWithStyle>(*document.layout_node_arena().node_if_live(read, slot));
    auto filter_element = resolve_svg_filter_reference({ .pointer = url_value }, layout_node);
    size_t primitives_used = 0;
    if (!filter_element || !svg_filter_fits_primitive_budget(*filter_element, primitives_used))
        return FfiSvgPaintResourceResolution::NotFound;
    for (auto const* primitive = filter_element->first_child_of_type<SVG::SVGElement>(); primitive; primitive = primitive->next_sibling_of_type<SVG::SVGElement>()) {
        if (!has_style(*primitive))
            return FfiSvgPaintResourceResolution::NotYet;
    }

    auto dest_size = Gfx::enclosing_int_rect(absolute_rect(layout_node).to_type<float>()).size();
    Layout::RustFFI::rust_svg_filter_push_primitives(filter_element.ptr(), sink, dest_size.width(), dest_size.height());
    return FfiSvgPaintResourceResolution::Resolved;
}

FfiSvgPaintResourceResolution push_svg_paint_server_description(Layout::BegunRead const& read, DOM::Document& document, Compositing::RustFFI::NodeSlotId slot, bool is_stroke, void* sink)
{
    if (!document.svg_paint_resources_are_as_painted_frame_saw_them())
        return FfiSvgPaintResourceResolution::NotYet;
    auto const& layout_node = as<Layout::NodeWithStyle>(*document.layout_node_arena().node_if_live(read, slot));
    auto const* graphics_element = as_if<SVG::SVGGraphicsElement>(layout_node.dom_node());
    if (!graphics_element)
        return FfiSvgPaintResourceResolution::NotFound;
    auto url = is_stroke ? layout_node.stroke_url() : layout_node.fill_url();
    if (!url.has_value())
        return FfiSvgPaintResourceResolution::NotFound;
    auto paint_server_element = graphics_element->resolve_url_to_element(*url);
    if (auto const* gradient = as_if<SVG::SVGGradientElement>(paint_server_element.ptr())) {
        if (!has_style(*gradient))
            return FfiSvgPaintResourceResolution::NotYet;
        Layout::RustFFI::rust_svg_gradient_push_paint_server(gradient, sink);
        return FfiSvgPaintResourceResolution::Resolved;
    }
    if (auto const* pattern = as_if<SVG::SVGPatternElement>(paint_server_element.ptr())) {
        if (!has_style(*pattern))
            return FfiSvgPaintResourceResolution::NotYet;
        auto const* content_element = Layout::RustFFI::rust_svg_pattern_content_element(pattern);
        if (!content_element)
            return FfiSvgPaintResourceResolution::Resolved;
        Layout::Box const* pattern_box = nullptr;
        layout_node.for_each_child_of_type<Layout::Box>([&](auto const& candidate) {
            if (candidate.is_svg_pattern_box() && candidate.dom_node() == content_element) {
                pattern_box = &candidate;
                return IterationDecision::Break;
            }
            return IterationDecision::Continue;
        });
        if (pattern_box)
            Layout::RustFFI::rust_svg_pattern_push_paint_server(pattern, sink, Layout::Node::slot_id(pattern_box));
        return FfiSvgPaintResourceResolution::Resolved;
    }
    return FfiSvgPaintResourceResolution::NotFound;
}

}
