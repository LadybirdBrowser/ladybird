/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/CSSStyleDeclaration.h>
#include <LibWeb/CSS/ComputedValues.h>
#include <LibWeb/CSS/CustomPropertyData.h>
#include <LibWeb/CSS/CustomPropertyRegistration.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/PropertyID.h>
#include <LibWeb/CSS/PropertyNameAndID.h>
#include <LibWeb/CSS/StylePropertyMap.h>
#include <LibWeb/CSS/StylePropertyMapReadOnly.h>
#include <LibWeb/CSS/StyleValues/KeywordStyleValue.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/StyleValueList.h>
#include <LibWeb/CSS/Zoom.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>

namespace Web::CSS {

using StyleValueData = StyleValueFFI::StyleValueData;

extern "C" {

// Defined in Bindings/Rust/src/css/exports.rs.
void* web_style_property_map_create(void* declaration);
void* web_style_property_map_read_only_create(void* element);

// Declared in Bindings/Rust/src/css/style_property_map_read_only.rs.
u8 web_css_style_map_iterations(void* element, FlatPtr name, void* values, void (*append)(void*, StyleValueData const*));
bool web_css_style_map_has(void* element, FlatPtr name);
void web_css_style_map_property_names(void* element, void* names, void (*append)(void*, FlatPtr));
size_t web_css_style_map_property_count(void* element);

// Declared in Bindings/Rust/src/css/style_property_map.rs.
bool web_css_style_map_property_is_list_valued(u16 property_id);
StyleValueData const* web_css_style_map_parse(void* declaration, u16 property_id, FlatPtr css_text);
}

// What web_css_style_map_iterations() found, which Bindings/Rust/src/css/style_property_map_read_only.rs reads.
enum class Iterations : u8 {
    Absent,
    Values,
    Shorthand,
};

static DOM::AbstractElement element_from_abi(void* element)
{
    return DOM::AbstractElement { *static_cast<DOM::Element*>(static_cast<GC::Cell*>(element)) };
}

static StyleValueData const* into_rust(StyleValue const& value)
{
    return StyleValueFFI::rust_style_value_retain(value.rust_style_value_data());
}

static PropertyNameAndID property_from_abi(FlatPtr name)
{
    return PropertyNameAndID::from_name(Utf16FlyString { Utf16String::adopt_raw(name) }).release_value();
}

// A computed style map describes an element's computed style, and a disconnected element has none.
// `getComputedStyle` refuses one outright rather than reporting a style nothing decided, and the map
// answers the same way: empty, with every property absent.
static bool has_computed_style(DOM::AbstractElement const& abstract_element)
{
    return abstract_element.element().is_connected();
}

static StyleValueVector subdivide_property_value(StyleValue const& value, PropertyNameAndID const& property, DOM::AbstractElement const& computed_element)
{
    // https://drafts.css-houdini.org/css-typed-om-1/#reify-stylevalue
    // If an internal representation is from a list-valued property, this list defines how to reify a single iteration
    // of the property; multiple iterations are reflected by returning multiple values from StylePropertyMap.getAll().
    if (property.is_custom_property() && value.is_value_list()) {
        auto registration = computed_element.document().get_registered_custom_property(property.name());
        if (registration.has_value() && Parser::ValueParserFFI::rust_syntax_value_is_list(registration->syntax.data(), value.rust_style_value_data()))
            return value.as_value_list().values();
    }
    return value.subdivide_into_iterations(property);
}

static void update_style_for_computed_style_map(DOM::AbstractElement const& element)
{
    auto needs_display_none_style_update = [&] {
        auto const& current_style = element.pseudo_element().has_value()
            ? element.element().installed_style()
            : element.installed_style();
        if (!current_style)
            return true;
        if (has_flag(current_style.dependency_flags(), StyleRecordDependencyFlag::InDisplayNoneSubtree))
            return true;
        return !element.document().layout_is_up_to_date()
            && element.element().has_inclusive_ancestor_with_display_none_ignoring_animations();
    };
    if (needs_display_none_style_update()) {
        element.document().update_style_for_element(element);
    } else {
        element.document().update_style_for_element(element, DOM::Document::StyleUpdateMode::OnlyIfNeeded);
        if (needs_display_none_style_update())
            element.document().update_style_for_element(element);
    }
}

static RefPtr<StyleValue const> get_style_value(DOM::AbstractElement const& element, PropertyNameAndID const& property)
{
    if (!has_computed_style(element))
        return nullptr;
    // From https://drafts.css-houdini.org/css-typed-om-1/#dom-element-computedstylemap we need to include:
    // "the name and computed value of every longhand CSS property supported by the User Agent, every
    // registered custom property, and every non-registered custom property which is not set to its initial
    // value on this"
    // Ensure style is computed on the element before we try to read it.
    update_style_for_computed_style_map(element);
    if (property.is_custom_property()) {
        if (auto custom_property = element.get_custom_property(property.name()))
            return custom_property;
        if (auto registered_custom_property = element.document().get_registered_custom_property(property.name()); registered_custom_property.has_value())
            return registered_custom_property->initial_value;
        return nullptr;
    }

    if (auto computed_values = element.computed_style()) {
        auto value_for_property = [&](auto& self, PropertyID property_id) -> RefPtr<StyleValue const> {
            // NB: The computed longhands of all cannot be expressed as a value of all.
            if (property_id == PropertyID::All)
                return nullptr;
            // FIXME: Expose overflow-clip-margin shorthands once their four-sided grammar is interoperable.
            if (first_is_one_of(property_id, PropertyID::OverflowClipMargin, PropertyID::OverflowClipMarginBlock, PropertyID::OverflowClipMarginInline))
                return nullptr;
            if (property_is_shorthand(property_id)) {
                Vector<u16> longhands;
                StyleValueVector longhand_values;
                for (auto longhand : longhands_for_shorthand(property_id)) {
                    auto value = self(self, longhand);
                    if (!value)
                        return nullptr;
                    longhands.append(to_underlying(longhand));
                    longhand_values.append(value.release_nonnull());
                }
                Vector<StyleValueData const*> values;
                for (auto const& value : longhand_values)
                    values.append(into_rust(*value));
                auto shorthand = StyleValue::adopt_rust_style_value_data(StyleValueFFI::rust_style_value_create_shorthand(to_underlying(property_id), longhands.data(), longhands.size(), values.data(), values.size()));
                if (shorthand->to_utf16_string(SerializationMode::ResolvedValue).is_empty())
                    return nullptr;
                return shorthand;
            }
            if (property_id < first_longhand_property_id || property_id > last_longhand_property_id)
                return nullptr;
            if (property_is_logical_alias(property_id))
                property_id = map_logical_alias_to_physical_property(property_id, LogicalAliasMappingContext { computed_values->writing_mode(), computed_values->direction() });
            if (property_id == PropertyID::BackgroundColor && computed_values->background_color_style_value())
                return computed_values->background_color_style_value();
            auto value = computed_values->computed_style_value(property_id);
            if (!value)
                return nullptr;
            // INTEROP: Computed style maps expose zero letter-spacing as normal, matching the legacy CSSOM
            //          resolved value.
            if (property_id == PropertyID::LetterSpacing && value->is_length() && value->as_length().raw_value() == 0)
                return KeywordStyleValue::create(Keyword::Normal);
            return unscaled_by_zoom(property_id, value.release_nonnull(), computed_values->effective_zoom());
        };
        return value_for_property(value_for_property, property.id());
    }

    return nullptr;
}

GC::Ref<StylePropertyMapReadOnly> StylePropertyMapReadOnly::create_computed_style(DOM::Element& element)
{
    auto* map = web_style_property_map_read_only_create(static_cast<GC::Cell*>(&element));
    return GC::Ref { *static_cast<StylePropertyMapReadOnly*>(map) };
}

GC::Ref<StylePropertyMap> StylePropertyMap::create(GC::Ref<CSSStyleDeclaration> declaration)
{
    auto* map = web_style_property_map_create(&declaration->ensure_owner());
    return GC::Ref { *static_cast<StylePropertyMap*>(map) };
}

u8 web_css_style_map_iterations(void* raw_element, FlatPtr name, void* values, void (*append)(void*, StyleValueData const*))
{
    auto element = element_from_abi(raw_element);
    auto property = property_from_abi(name);

    auto property_value = get_style_value(element, property);
    if (!property_value)
        return to_underlying(Iterations::Absent);

    if (property_is_shorthand(property.id())) {
        append(values, into_rust(*property_value));
        return to_underlying(Iterations::Shorthand);
    }

    for (auto const& value : subdivide_property_value(*property_value, property, element))
        append(values, into_rust(*value));
    return to_underlying(Iterations::Values);
}

bool web_css_style_map_has(void* raw_element, FlatPtr name)
{
    auto element = element_from_abi(raw_element);
    auto property = property_from_abi(name);
    if (!has_computed_style(element))
        return false;
    // From https://drafts.css-houdini.org/css-typed-om-1/#dom-element-computedstylemap we need to include:
    // "the name and computed value of every longhand CSS property supported by the User Agent, every
    // registered custom property, and every non-registered custom property which is not set to its initial
    // value on this"
    // Ensure style is computed on the element before we try to read it, so we can check custom properties.
    update_style_for_computed_style_map(element);
    if (property.is_custom_property()) {
        if (element.get_custom_property(property.name()))
            return true;
        return element.document().get_registered_custom_property(property.name()).has_value();
    }
    return true;
}

static HashTable<Utf16FlyString> computed_custom_property_names(DOM::AbstractElement const& element)
{
    HashTable<Utf16FlyString> custom_properties;
    if (auto custom_property_data = element.custom_property_data()) {
        custom_property_data->for_each_property([&](auto const& name, auto const& property) {
            if (!property.value->is_guaranteed_invalid())
                custom_properties.set(name);
        });
    }
    element.document().for_each_registered_custom_property([&](CustomPropertyRegistration const& registration) {
        custom_properties.set(registration.property_name);
    });
    return custom_properties;
}

// https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymapreadonly-declarations-slot
void web_css_style_map_property_names(void* raw_element, void* names, void (*append)(void*, FlatPtr))
{
    auto element = element_from_abi(raw_element);
    if (!has_computed_style(element))
        return;

    update_style_for_computed_style_map(element);
    for (auto id = to_underlying(first_longhand_property_id); id <= to_underlying(last_longhand_property_id); ++id)
        append(names, string_from_property_id(static_cast<PropertyID>(id)).to_utf16_string().into_raw());
    for (auto const& name : computed_custom_property_names(element))
        append(names, name.to_utf16_string().into_raw());
}

// https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymapreadonly-size
size_t web_css_style_map_property_count(void* raw_element)
{
    auto element = element_from_abi(raw_element);
    if (!has_computed_style(element))
        return 0;

    update_style_for_computed_style_map(element);
    return number_of_longhand_properties + computed_custom_property_names(element).size();
}

bool web_css_style_map_property_is_list_valued(u16 property_id)
{
    return property_is_list_valued(static_cast<PropertyID>(property_id));
}

StyleValueData const* web_css_style_map_parse(void* raw_declaration, u16 property_id, FlatPtr css_text)
{
    auto text = Utf16String::adopt_raw(css_text);
    auto parsing_params = Parser::ParsingParams {};
    if (raw_declaration) {
        if (auto owner_node = static_cast<CSSStyleDeclaration*>(static_cast<GC::Cell*>(raw_declaration))->owner_node(); owner_node.has_value())
            parsing_params = Parser::ParsingParams { owner_node->element().document() };
    }
    auto value = parse_css_value(parsing_params, text, static_cast<PropertyID>(property_id));
    return value ? into_rust(*value) : nullptr;
}

}
