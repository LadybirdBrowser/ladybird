/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebIDL/Promise.h>

// NB: The engine functions that the Rust bindings of the members of Document that read or change the state of the
//     document that C++ keeps call, see Bindings/Rust/src/dom/document.rs.

namespace Web::DOM {

extern "C" {

// Called by Bindings/Rust/src/dom/document.rs.
FlatPtr web_dom_document_cookie_string(Document*);
void web_dom_document_receive_set_cookie_string(Document*, FlatPtr set_cookie_string);
GC::ForeignCell* web_dom_document_font_computer(Document*);
HTML::WindowProxy* web_dom_document_default_view(Document*);

FlatPtr web_dom_document_cookie_string(Document* document)
{
    return document->cookie_string().to_raw_leaked();
}

void web_dom_document_receive_set_cookie_string(Document* document, FlatPtr set_cookie_string)
{
    document->receive_set_cookie_string(Utf16String::from_raw(set_cookie_string));
}

GC::ForeignCell* web_dom_document_font_computer(Document* document)
{
    return &document->font_computer();
}

// NB: The bindings convert the WindowProxy to the object that scripts of the realm of the call see for it.
HTML::WindowProxy* web_dom_document_default_view(Document* document)
{
    return document->default_view().ptr();
}
}

}
