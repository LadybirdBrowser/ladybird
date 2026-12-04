/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/RustSerialization.h>
#include <LibWeb/CSS/StyleSheetList.h>
#include <LibWeb/DOM/BindingsGlue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/CustomElements/CustomStateSet.h>
#include <LibWeb/HTML/HTMLElement.h>
#include <LibWeb/HTML/HTMLSlotElement.h>

// NB: The engine functions that the Rust bindings of the members that several node interfaces share, those of the
//     ParentNode and DocumentOrShadowRoot mixins among them, call. The Rust bindings check the this value and pass the
//     start of its cell, the DOM::Node.

namespace Web::DOM {

// The elements of a node that web_dom_node_element() reads.
enum class NodeElement : u8 {
    Active,
    Fullscreen,
    PictureInPicture,
    AssignedSlot,
};

// The objects of a node that web_dom_node_object() reads.
enum class NodeObject : u8 {
    CustomElementRegistry,
    StyleSheets,
    Children,
    ChildNodes,
    Labels,
    CustomStateSet,
};

// The collections of the elements of a node that web_dom_node_collection() makes.
enum class NodeCollection : u8 {
    TagName,
    TagNameNS,
    ClassName,
    Name,
};

static JSCompletion completion_of(JS::VM& vm, WebIDL::ExceptionOr<JS::Value> result)
{
    return Bindings::completion_to_abi(*vm.current_realm(), move(result));
}

extern "C" {

// Called by the Rust bindings of the node interfaces.
Element* web_dom_node_element(Node*, NodeElement);
void* web_dom_node_object(Node*, NodeObject);
GC::Cell* web_dom_node_collection(Node*, NodeCollection, bool has_first, FlatPtr first, FlatPtr second);
JSValue web_dom_node_adopted_style_sheets(Node*);
JSCompletion web_dom_node_set_adopted_style_sheets(Node*, JSValue);
JSCompletion web_dom_parent_node_move_before(Node*, Node* node, Node* child);
JSCompletion web_dom_parent_node_query_selector(Node*, FlatPtr selectors, bool all, GC::Cell** result);
Element* web_dom_node_element_from_point(Node*, double x, double y);
void web_dom_node_elements_from_point(Node*, double x, double y, void* context, void (*append)(void*, Element*));

Element* web_dom_node_element_from_point(Node* node, double x, double y)
{
    if (auto* document = as_if<Document>(*node))
        return const_cast<Element*>(document->element_from_point(x, y));
    return const_cast<Element*>(as<ShadowRoot>(*node).element_from_point(x, y));
}

void web_dom_node_elements_from_point(Node* node, double x, double y, void* context, void (*append)(void*, Element*))
{
    auto elements = [&] {
        if (auto* document = as_if<Document>(*node))
            return document->elements_from_point(x, y);
        return as<ShadowRoot>(*node).elements_from_point(x, y);
    }();
    for (auto& element : elements)
        append(context, element.ptr());
}

Element* web_dom_node_element(Node* node, NodeElement which)
{
    if (which == NodeElement::AssignedSlot) {
        if (auto* element = as_if<Element>(*node))
            return element->assigned_slot().ptr();
        return as<Text>(*node).assigned_slot().ptr();
    }
    if (auto* document = as_if<Document>(*node)) {
        switch (which) {
        case NodeElement::Active:
            return const_cast<Element*>(document->active_element());
        case NodeElement::Fullscreen:
            return document->retargeted_fullscreen_element().ptr();
        case NodeElement::PictureInPicture:
            return document->retargeted_picture_in_picture_element().ptr();
        case NodeElement::AssignedSlot:
            break;
        }
        VERIFY_NOT_REACHED();
    }
    auto& shadow_root = as<ShadowRoot>(*node);
    switch (which) {
    case NodeElement::Active:
        return shadow_root.active_element().ptr();
    case NodeElement::Fullscreen:
        return shadow_root.retargeted_fullscreen_element().ptr();
    case NodeElement::PictureInPicture:
        return shadow_root.retargeted_picture_in_picture_element().ptr();
    case NodeElement::AssignedSlot:
        break;
    }
    VERIFY_NOT_REACHED();
}

void* web_dom_node_object(Node* node, NodeObject which)
{
    switch (which) {
    case NodeObject::CustomElementRegistry:
        if (auto* document = as_if<Document>(*node))
            return document->custom_element_registry().ptr();
        if (auto* shadow_root = as_if<ShadowRoot>(*node))
            return shadow_root->custom_element_registry().ptr();
        return as<Element>(*node).custom_element_registry().ptr();
    case NodeObject::StyleSheets:
        if (auto* document = as_if<Document>(*node))
            return Bindings::style_sheets(*document).ptr();
        return Bindings::style_sheets(as<ShadowRoot>(*node)).ptr();
    case NodeObject::Children:
        return as<ParentNode>(*node).children().ptr();
    case NodeObject::ChildNodes:
        return node->child_nodes().ptr();
    case NodeObject::Labels:
        return as<HTML::HTMLElement>(*node).labels().ptr();
    case NodeObject::CustomStateSet:
        return static_cast<Bindings::RustInterfaceCell*>(&as<Element>(*node).ensure_custom_state_set());
    }
    VERIFY_NOT_REACHED();
}

GC::Cell* web_dom_node_collection(Node* node, NodeCollection which, bool has_first, FlatPtr first, FlatPtr second)
{
    auto& parent_node = as<ParentNode>(*node);
    switch (which) {
    case NodeCollection::TagName:
        return parent_node.get_elements_by_tag_name(Utf16FlyString { Utf16String::from_raw(first) }).ptr();
    case NodeCollection::TagNameNS: {
        Optional<Utf16FlyString> namespace_;
        if (has_first)
            namespace_ = Utf16FlyString { Utf16String::from_raw(first) };
        return parent_node.get_elements_by_tag_name_ns(move(namespace_), Utf16FlyString { Utf16String::from_raw(second) }).ptr();
    }
    case NodeCollection::ClassName:
        return parent_node.get_elements_by_class_name(Utf16String::from_raw(first)).ptr();
    case NodeCollection::Name:
        return as<Document>(*node).get_elements_by_name(Utf16String::from_raw(first)).ptr();
    }
    VERIFY_NOT_REACHED();
}

JSValue web_dom_node_adopted_style_sheets(Node* node)
{
    if (auto* document = as_if<Document>(*node))
        return JS::HostABI::value_to_abi(Bindings::adopted_style_sheets(*document));
    return JS::HostABI::value_to_abi(Bindings::adopted_style_sheets(as<ShadowRoot>(*node)));
}

JSCompletion web_dom_node_set_adopted_style_sheets(Node* node, JSValue value)
{
    auto new_value = JS::HostABI::value_from_abi(value);
    auto result = [&] {
        if (auto* document = as_if<Document>(*node))
            return Bindings::set_adopted_style_sheets(*document, new_value);
        return Bindings::set_adopted_style_sheets(as<ShadowRoot>(*node), new_value);
    }();
    if (result.is_exception())
        return completion_of(node->vm(), result.release_error());
    return completion_of(node->vm(), JS::js_undefined());
}

JSCompletion web_dom_parent_node_move_before(Node* parent, Node* node, Node* child)
{
    auto result = as<ParentNode>(*parent).move_before(*node, child);
    if (result.is_exception())
        return completion_of(parent->vm(), result.release_error());
    return completion_of(parent->vm(), JS::js_undefined());
}

JSCompletion web_dom_parent_node_query_selector(Node* node, FlatPtr raw_selectors, bool all, GC::Cell** result)
{
    *result = nullptr;
    auto& parent_node = as<ParentNode>(*node);
    auto selectors = Utf16String::from_raw(raw_selectors);
    if (all) {
        auto node_list = parent_node.query_selector_all(selectors);
        if (node_list.is_exception())
            return completion_of(node->vm(), node_list.release_error());
        *result = node_list.release_value().ptr();
    } else {
        auto element = parent_node.query_selector(selectors);
        if (element.is_exception())
            return completion_of(node->vm(), element.release_error());
        *result = element.release_value().ptr();
    }
    return completion_of(node->vm(), JS::js_undefined());
}
}

}
