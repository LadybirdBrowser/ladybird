/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/Page/RenderingStats.h>
#include <LibWeb/Selection/Selection.h>
#include <LibWeb/WebIDL/Promise.h>

// NB: The engine functions that the Rust bindings of the members of Document that read or change the state of the
//     document that C++ keeps call, see Bindings/Rust/src/dom/document.rs.

namespace Web::DOM {

// The objects of a document that web_dom_document_object() reads.
enum class DocumentObject : u8 {
    FontComputer,
    Selection,
};

extern "C" {

// Called by Bindings/Rust/src/dom/document.rs.
FlatPtr web_dom_document_cookie_string(Document*);
void web_dom_document_receive_set_cookie_string(Document*, FlatPtr set_cookie_string);
bool web_dom_document_set_design_mode(RustFFI::HookException*, Document*, FlatPtr value);
bool web_dom_document_picture_in_picture_enabled(Document*);
void* web_dom_document_object(Document*, DocumentObject);
HTML::WindowProxy* web_dom_document_default_view(Document*);
void web_dom_document_exit_picture_in_picture(Document*, WebIDL::Promise*);

// Called by Bindings/Rust/src/css/font_face_set.rs.
void web_css_record_loading_fonts(Document const&, size_t count);
bool web_css_fonts_are_pending_on_the_environment(Document const&, bool was_pending);

FlatPtr web_dom_document_cookie_string(Document* document)
{
    return document->cookie_string().to_raw_leaked();
}

void web_dom_document_receive_set_cookie_string(Document* document, FlatPtr set_cookie_string)
{
    document->receive_set_cookie_string(Utf16String::from_raw(set_cookie_string));
}

bool web_dom_document_set_design_mode(RustFFI::HookException* exception, Document* document, FlatPtr value)
{
    return completed_normally(*exception, document->set_design_mode(Utf16String::from_raw(value)));
}

bool web_dom_document_picture_in_picture_enabled(Document* document)
{
    return document->picture_in_picture_enabled();
}

void* web_dom_document_object(Document* document, DocumentObject which)
{
    switch (which) {
    case DocumentObject::FontComputer:
        return &document->font_computer();
    case DocumentObject::Selection:
        return document->get_selection().ptr();
    }
    VERIFY_NOT_REACHED();
}

void web_css_record_loading_fonts(Document const& document, size_t count)
{
    set_rendering_pending(document, RenderingPendingReason::FontLoads, count);
}

bool web_css_fonts_are_pending_on_the_environment(Document const& document, bool was_pending)
{
    // NB: A request can have started since the last rendering update, and a hidden document has no rendering updates.
    if (document.has_pending_style_sheet_requests())
        return true;
    if (document.hidden())
        return document.readiness() == HTML::DocumentReadyState::Loading;
    return was_pending;
}

// NB: The bindings convert the WindowProxy to the object that scripts of the realm of the call see for it.
HTML::WindowProxy* web_dom_document_default_view(Document* document)
{
    return document->default_view().ptr();
}

void web_dom_document_exit_picture_in_picture(Document* document, WebIDL::Promise* promise)
{
    document->exit_picture_in_picture(*promise);
}
}

}
