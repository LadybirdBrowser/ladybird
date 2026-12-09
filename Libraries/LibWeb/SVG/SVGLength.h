/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGLength.h>
#include <LibWeb/Forward.h>
#include <LibWeb/SVG/SVGLengthValue.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGLength
// SVGLength is implemented in Bindings/Rust/src/svg/svg_length.rs.
class SVGLength final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGLength, svg_length)

public:
    // An SVGLength object can be associated with a particular element, as well as being designated with a
    // directionality: horizontal, vertical or unspecified.
    enum class Directionality : u8 {
        Horizontal,
        Vertical,
        Unspecified,
    };
};

}
