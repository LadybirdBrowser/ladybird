/*
 * Copyright (c) 2024, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedTransformList.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_transform_list.rs.
SVGAnimatedTransformList* web_rust_svg_animated_transform_list_create(JSVM*, SVGElement*, size_t reflected_attribute);
void web_rust_svg_animated_transform_list_synchronize(JSVM*, SVGAnimatedTransformList*);
}

GC::Ref<SVGAnimatedTransformList> SVGAnimatedTransformList::create(SVGElement& element, Utf16FlyString const& reflected_attribute)
{
    return *web_rust_svg_animated_transform_list_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element, reflected_attribute.to_utf16_string().into_raw());
}

void SVGAnimatedTransformList::synchronize()
{
    web_rust_svg_animated_transform_list_synchronize(JS::HostABI::vm_to_abi(JS::VM::the()), this);
}

}
