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
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web {

extern "C" {
// Defined in Rust/src/html/xml_parser.rs.
bool rust_xml_parse_document(DOM::Document&, ReadonlyBytes source, size_t& error);
}

Optional<Utf16String> XMLParser::parse_document(DOM::Document& document, StringView source)
{
    size_t error = 0;
    if (rust_xml_parse_document(document, source.bytes(), error))
        return {};
    return Utf16String::adopt_raw(error);
}

void web_xml_parser_spin_the_event_loop_until_script_is_ready(DOM::Document& document, DOM::Element& script)
{
    HTML::main_thread_event_loop().spin_until(GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { document }, script), [](GC::Ref<DOM::Document>& document, DOM::Element& script) {
        return document->active_parser_was_aborted()
            || (!DOM::RustFFI::rust_html_has_a_style_sheet_that_is_blocking_scripts(document.ptr()) && DOM::RustFFI::rust_html_script_element_is_ready_to_be_parser_executed(&script));
    }));
}

}
