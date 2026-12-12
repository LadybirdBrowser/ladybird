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
void web_xml_parser_did_create_element(DOM::Element&, DOM::Document&, bool has_disabled_attribute);
void web_xml_parser_media_element_popped(HTML::HTMLMediaElement&);
void web_xml_parser_perform_a_microtask_checkpoint();
void web_xml_parser_spin_the_event_loop_until_script_is_ready(DOM::Document&, DOM::Element& script);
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
    friend void web_xml_parser_did_create_element(DOM::Element&, DOM::Document&, bool);

    static Badge<XMLParser> badge() { return {}; }
};

}
