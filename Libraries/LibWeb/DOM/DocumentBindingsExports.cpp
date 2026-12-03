/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/HTMLHeadElement.h>

// NB: The engine functions that the Rust bindings of the members of Document that read the state of the document
//     that C++ keeps call, see Bindings/Rust/src/dom/document.rs.

namespace Web::DOM {

// The strings of a document that web_dom_document_string() reads.
enum class DocumentString : u8 {
    URL,
    CharacterSet,
    ContentType,
    Referrer,
    LastModified,
};

// The booleans of a document that web_dom_document_boolean() reads.
enum class DocumentBoolean : u8 {
    Hidden,
    HasFocus,
    Fullscreen,
    FullscreenEnabled,
};

// The elements of a document that web_dom_document_element() reads.
enum class DocumentElement : u8 {
    Head,
    ScrollingElement,
    RetargetedFullscreenElement,
};

extern "C" {

// Called by Bindings/Rust/src/dom/document.rs.
FlatPtr web_dom_document_string(Document*, DocumentString);
bool web_dom_document_boolean(Document*, DocumentBoolean);
Element* web_dom_document_element(Document*, DocumentElement);

FlatPtr web_dom_document_string(Document* document, DocumentString which)
{
    switch (which) {
    case DocumentString::URL:
        return document->url_string_for_bindings().to_raw_leaked();
    case DocumentString::CharacterSet:
        return document->character_set().to_raw_leaked();
    case DocumentString::ContentType:
        return document->content_type().to_utf16_string().to_raw_leaked();
    case DocumentString::Referrer:
        return Utf16String { document->referrer() }.to_raw_leaked();
    case DocumentString::LastModified:
        return document->last_modified().to_raw_leaked();
    }
    VERIFY_NOT_REACHED();
}

bool web_dom_document_boolean(Document* document, DocumentBoolean which)
{
    switch (which) {
    case DocumentBoolean::Hidden:
        return document->hidden();
    case DocumentBoolean::HasFocus:
        return document->has_focus_for_bindings();
    case DocumentBoolean::Fullscreen:
        return document->fullscreen();
    case DocumentBoolean::FullscreenEnabled:
        return document->fullscreen_enabled();
    }
    VERIFY_NOT_REACHED();
}

Element* web_dom_document_element(Document* document, DocumentElement which)
{
    switch (which) {
    case DocumentElement::Head:
        return const_cast<HTML::HTMLHeadElement*>(document->head());
    case DocumentElement::ScrollingElement:
        return const_cast<Element*>(document->scrolling_element().ptr());
    case DocumentElement::RetargetedFullscreenElement:
        return document->retargeted_fullscreen_element().ptr();
    }
    VERIFY_NOT_REACHED();
}
}

}
