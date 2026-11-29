/*
 * Copyright (c) 2021-2022, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

namespace Web::DOM {

// https://dom.spec.whatwg.org/#childnode
// NB: libweb_rust runs the method steps but those of remove(), see Rust/src/dom/node_mixins.rs.
template<typename NodeType>
class ChildNode {
public:
    // https://dom.spec.whatwg.org/#dom-childnode-before
    WebIDL::ExceptionOr<void> before(ReadonlySpan<Variant<GC::Ref<Node>, Utf16String>> nodes)
    {
        return static_cast<NodeType*>(this)->insert_nodes_or_strings(RustFFI::NodesOrStringsMethod::Before, nodes);
    }

    // https://dom.spec.whatwg.org/#dom-childnode-after
    WebIDL::ExceptionOr<void> after(ReadonlySpan<Variant<GC::Ref<Node>, Utf16String>> nodes)
    {
        return static_cast<NodeType*>(this)->insert_nodes_or_strings(RustFFI::NodesOrStringsMethod::After, nodes);
    }

    // https://dom.spec.whatwg.org/#dom-childnode-replacewith
    WebIDL::ExceptionOr<void> replace_with(ReadonlySpan<Variant<GC::Ref<Node>, Utf16String>> nodes)
    {
        return static_cast<NodeType*>(this)->insert_nodes_or_strings(RustFFI::NodesOrStringsMethod::ReplaceWith, nodes);
    }

    // https://dom.spec.whatwg.org/#dom-childnode-remove
    void remove_from_parent()
    {
        auto* node = static_cast<NodeType*>(this);

        // 1. If this’s parent is null, then return.
        if (!node->parent())
            return;

        // 2. Remove this.
        node->remove();
    }

protected:
    ChildNode() = default;
};

}
