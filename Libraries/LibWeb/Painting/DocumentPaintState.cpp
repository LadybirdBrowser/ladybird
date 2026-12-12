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
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Painting/DocumentPaintState.h>

namespace Web::Painting {

bool has_root_blocking_wheel_event_listener(DOM::Document& document)
{
    GC::Ptr<DOM::EventTarget> roots[] = {
        document.navigable() ? document.navigable()->active_window() : nullptr,
        &document,
        document.document_element(),
        document.body(),
    };
    for (auto target : roots) {
        if (target && target->has_blocking_wheel_event_listener())
            return true;
    }
    return false;
}

void recompute_custom_highlight_states(Layout::BegunRead const& read, DOM::Document& document, CSS::HighlightRegistry& registry)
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
    DOM::RustFFI::rust_paint_custom_highlight_states(&document, document.layout_node_arena().host(), &read, raw_highlight_names.span(), ranges.span(), range_highlights.span());
}

}
