/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibWeb/SVG/SVGElement.h>
#include <LibWeb/SVG/SVGStringList.h>

namespace Web::SVG {

extern "C" {
// Defined in Bindings/Rust/src/svg/svg_string_list.rs.
void web_rust_svg_string_list_synchronize(JSVM*, SVGStringList*);
void web_rust_svg_string_list_parse(size_t value, SVGStringList::Separator, void* context, void (*callback)(void*, size_t));
}

Vector<Utf16String> SVGStringList::parse(Utf16String const& value, Separator separator)
{
    Vector<Utf16String> strings;
    web_rust_svg_string_list_parse(value.raw_identity(), separator, &strings, [](void* context, size_t string) {
        static_cast<Vector<Utf16String>*>(context)->append(Utf16String::adopt_raw(string));
    });
    return strings;
}

void SVGStringList::synchronize()
{
    web_rust_svg_string_list_synchronize(JS::HostABI::vm_to_abi(JS::VM::the()), this);
}

}
