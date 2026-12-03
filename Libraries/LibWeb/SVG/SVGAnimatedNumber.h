/*
 * Copyright (c) 2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedNumber.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumber
// SVGAnimatedNumber is implemented in Bindings/Rust/src/svg/svg_animated_number.rs.
class SVGAnimatedNumber final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedNumber, svg_animated_number)

public:
    enum class SupportsSecondValue : u8 {
        Yes,
        No,
    };
    enum class ValueRepresented : u8 {
        First,
        Second,
    };
    enum class AcceptsPercentage : u8 {
        Yes,
        No,
    };

    [[nodiscard]] static GC::Ref<SVGAnimatedNumber> create(
        SVGElement&,
        Utf16FlyString const& reflected_attribute,
        float initial_value,
        SupportsSecondValue = SupportsSecondValue::No,
        ValueRepresented = ValueRepresented::First,
        AcceptsPercentage = AcceptsPercentage::No);

    float base_val() const;
};

}
