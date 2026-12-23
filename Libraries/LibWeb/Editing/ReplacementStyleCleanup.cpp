/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleProperties.h>
#include <LibWeb/CSS/ComputedStyleWorkingSet.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/SerializationMode.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleValues/StyleValue.h>
#include <LibWeb/DOM/AbstractElement.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/Editing/EditingHistory.h>
#include <LibWeb/Layout/RenderDocument.h>

namespace Web::Editing {

// The value of a longhand in a computed style, as its base record holds it, or as its animated overlay holds it where
// that overrides the record.
static NonnullRefPtr<CSS::StyleValue const> effective_value(CSS::ComputedValues const& style, CSS::PropertyID property_id)
{
    auto const* animated_properties = style.animated_properties();
    auto effective = CSS::ComputedValuesFFI::rust_style_record_effective_value(style.base_values().record().get(), animated_properties ? animated_properties->overlay() : nullptr, to_underlying(property_id), true);
    VERIFY(effective.value);
    return CSS::wrap_computed_longhand_slot(effective.value);
}

static bool computed_property_values_are_equivalent(CSS::PropertyID property_id, CSS::ComputedValues const& with_inline_style, CSS::ComputedValues const& without_inline_style)
{
    auto value_with_inline_style = effective_value(with_inline_style, property_id);
    auto value_without_inline_style = effective_value(without_inline_style, property_id);
    if (*value_with_inline_style == *value_without_inline_style)
        return true;

    // Computed values can retain different internal representations after reconstruction even when their canonical
    // CSS serialization is identical. Editing style comparison treats those representations as equivalent.
    if (value_with_inline_style->to_string(CSS::SerializationMode::Normal) == value_without_inline_style->to_string(CSS::SerializationMode::Normal))
        return true;

    return false;
}

// NB: A shorthand written with an arbitrary substitution function is a declaration beside the longhands pending it, and
//     only the longhands compute. They stay or go together, as a pending longhand alone would serialize to nothing.
static bool inline_declaration_is_redundant(CSS::StyleProperty const& property, CSS::ComputedValues const& with_inline_style, CSS::ComputedValues const& without_inline_style)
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
    auto const* inline_declarations = element.inline_style_declarations();
    if (!inline_declarations)
        return NoneRedundant;
    auto const inline_style = CSS::RustDeclarationBlock { CSS::Parser::ValueParserFFI::rust_declaration_block_retain(inline_declarations) };

    Layout::ForcedReadScope read { element.document() };
    element.document().update_layout_if_needed_for_node(element, DOM::UpdateLayoutReason::NavigableSelectedText);
    DOM::AbstractElement abstract_element { element };
    auto computed_values = abstract_element.computed_style();
    if (!computed_values)
        return NoneRedundant;

    auto& style_computer = element.document().style_computer();
    // What the element would compute to without its inline declaration, which the style engine answers privately
    // without touching the live element. An element it gives no answer for keeps its inline style.
    CSS::InstalledStyle const style { style_computer.style_engine().answer_record_demand(read, element.style_node_id(), CSS::StyleEngine::RecordDemand::ElementReadWithoutInlineStyle).record.host_record };
    if (!style)
        return NoneRedundant;
    auto view = style_computer.computed_style_record_view(style);

    Vector<CSS::StyleProperty> retained_properties;
    retained_properties.ensure_capacity(inline_style.properties().size());
    for (auto const& property : inline_style.properties()) {
        if (!inline_declaration_is_redundant(property, *computed_values, *view))
            retained_properties.append(property);
    }

    if (retained_properties.size() == inline_style.properties().size())
        return NoneRedundant;

    auto serialized = CSS::RustDeclarationBlock { move(retained_properties), inline_style.custom_properties() }.serialized();
    if (serialized.is_empty())
        return AllRedundant;
    *serialized_style = static_cast<size_t>(move(serialized).into_raw());
    return SomeRedundant;
}

}
