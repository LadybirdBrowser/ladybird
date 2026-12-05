/*
 * Copyright (c) 2024, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedTransformList.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_transform_list.rs.
SVGAnimatedTransformList* web_rust_svg_animated_transform_list_create(SVGElement*, size_t reflected_attribute);
void web_rust_svg_animated_transform_list_synchronize(SVGAnimatedTransformList*);
}

GC::Ref<SVGAnimatedTransformList> SVGAnimatedTransformList::create(SVGElement& element, Utf16FlyString const& reflected_attribute)
{
    return *web_rust_svg_animated_transform_list_create(&element, reflected_attribute.to_utf16_string().into_raw());
}

void SVGAnimatedTransformList::synchronize()
{
    web_rust_svg_animated_transform_list_synchronize(this);
}

}
