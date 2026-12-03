/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Rect.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedRect.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect
// SVGAnimatedRect is implemented in Bindings/Rust/src/svg/svg_animated_rect.rs.
class SVGAnimatedRect final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedRect, svg_animated_rect)

public:
    [[nodiscard]] static GC::Ref<SVGAnimatedRect> create();

    // Sets the rectangle of both the base value and the animated value.
    void set(Gfx::DoubleRect const&);
};

}
