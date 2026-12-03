/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGAnimatedRect.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_rect.rs.
SVGAnimatedRect* web_rust_svg_animated_rect_create(JSVM*);
void web_rust_svg_animated_rect_set(SVGAnimatedRect*, double x, double y, double width, double height);
}

GC::Ref<SVGAnimatedRect> SVGAnimatedRect::create()
{
    return *web_rust_svg_animated_rect_create(JS::HostABI::vm_to_abi(JS::VM::the()));
}

void SVGAnimatedRect::set(Gfx::DoubleRect const& rect)
{
    web_rust_svg_animated_rect_set(this, rect.x(), rect.y(), rect.width(), rect.height());
}

}
