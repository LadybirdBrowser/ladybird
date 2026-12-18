/*
 * Copyright (c) 2020, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/WeakHashSet.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/ParentNode.h>
#include <LibWeb/DOM/RootedNodeList.h>
#include <LibWeb/DOM/SelectorQuery.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/Dump.h>
#include <LibWeb/Namespace.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::DOM {

ParentNode::ParentNode(VtableProbe probe)
    : Node(probe)
{
    // NB: libweb_rust reads a ParentNode as the ParentNodePrefix it starts with, which holds no fields of its own.
    static_assert(sizeof(ParentNode) == sizeof(RustFFI::ParentNodePrefix));
    static_assert(sizeof(ParentNode) == sizeof(Node));
}

ParentNode::ParentNode(RustMadePrefix prefix)
    : Node(prefix)
{
}

// https://dom.spec.whatwg.org/#dom-parentnode-queryselector
WebIDL::ExceptionOr<GC::Ptr<Element>> ParentNode::query_selector(Utf16String const& selector_text)
{
    // The querySelector(selectors) method steps are to return the first result of running scope-match a selectors string selectors against this,
    // if the result is not an empty list; otherwise null.

    // Scope-match step 1. Let s be the result of parse a selector selectors.
    auto query = document().selector_query_for(selector_text);

    // Scope-match step 2. If s is failure, then throw a "SyntaxError" DOMException.
    if (!query)
        return WebIDL::SyntaxError::create("Failed to parse selector"_utf16);

    // Scope-match step 3. Return the result of match a selector against a tree with s and node’s root using scoping root node.
    return query->query_first(*this);
}

// https://dom.spec.whatwg.org/#dom-parentnode-queryselectorall
WebIDL::ExceptionOr<GC::Ref<NodeList>> ParentNode::query_selector_all(Utf16String const& selector_text)
{
    // The querySelectorAll(selectors) method steps are to return the static result of running scope-match a selectors string selectors against this.

    // Scope-match step 1. Let s be the result of parse a selector selectors.
    auto query = document().selector_query_for(selector_text);

    // Scope-match step 2. If s is failure, then throw a "SyntaxError" DOMException.
    if (!query)
        return WebIDL::SyntaxError::create("Failed to parse selector"_utf16);

    // Scope-match step 3. Return the result of match a selector against a tree with s and node’s root using scoping root node.
    return query->query_all(*this);
}

GC::Ptr<Element> ParentNode::first_element_child()
{
    return first_child_of_type<Element>();
}

// NB: ParentNode::move_before() is defined in Node.cpp.

void elements_with_id(Node const& scope_root, Utf16View id, InTreeOrder in_tree_order, RootedNodeList& result)
{
    if (id.has_latin1_storage())
        RustFFI::rust_dom_elements_with_id(&scope_root, id.latin1_span().data(), nullptr, id.length_in_code_units(), in_tree_order == InTreeOrder::Yes, &result.core());
    else
        RustFFI::rust_dom_elements_with_id(&scope_root, nullptr, reinterpret_cast<u16 const*>(id.utf16_span().data()), id.length_in_code_units(), in_tree_order == InTreeOrder::Yes, &result.core());
}

GC::Ptr<Element> ParentNode::get_element_by_id(Utf16View id) const
{
    // NB: libweb_rust looks the ID up, see Rust/src/dom/id_map.rs.
    auto const* element = id.has_latin1_storage()
        ? RustFFI::rust_dom_get_element_by_id(this, id.latin1_span().data(), nullptr, id.length_in_code_units())
        : RustFFI::rust_dom_get_element_by_id(this, nullptr, reinterpret_cast<u16 const*>(id.utf16_span().data()), id.length_in_code_units());
    return static_cast<Element*>(const_cast<Node*>(element));
}

}
