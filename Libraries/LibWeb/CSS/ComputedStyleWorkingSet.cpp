/*
 * Copyright (c) 2018-2026, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Font.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>

namespace Web::CSS {

AnimatedProperties::~AnimatedProperties()
{
    ComputedValuesFFI::rust_animated_overlay_free(m_overlay);
}

AnimatedProperties::AnimatedProperties(ComputedValuesFFI::AnimatedOverlay const* overlay)
    : m_overlay(ComputedValuesFFI::rust_animated_overlay_clone(overlay))
{
}

ComputedValuesFFI::FfiAnimatedOverlayEntry const* AnimatedProperties::entry(PropertyID property_id) const
{
    size_t count = 0;
    auto const* entries = ComputedValuesFFI::rust_animated_overlay_entries(m_overlay, &count);
    for (auto const& entry : ReadonlySpan<ComputedValuesFFI::FfiAnimatedOverlayEntry> { entries, count }) {
        if (entry.property == to_underlying(property_id))
            return &entry;
    }
    return nullptr;
}

StyleValue const& AnimatedProperties::property(PropertyID property_id) const
{
    VERIFY(property_id >= first_longhand_property_id && property_id <= last_longhand_property_id);
    auto const* animated_entry = entry(property_id);
    VERIFY(animated_entry);

    if (auto wrapper = m_wrapper_cache.get(property_id); wrapper.has_value())
        return *wrapper.value();
    auto wrapper = wrap_computed_longhand_slot(animated_entry->value);
    m_wrapper_cache.set(property_id, wrapper);
    return *wrapper;
}

NonnullRefPtr<StyleValue const> wrap_computed_longhand_slot(void const* value_data)
{
    return StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_retain(static_cast<StyleValueFFI::StyleValueData const*>(value_data)));
}

CSSPixels normal_line_height(Gfx::FFI::FfiFontPixelMetrics const& font_metrics)
{
    return CSSPixels { static_cast<i64>(round_to<i32>(font_metrics.ascent)) + round_to<i32>(font_metrics.descent) + round_to<i32>(font_metrics.line_gap) };
}

}
