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
SVGAnimatedString* web_rust_svg_animated_string_create(SVGElement*, size_t reflected_attribute, bool reflects_xlink_href);
size_t web_rust_svg_animated_string_base_val(SVGAnimatedString const*);
}

GC::Ref<SVGAnimatedString> SVGAnimatedString::create(SVGElement& element, Utf16FlyString const& reflected_attribute, ReflectsXLinkHref reflects_xlink_href)
{
    return *web_rust_svg_animated_string_create(&element,
        reflected_attribute.to_utf16_string().into_raw(), reflects_xlink_href == ReflectsXLinkHref::Yes);
}

Utf16String SVGAnimatedString::base_val() const
{
    return Utf16String::adopt_raw(web_rust_svg_animated_string_base_val(this));
}

}
