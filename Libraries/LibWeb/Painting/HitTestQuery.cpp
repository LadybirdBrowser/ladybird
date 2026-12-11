/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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

Optional<CaretPosition> HitTestQuery::caret_position_from(Layout::RustFFI::FfiCaretAt const& caret_at) const
{
    auto const& resolved = caret_at.caret;
    if (!resolved.has_position)
        return {};
    auto* document = m_arena->document();
    if (!document)
        return {};
    auto dom_node = node_identity_of(resolved.node).resolve(*document);
    if (!dom_node)
        return {};

    Optional<CSSPixelRect> debug_rect;
    if (resolved.has_debug_rect)
        debug_rect = resolved.debug_rect;

    switch (resolved.boundary) {
    case Layout::RustFFI::FfiCaretBoundaryKind::Offset:
        return CaretPosition {
            .paintable = caret_at.paintable,
            .arena = *m_arena,
            .boundary = { DOM::NodeIdentity::of(*dom_node), static_cast<WebIDL::UnsignedLong>(resolved.offset) },
            .affinity = resolved.affinity_is_upstream ? TextAffinity::Upstream : TextAffinity::Downstream,
            .debug_rect = debug_rect,
        };
    case Layout::RustFFI::FfiCaretBoundaryKind::BeforeNode:
    case Layout::RustFFI::FfiCaretBoundaryKind::AfterNode:
    case Layout::RustFFI::FfiCaretBoundaryKind::IndexOfNodeInParent:
        break;
    }

    auto* parent = dom_node->parent();
    if (!parent)
        return {};
    auto parent_identity = DOM::NodeIdentity::of(*parent);
    if (resolved.boundary == Layout::RustFFI::FfiCaretBoundaryKind::IndexOfNodeInParent) {
        return CaretPosition {
            .paintable = caret_at.paintable,
            .arena = *m_arena,
            .boundary = { parent_identity, static_cast<WebIDL::UnsignedLong>(dom_node->index()) },
            .debug_rect = debug_rect,
        };
    }
    auto before_boundary = BoundaryIdentity { parent_identity, static_cast<WebIDL::UnsignedLong>(dom_node->index()) };
    auto after_boundary = BoundaryIdentity { parent_identity, static_cast<WebIDL::UnsignedLong>(dom_node->index() + 1) };
    auto is_before = resolved.boundary == Layout::RustFFI::FfiCaretBoundaryKind::BeforeNode;
    return CaretPosition {
        .paintable = caret_at.paintable,
        .arena = *m_arena,
        .boundary = is_before ? before_boundary : after_boundary,
        .secondary_boundary = is_before ? after_boundary : before_boundary,
        .debug_rect = debug_rect,
    };
}

Optional<CaretPosition> HitTestQuery::caret_position_from_point(Layout::BegunRead const& read, CSSPixelPoint point, GC::Ptr<DOM::Node const> constraint_scope) const
{
    auto const* scope_layout_node = constraint_scope ? constraint_scope->unsafe_layout_node(read) : nullptr;
    auto scope = scope_layout_node ? Layout::Node::slot_id(scope_layout_node) : Compositing::RustFFI::NodeSlotId { Compositing::RustFFI::INVALID_NODE_SLOT_INDEX };
    Layout::RustFFI::FfiCaretAt caret_at;
    Layout::RustFFI::layout_hit_test_caret_position_from_point(m_arena->host(), &read, ffi_query(), point, scope, &caret_at);
    return caret_position_from(caret_at);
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
