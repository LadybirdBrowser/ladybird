/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/XMLDocument.h>
#include <LibWeb/HTML/HTMLDocument.h>

namespace Web::DOM {

extern "C" {
// Called by Bindings/Rust/src/dom/dom_implementation.rs.
XMLDocument* web_dom_implementation_new_xml_document(Document* associated_document);
HTML::HTMLDocument* web_dom_implementation_new_html_document(Document* associated_document);
}

XMLDocument* web_dom_implementation_new_xml_document(Document* associated_document)
{
    auto xml_document = Document::create<XMLDocument>(associated_document->page(), associated_document->relevant_global_event_target());
    xml_document->set_ready_for_post_load_tasks(true);
    return xml_document.ptr();
}

HTML::HTMLDocument* web_dom_implementation_new_html_document(Document* associated_document)
{
    auto html_document = Document::create<HTML::HTMLDocument>(associated_document->page(), associated_document->relevant_global_event_target());
    html_document->set_document_type(Document::Type::HTML);
    html_document->set_ready_for_post_load_tasks(true);
    return html_document.ptr();
}

}
