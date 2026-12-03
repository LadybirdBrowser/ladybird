/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/SVGStringList.h>
#include <LibWeb/Forward.h>

namespace Web::SVG {

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGStringList
// SVGStringList is implemented in Bindings/Rust/src/svg/svg_string_list.rs.
class SVGStringList final : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(SVGStringList, svg_string_list)

public:
    // How the reflected attribute separates its strings.
    enum class Separator : u8 {
        Comma,
        Whitespace,
    };

    [[nodiscard]] static GC::Ref<SVGStringList> create(SVGElement&, Utf16FlyString const& reflected_attribute, Separator);

    static Vector<Utf16String> parse(Utf16String const&, Separator);

    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    void synchronize();
};

}
