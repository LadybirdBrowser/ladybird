/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedLengthList.h>
#include <LibWeb/Forward.h>
#include <LibWeb/SVG/SVGLength.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedLengthList
// SVGAnimatedLengthList is implemented in Bindings/Rust/src/svg/svg_animated_length_list.rs.
class SVGAnimatedLengthList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedLengthList, svg_animated_length_list)

public:
    [[nodiscard]] static GC::Ref<SVGAnimatedLengthList> create(SVGElement&, Utf16FlyString const& reflected_attribute, SVGLength::Directionality);

    // https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
    void synchronize();
};

}
