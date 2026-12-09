/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedNumberList.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_number_list.rs.
SVGAnimatedNumberList* web_rust_svg_animated_number_list_create(SVGElement*, size_t reflected_attribute);
void web_rust_svg_animated_number_list_synchronize(SVGAnimatedNumberList*);
}

GC::Ref<SVGAnimatedNumberList> SVGAnimatedNumberList::create(SVGElement& element, Utf16FlyString const& reflected_attribute)
{
    return *web_rust_svg_animated_number_list_create(&element, reflected_attribute.to_utf16_string().into_raw());
}

void SVGAnimatedNumberList::synchronize()
{
    web_rust_svg_animated_number_list_synchronize(this);
}

}
