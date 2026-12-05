/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedLengthList.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_length_list.rs.
SVGAnimatedLengthList* web_rust_svg_animated_length_list_create(SVGElement*, size_t reflected_attribute, SVGLength::Directionality);
void web_rust_svg_animated_length_list_synchronize(SVGAnimatedLengthList*);
}

GC::Ref<SVGAnimatedLengthList> SVGAnimatedLengthList::create(SVGElement& element, Utf16FlyString const& reflected_attribute, SVGLength::Directionality directionality)
{
    return *web_rust_svg_animated_length_list_create(&element, reflected_attribute.to_utf16_string().into_raw(), directionality);
}

void SVGAnimatedLengthList::synchronize()
{
    web_rust_svg_animated_length_list_synchronize(this);
}

}
