/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedString.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_string.rs.
SVGAnimatedString* web_rust_svg_animated_string_create(SVGElement*, size_t reflected_attribute);
}

GC::Ref<SVGAnimatedString> SVGAnimatedString::create(SVGElement& element, Utf16FlyString const& reflected_attribute)
{
    return *web_rust_svg_animated_string_create(&element, reflected_attribute.to_utf16_string().into_raw());
}

}
