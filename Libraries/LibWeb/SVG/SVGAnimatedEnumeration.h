/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Utf16FlyString.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGAnimatedEnumeration.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedEnumeration
// SVGAnimatedEnumeration is implemented in Bindings/Rust/src/svg/svg_animated_enumeration.rs.
class SVGAnimatedEnumeration final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGAnimatedEnumeration, svg_animated_enumeration)

public:
    // A keyword of the reflected attribute, and the numeric type value it maps to. Rust reads the static tables of
    // these, so the layout must match Keyword in svg_animated_enumeration.rs.
    struct Keyword {
        consteval Keyword(StringView keyword, u16 value)
            : characters(keyword.characters_without_null_termination())
            , length(keyword.length())
            , value(value)
        {
        }

        char const* characters;
        size_t length;
        u16 value;
    };

    // Whether the reflecting IDL attribute is SVGMarkerElement's orientType, whose reflected attribute can also take an
    // angle value.
    enum class ReflectsOrientType : u8 {
        No,
        Yes,
    };

    // NB: The keywords must be a static table.
    [[nodiscard]] static GC::Ref<SVGAnimatedEnumeration> create(SVGElement&, Utf16FlyString const& reflected_attribute, ReadonlySpan<Keyword> keywords, u16 initial_value, ReflectsOrientType = ReflectsOrientType::No);

    u16 base_val() const;
};

}
