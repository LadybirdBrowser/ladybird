/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedBoolean.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_boolean.rs.
SVGAnimatedBoolean* web_rust_svg_animated_boolean_create(JSVM*, SVGElement*, size_t reflected_attribute, bool initial_value);
}

GC::Ref<SVGAnimatedBoolean> SVGAnimatedBoolean::create(SVGElement& element, Utf16FlyString const& reflected_attribute, bool initial_value)
{
    return *web_rust_svg_animated_boolean_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element,
        reflected_attribute.to_utf16_string().into_raw(), initial_value);
}

}
