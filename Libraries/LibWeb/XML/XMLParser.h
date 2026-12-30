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

extern "C" {
void web_xml_parser_did_create_media_element(HTML::HTMLMediaElement&);
void web_xml_parser_media_element_popped(HTML::HTMLMediaElement&);
void web_xml_parser_perform_a_microtask_checkpoint();
void web_xml_parser_spin_the_event_loop_until_script_is_ready(DOM::Document&, DOM::Element& script);
}

// The XML parser, which Rust/src/html/xml_parser.rs runs.
class XMLParser {
public:
    // Parses source, which is UTF-8, into document, without scripting and comments. Returns a description of the error
    // if the document is not well-formed or not namespace-well-formed.
    static Optional<Utf16String> parse_document(DOM::Document&, StringView source);
};

}
