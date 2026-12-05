/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedBoolean.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_boolean.rs.
SVGAnimatedBoolean* web_rust_svg_animated_boolean_create(SVGElement*, size_t reflected_attribute, bool initial_value);
}

GC::Ref<SVGAnimatedBoolean> SVGAnimatedBoolean::create(SVGElement& element, Utf16FlyString const& reflected_attribute, bool initial_value)
{
    return *web_rust_svg_animated_boolean_create(&element,
        reflected_attribute.to_utf16_string().into_raw(), initial_value);
}

}
