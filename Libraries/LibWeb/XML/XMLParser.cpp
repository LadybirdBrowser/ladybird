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
#include <LibWeb/HTML/HTMLOrSVGScriptElement.h>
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
    document.update_readiness(HTML::DocumentReadyState::Loading);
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

DOM::Element* web_xml_parser_create_element(DOM::Document& document, DOM::Node* intended_parent, HTML::CustomElementRegistry* looked_up_registry, size_t local_name, size_t namespace_, size_t prefix, size_t is, bool will_execute_script, bool scripting_enabled, bool has_disabled_attribute, bool keep_registry_null)
{
    auto optional_fly_string = [](size_t raw) -> Optional<Utf16FlyString> {
        if (!raw)
            return {};
        return Utf16FlyString::from_raw(raw);
    };
    // NB: Rust gives the registry it looked up before any script could run, or intended_parent if it looked up none,
    //     in which case no script ran since and the lookup here gives the same registry.
    auto registry = intended_parent ? HTML::look_up_a_custom_element_registry(*intended_parent) : GC::Ptr<HTML::CustomElementRegistry> { looked_up_registry };
    if (keep_registry_null)
        registry = nullptr;
    auto element_or_error = DOM::create_element(document, Utf16FlyString::from_raw(local_name), optional_fly_string(namespace_), optional_fly_string(prefix), optional_fly_string(is), will_execute_script, registry);
    if (element_or_error.is_error())
        return nullptr;
    auto element = element_or_error.release_value();
    if (keep_registry_null)
        element->set_keep_custom_element_registry_null(true);

    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    // When a media element is created by an HTML parser or XML parser, the user agent must set the element's
    // blocked-on-parser flag to true.
    if (auto* media_element = as_if<HTML::HTMLMediaElement>(*element))
        media_element->set_blocked_on_parser();

    // When an XML parser with XML scripting support enabled creates a script element,
    // it must have its parser document set and its "force async" flag must be unset.
    // FIXME: If the parser was created as part of the XML fragment parsing algorithm, then the element must be marked as "already started" also.
    // AD-HOC: SVG script elements are processed like HTML script elements, since SVG defines them as equivalent.
    if (auto* script_element = as_if<HTML::HTMLOrSVGScriptElement>(*element); script_element && scripting_enabled) {
        script_element->set_parser_document(XMLParser::badge(), document);
        script_element->set_force_async(XMLParser::badge(), false);
    }

    // AD-HOC: Let <link> elements know which document they were originally parsed for.
    //         This is used for the script-blocking and render-blocking logic.
    if (auto* link_element = as_if<HTML::HTMLLinkElement>(*element)) {
        link_element->set_parser_document(XMLParser::badge(), document);
        link_element->set_was_enabled_when_created_by_parser(XMLParser::badge(), !has_disabled_attribute);
    }
    return element.ptr();
}

void web_xml_parser_element_popped(DOM::Element& element, DOM::Document& document, bool scripting_enabled)
{
    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    // When a media element is popped off the stack of open elements of an HTML parser or XML parser, the user agent
    // must honor user preferences for automatic text track selection, populate the list of pending text tracks, and set
    // the element's blocked-on-parser flag to false.
    if (auto* media_element = as_if<HTML::HTMLMediaElement>(element))
        media_element->did_pop_off_parser_stack_of_open_elements();

    // When an XML parser with XML scripting support enabled creates a script element, [...]
    // When the element's end tag is subsequently parsed,
    auto* script_element = as_if<HTML::HTMLOrSVGScriptElement>(element);
    if (!script_element || !scripting_enabled)
        return;

    // the user agent must perform a microtask checkpoint,
    HTML::perform_a_microtask_checkpoint();
    // and then prepare the script element.
    // AD-HOC: Set the script text value for Trusted Types as the HTML parser does, matching other engines.
    script_element->set_script_text_from_parser();
    script_element->prepare_script(XMLParser::badge());

    // If this causes there to be a pending parsing-blocking script, then the user agent must run the following steps:
    auto pending_parsing_blocking_script = document.pending_parsing_blocking_script();
    if (!pending_parsing_blocking_script)
        return;

    // 1. Block this instance of the XML parser, such that the event loop will not run tasks that invoke it.
    // NOTE: Noop.

    // 2. Spin the event loop until the parser's Document has no style sheet that is blocking scripts and the pending parsing-blocking script's "ready to be parser-executed" flag is set.
    if (document.has_a_style_sheet_that_is_blocking_scripts() || !pending_parsing_blocking_script->is_ready_to_be_parser_executed()) {
        HTML::main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { document }, pending_parsing_blocking_script->as_element()), [](GC::Ref<DOM::Document>& document, DOM::Element& script) {
            return !document->has_a_style_sheet_that_is_blocking_scripts() && as<HTML::HTMLOrSVGScriptElement>(script).is_ready_to_be_parser_executed();
        }));
    }

    // 3. Unblock this instance of the XML parser, such that tasks that invoke it can again be run.
    // NOTE: Noop.

    // 4. Execute the script element given by the pending parsing-blocking script.
    pending_parsing_blocking_script->execute_script();

    // 5. Set the pending parsing-blocking script to null.
    document.set_pending_parsing_blocking_script(nullptr);
}

}
