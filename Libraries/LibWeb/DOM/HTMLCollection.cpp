/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/ParentNode.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/collection.rs.
void* web_dom_create_collection(Node* root, RustFFI::CollectionScope, RustFFI::CollectionFilter, u8 flags, FlatPtr name, FlatPtr other_name, ReadonlySpan<Utf16FlyString> class_names);
}

GC::Ref<HTMLCollection> HTMLCollection::create(ParentNode& root, Scope scope, Filter const& filter)
{
    auto raw_name = [](Optional<Utf16FlyString> const& name) -> FlatPtr { return name.has_value() ? name->raw_identity() : 0; };
    auto* collection = web_dom_create_collection(
        &root,
        static_cast<RustFFI::CollectionScope>(to_underlying(scope)),
        filter.filter,
        filter.in_quirks_mode ? RustFFI::COLLECTION_IN_QUIRKS_MODE : 0,
        raw_name(filter.name),
        raw_name(filter.other_name),
        filter.class_names.span());
    return GC::Ref { *static_cast<HTMLCollection*>(collection) };
}

// https://dom.spec.whatwg.org/#dom-htmlcollection-length
u32 HTMLCollection::length() const
{
    return RustFFI::rust_dom_collection_length(this);
}

// https://dom.spec.whatwg.org/#dom-htmlcollection-item
Element* HTMLCollection::item(u32 index) const
{
    return static_cast<Element*>(const_cast<Node*>(RustFFI::rust_dom_collection_item(this, index)));
}

}
