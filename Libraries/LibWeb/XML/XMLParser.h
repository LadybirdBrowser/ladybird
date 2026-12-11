/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/Optional.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web {

// https://html.spec.whatwg.org/multipage/xhtml.html#xml-scripting-support
enum class XMLScriptingSupport : u8 {
    Disabled,
    Enabled,
};

enum class PreserveXMLComments : u8 {
    No,
    Yes,
};

extern "C" {
DOM::Element* web_xml_parser_create_element(DOM::Document&, DOM::Node* intended_parent, HTML::CustomElementRegistry* looked_up_registry, size_t local_name, size_t namespace_, size_t prefix, size_t is, bool will_execute_script, bool scripting_enabled, bool has_disabled_attribute, bool keep_registry_null);
void web_xml_parser_element_popped(DOM::Element&, DOM::Document&, bool scripting_enabled);
}

// The XML parser, which Rust/src/html/xml_parser.rs runs.
class XMLParser {
public:
    // Parses source, which is UTF-8, into document. Returns a description of the error if the document is not
    // well-formed or not namespace-well-formed.
    static Optional<Utf16String> parse_document(DOM::Document&, StringView source, XMLScriptingSupport, PreserveXMLComments);

    // https://html.spec.whatwg.org/multipage/xhtml.html#parsing-xhtml-fragments
    static WebIDL::ExceptionOr<GC::Ref<DOM::DocumentFragment>> parse_fragment(Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>> target, Utf16View markup);

private:
    friend DOM::Element* web_xml_parser_create_element(DOM::Document&, DOM::Node*, HTML::CustomElementRegistry*, size_t, size_t, size_t, size_t, bool, bool, bool, bool);
    friend void web_xml_parser_element_popped(DOM::Element&, DOM::Document&, bool);

    static Badge<XMLParser> badge() { return {}; }
};

}
