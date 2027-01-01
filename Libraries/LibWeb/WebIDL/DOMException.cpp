/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebIDL/DOMException.h>

namespace Web::WebIDL {

// Defined in Bindings/Rust/src/webidl/dom_exception.rs.
extern "C" {
FlatPtr web_dom_exception_name(DOMException const*);
FlatPtr web_dom_exception_message(DOMException const*);
}

Utf16String DOMException::name() const
{
    return Utf16String::from_raw(web_dom_exception_name(this));
}

Utf16String DOMException::message() const
{
    return Utf16String::from_raw(web_dom_exception_message(this));
}

}
