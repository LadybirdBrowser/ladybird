/*
 * Copyright (c) 2026, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/RootVector.h>
#include <LibWeb/CSS/HighlightRegistry.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/Range.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Painting/DocumentPaintState.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

namespace Web::Painting {

DocumentPaintState::DocumentPaintState(Layout::NodeArena& layout_node_arena)
    : m_layout_node_arena(layout_node_arena)
{
    // The render state keeps the scroll state and what paint preparation left for frames, and outlives the layout tree
    // this paint state is for.
    Layout::RustFFI::document_host_viewport_row_was_reset(m_layout_node_arena->host());
}

bool DocumentPaintState::has_visual_context_tree(Layout::BegunRead const& read) const
{
    return Layout::RustFFI::render_state_has_visual_context_tree(m_layout_node_arena->host(), &read);
}

u64 DocumentPaintState::visual_context_tree_structural_epoch(Layout::BegunRead const& read) const
{
    return Layout::RustFFI::render_state_visual_context_tree_structural_epoch(m_layout_node_arena->host(), &read);
}

bool DocumentPaintState::take_visual_context_tree_compositor_update(Layout::BegunRead const& read)
{
    return Layout::RustFFI::render_state_take_visual_context_tree_compositor_update(m_layout_node_arena->host(), &read);
}

void DocumentPaintState::did_update_visual_context_values()
{
    Layout::RustFFI::document_host_note_visual_context_tree_needs_compositor_update(m_layout_node_arena->host());
}

BlockingWheelEventRegionState DocumentPaintState::collect_root_blocking_wheel_event_regions(DOM::Document& document)
{
    GC::Ptr<DOM::EventTarget> roots[] = {
        document.navigable() ? document.navigable()->active_window() : nullptr,
        &document,
        document.document_element(),
        document.body(),
    };
    for (auto target : roots) {
        if (target && target->has_blocking_wheel_event_listener()) {
            return {
                .has_blocking_wheel_event_listeners = true,
                .has_blocking_wheel_event_region_covering_viewport = true,
            };
        }
    }
    return {};
}

void DocumentPaintState::viewport_row_was_reset()
{
    Layout::RustFFI::document_host_viewport_row_was_reset(m_layout_node_arena->host());
    m_boxes_with_auto_content_visibility.clear();
}

void DocumentPaintState::update_visual_viewport_accumulated_visual_context(Layout::BegunRead const& read, DOM::Document& document)
{
    rust_update_visual_viewport_transform(read, document);
}

void DocumentPaintState::begin_compositor_animation_update()
{
    Layout::RustFFI::render_state_begin_compositor_animation_update(m_layout_node_arena->host());
}

void DocumentPaintState::publish_compositor_animations(Layout::BegunRead const& read, PublishPendingCompositorAnimations publish_pending)
{
    auto outcome = Layout::RustFFI::render_state_publish_compositor_animations(m_layout_node_arena->host(), &read, publish_pending == PublishPendingCompositorAnimations::Yes);
    if (!outcome.published)
        return;
    if (outcome.parameters_changed)
        HTML::note_rendering_trace_event("compositor animations updated"sv);
    if (outcome.timing_anchors_changed)
        HTML::note_rendering_trace_event("compositor animation timing anchor updated"sv);
}

void DocumentPaintState::republish_visual_animations(Layout::BegunRead const& read)
{
    if (!Layout::RustFFI::render_state_visual_context_tree_has_visual_animations(m_layout_node_arena->host(), &read))
        return;
    did_update_visual_context_values();
    HTML::note_rendering_trace_event("compositor animations updated"sv);
}

Layout::RustFFI::FfiViewportMapping DocumentPaintState::viewport_mapping(DOM::Document const& document, Optional<MonotonicTime> visual_animation_sample_time, double device_pixels_per_css_pixel) const
{
    Layout::ForcedReadScope read { document };
    Layout::RustFFI::FfiViewportMapping mapping {};
    auto sample_time_ns = visual_animation_sample_time.map([](auto time) { return time.nanoseconds(); });
    Layout::RustFFI::render_state_viewport_mapping(m_layout_node_arena->host(), read, sample_time_ns.has_value(), sample_time_ns.value_or(0), static_cast<float>(device_pixels_per_css_pixel), &mapping);
    return mapping;
}

bool DocumentPaintState::translations_snap_to_device_pixels(DOM::Document const& document, Compositing::RustFFI::NodeSlotId box) const
{
    Layout::ForcedReadScope read { document };
    return Layout::RustFFI::render_state_translations_snap_to_device_pixels(m_layout_node_arena->host(), read, box);
}

void DocumentPaintState::recompute_custom_highlight_states(Layout::BegunRead const& read, DOM::Document& document, CSS::HighlightRegistry& registry)
{
    Vector<Utf16String> highlight_names;
    GC::RootVector<GC::Ref<DOM::AbstractRange>> ranges;
    Vector<u32> range_highlights;
    registry.for_each_highlight_in_stacking_order([&](Utf16String const& name, ReadonlySpan<GC::Ref<DOM::AbstractRange>> highlight_ranges) {
        auto highlight = static_cast<u32>(highlight_names.size());
        for (auto const& range : highlight_ranges) {
            if (!CSS::HighlightRegistry::range_is_paintable(document, *range))
                continue;
            ranges.append(range);
            range_highlights.append(highlight);
        }
        highlight_names.append(name);
    });
    Vector<size_t> raw_highlight_names;
    raw_highlight_names.ensure_capacity(highlight_names.size());
    for (auto const& name : highlight_names)
        raw_highlight_names.unchecked_append(name.raw_identity());
    DOM::RustFFI::rust_paint_custom_highlight_states(&document, m_layout_node_arena->host(), &read, raw_highlight_names.span(), ranges.span(), range_highlights.span());
}

}
