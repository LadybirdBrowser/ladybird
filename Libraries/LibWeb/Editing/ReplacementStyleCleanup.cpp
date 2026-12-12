/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/SerializationMode.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Layout/RenderDocument.h>

namespace Web::Editing {

static bool computed_property_values_are_equivalent(CSS::PropertyID property_id, CSS::ComputedStyleWorkingSet const& with_inline_style, CSS::ComputedStyleWorkingSet const& without_inline_style)
{
    auto const& value_with_inline_style = with_inline_style.property(property_id);
    auto const& value_without_inline_style = without_inline_style.property(property_id);
    if (value_with_inline_style == value_without_inline_style)
        return true;

    // Computed values can retain different internal representations after reconstruction even when their canonical
    // CSS serialization is identical. Editing style comparison treats those representations as equivalent.
    if (value_with_inline_style.to_string(CSS::SerializationMode::Normal) == value_without_inline_style.to_string(CSS::SerializationMode::Normal))
        return true;

    return false;
}

// NB: A shorthand written with an arbitrary substitution function is a declaration beside the longhands pending it, and
//     only the longhands compute. They stay or go together, as a pending longhand alone would serialize to nothing.
static bool inline_declaration_is_redundant(CSS::StyleProperty const& property, CSS::ComputedStyleWorkingSet const& with_inline_style, CSS::ComputedStyleWorkingSet const& without_inline_style)
{
    auto property_id = property.property_id;
    if (property.value->is_pending_substitution()) {
        auto const* written = &property.value->rust_style_value_data()->pending_substitution;
        while (static_cast<CSS::StyleValueFFI::StyleValueData const*>(written->original_shorthand_value.pointer)->tag == CSS::StyleValueFFI::StyleValueData::Tag::PendingSubstitution)
            written = &static_cast<CSS::StyleValueFFI::StyleValueData const*>(written->original_shorthand_value.pointer)->pending_substitution;
        property_id = static_cast<CSS::PropertyID>(written->original_shorthand);
    }
    if (!CSS::property_is_shorthand(property_id))
        return computed_property_values_are_equivalent(property_id, with_inline_style, without_inline_style);
    return all_of(CSS::expanded_longhands_for_shorthand(property_id), [&](auto longhand_id) {
        return computed_property_values_are_equivalent(longhand_id, with_inline_style, without_inline_style);
    });
}

// INTEROP: Blink and WebKit remove styles supplied by matched rules and the insertion context after inserting the
//          fragment. Comparing the two cascades directly gives us the same property-level decision without making
//          speculative live DOM mutations, which would be observable and would create bogus undo commands.
DOM::RustFFI::InlineStyleRedundancyKind RustEditingHooks::inline_style_without_redundant_declarations(DOM::Node* node, size_t* serialized_style)
{
    using enum DOM::RustFFI::InlineStyleRedundancyKind;
    auto& element = as<DOM::Element>(*node);
    auto inline_style = element.inline_style();
    if (!inline_style)
        return NoneRedundant;

    Layout::ForcedReadScope read { element.document() };
    element.document().update_layout_if_needed_for_node(element, DOM::UpdateLayoutReason::NavigableSelectedText);
    DOM::AbstractElement abstract_element { element };
    auto computed_values = abstract_element.computed_style();
    if (!computed_values)
        return NoneRedundant;

    auto& style_computer = element.document().style_computer();
    auto style_with_inline_declaration = style_computer.reconstruct_computed_properties(*computed_values);
    // What the element would compute to without its inline declaration, which the style engine answers privately
    // without touching the live element. An element it gives no answer for keeps its inline style.
    CSS::InstalledStyle const style { style_computer.style_engine().answer_record_demand(read, element.style_node_id(), CSS::StyleEngine::RecordDemand::ElementReadWithoutInlineStyle).record.host_record };
    if (!style)
        return NoneRedundant;
    auto view = style_computer.computed_style_record_view(style);
    auto style_without_inline_declaration = style_computer.reconstruct_computed_properties(*view);

    Vector<CSS::StyleProperty> retained_properties;
    retained_properties.ensure_capacity(inline_style->properties().size());
    for (auto const& property : inline_style->properties()) {
        if (!inline_declaration_is_redundant(property, *style_with_inline_declaration, *style_without_inline_declaration))
            retained_properties.append(property);
    }

    if (retained_properties.size() == inline_style->properties().size())
        return NoneRedundant;

    auto retained_style = CSS::CSSStyleProperties::create(move(retained_properties), inline_style->custom_properties());
    auto serialized = retained_style->serialized();
    if (serialized.is_empty())
        return AllRedundant;
    *serialized_style = static_cast<size_t>(move(serialized).into_raw());
    return SomeRedundant;
}

}
