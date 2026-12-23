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
#include <LibWeb/Painting/HitTestQuery.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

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
    auto const& resolved = hit.resolved;
    auto result = HitTestResult {
        .node = node_identity_of(hit.node),
        .hit_node = hit.hit_node,
        .arena = *m_arena,
        .resize_handle = hit.chrome_widget_kind == Layout::RustFFI::CHROME_WIDGET_RESIZE_HANDLE ? hit.paintable : Optional<Compositing::RustFFI::NodeSlotId> {},
        .is_scrollbar = first_is_one_of(hit.chrome_widget_kind, Layout::RustFFI::CHROME_WIDGET_HORIZONTAL_SCROLLBAR, Layout::RustFFI::CHROME_WIDGET_VERTICAL_SCROLLBAR),
        .is_text_fragment = resolved.is_text_fragment,
    };
    if (resolved.has_index_in_node)
        result.index_in_node = resolved.index_in_node;
    return result;
}

Optional<HitTestResult> HitTestQuery::hit_test(Layout::BegunRead const& read, CSSPixelPoint point) const
{
    Layout::RustFFI::FfiPointHit hit;
    if (!Layout::RustFFI::layout_hit_test_topmost_hit(m_arena->host(), &read, ffi_query(), point, &hit))
        return {};
    return hit_test_result_for(hit);
}

}
