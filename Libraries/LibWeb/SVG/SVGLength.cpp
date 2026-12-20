/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/PropertyName.h>
#include <LibWeb/CSS/StyleComputeFFI.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGLength.h>

namespace Web::SVG {

// NB: SVGLength is implemented in Bindings/Rust/src/svg/svg_length.rs.

using LengthResolutionContextSteps = void (*)(void* steps_context, CSS::ComputedValuesFFI::FfiLengthResolutionContext const*, CSS::StyleValueFFI::FfiElementFacts const*);

extern "C" {
// Called by Bindings/Rust/src/svg/svg_length.rs.
size_t web_svg_animated_length(SVGElement&, size_t name);
void web_svg_length_viewport_size(SVGElement&, double* out_width, double* out_height);
void web_svg_length_with_resolution_context(SVGElement&, bool update_layout, void* steps_context, LengthResolutionContextSteps);
}

size_t web_svg_animated_length(SVGElement& element, size_t name)
{
    if (!element.has_associated_animations())
        return 0;
    auto property = CSS::property_id_from_string(Utf16FlyString::from_raw(name));
    if (!property.has_value())
        return 0;
    element.document().update_style();
    auto style = element.computed_style();
    if (!style || !style->animated_properties())
        return 0;
    auto id = *property;
    if (!CSS::ComputedValuesFFI::rust_animated_overlay_effective_value(style->animated_properties()->overlay(), to_underlying(id), style->is_property_important(id)))
        return 0;
    auto animations = element.associated_animations_in_composite_order();
    Vector<Animations::EffectRef, 2> smil_effects;
    for (auto animation : animations) {
        if (Animations::RustFFI::animations_animation_is_smil(&animation.record())) {
            if (auto effect = animation.effect(); effect.has_value())
                smil_effects.append(effect.release_value());
        }
    }
    if (smil_effects.is_empty())
        return 0;
    if (smil_effects.size() == animations.size())
        return style->animated_properties()->property(id).to_utf16_string(CSS::SerializationMode::Normal).into_raw();

    Layout::ForcedReadScope read { element.document() };
    auto sample = element.document().style_computer().compute_style_for_animation_commit(read, { element, {} }, smil_effects.span());
    auto const* value = CSS::ComputedValuesFFI::rust_animation_working_set_animated_value(sample.ptr(), to_underlying(id));
    if (!value)
        return 0;
    return CSS::wrap_computed_longhand_slot(value)->to_utf16_string(CSS::SerializationMode::Normal).into_raw();
}

void web_svg_length_viewport_size(SVGElement& element, double* out_width, double* out_height)
{
    // NB: Make sure the SVG layout is up to date so the viewport size is up to date.
    Layout::ForcedReadScope read { element.document() };
    element.document().update_layout(DOM::UpdateLayoutReason::SVGLengthValue);

    auto viewport = element.viewport_size_for_percentage_resolution(read);
    *out_width = viewport.width();
    *out_height = viewport.height();
}

// Runs the steps with the length resolution context of the element, unless it has none.
void web_svg_length_with_resolution_context(SVGElement& element, bool update_layout, void* steps_context, LengthResolutionContextSteps steps)
{
    // AD-HOC: Other browsers also do this for disconnected elements
    // FIXME: Length::ResolutionContext::for_element doesn't support elements without a navigable so we bail on that
    //        too which is incorrect
    if (!element.is_connected() || !element.navigable())
        return;

    // NB: Make sure style updates are applied so the LRC is up to date
    element.document().update_style_for_element(element, DOM::Document::StyleUpdateMode::OnlyIfNeeded);

    auto length_resolution_context = CSS::Length::ResolutionContext::for_element(element);

    // NB: Update layout so any container query units are resolved correctly.
    if (update_layout)
        element.document().update_layout(DOM::UpdateLayoutReason::SVGLengthValue);

    auto length = CSS::to_ffi_length_resolution_context(length_resolution_context);
    CSS::ElementFactsForRust element_facts { &length_resolution_context, DOM::AbstractElement { element } };
    auto ffi_element_facts = element_facts.to_ffi();
    steps(steps_context, &length, &ffi_element_facts);
}

}
