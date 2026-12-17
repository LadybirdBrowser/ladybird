/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/NodeList.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/collection.rs.
void* web_dom_create_collection(Node* root, RustFFI::CollectionScope, RustFFI::CollectionFilter, u8 flags, FlatPtr name, FlatPtr other_name, ReadonlySpan<Utf16FlyString> class_names);

// Defined in Bindings/Rust/src/dom/node_list.rs.
void* web_dom_create_static_node_list(ReadonlySpan<GC::Ref<Node>>);
}

GC::Ref<NodeList> NodeList::create_live(Node& root, RustFFI::CollectionScope scope, RustFFI::CollectionFilter filter, Optional<Utf16FlyString> const& name)
{
    auto* list = web_dom_create_collection(&root, scope, filter, RustFFI::COLLECTION_OF_NODES, name.has_value() ? name->raw_identity() : 0, 0, {});
    return GC::Ref { *static_cast<NodeList*>(list) };
}

GC::Ref<NodeList> NodeList::create_static(ReadonlySpan<GC::Ref<Node>> nodes)
{
    return GC::Ref { *static_cast<NodeList*>(web_dom_create_static_node_list(nodes)) };
}

// https://dom.spec.whatwg.org/#dom-nodelist-length
u32 NodeList::length() const
{
    return RustFFI::rust_dom_collection_length(this);
}

// https://dom.spec.whatwg.org/#dom-nodelist-item
Node const* NodeList::item(u32 index) const
{
    return RustFFI::rust_dom_collection_item(this, index);
}

}
