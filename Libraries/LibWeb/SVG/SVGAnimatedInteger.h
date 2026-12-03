/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedInteger.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedInteger
// SVGAnimatedInteger is implemented in Bindings/Rust/src/svg/svg_animated_integer.rs.
class SVGAnimatedInteger final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedInteger, svg_animated_integer)

public:
    enum class SupportsSecondValue : u8 {
        Yes,
        No,
    };
    enum class ValueRepresented : u8 {
        First,
        Second,
    };

    [[nodiscard]] static GC::Ref<SVGAnimatedInteger> create(
        SVGElement&,
        Utf16FlyString const& reflected_attribute,
        WebIDL::Long initial_value,
        SupportsSecondValue = SupportsSecondValue::No,
        ValueRepresented = ValueRepresented::First);

    WebIDL::Long base_val() const;
};

}
