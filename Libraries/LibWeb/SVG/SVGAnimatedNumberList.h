/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedNumberList.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedNumberList
// SVGAnimatedNumberList is implemented in Bindings/Rust/src/svg/svg_animated_number_list.rs.
class SVGAnimatedNumberList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedNumberList, svg_animated_number_list)

public:
    [[nodiscard]] static GC::Ref<SVGAnimatedNumberList> create(SVGElement&, Utf16FlyString const& reflected_attribute);

    // https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
    void synchronize();

    // The values of the numbers of baseVal.
    Vector<float> base_val_values() const;
};

}
