/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/Layout/LayoutRustFFI.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/Painting/ChromeMetrics.h>
#include <LibWeb/Painting/ChromeWidget.h>
#include <LibWeb/Painting/HitTestQuery.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWeb/Painting/ResizeHandle.h>

namespace Web::Painting {

Layout::RustFFI::FfiHitTestQuery HitTestQuery::ffi_query() const
{
    auto const* document = m_arena->document();
    auto const* root_element = document ? document->document_element() : nullptr;
    return {
        .device_pixels_per_css_pixel = m_device_pixels_per_css_pixel,
        .chrome_metrics = m_chrome_metrics,
        .has_visual_animation_sample_time = m_visual_animation_sample_time_nanoseconds.has_value(),
        .visual_animation_sample_time_ns = m_visual_animation_sample_time_nanoseconds.value_or(0),
        .root_element = root_element ? root_element->style_node_id().value() : 0,
    };
}

HitTestResult HitTestQuery::hit_test_result_for(Layout::RustFFI::FfiPointHit const& hit) const
{
    auto chrome_widget_kind = static_cast<ChromeWidgetKind>(hit.chrome_widget_kind);
    RefPtr<ChromeWidget> chrome_widget;
    if (chrome_widget_kind == ChromeWidgetKind::ResizeHandle)
        chrome_widget = m_chrome_widget_registry->get_or_create_resize_handle(*m_arena, hit.paintable);

    auto const& resolved = hit.resolved;
    auto result = HitTestResult {
        .node = node_identity_of(hit.node),
        .hit_node = hit.hit_node,
        .arena = *m_arena,
        .chrome_widget = move(chrome_widget),
        .is_scrollbar = first_is_one_of(chrome_widget_kind, ChromeWidgetKind::HorizontalScrollbar, ChromeWidgetKind::VerticalScrollbar),
        .is_text_fragment = resolved.is_text_fragment,
    };
    if (resolved.has_index_in_node)
        result.index_in_node = resolved.index_in_node;
    return result;
}

Optional<CaretPosition> HitTestQuery::caret_position_from_point(Layout::BegunRead const& read, CSSPixelPoint point, GC::Ptr<DOM::Node const> constraint_scope) const
{
    auto const* scope_layout_node = constraint_scope ? constraint_scope->unsafe_layout_node(read) : nullptr;
    auto scope = scope_layout_node ? Layout::Node::slot_id(scope_layout_node) : Compositing::RustFFI::NodeSlotId { Compositing::RustFFI::INVALID_NODE_SLOT_INDEX };
    auto const* document = m_arena->document();
    if (!document)
        return {};
    Layout::RustFFI::FfiHitCaretPosition caret {};
    Layout::RustFFI::layout_hit_test_caret_position_from_point(document, document->style_computer().element_style_nodes(), m_arena->host(), &read, ffi_query(), point, scope, &caret);
    if (!caret.has_position)
        return {};
    auto boundary_of = [](Layout::RustFFI::FfiBoundaryIdentity boundary) {
        return BoundaryIdentity { node_identity_of(boundary.node), boundary.offset };
    };
    CaretPosition position {
        .paintable = caret.paintable,
        .arena = *m_arena,
        .boundary = boundary_of(caret.boundary),
        .affinity = caret.affinity_is_upstream ? TextAffinity::Upstream : TextAffinity::Downstream,
    };
    if (caret.has_secondary_boundary)
        position.secondary_boundary = boundary_of(caret.secondary_boundary);
    if (caret.has_debug_rect)
        position.debug_rect = caret.debug_rect;
    return position;
}

Optional<HitTestResult> HitTestQuery::hit_test(Layout::BegunRead const& read, CSSPixelPoint point) const
{
    Layout::RustFFI::FfiPointHit hit;
    if (!Layout::RustFFI::layout_hit_test_topmost_hit(m_arena->host(), &read, ffi_query(), point, &hit))
        return {};
    return hit_test_result_for(hit);
}

TraversalDecision HitTestQuery::hit_test_all(Layout::BegunRead const& read, CSSPixelPoint point, Function<TraversalDecision(HitTestResult)> const& callback) const
{
    Layout::RustFFI::FfiPointHit topmost_hit;
    if (!Layout::RustFFI::layout_hit_test_topmost_hit(m_arena->host(), &read, ffi_query(), point, &topmost_hit))
        return TraversalDecision::Continue;
    if (callback(hit_test_result_for(topmost_hit)) == TraversalDecision::Break)
        return TraversalDecision::Break;

    Vector<Layout::RustFFI::FfiPointHit> hits;
    Layout::RustFFI::layout_hit_test_all_hits(m_arena->host(), &read, ffi_query(), point, &hits, [](void* sink, Layout::RustFFI::FfiPointHit const* hit) {
        static_cast<Vector<Layout::RustFFI::FfiPointHit>*>(sink)->append(*hit);
    });
    for (size_t index_below_topmost_hit = 1; index_below_topmost_hit < hits.size(); ++index_below_topmost_hit) {
        auto& hit = hits[index_below_topmost_hit];
        // NB: Only a hit the callback gets to looks up the area of an image map it names.
        if (hit.image_map_area_is_unresolved) {
            if (auto area = Layout::RustFFI::layout_hit_image_map_area(m_arena->host(), &read, hit.paintable, hit.local))
                hit.node = { .style_node = area, .is_document = false };
        }
        if (callback(hit_test_result_for(hit)) == TraversalDecision::Break)
            return TraversalDecision::Break;
    }

    return TraversalDecision::Continue;
}

}
