/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedNumberList.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_number_list.rs.
SVGAnimatedNumberList* web_rust_svg_animated_number_list_create(JSVM*, SVGElement*, size_t reflected_attribute);
void web_rust_svg_animated_number_list_synchronize(JSVM*, SVGAnimatedNumberList*);
void web_rust_svg_animated_number_list_for_each_base_val_value(SVGAnimatedNumberList const*, void* context, void (*callback)(void*, float));
}

GC::Ref<SVGAnimatedNumberList> SVGAnimatedNumberList::create(SVGElement& element, Utf16FlyString const& reflected_attribute)
{
    return *web_rust_svg_animated_number_list_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element, reflected_attribute.to_utf16_string().into_raw());
}

void SVGAnimatedNumberList::synchronize()
{
    web_rust_svg_animated_number_list_synchronize(JS::HostABI::vm_to_abi(JS::VM::the()), this);
}

Vector<float> SVGAnimatedNumberList::base_val_values() const
{
    Vector<float> values;
    web_rust_svg_animated_number_list_for_each_base_val_value(this, &values, [](void* context, float value) {
        static_cast<Vector<float>*>(context)->append(value);
    });
    return values;
}

}
