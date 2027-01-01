/*
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Export.h>

namespace Web::WebIDL {

// https://webidl.spec.whatwg.org/#idl-DOMException
// The C++ side of a DOMException, which is implemented in Rust (Libraries/LibWeb/Bindings/Rust/src/webidl), for the C++
// tests to read.
class WEB_API DOMException : public Bindings::RustInterfaceCell {
    WEB_RUST_INTERFACE(DOMException, dom_exception)

public:
    Utf16String name() const;
    Utf16String message() const;
};

}
