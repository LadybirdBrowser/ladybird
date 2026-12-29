/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/html_insertion.rs.
bool web_html_insertion_parse_xml_fragment(DOM::RustFFI::HookException*, DOM::Node* target, FlatPtr markup, DOM::DocumentFragment** result);
}

using HTMLInsertionTarget = Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>>;

// NB: target is an Element or a DocumentFragment.
static HTMLInsertionTarget insertion_target(DOM::Node& target)
{
    if (auto* element = as_if<DOM::Element>(target))
        return GC::Ref { *element };
    return GC::Ref { as<DOM::DocumentFragment>(target) };
}

// https://html.spec.whatwg.org/multipage/xhtml.html#xml-fragment-parsing-algorithm
bool web_html_insertion_parse_xml_fragment(DOM::RustFFI::HookException* exception, DOM::Node* target, FlatPtr markup, DOM::DocumentFragment** result)
{
    *result = nullptr;
    auto html = Utf16String::from_raw(markup);
    auto fragment = XMLParser::parse_fragment(insertion_target(*target), html.utf16_view());
    if (!DOM::completed_normally(*exception, fragment))
        return false;
    *result = fragment.release_value().ptr();
    return true;
}

}
