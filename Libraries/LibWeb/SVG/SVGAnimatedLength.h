/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedLength.h>
#include <LibWeb/Forward.h>
#include <LibWeb/SVG/SVGLength.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedLength
// SVGAnimatedLength is implemented in Bindings/Rust/src/svg/svg_animated_length.rs.
class SVGAnimatedLength final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedLength, svg_animated_length)

public:
    // A new SVGAnimatedLength that reflects the attribute of the element, whose value is the default value where the
    // attribute is not present or invalid.
    [[nodiscard]] static GC::Ref<SVGAnimatedLength> create(SVGElement&, Utf16FlyString const& reflected_attribute, SVGLength::Directionality, SVGLengthValue default_value);

    // The value that the value member of baseVal returns, or none where it throws.
    Optional<float> base_val_value() const;
};

}
