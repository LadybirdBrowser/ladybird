/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedString.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedString
// SVGAnimatedString is implemented in Bindings/Rust/src/svg/svg_animated_string.rs.
class WEB_API SVGAnimatedString final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedString, svg_animated_string)

public:
    enum class ReflectsXLinkHref : u8 {
        No,
        Yes,
    };

    // An SVGAnimatedString of the attribute of the element with the name, which can additionally reflect the
    // deprecated ‘xlink:href’ attribute.
    [[nodiscard]] static GC::Ref<SVGAnimatedString> create(SVGElement&, Utf16FlyString const& reflected_attribute, ReflectsXLinkHref = ReflectsXLinkHref::No);

    Utf16String base_val() const;
};

}
