/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/PropertyName.h>
#include <LibWeb/CSS/SerializationMode.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/RustStyleValueHandle.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/Layout/Node.h>
#include <LibWeb/Layout/RenderDocument.h>
#include <LibWeb/Painting/BoxViews.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGLength.h>
#include <LibWeb/SVG/SVGUseElement.h>

namespace Web::SVG {

// NB: SVGLength is implemented in Bindings/Rust/src/svg/svg_length.rs.

extern "C" {
// Called by Bindings/Rust/src/svg/svg_length.rs.
size_t web_svg_animated_length(SVGElement&, size_t name);
void web_svg_length_viewport_size(SVGElement&, double* out_width, double* out_height);
bool web_svg_length_update_style(SVGElement&, bool update_layout);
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
    if (!style)
        return 0;
    auto id = *property;
    // NB: The size attributes on use are independent of CSS. Their animation can be active even if an
    //     important declaration wins the cascade or the sampled length is identical to the CSS value.
    bool is_use_size = (id == CSS::PropertyID::Width || id == CSS::PropertyID::Height) && is<SVGUseElement>(element);
    auto const* animated_value = style->animated_properties() ? CSS::ComputedValuesFFI::rust_animated_overlay_effective_value(style->animated_properties()->overlay(), to_underlying(id), false) : nullptr;
    if (!is_use_size && (!animated_value || style->is_property_important(id)))
        return 0;
    auto animations = element.associated_animations_in_composite_order();
    Vector<void const*, 2> smil_effects;
    for (auto animation : animations) {
        if (Animations::RustFFI::animations_animation_is_smil(&animation.record())) {
            if (auto effect = animation.effect(); effect.has_value())
                smil_effects.append(&effect->record());
        }
    }
    if (smil_effects.is_empty())
        return 0;
    if (animated_value && smil_effects.size() == animations.size())
        return CSS::RustStyleValueHandle::retained(animated_value).to_utf16_string(CSS::SerializationMode::Normal).into_raw();

    Layout::ForcedReadScope read { element.document() };
    CSS::AnimationWorkingSet sample { CSS::StyleEngineFFI::rust_css_compute_style_for_animation_commit(&element, read, smil_effects.data(), smil_effects.size()) };
    auto const* value = CSS::ComputedValuesFFI::rust_animation_working_set_animated_value(sample.ptr(), to_underlying(id));
    if (!value)
        return 0;
    return CSS::RustStyleValueHandle::retained(value).to_utf16_string(CSS::SerializationMode::Normal).into_raw();
}

void update_layout_for_viewport_size(SVGElement& element, DOM::UpdateLayoutReason reason)
{
    element.document().update_layout(reason);
    // NB: The viewport may be in contents that an element skips, which are only laid out for a read of what is in them.
    element.document().update_layout_if_needed_for_node(element, reason);
    if (auto const* viewport_element = static_cast<SVGElement const*>(Layout::RustFFI::rust_svg_owner_svg_element(&element)))
        element.document().update_layout_if_needed_for_node(*viewport_element, reason);
}

Gfx::Size<double> viewport_size_for_percentage_resolution(Layout::BegunRead const& read, SVGElement const& element)
{
    auto committed_geometry = [&](SVGElement const& svg_element) -> Optional<Layout::RustFFI::SvgGeometry> {
        // NB: A disconnected element may have stale layout objects from before it was removed.
        auto const* layout_node = svg_element.is_connected() ? svg_element.layout_node(read) : nullptr;
        if (!layout_node)
            return {};
        return Painting::svg_geometry(*layout_node);
    };

    // NB: Layout committed the SVG viewport that a rendered element's own lengths resolve against. An outermost svg
    //     element resolves against its own size, irrespective of its viewBox.
    if (auto geometry = committed_geometry(element); geometry.has_value())
        return geometry->viewport_user_rect.size().to_type<double>();

    // An element without geometry resolves against the SVG viewport that its nearest svg ancestor establishes.
    auto const* viewport_element = static_cast<SVGElement const*>(Layout::RustFFI::rust_svg_owner_svg_element(&element));
    if (!viewport_element)
        return {};
    if (auto geometry = committed_geometry(*viewport_element); geometry.has_value() && geometry->establishes_viewport)
        return geometry->established_viewport_user_rect.size().to_type<double>();
    if (Layout::RustFFI::FfiSvgViewBox view_box; Layout::RustFFI::rust_svg_active_view_box(viewport_element, &view_box) && view_box.width > 0 && view_box.height > 0)
        return { view_box.width, view_box.height };
    return {};
}

void web_svg_length_viewport_size(SVGElement& element, double* out_width, double* out_height)
{
    // NB: Make sure the SVG layout is up to date so the viewport size is up to date.
    Layout::ForcedReadScope read { element.document() };
    update_layout_for_viewport_size(element, DOM::UpdateLayoutReason::SVGLengthValue);

    auto viewport = viewport_size_for_percentage_resolution(read, element);
    *out_width = viewport.width();
    *out_height = viewport.height();
}

// Brings the style of the element up to date for a length to resolve against it, and the layout of its query containers if
// asked. Returns whether there is one for the element.
bool web_svg_length_update_style(SVGElement& element, bool update_layout)
{
    // AD-HOC: Other browsers also do this for disconnected elements
    // FIXME: An element of a document without a navigable holds no style, so we bail on that too which is incorrect
    if (!element.is_connected() || !element.navigable())
        return false;

    element.document().update_style_for_element(element, DOM::Document::StyleUpdateMode::OnlyIfNeeded);

    // NB: Update layout so any container query units are resolved correctly.
    if (update_layout)
        element.document().update_layout(DOM::UpdateLayoutReason::SVGLengthValue);
    return true;
}

}
