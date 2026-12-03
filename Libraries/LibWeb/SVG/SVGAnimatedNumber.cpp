/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedNumber.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_number.rs.
SVGAnimatedNumber* web_rust_svg_animated_number_create(JSVM*, SVGElement*, size_t reflected_attribute, float initial_value, bool supports_second_value, SVGAnimatedNumber::ValueRepresented, bool accepts_percentage);
float web_rust_svg_animated_number_base_val(SVGAnimatedNumber const*);
}

GC::Ref<SVGAnimatedNumber> SVGAnimatedNumber::create(
    SVGElement& element,
    Utf16FlyString const& reflected_attribute,
    float initial_value,
    SupportsSecondValue supports_second_value,
    ValueRepresented value_represented,
    AcceptsPercentage accepts_percentage)
{
    return *web_rust_svg_animated_number_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element,
        reflected_attribute.to_utf16_string().into_raw(), initial_value, supports_second_value == SupportsSecondValue::Yes,
        value_represented, accepts_percentage == AcceptsPercentage::Yes);
}

float SVGAnimatedNumber::base_val() const
{
    return web_rust_svg_animated_number_base_val(this);
}

}
