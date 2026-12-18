/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/HTMLCollection.h>
#include <LibWeb/DOM/ParentNode.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/collection.rs.
Bindings::RustInterfaceCell* web_dom_create_collection(Node* root, RustFFI::CollectionScope, RustFFI::CollectionFilter, u8 flags, FlatPtr name);
}

GC::Ref<HTMLCollection> HTMLCollection::create(ParentNode& root, Scope scope, Filter const& filter)
{
    auto* collection = web_dom_create_collection(
        &root,
        static_cast<RustFFI::CollectionScope>(to_underlying(scope)),
        filter.filter,
        0,
        filter.name.has_value() ? filter.name->raw_identity() : 0);
    return GC::Ref { *static_cast<HTMLCollection*>(collection) };
}

}
