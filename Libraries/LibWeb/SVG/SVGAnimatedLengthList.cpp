/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedLengthList.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_length_list.rs.
SVGAnimatedLengthList* web_rust_svg_animated_length_list_create(JSVM*, SVGElement*, size_t reflected_attribute, SVGLength::Directionality);
void web_rust_svg_animated_length_list_synchronize(JSVM*, SVGAnimatedLengthList*);
}

GC::Ref<SVGAnimatedLengthList> SVGAnimatedLengthList::create(SVGElement& element, Utf16FlyString const& reflected_attribute, SVGLength::Directionality directionality)
{
    return *web_rust_svg_animated_length_list_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element, reflected_attribute.to_utf16_string().into_raw(), directionality);
}

void SVGAnimatedLengthList::synchronize()
{
    web_rust_svg_animated_length_list_synchronize(JS::HostABI::vm_to_abi(JS::VM::the()), this);
}

}
