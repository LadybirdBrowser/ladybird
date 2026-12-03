/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleValues/CalculatedStyleValue.h>
#include <LibWeb/CSS/StyleValues/ComputationContext.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGLength.h>

namespace Web::SVG {

// NB: SVGLength is implemented in Bindings/Rust/src/svg/svg_length.rs, which has LibWeb parse, serialize and resolve
//     the values of lengths with the functions below, since they are CSS values.

// An SVGLengthValue as Rust has it.
struct RustSVGLengthValue {
    SVGLengthValue::Kind kind;
    CSS::LengthUnit unit;
    double value;
};
static_assert(sizeof(SVGLengthValue::Kind) == 1);
static_assert(sizeof(CSS::LengthUnit) == 1);
static_assert(offsetof(RustSVGLengthValue, kind) == 0);
static_assert(offsetof(RustSVGLengthValue, unit) == 1);
static_assert(offsetof(RustSVGLengthValue, value) == 8);
static_assert(sizeof(RustSVGLengthValue) == 16);

static RustSVGLengthValue to_rust(SVGLengthValue const& value)
{
    auto unit = value.kind() == SVGLengthValue::Kind::Length ? value.unit() : CSS::LengthUnit::Px;
    return { value.kind(), unit, value.value() };
}

static SVGLengthValue from_rust(RustSVGLengthValue const& value)
{
    switch (value.kind) {
    case SVGLengthValue::Kind::Number:
        return SVGLengthValue::number(value.value);
    case SVGLengthValue::Kind::Length:
        return SVGLengthValue::length(value.value, value.unit);
    case SVGLengthValue::Kind::Percentage:
        return SVGLengthValue::percentage(value.value);
    }
    VERIFY_NOT_REACHED();
}

extern "C" {
// Called by Bindings/Rust/src/svg/svg_length.rs.
u8 web_svg_length_parse(size_t text, RustSVGLengthValue* out_value, size_t* out_serialization);
void web_svg_length_list_parse(size_t text, void* context, void (*callback)(void*, RustSVGLengthValue const*));
bool web_svg_length_value(SVGElement* element, SVGLength::Directionality directionality, RustSVGLengthValue const* scalar_value, size_t text, float* out_value);
bool web_svg_length_convert_px_to_specified_units(SVGElement* element, SVGLength::Directionality directionality, float value, RustSVGLengthValue const* target, RustSVGLengthValue* out_value);
size_t web_svg_length_serialize_non_scalar_value(size_t text);
}

static double percentage_resolution_basis_for_attribute_reflecting_length(SVGElement* element, SVGLength::Directionality directionality)
{
    // AD-HOC: This is defined in the algorithms of both SVGLength::value and SVGLength::convertToSpecifiedUnits so we
    //         factor it out here to avoid duplication.

    // - has no associated element
    if (!element) {
        // size is 100
        return 100.0;
    }

    // NB: Make sure the SVG layout is up to date so the viewport size is up to date.
    Layout::ForcedReadScope read { element->document() };
    element->document().update_layout(DOM::UpdateLayoutReason::SVGLengthValue);

    auto viewport = element->viewport_size_for_percentage_resolution(read);

    switch (directionality) {
    case SVGLength::Directionality::Horizontal:
        // - has an associated element and horizontal directionality
        //     size is the width of the associated element's SVG viewport
        return viewport.width();
    case SVGLength::Directionality::Vertical:
        // - has an associated element and vertical directionality
        //     size is the height of the associated element's SVG viewport
        return viewport.height();
    case SVGLength::Directionality::Unspecified:
        // - has an associated element and unspecified directionality
        //     size is the length of the associated element's SVG viewport diagonal (see Units)
        return AK::sqrt((viewport.width() * viewport.width() + viewport.height() * viewport.height()) / 2.0);
    }

    VERIFY_NOT_REACHED();
}

static Optional<CSS::Length::ResolutionContext> length_resolution_context_for_element(SVGElement* element)
{
    // AD-HOC: This is defined in the algorithms of both SVGLength::value and SVGLength::convertToSpecifiedUnits so we
    //         factor it out here to avoid duplication.

    // - has no associated element
    // AD-HOC: Other browsers also do this for disconnected elements
    // FIXME: Length::ResolutionContext::for_element doesn't support elements without a navigable so we bail on that
    //        too which is incorrect
    if (!element || !element->is_connected() || !element->navigable()) {
        // font size is the absolute length of the initial value of the font-size property
        // AD-HOC: Browsers disagree on what we should actually do here, WebKit implements the spec, Gecko uses a LRC
        //         with all zeros, and Blink throws an error. We return an OptionalNone and callers should throw an
        //         error matching Blink's behavior since that's the easiest to implement.
        return {};
    }

    // - has an associated element
    {
        // NB: Make sure style updates are applied so the LRC is up to date
        element->document().update_style_for_element(*element, DOM::Document::StyleUpdateMode::OnlyIfNeeded);

        // size is the computed value of the associated element's font-size property
        return CSS::Length::ResolutionContext::for_element(*element);
    }
}

static RefPtr<CSS::StyleValue const> parse_css_length_value(Utf16View const& value)
{
    // https://svgwg.org/svg2-draft/types.html#presentation-attribute-css-value
    // When a presentation attribute defined using the CSS Value Definition Syntax is parsed, this is done as follows:
    // Replace all instances of <length-percentage> in grammar with [<length-percentage> | <number>].
    // FIXME: This is implemented in parse_literal_length_value() when using
    //        ParsingMode::SVGPresentationAttribute but is incomplete as it only supports literal numbers and
    //        immediately converts them to the equivalent length value in pixels (we should support all
    //        <number> values, including math and tree-counting functions) so we implement this again here until
    //        that is fixed.

    // FIXME: Respect attribute specific range restrictions (e.g. <circle>/r must be non-negative)

    CSS::Parser::ParsingParams parsing_params { CSS::Parser::ParsingMode::SVGPresentationAttribute };
    if (auto parsed_style_value = parse_css_type(parsing_params, value, CSS::ValueType::Number))
        return parsed_style_value.release_nonnull();

    if (auto parsed_style_value = parse_css_type(parsing_params, value, CSS::ValueType::LengthPercentage))
        return parsed_style_value.release_nonnull();

    return nullptr;
}

Optional<SVGLengthValue> SVGLength::parse_scalar_value(Utf16View value)
{
    auto parsed_value = parse_css_length_value(value);
    if (!parsed_value)
        return {};
    return SVGLengthValue::from_style_value(*parsed_value);
}

// Parses a list of lengths, percentages and numbers that are separated by commas and/or whitespace.
Vector<SVGLengthValue> SVGLength::parse_list(Utf16View input)
{
    Vector<SVGLengthValue> values;
    auto is_separator = [](char16_t code_unit) { return code_unit == ',' || code_unit == ' ' || code_unit == '\t' || code_unit == '\n' || code_unit == '\r' || code_unit == '\f'; };

    size_t position = 0;
    auto length = input.length_in_code_units();
    while (true) {
        // Skip whitespace, and at most one comma.
        bool seen_comma = false;
        while (position < length && is_separator(input.code_unit_at(position))) {
            if (input.code_unit_at(position) == ',') {
                // A comma must separate two values.
                if (seen_comma || values.is_empty())
                    return {};
                seen_comma = true;
            }
            ++position;
        }
        if (position >= length) {
            // A trailing comma is invalid.
            if (seen_comma)
                return {};
            break;
        }

        auto start = position;
        while (position < length && !is_separator(input.code_unit_at(position)))
            ++position;
        auto value = parse_scalar_value(input.substring_view(start, position - start));
        if (!value.has_value())
            return {};
        values.append(*value);
    }
    return values;
}

// The value of an SVGLength, which is a scalar value or the text of a non-scalar value.
// NB: The text of a non-scalar value always parses.
using InternalValue = Variant<SVGLengthValue, NonnullRefPtr<CSS::StyleValue const>>;

static InternalValue internal_value_from_rust(RustSVGLengthValue const* scalar, size_t text)
{
    if (scalar)
        return from_rust(*scalar);
    if (auto parsed_style_value = parse_css_length_value(Utf16String::from_raw(text)))
        return parsed_style_value.release_nonnull();
    return SVGLengthValue::number(0);
}

struct Number { };
struct Percentage { };
struct Length {
    CSS::LengthUnit unit;
};

using Unit = Variant<Number, Percentage, Length>;

static Optional<SVGLengthValue> convert_px_to_specified_units(float value, Unit unit, SVGElement* element, SVGLength::Directionality directionality)
{
    if (unit.has<Number>())
        return SVGLengthValue::number(value);

    if (unit.has<Percentage>()) {
        auto percentage_resolution_basis = percentage_resolution_basis_for_attribute_reflecting_length(element, directionality);

        if (percentage_resolution_basis == 0.0)
            return SVGLengthValue::percentage(0.0);

        return SVGLengthValue::percentage(value / percentage_resolution_basis * 100.0);
    }

    auto length_unit = unit.get<Length>().unit;

    auto ratio = [&]() -> Optional<double> {
        if (CSS::is_container_relative(length_unit))
            VERIFY_NOT_REACHED();

        if (CSS::is_absolute(length_unit))
            return CSS::ratio_between_units(CSS::LengthUnit::Px, length_unit);

        auto length_resolution_context = length_resolution_context_for_element(element);

        if (!length_resolution_context.has_value())
            return {};

        if (CSS::is_font_relative(length_unit))
            return 1.0 / CSS::ratio_between_font_relative_unit_and_px(length_unit, length_resolution_context->font_metrics, length_resolution_context->root_font_metrics);

        if (CSS::is_viewport_relative(length_unit))
            return 1.0 / CSS::ratio_between_viewport_relative_unit_and_px(length_unit, length_resolution_context->viewport_rect, length_resolution_context->subject_inline_axis_is_horizontal);

        VERIFY_NOT_REACHED();
    }();
    if (!ratio.has_value())
        return {};

    if (!isfinite(*ratio))
        ratio = 0;

    return SVGLengthValue::length(value * *ratio, length_unit);
}

// Parses the text, which is lent for the call, using the CSS syntax [ <number> | <length> | <percentage> ]. Returns 0
// for failure, 1 for a scalar value, which it stores, or 2 for a non-scalar value, whose serialization it stores, an
// AK::Utf16String that the caller adopts, if the caller asks for it.
u8 web_svg_length_parse(size_t text, RustSVGLengthValue* out_value, size_t* out_serialization)
{
    auto parsed_value = parse_css_length_value(Utf16String::from_raw(text));
    if (!parsed_value)
        return 0;
    if (auto scalar = SVGLengthValue::from_style_value(*parsed_value); scalar.has_value()) {
        *out_value = to_rust(*scalar);
        return 1;
    }
    if (out_serialization)
        *out_serialization = parsed_value->to_utf16_string(CSS::SerializationMode::Normal).into_raw();
    return 2;
}

// Stores the values of the list that the text, which is lent for the call, holds, as SVGLength::parse_list() parses
// it.
void web_svg_length_list_parse(size_t text, void* context, void (*callback)(void*, RustSVGLengthValue const*))
{
    for (auto const& value : SVGLength::parse_list(Utf16String::from_raw(text))) {
        auto rust_value = to_rust(value);
        callback(context, &rust_value);
    }
}

// https://w3c.github.io/svgwg/svg2-draft/types.html#__svg__SVGLength__value, from step 3 on, given the scalar value of
// the SVGLength, or else the text of its non-scalar value. Returns false where the value cannot be converted.
bool web_svg_length_value(SVGElement* element, SVGLength::Directionality directionality, RustSVGLengthValue const* scalar_value, size_t text, float* out_value)
{
    auto value = internal_value_from_rust(scalar_value, text);

    // 3. Let viewport size be a basis to resolve percentages against, based on the SVGLength's associated element
    //    and directionality:
    auto viewport_size = percentage_resolution_basis_for_attribute_reflecting_length(element, directionality);

    // 4. Let font size be a basis to resolve font size values against, based on the SVGLength's associated element:
    // AD-HOC: We need a full-fledged Length::ResolutionContext here instead of just the font size so we can resolve all
    //         relative lengths, not just em (e.g. ch, vw, etc).
    auto length_resolution_context = length_resolution_context_for_element(element);

    // 5. Return the result of converting value to an absolute length, using viewport size and font size as percentage
    //    and font size bases. If the conversion is not possible due to the lack of an associated element, return 0.

    // AD-HOC: Chrome raises an error rather than returning 0 so we do the same here.
    auto result = [&]() -> Optional<double> {
        if (!length_resolution_context.has_value()) {
            if (auto const* scalar = value.get_pointer<SVGLengthValue>()) {
                if (scalar->kind() == SVGLengthValue::Kind::Percentage)
                    return CSS::Length::make_px(viewport_size).percentage_of(scalar->to_percentage()).absolute_length_to_px_without_rounding();

                auto length = scalar->to_length();

                // NB: Font-relative and container-relative lengths are not computationally independent; viewport relative
                //     lengths are but we still can't resolve them without an element.
                if (!length.is_absolute())
                    return {};

                return length.absolute_length_to_px_without_rounding();
            }

            auto const& style_value = value.get<NonnullRefPtr<CSS::StyleValue const>>();

            if (!style_value->is_computationally_independent())
                return {};

            // NB: Values which rely on viewport relative lengths are computationally independent but we still can't resolve
            //    them - we pass a bogus LRC and check if absolutization depends on viewport metrics.
            CSS::ComputationContext computation_context {
                .length_resolution_context = { .viewport_rect = { 0, 0, 0, 0 }, .font_metrics = { 0, {}, {} }, .root_font_metrics = { 0, {}, {} } },
            };

            auto absolutized_value = style_value->absolutized(computation_context);

            if (computation_context.depends_on_viewport_metrics())
                return {};

            // AD-HOC: We handle literal numbers in step two but calculated values that resolve to numbers haven't been
            //         handled yet (tree counting functions have been filtered out since they aren't computationally
            //         independent).
            if (absolutized_value->is_calculated() && absolutized_value->as_calculated().resolves_to_number())
                return number_from_style_value(*absolutized_value, {});

            return CSS::Length::from_style_value(absolutized_value, CSS::Length::make_px(viewport_size)).absolute_length_to_px_without_rounding();
        }

        // NB: Update layout so any container query units are resolved correctly.
        // NB: We can be sure we have an element since we wouldn't have a length resolution context otherwise.
        element->document().update_layout(DOM::UpdateLayoutReason::SVGLengthValue);

        if (auto const* scalar = value.get_pointer<SVGLengthValue>()) {
            if (scalar->kind() == SVGLengthValue::Kind::Percentage)
                return CSS::Length::make_px(viewport_size).percentage_of(scalar->to_percentage()).absolute_length_to_px_without_rounding();

            return scalar->to_length().to_px_without_rounding(*length_resolution_context);
        }

        auto const& style_value = value.get<NonnullRefPtr<CSS::StyleValue const>>();

        CSS::ComputationContext computation_context {
            .length_resolution_context = length_resolution_context.release_value(),
            .abstract_element = { *element },
        };

        auto absolutized_value = style_value->absolutized(computation_context);

        // AD-HOC: We handle literal numbers in step two but tree counting functions (which absolutize to NumberStyleValue)
        //         and calculated values that resolve to numbers haven't been handled yet.
        if (absolutized_value->is_number() || (absolutized_value->is_calculated() && absolutized_value->as_calculated().resolves_to_number()))
            return number_from_style_value(*absolutized_value, {});

        return CSS::Length::from_style_value(absolutized_value, CSS::Length::make_px(viewport_size)).absolute_length_to_px_without_rounding();
    }();
    if (!result.has_value())
        return false;
    *out_value = static_cast<float>(*result);
    return true;
}

// Stores the value of `value` px converted to the kind and unit of the target, for the associated element and
// directionality of an SVGLength. Returns false where a relative length cannot be converted to without an associated
// element.
bool web_svg_length_convert_px_to_specified_units(SVGElement* element, SVGLength::Directionality directionality, float value, RustSVGLengthValue const* target, RustSVGLengthValue* out_value)
{
    auto unit = [&] -> Unit {
        switch (target->kind) {
        case SVGLengthValue::Kind::Number:
            return Number {};
        case SVGLengthValue::Kind::Percentage:
            return Percentage {};
        case SVGLengthValue::Kind::Length:
            return Length { target->unit };
        }
        VERIFY_NOT_REACHED();
    }();
    auto new_value = convert_px_to_specified_units(value, unit, element, directionality);
    if (!new_value.has_value())
        return false;
    *out_value = to_rust(*new_value);
    return true;
}

// The serialization of the non-scalar value whose text is lent for the call, an AK::Utf16String that the caller adopts.
size_t web_svg_length_serialize_non_scalar_value(size_t text)
{
    Utf16String serialization = internal_value_from_rust(nullptr, text).visit([](SVGLengthValue const& value) { return value.to_utf16_string(); }, [](NonnullRefPtr<CSS::StyleValue const> const& style_value) { return style_value->to_utf16_string(CSS::SerializationMode::Normal); });
    return move(serialization).into_raw();
}

}
