/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedPreserveAspectRatio.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_preserve_aspect_ratio.rs.
SVGAnimatedPreserveAspectRatio* web_rust_svg_animated_preserve_aspect_ratio_create(JSVM*, SVGElement*);
}

GC::Ref<SVGAnimatedPreserveAspectRatio> SVGAnimatedPreserveAspectRatio::create(SVGElement& element)
{
    return *web_rust_svg_animated_preserve_aspect_ratio_create(JS::HostABI::vm_to_abi(JS::VM::the()), &element);
}

}
