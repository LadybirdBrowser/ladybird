/*
 * Copyright (c) 2020, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ParentNode.h>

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

GC::Ptr<Element> ParentNode::first_element_child()
{
    return first_child_of_type<Element>();
}

// NB: ParentNode::move_before() is defined in Node.cpp.

GC::Ptr<Element> ParentNode::get_element_by_id(Utf16View id) const
{
    // NB: libweb_rust looks the ID up, see Rust/src/dom/id_map.rs.
    auto const* element = id.has_latin1_storage()
        ? RustFFI::rust_dom_get_element_by_id(this, id.latin1_span().data(), nullptr, id.length_in_code_units())
        : RustFFI::rust_dom_get_element_by_id(this, nullptr, reinterpret_cast<u16 const*>(id.utf16_span().data()), id.length_in_code_units());
    return static_cast<Element*>(const_cast<Node*>(element));
}

}
