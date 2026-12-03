/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedInteger.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_integer.rs.
SVGAnimatedInteger* web_rust_svg_animated_integer_create(JSVM*, SVGElement*, size_t reflected_attribute, WebIDL::Long initial_value, bool supports_second_value, SVGAnimatedInteger::ValueRepresented);
WebIDL::Long web_rust_svg_animated_integer_base_val(SVGAnimatedInteger const*);
}

GC::Ref<SVGAnimatedInteger> SVGAnimatedInteger::create(
    SVGElement& element,
    Utf16FlyString const& reflected_attribute,
    WebIDL::Long initial_value,
    SupportsSecondValue supports_second_value,
    ValueRepresented value_represented)
{
    return *web_rust_svg_animated_integer_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element,
        reflected_attribute.to_utf16_string().into_raw(), initial_value,
        supports_second_value == SupportsSecondValue::Yes, value_represented);
}

WebIDL::Long SVGAnimatedInteger::base_val() const
{
    return web_rust_svg_animated_integer_base_val(this);
}

}
