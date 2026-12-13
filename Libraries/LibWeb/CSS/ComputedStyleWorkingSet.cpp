/*
 * Copyright (c) 2018-2026, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/NeverDestroyed.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/StyleEngineRustFFI.h>

namespace Web::CSS {

static Atomic<u64> s_next_animated_properties_identity { 1 };

AnimatedProperties::~AnimatedProperties()
{
    ComputedValuesFFI::rust_animated_overlay_free(m_overlay);
}

static_assert(to_underlying(PseudoElement::KnownPseudoElementCount) <= sizeof(u64) * 8);

ComputedStyleWorkingSet::ComputedStyleWorkingSet(StyleRecordRef record)
    : m_record(move(record))
    , m_metadata(ComputedValuesFFI::rust_style_record_metadata(m_record.get()))
{
}

ComputedStyleWorkingSet::~ComputedStyleWorkingSet() = default;

NonnullRefPtr<ComputedStyleWorkingSet> ComputedStyleWorkingSet::create_over_record(StyleRecordRef record)
{
    VERIFY(record.get());
    return adopt_ref(*new ComputedStyleWorkingSet(move(record)));
}

NonnullRefPtr<ComputedStyleWorkingSet> ComputedStyleWorkingSet::create_with_base_values_from(ComputedValues const& style)
{
    auto const& base = style.base_values();
    // The base style's record holds every longhand's value, so an unevaluated longhand reads it in place.
    auto working_set = create_over_record(base.record());
    working_set->set_display_before_box_type_transformation(base.display_before_box_type_transformation());
    if (base.depends_on_viewport_metrics())
        working_set->set_depends_on_viewport_metrics();
    if (base.font_metrics_depend_on_viewport_metrics())
        working_set->set_font_metrics_depend_on_viewport_metrics();
    if (base.in_display_none_subtree())
        working_set->metadata().in_display_none_subtree = true;
    return working_set;
}

NonnullRefPtr<ComputedStyleWorkingSet> ComputedStyleWorkingSet::create_for_animation_update(StyleEngineFFI::Record const* record, ComputedValuesFFI::AnimatedOverlay const* overlay)
{
    auto working_set = create_over_record(StyleRecordRef { record });
    if (overlay) {
        working_set->m_had_animated_post_compute_adjustment_property = ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::Display))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::Appearance))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::Position))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::Float))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::LineHeight))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::OverflowX))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::OverflowY))
            || ComputedValuesFFI::rust_animated_overlay_contains(overlay, to_underlying(PropertyID::TextAlign));
        auto animated_properties = adopt_ref(*new AnimatedProperties(overlay, AnimatedProperties::InheritedOnly {}));
        working_set->m_animated_properties = move(animated_properties);
    }
    return working_set;
}

AnimatedProperties::AnimatedProperties()
    : m_identity(s_next_animated_properties_identity.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
    , m_overlay(ComputedValuesFFI::rust_animated_overlay_create())
{
}

AnimatedProperties::AnimatedProperties(AnimatedProperties const& other)
    : m_identity(s_next_animated_properties_identity.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
    , m_overlay(ComputedValuesFFI::rust_animated_overlay_clone(other.m_overlay))
    , m_wrapper_cache(other.m_wrapper_cache)
{
}

AnimatedProperties::AnimatedProperties(ComputedValuesFFI::AnimatedOverlay const* overlay)
    : m_identity(s_next_animated_properties_identity.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
    , m_overlay(ComputedValuesFFI::rust_animated_overlay_clone(overlay))
{
}

AnimatedProperties::AnimatedProperties(ComputedValuesFFI::AnimatedOverlay const* overlay, InheritedOnly)
    : m_identity(s_next_animated_properties_identity.fetch_add(1, AK::MemoryOrder::memory_order_relaxed))
    , m_overlay(ComputedValuesFFI::rust_animated_overlay_clone_inherited(overlay))
{
}

AnimatedProperties const& ComputedStyleWorkingSet::animated_properties() const
{
    static NeverDestroyed<AnimatedProperties> empty_animated_properties;
    if (!m_animated_properties)
        return *empty_animated_properties;
    return *m_animated_properties;
}

AnimatedProperties& ComputedStyleWorkingSet::mutable_animated_properties()
{
    if (!m_animated_properties)
        m_animated_properties = adopt_ref(*new AnimatedProperties);
    if (m_animated_properties->ref_count() > 1)
        m_animated_properties = adopt_ref(*new AnimatedProperties(*m_animated_properties));
    return *m_animated_properties;
}

ReadonlySpan<ComputedValuesFFI::FfiAnimatedOverlayEntry> AnimatedProperties::entries() const
{
    size_t count = 0;
    auto const* entries = ComputedValuesFFI::rust_animated_overlay_entries(m_overlay, &count);
    return { entries, count };
}

ComputedValuesFFI::FfiAnimatedOverlayEntry const* AnimatedProperties::entry(PropertyID property_id) const
{
    for (auto const& entry : entries()) {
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

RefPtr<AnimatedProperties const> ComputedStyleWorkingSet::animated_properties_snapshot() const
{
    return m_animated_properties;
}

ComputedValuesFFI::AnimatedOverlay const* ComputedStyleWorkingSet::animated_overlay() const
{
    return m_animated_properties ? m_animated_properties->overlay() : nullptr;
}

bool ComputedStyleWorkingSet::has_animated_property(PropertyID property_id) const
{
    return animated_properties().has_property(property_id);
}

void ComputedStyleWorkingSet::set_depends_on_viewport_metrics()
{
    metadata().dependency_flags |= to_underlying(StyleRecordDependencyFlag::DependsOnViewportMetrics);
}

void ComputedStyleWorkingSet::set_font_metrics_depend_on_viewport_metrics()
{
    metadata().dependency_flags |= to_underlying(StyleRecordDependencyFlag::FontMetricsDependOnViewportMetrics);
}

Display ComputedStyleWorkingSet::display_before_box_type_transformation() const
{
    return bit_cast<Display>(metadata().display_before_box_type_transformation);
}

void ComputedStyleWorkingSet::set_display_before_box_type_transformation(Display value)
{
    metadata().display_before_box_type_transformation = bit_cast<u32>(value);
}

ComputedValuesFFI::AnimatedOverlay* ComputedStyleWorkingSet::prepare_animated_overlay_for_rust_mutation(Badge<StyleComputer>)
{
    auto& animated_properties = mutable_animated_properties();
    animated_properties.clear_wrapper_cache();
    return const_cast<ComputedValuesFFI::AnimatedOverlay*>(animated_properties.overlay());
}

ComputedValuesFFI::AnimatedOverlay* ComputedStyleWorkingSet::prepare_animated_overlay_for_rust_finalization(Badge<StyleComputer>)
{
    auto& animated_properties = mutable_animated_properties();
    animated_properties.clear_wrapper_cache();
    return const_cast<ComputedValuesFFI::AnimatedOverlay*>(animated_properties.overlay());
}

ComputedValuesFFI::AnimatedOverlay const* ComputedStyleWorkingSet::animated_overlay(Badge<StyleComputer>) const
{
    return m_animated_properties ? m_animated_properties->overlay() : nullptr;
}

void ComputedStyleWorkingSet::finish_animated_overlay_rust_mutation(Badge<StyleComputer>)
{
    if (m_animated_properties && m_animated_properties->is_empty())
        m_animated_properties = nullptr;
}

bool ComputedStyleWorkingSet::requires_animated_post_compute_adjustments() const
{
    return m_had_animated_post_compute_adjustment_property
        || has_animated_property(PropertyID::Appearance)
        || has_animated_property(PropertyID::Display)
        || has_animated_property(PropertyID::Position)
        || has_animated_property(PropertyID::Float)
        || has_animated_property(PropertyID::LineHeight)
        || has_animated_property(PropertyID::OverflowX)
        || has_animated_property(PropertyID::OverflowY)
        || has_animated_property(PropertyID::TextAlign);
}

void ComputedStyleWorkingSet::set_animated_custom_property(Badge<StyleComputer>, Utf16FlyString name, NonnullRefPtr<StyleValue const> value)
{
    m_animated_custom_properties.set(move(name), move(value));
}

void ComputedStyleWorkingSet::install_animated_overlay(Badge<StyleComputer>, ComputedValuesFFI::AnimatedOverlay const* overlay)
{
    m_animated_properties = adopt_ref(*new AnimatedProperties(overlay));
}

void ComputedStyleWorkingSet::clear_animated_properties(Badge<StyleComputer>)
{
    m_animated_custom_properties.clear();
    m_animated_custom_properties_trigger_restyle = true;
    if (!m_animated_properties)
        return;

    // NB: Ending this element's effects must preserve animated values inherited from its parent.
    m_animated_properties = adopt_ref(*new AnimatedProperties(m_animated_properties->overlay(), AnimatedProperties::InheritedOnly {}));
    if (m_animated_properties->is_empty())
        m_animated_properties = nullptr;
}

NonnullRefPtr<StyleValue const> wrap_computed_longhand_slot(void const* value_data)
{
    return StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_retain(static_cast<StyleValueFFI::StyleValueData const*>(value_data)));
}

StyleValue const& ComputedStyleWorkingSet::property(PropertyID property_id, WithAnimationsApplied return_animated_value) const
{
    VERIFY(property_id >= first_longhand_property_id && property_id <= last_longhand_property_id);

    auto& cache = m_minted_wrappers;
    // Without an animated overlay, a cached wrapper is always the effective value: the record
    // the values are read from never changes.
    if (!m_animated_properties) {
        if (auto it = cache.find(property_id); it != cache.end())
            return *it->value;
    }
    auto effective = ComputedValuesFFI::rust_style_record_effective_value(
        m_record.get(),
        m_animated_properties ? m_animated_properties->overlay() : nullptr,
        to_underlying(property_id),
        return_animated_value == WithAnimationsApplied::Yes);
    // The animated wrapper keeps its identity on AnimatedProperties and is never cached here.
    if (effective.source == ComputedValuesFFI::EFFECTIVE_LONGHAND_SOURCE_OVERLAY)
        return animated_properties().property(property_id);
    VERIFY(effective.value);
    if (auto it = cache.find(property_id); it != cache.end() && it->value->rust_style_value_data() == effective.value)
        return *it->value;
    // Mints the wrapper on demand, before any group fallback consumes the value.
    auto initial_value = property_initial_value(property_id);
    if (initial_value->rust_style_value_data() == effective.value) {
        cache.set(property_id, initial_value);
        return *initial_value;
    }
    auto wrapper = wrap_computed_longhand_slot(effective.value);
    cache.set(property_id, wrapper);
    return *wrapper;
}

StyleValueFFI::StyleValueData const* ComputedStyleWorkingSet::effective_property_data(PropertyID property_id, WithAnimationsApplied return_animated_value) const
{
    VERIFY(property_id >= first_longhand_property_id && property_id <= last_longhand_property_id);
    auto effective = ComputedValuesFFI::rust_style_record_effective_value(
        m_record.get(),
        m_animated_properties ? m_animated_properties->overlay() : nullptr,
        to_underlying(property_id),
        return_animated_value == WithAnimationsApplied::Yes);
    VERIFY(effective.value);
    return static_cast<StyleValueFFI::StyleValueData const*>(effective.value);
}

// https://drafts.csswg.org/css-color-adjust-1/#determine-the-used-color-scheme
PreferredColorScheme ComputedStyleWorkingSet::color_scheme(PreferredColorScheme preferred_scheme, Optional<Vector<Utf16FlyString> const&> document_supported_schemes) const
{
    if (!has_animated_property(PropertyID::ColorScheme) && has_effective_color_scheme())
        return static_cast<PreferredColorScheme>(metadata().effective_color_scheme);

    Vector<u8> document_supported_scheme_codes;
    if (document_supported_schemes.has_value()) {
        document_supported_scheme_codes.ensure_capacity(document_supported_schemes->size());
        for (auto const& scheme : *document_supported_schemes)
            document_supported_scheme_codes.unchecked_append(to_underlying(preferred_color_scheme_from_string(scheme)));
    }
    ComputedValuesFFI::FfiEffectiveColorSchemeInput input {
        .preferred_color_scheme = static_cast<u8>(to_underlying(preferred_scheme)),
        .has_document_supported_schemes = document_supported_schemes.has_value(),
        .document_supported_scheme_codes = document_supported_scheme_codes.data(),
        .document_supported_scheme_count = document_supported_scheme_codes.size(),
    };
    return static_cast<PreferredColorScheme>(ComputedValuesFFI::rust_resolve_effective_color_scheme(effective_property_data(PropertyID::ColorScheme), &input));
}

CSSPixels normal_line_height(Gfx::FontPixelMetrics const& font_metrics)
{
    return CSSPixels { static_cast<i64>(round_to<i32>(font_metrics.ascent)) + round_to<i32>(font_metrics.descent) + round_to<i32>(font_metrics.line_gap) };
}

}
