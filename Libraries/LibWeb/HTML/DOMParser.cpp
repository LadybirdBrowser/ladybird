/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/XMLDocument.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/dom_parser.rs.
DOM::Document* web_html_dom_parser_new_document(DOM::Document* associated_document, bool is_html);
void web_html_dom_parser_parse_html(DOM::Document*, FlatPtr string);
bool web_html_dom_parser_parse_xml(DOM::Document*, FlatPtr string);
}

DOM::Document* web_html_dom_parser_new_document(DOM::Document* associated_document, bool is_html)
{
    if (is_html) {
        auto document = DOM::Document::create<HTMLDocument>(associated_document->page(), associated_document->relevant_global_event_target(), associated_document->url());
        document->set_document_type(DOM::Document::Type::HTML);
        return document.ptr();
    }
    // AD-HOC: Creating an XMLDocument for the XML types matches the behavior of existing browsers.
    // Spec issue: https://github.com/whatwg/html/issues/11372
    auto document = DOM::Document::create<DOM::XMLDocument>(associated_document->page(), associated_document->relevant_global_event_target(), associated_document->url());
    document->set_document_type(DOM::Document::Type::XML);
    return document.ptr();
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#parse-html-from-a-string
void web_html_dom_parser_parse_html(DOM::Document* document, FlatPtr string)
{
    auto const compliant_string = Utf16String::from_raw(string);
    document->parse_html_from_a_string(compliant_string);
}

// Answers whether the string was well-formed.
bool web_html_dom_parser_parse_xml(DOM::Document* document, FlatPtr string)
{
    // INTEROP: Firefox and WebKit replace lone surrogates in the DOM string before parsing the XML document.
    auto const utf8_string = Utf16String::from_raw(string).to_well_formed_utf8();
    auto error = XMLParser::parse_document(*document, utf8_string, XMLScriptingSupport::Disabled, PreserveXMLComments::Yes);
    if (!error.has_value())
        return true;

    // NOTE: The XML parsing can produce nodes before it hits an error, just remove them.
    document->remove_all_children(true);
    return false;
}

}
