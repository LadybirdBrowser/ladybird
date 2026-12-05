/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/SVG/SVGAnimatedPreserveAspectRatio.h>
#include <LibWeb/SVG/SVGElement.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_animated_preserve_aspect_ratio.rs.
SVGAnimatedPreserveAspectRatio* web_rust_svg_animated_preserve_aspect_ratio_create(SVGElement*);
}

GC::Ref<SVGAnimatedPreserveAspectRatio> SVGAnimatedPreserveAspectRatio::create(SVGElement& element)
{
    return *web_rust_svg_animated_preserve_aspect_ratio_create(&element);
}

}
