/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/CSS/Angle.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleValues/AngleStyleValue.h>
#include <LibWeb/CSS/StyleValues/NumberStyleValue.h>
#include <LibWeb/SVG/SVGAngle.h>
#include <LibWeb/SVG/SVGAnimatedAngle.h>
#include <LibWeb/SVG/SVGMarkerElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/.
SVGAngle* web_rust_svg_angle_create_detached(JSVM*);
size_t web_rust_svg_angle_value_as_string(SVGAngle const*);
SVGAnimatedAngle* web_rust_svg_animated_angle_create_for_orient(JSVM*, SVGMarkerElement*);

// Called by Bindings/Rust/src/svg/svg_angle.rs.
bool web_svg_angle_parse(size_t input, float* out_factor, u8* out_unit);
}

// Parses a value using the CSS syntax [ <number> | <angle> ].
Optional<SVGAngle::Value> SVGAngle::parse(Utf16View input)
{
    CSS::Parser::ParsingParams parsing_params { CSS::Parser::ParsingMode::SVGPresentationAttribute };
    if (auto number = parse_css_type(parsing_params, input, CSS::ValueType::Number); number && number->is_number())
        return Value { static_cast<float>(number->as_number().number()), {} };
    // FIXME: Support math functions, which do not parse to a literal number or angle.
    if (auto angle = parse_css_type(parsing_params, input, CSS::ValueType::Angle); angle && angle->is_angle()) {
        auto value = angle->as_angle().angle();
        return Value { static_cast<float>(value.raw_value()), value.unit() };
    }
    return {};
}

// NB: The unit is 0 for a <number>, or 1 more than the CSS::AngleUnit of an <angle>.
bool web_svg_angle_parse(size_t input, float* out_factor, u8* out_unit)
{
    auto value = SVGAngle::parse(Utf16String::from_raw(input));
    if (!value.has_value())
        return false;
    *out_factor = value->factor;
    *out_unit = value->unit.has_value() ? to_underlying(*value->unit) + 1 : 0;
    return true;
}

GC::Ref<SVGAngle> SVGAngle::create_detached()
{
    return *web_rust_svg_angle_create_detached(JS::HostABI::vm_to_abi(JS::VM::the()));
}

Utf16String SVGAngle::value_as_string() const
{
    return Utf16String::adopt_raw(web_rust_svg_angle_value_as_string(this));
}

GC::Ref<SVGAnimatedAngle> SVGAnimatedAngle::create_for_orient(SVGMarkerElement& element)
{
    return *web_rust_svg_animated_angle_create_for_orient(JS::HostABI::vm_to_abi(JS::VM::the()), &element);
}

}
