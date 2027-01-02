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
// Called by Bindings/Rust/src/clipboard/clipboard.rs.
bool web_clipboard_access_granted_by_embedder(Document*, bool write);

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

bool web_clipboard_access_granted_by_embedder(Document* document, bool write)
{
    auto access = document->clipboard_access_granted_by_embedder();
    return write ? access.write : access.read;
}
}

}
