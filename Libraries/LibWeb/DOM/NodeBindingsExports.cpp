/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentOrShadowRoot.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/HTMLElement.h>

// NB: The engine functions that the Rust bindings of the members that several node interfaces share, those of the
//     ParentNode and DocumentOrShadowRoot mixins among them, call. The Rust bindings check the this value and pass the
//     start of its cell, the DOM::Node.

namespace Web::DOM {

// The objects of a node that web_dom_node_object() reads.
enum class NodeObject : u8 {
    CustomElementRegistry,
};

extern "C" {

// Called by the Rust bindings of the node interfaces.
Element* web_dom_active_element(Node* document_or_shadow_root);
void* web_dom_node_object(Node*, NodeObject);
bool web_dom_parent_node_move_before(RustFFI::HookException*, Node*, Node* node, Node* child);

Element* web_dom_active_element(Node* document_or_shadow_root)
{
    if (auto* document = as_if<Document>(*document_or_shadow_root))
        return const_cast<Element*>(document->active_element());
    return calculate_active_element(as<ShadowRoot>(*document_or_shadow_root)).ptr();
}

void* web_dom_node_object(Node* node, NodeObject which)
{
    switch (which) {
    case NodeObject::CustomElementRegistry:
        return HTML::look_up_a_custom_element_registry(*node).ptr();
    }
    VERIFY_NOT_REACHED();
}

bool web_dom_parent_node_move_before(RustFFI::HookException* exception, Node* parent, Node* node, Node* child)
{
    auto result = as<ParentNode>(*parent).move_before(*node, child);
    return completed_normally(*exception, result);
}
}

}
