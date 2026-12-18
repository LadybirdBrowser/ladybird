/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::WebIDL {

// Defined in Bindings/Rust/src/webidl/dom_exception.rs.
extern "C" {
DOMException* web_dom_exception_create(FlatPtr name, FlatPtr message);
FlatPtr web_dom_exception_name(DOMException const*);
FlatPtr web_dom_exception_message(DOMException const*);
}

GC::Ref<DOMException> DOMException::create(Utf16FlyString name, Utf16String const& message)
{
    return *web_dom_exception_create(name.to_utf16_string().into_raw(), Utf16String { message }.into_raw());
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

// The pending JavaScript exception of the Rust bindings, see Bindings/Rust/src/bindings/pending_exception.rs.
extern "C" {
void web_bindings_discard_pending_exception();
FlatPtr web_bindings_pending_exception_message();
}

namespace Web::WebIDL {

void discard_exception(Exception const& exception)
{
    if (exception.has<PendingJavaScriptException>())
        web_bindings_discard_pending_exception();
}

Utf16String pending_javascript_exception_message()
{
    return Utf16String::adopt_raw(web_bindings_pending_exception_message());
}

}
