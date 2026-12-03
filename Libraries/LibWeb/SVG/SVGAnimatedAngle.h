/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedAngle.h>
#include <LibWeb/Forward.h>
#include <LibWeb/SVG/SVGAngle.h>

namespace Web::SVG {

class SVGMarkerElement;

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedAngle
// SVGAnimatedAngle is implemented in Bindings/Rust/src/svg/svg_animated_angle.rs.
class SVGAnimatedAngle final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedAngle, svg_animated_angle)

public:
    // The SVGAnimatedAngle whose base and animated values reflect the orient attribute of the marker element.
    [[nodiscard]] static GC::Ref<SVGAnimatedAngle> create_for_orient(SVGMarkerElement&);
};

}
