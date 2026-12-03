/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedPreserveAspectRatio.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedPreserveAspectRatio
// SVGAnimatedPreserveAspectRatio is implemented in Bindings/Rust/src/svg/svg_animated_preserve_aspect_ratio.rs.
class SVGAnimatedPreserveAspectRatio final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedPreserveAspectRatio, svg_animated_preserve_aspect_ratio)

public:
    // The SVGAnimatedPreserveAspectRatio of the preserveAspectRatio attribute of the element.
    [[nodiscard]] static GC::Ref<SVGAnimatedPreserveAspectRatio> create(SVGElement&);
};

}
