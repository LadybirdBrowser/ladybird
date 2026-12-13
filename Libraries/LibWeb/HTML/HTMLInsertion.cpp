/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/TagNames.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/html_insertion.rs.
bool web_html_insertion_parse_xml_fragment(DOM::RustFFI::HookException*, DOM::Node* target, FlatPtr markup, DOM::DocumentFragment** result);
bool web_html_insertion_node_document_is_xml_document(DOM::Node*);
bool web_html_insertion_create_body_element(DOM::RustFFI::HookException*, DOM::Node* node, DOM::Element** result);
void web_html_insertion_insert(DOM::Node* parent, DOM::Node* node, DOM::Node* child);
bool web_html_insertion_replace_all_with_fast_parsed_html(DOM::Element*, FlatPtr markup);
}

using HTMLInsertionTarget = Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>>;

// NB: target is an Element or a DocumentFragment.
static HTMLInsertionTarget insertion_target(DOM::Node& target)
{
    if (auto* element = as_if<DOM::Element>(target))
        return GC::Ref { *element };
    return GC::Ref { as<DOM::DocumentFragment>(target) };
}

bool web_html_insertion_node_document_is_xml_document(DOM::Node* node)
{
    return node->document().is_xml_document();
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

// NB: The result of creating an element given node's node document, "body", and the HTML namespace.
bool web_html_insertion_create_body_element(DOM::RustFFI::HookException* exception, DOM::Node* node, DOM::Element** result)
{
    *result = nullptr;
    auto element = DOM::create_element(node->document(), TagNames::body, Namespace::HTML);
    if (!DOM::completed_normally(*exception, element))
        return false;
    *result = element.release_value().ptr();
    return true;
}

// https://dom.spec.whatwg.org/#concept-node-insert
void web_html_insertion_insert(DOM::Node* parent, DOM::Node* node, DOM::Node* child)
{
    parent->insert_before(*node, child);
}

// OPTIMIZATION: Markup the fast fragment parser supports needs no fragment. Inserting the parsed nodes directly runs
//               their insertion steps once and skips removing them from a fragment no one can observe. This returns
//               false, having changed nothing, for markup that the fast parser does not support.
bool web_html_insertion_replace_all_with_fast_parsed_html(DOM::Element* element, FlatPtr markup)
{
    auto html = Utf16String::from_raw(markup);
    GC::RootVector<GC::Ref<DOM::Node>> fast_parsed_nodes;
    if (!HTMLParser::try_parse_html_fragment_fast_into_detached_nodes(*element, html.utf16_view(), fast_parsed_nodes))
        return false;
    element->replace_all(move(fast_parsed_nodes));
    return true;
}

}
