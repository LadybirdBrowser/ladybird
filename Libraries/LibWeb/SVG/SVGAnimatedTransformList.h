/*
 * Copyright (c) 2024, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedTransformList.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedTransformList
// SVGAnimatedTransformList is implemented in Bindings/Rust/src/svg/svg_animated_transform_list.rs.
class SVGAnimatedTransformList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedTransformList, svg_animated_transform_list)

public:
    [[nodiscard]] static GC::Ref<SVGAnimatedTransformList> create(SVGElement&, Utf16FlyString const& reflected_attribute);

    // https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
    void synchronize();
};

}
