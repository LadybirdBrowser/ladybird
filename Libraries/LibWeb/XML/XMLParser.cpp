/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/HTMLMediaElement.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web {

extern "C" {
// Defined in Rust/src/html/xml_parser.rs.
bool rust_xml_parse_document(DOM::Document&, ReadonlyBytes source, XMLScriptingSupport, bool preserve_comments, size_t& error);
DOM::DocumentFragment* rust_xml_parse_fragment(DOM::Element& context, DOM::Document&, RustFfiHtmlUtf16View input, size_t& error);
}

Optional<Utf16String> XMLParser::parse_document(DOM::Document& document, StringView source, XMLScriptingSupport scripting_support, PreserveXMLComments preserve_comments)
{
    HTML::Parser::rust_html_update_the_current_document_readiness(document, HTML::DocumentReadyState::Loading);
    document.set_source(Utf16String::from_utf8_with_replacement_character(source));

    size_t error = 0;
    if (rust_xml_parse_document(document, source.bytes(), scripting_support, preserve_comments == PreserveXMLComments::Yes, error))
        return {};
    return Utf16String::adopt_raw(error);
}

// https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
// NB: Rust/src/html/xml_parser.rs runs steps 3 to 12.
WebIDL::ExceptionOr<GC::Ref<DOM::DocumentFragment>> XMLParser::parse_fragment(Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>> target, Utf16View input)
{
    // 1. Let context be target if target is an Element; otherwise target's host.
    auto* context = target.has<GC::Ref<DOM::Element>>()
        ? target.get<GC::Ref<DOM::Element>>().ptr()
        : target.get<GC::Ref<DOM::DocumentFragment>>()->host();

    // 2. Assert: context is non-null.
    VERIFY(context);

    auto& context_document = context->document();
    auto document = DOM::Document::create(context_document.page(), context_document.relevant_global_event_target());
    document->set_document_type(DOM::Document::Type::XML);

    size_t error = 0;
    auto* fragment = rust_xml_parse_fragment(*context, document, HTML::utf16_view_to_ffi(input), error);
    if (!fragment)
        return WebIDL::SyntaxError::create(Utf16String::adopt_raw(error));
    return GC::Ref { *fragment };
}

void web_xml_parser_did_create_element(DOM::Element& element, DOM::Document& document, bool has_disabled_attribute)
{
    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    // When a media element is created by an HTML parser or XML parser, the user agent must set the element's
    // blocked-on-parser flag to true.
    if (auto* media_element = as_if<HTML::HTMLMediaElement>(element))
        media_element->set_blocked_on_parser();

    // AD-HOC: Let <link> elements know which document they were originally parsed for.
    //         This is used for the script-blocking and render-blocking logic.
    if (auto* link_element = as_if<HTML::HTMLLinkElement>(element)) {
        link_element->set_parser_document(XMLParser::badge(), document);
        link_element->set_was_enabled_when_created_by_parser(XMLParser::badge(), !has_disabled_attribute);
    }
}

void web_xml_parser_media_element_popped(HTML::HTMLMediaElement& element)
{
    element.did_pop_off_parser_stack_of_open_elements();
}

void web_xml_parser_perform_a_microtask_checkpoint()
{
    HTML::perform_a_microtask_checkpoint();
}

void web_xml_parser_spin_the_event_loop_until_script_is_ready(DOM::Document& document, DOM::Element& script)
{
    HTML::main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { document }, script), [](GC::Ref<DOM::Document>& document, DOM::Element& script) {
        return !DOM::RustFFI::rust_html_has_a_style_sheet_that_is_blocking_scripts(document.ptr()) && DOM::RustFFI::rust_html_script_element_is_ready_to_be_parser_executed(&script);
    }));
}

}
