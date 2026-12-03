/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAngle.h>
#include <LibWeb/CSS/Units.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAngle
// SVGAngle is implemented in Bindings/Rust/src/svg/svg_angle.rs.
class SVGAngle final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAngle, svg_angle)

public:
    // An <angle> or <number> value. A number has no unit.
    struct Value {
        float factor { 0 };
        Optional<CSS::AngleUnit> unit;
    };

    static Optional<Value> parse(Utf16View);

    // A new, detached SVGAngle whose value is the unitless <number> 0.
    [[nodiscard]] static GC::Ref<SVGAngle> create_detached();

    Utf16String value_as_string() const;
};

}
