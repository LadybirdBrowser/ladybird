/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGLength.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGLength
// SVGLength is implemented in Bindings/Rust/src/svg/svg_length.rs.
class SVGLength final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGLength, svg_length)
};

}
