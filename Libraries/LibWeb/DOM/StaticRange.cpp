/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/StaticRange.h>

namespace Web::DOM {

extern "C" {

// Defined in Bindings/Rust/src/dom/static_range.rs.
void* web_dom_static_range_create(Node* start_container, u32 start_offset, Node* end_container, u32 end_offset);
}

GC::Ref<StaticRange> StaticRange::create(GC::Ref<Node> start_container, WebIDL::UnsignedLong start_offset, GC::Ref<Node> end_container, WebIDL::UnsignedLong end_offset)
{
    auto* range = web_dom_static_range_create(start_container.ptr(), start_offset, end_container.ptr(), end_offset);
    return GC::Ref { *static_cast<StaticRange*>(range) };
}

// https://dom.spec.whatwg.org/#staticrange-valid
bool StaticRange::is_valid() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/range.rs.
    return RustFFI::rust_dom_static_range_is_valid(this);
}

}
