/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedBoolean.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedBoolean
// SVGAnimatedBoolean is implemented in Bindings/Rust/src/svg/svg_animated_boolean.rs.
class SVGAnimatedBoolean final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedBoolean, svg_animated_boolean)

public:
    [[nodiscard]] static GC::Ref<SVGAnimatedBoolean> create(SVGElement&, Utf16FlyString const& reflected_attribute, bool initial_value);
};

}
