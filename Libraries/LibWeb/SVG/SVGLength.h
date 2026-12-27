/*
 * Copyright (c) 2022, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGfx/Size.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGLength
// SVGLength is implemented in Bindings/Rust/src/svg/svg_length.rs.
class SVGLength final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGLength, svg_length)
};

// The size of the SVG viewport that the percentages of the lengths of the element resolve against.
Gfx::Size<double> viewport_size_for_percentage_resolution(Layout::BegunRead const&, SVGElement const&);

// Brings layout up to date for viewport_size_for_percentage_resolution() to read.
void update_layout_for_viewport_size(SVGElement&, DOM::UpdateLayoutReason);

}
