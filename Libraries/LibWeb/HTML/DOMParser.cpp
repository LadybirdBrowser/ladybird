/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/DOMParser.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/XMLDocument.h>
#include <LibWeb/HTML/DOMParser.h>
#include <LibWeb/HTML/HTMLDocument.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(DOMParser);

GC::Ref<DOMParser> DOMParser::create()
{
    return GC::Heap::the().allocate<DOMParser>();
}

DOMParser::~DOMParser() = default;

extern "C" {

// Called by the Rust bindings of DOMParser, see Bindings/Rust/src/html/dom_parser.rs.
WEB_API DOMParser* web_html_dom_parser_create_for_constructor();
WEB_API DOM::Document* web_html_dom_parser_parse_from_string(EnvironmentSettingsObject* relevant_settings_object, FlatPtr compliant_string, Bindings::DOMParserSupportedType);

DOMParser* web_html_dom_parser_create_for_constructor()
{
    return DOMParser::create().ptr();
}

// NB: DOMParserSupportedType in Bindings/Rust/src/html/dom_parser.rs has the values of these types.
static_assert(to_underlying(Bindings::DOMParserSupportedType::Text_Html) == 0);
static_assert(to_underlying(Bindings::DOMParserSupportedType::Text_Xml) == 1);
static_assert(to_underlying(Bindings::DOMParserSupportedType::Application_Xml) == 2);
static_assert(to_underlying(Bindings::DOMParserSupportedType::Application_XhtmlXml) == 3);
static_assert(to_underlying(Bindings::DOMParserSupportedType::Image_SvgXml) == 4);

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#dom-domparser-parsefromstring
// NB: relevant_settings_object is the relevant settings object of this, and compliant_string the result of step 1, which
//     the Rust bindings run.
DOM::Document* web_html_dom_parser_parse_from_string(EnvironmentSettingsObject* relevant_settings_object, FlatPtr raw_compliant_string, Bindings::DOMParserSupportedType type)
{
    auto const compliant_string = Utf16String::from_raw(raw_compliant_string);

    // 2. Let document be a new Document, whose content type is type and url is this's relevant global object's associated Document's URL.
    GC::Ptr<DOM::Document> document;
    auto* window = as_if<Window>(relevant_settings_object->global_object_impl());
    VERIFY(window);
    auto& associated_document = window->associated_document();

    // 3. Switch on type:
    if (type == Bindings::DOMParserSupportedType::Text_Html) {
        // -> "text/html"
        document = HTML::HTMLDocument::create(associated_document.page(), associated_document.relevant_global_event_target(), associated_document.url());
        document->set_content_type(Bindings::idl_enum_to_string(type));
        document->set_document_type(DOM::Document::Type::HTML);

        // 1. Parse HTML from a string given document and compliantString.
        document->parse_html_from_a_string(compliant_string.utf16_view());
    } else {
        // -> Otherwise
        // AD-HOC: Creating an XMLDocument for the XML types matches the behavior of existing browsers.
        // Spec issue: https://github.com/whatwg/html/issues/11372
        document = DOM::XMLDocument::create(associated_document.page(), associated_document.relevant_global_event_target(), associated_document.url());
        document->set_content_type(Bindings::idl_enum_to_string(type));
        document->set_document_type(DOM::Document::Type::XML);

        // 1. Create an XML parser parse, associated with document, and with XML scripting support disabled.
        auto const utf8_complaint_string = compliant_string.to_utf8_but_should_be_ported_to_utf16();
        // 2. Parse compliantString using parser.
        auto error = XMLParser::parse_document(*document, utf8_complaint_string, XMLScriptingSupport::Disabled, PreserveXMLComments::Yes);
        // 3. If the previous step resulted in an XML well-formedness or XML namespace well-formedness error, then:
        if (error.has_value()) {
            // NOTE: The XML parsing can produce nodes before it hits an error, just remove them.
            // 1. Assert: document has no child nodes.
            document->remove_all_children(true);
            // 2. Let root be the result of creating an element given document, "parsererror", and "http://www.mozilla.org/newlayout/xml/parsererror.xml".
            auto root = DOM::create_element(*document, "parsererror"_utf16_fly_string, "http://www.mozilla.org/newlayout/xml/parsererror.xml"_utf16_fly_string).release_value_but_fixme_should_propagate_errors();
            // FIXME: 3. Optionally, add attributes or children to root to describe the nature of the parsing error.
            // 4. Append root to document.
            MUST(document->append_child(*root));
        }
    }

    // AD-HOC: Setting the origin to match that of the associated document matches the behavior of existing browsers
    //         and avoids a crash, since we expect the origin to always be set.
    // Spec issue: https://github.com/whatwg/html/issues/11429
    document->set_origin(associated_document.origin());

    // 3. Return document.
    return document.ptr();
}
}

}
