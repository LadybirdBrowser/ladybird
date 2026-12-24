/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/TagNames.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/html_insertion.rs.
bool web_html_insertion_parse_xml_fragment(DOM::RustFFI::HookException*, DOM::Node* target, FlatPtr markup, DOM::DocumentFragment** result);
bool web_html_insertion_node_document_is_xml_document(DOM::Node*);
bool web_html_insertion_create_body_element(DOM::RustFFI::HookException*, DOM::Node* node, DOM::Node* registry_node, DOM::Element** result);
void web_html_insertion_insert(DOM::Node* parent, DOM::Node* node, DOM::Node* child);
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

// NB: The result of creating an element given node's node document, "body", and the HTML namespace, with the custom
//     element registry looked up given registry_node if there is one.
bool web_html_insertion_create_body_element(DOM::RustFFI::HookException* exception, DOM::Node* node, DOM::Node* registry_node, DOM::Element** result)
{
    *result = nullptr;
    Variant<GC::Ptr<HTML::CustomElementRegistry>, DOM::Default> registry = DOM::Default {};
    if (registry_node)
        registry = HTML::look_up_a_custom_element_registry(*registry_node);
    auto element = DOM::create_element(node->document(), TagNames::body, Namespace::HTML, {}, {}, false, registry);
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

}
