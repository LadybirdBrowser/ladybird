/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <LibWeb/CSS/Invalidation/AttributeInvalidator.h>
#include <LibWeb/CSS/Selector.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/AttributeNames.h>

namespace Web::CSS::Invalidation {

void invalidate_style_after_attribute_change(
    DOM::Element& element,
    Utf16FlyString const& attribute_name,
    Optional<Utf16String> const& old_value,
    Optional<Utf16String> const& new_value)
{
    if (element.style_node_id() == 0)
        return;

    // An attribute that sources declarations changes what wins on this element. That is a
    // declaration input, not a selector one, and StyleEngine reaches the element from it directly.
    if (attribute_name == HTML::AttributeNames::style) {
        record_element_declarations_changed(element, ElementDeclarationKind::InlineStyle, old_value.has_value(), new_value.has_value());
    } else if (element.style_uses_attr_css_function()) {
        // An attr() substitutes the attribute's value, which the engine holds beside the element's
        // other facts: the element's record is driven again there, like any derived recompute. A
        // shadow host's element-backed pseudo-elements read its attributes too, and are driven
        // again with it.
        auto& style_engine = element.document().style_computer().style_engine();
        style_engine.record_derived_element_style_input_change(element.style_node_id(), StyleEngine::RecomputeStyle);
        if (auto shadow_root = element.shadow_root()) {
            shadow_root->for_each_in_subtree_of_type<DOM::Element>([&](DOM::Element& shadow_element) {
                if (shadow_element.associated_shadow_host_pseudo_element().has_value())
                    style_engine.record_derived_element_style_input_change(shadow_element.style_node_id(), StyleEngine::RecomputeStyle);
                return TraversalDecision::Continue;
            });
        }
    }
    if (attribute_name != HTML::AttributeNames::style
        && (element.attribute_is_presentational_hint(attribute_name)
            || (element.supports_dimension_attributes() && attribute_name.is_one_of(HTML::AttributeNames::width, HTML::AttributeNames::height)))) {
        // The width and height attributes of an element that supports them map to hints the way
        // the presentational hint attributes do. The hints are published now, as a declaration
        // input the engine takes as current.
        record_element_declarations_changed(element, ElementDeclarationKind::SvgPresentationAttribute, true, true);
        if (!element.is_svg_element())
            StyleComputer::collect_presentational_hint_properties({ element });
    }

    // The pseudo-classes an attribute implies are separate facts about the element, and each is its
    // own input: `disabled` makes an element `:disabled`, `required` makes it `:required`.
    StyleEngineFFI::style_engine_record_states_implied_by_attribute(&element, attribute_name.raw_identity(), old_value.has_value());
}

}
