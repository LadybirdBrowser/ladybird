/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedLength.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_length.rs.
SVGAnimatedLength* web_rust_svg_animated_length_create(JSVM*, SVGElement*, size_t reflected_attribute, SVGLength::Directionality, SVGLengthValue::Kind default_kind, CSS::LengthUnit default_unit, double default_value);
bool web_rust_svg_animated_length_base_val_value(SVGAnimatedLength const*, float* out_value);
}

GC::Ref<SVGAnimatedLength> SVGAnimatedLength::create(SVGElement& element, Utf16FlyString const& reflected_attribute, SVGLength::Directionality directionality, SVGLengthValue default_value)
{
    auto default_unit = default_value.kind() == SVGLengthValue::Kind::Length ? default_value.unit() : CSS::LengthUnit::Px;
    return *web_rust_svg_animated_length_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element, reflected_attribute.to_utf16_string().into_raw(),
        directionality, default_value.kind(), default_unit, default_value.value());
}

Optional<float> SVGAnimatedLength::base_val_value() const
{
    float value = 0;
    if (!web_rust_svg_animated_length_base_val_value(this, &value))
        return {};
    return value;
}

}
