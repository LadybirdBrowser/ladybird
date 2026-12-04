/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Alexander Narsudinov <a.narsudinov@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/NamedNodeMap.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(NamedNodeMap);

GC::Ref<NamedNodeMap> NamedNodeMap::create(Element& element)
{
    return GC::Heap::the().allocate<NamedNodeMap>(element);
}

NamedNodeMap::NamedNodeMap(Element& element)
    : m_core { .attribute_nodes = {}, .element = &element }
{
    // NB: libweb_rust finds the core of a map at this offset into its cell.
    static_assert(offsetof(NamedNodeMap, m_core) == RustFFI::NAMED_NODE_MAP_CORE_OFFSET);

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(NamedNodeMap, m_core) >= sizeof(Bindings::GCAllocatedWrappable));
    static_assert(sizeof(RustFFI::NamedNodeMapCore) == 24 && alignof(RustFFI::NamedNodeMapCore) == 8);
    static_assert(offsetof(RustFFI::NamedNodeMapCore, element) == 16);
}

NamedNodeMap::~NamedNodeMap()
{
    RustFFI::rust_dom_named_node_map_core_destroy(&m_core);
}

void NamedNodeMap::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    RustFFI::rust_dom_trace_named_node_map_core(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
}

size_t NamedNodeMap::length() const
{
    return associated_element().attribute_list_size();
}

// https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names%E2%91%A0
Vector<Utf16FlyString> NamedNodeMap::supported_property_names() const
{
    // NB: libweb_rust runs the steps, see Rust/src/dom/attr.rs, and hands over the names the attribute list holds.
    Vector<size_t> raw_names;
    raw_names.resize(length());
    auto count = RustFFI::rust_dom_named_node_map_supported_property_names(&associated_element(), raw_names.data());
    Vector<Utf16FlyString> names;
    names.ensure_capacity(count);
    for (size_t index = 0; index < count; ++index)
        names.unchecked_append(Utf16FlyString::from_raw(raw_names[index]));
    return names;
}

// AD-HOC: DOM lists only lowercase property names for HTML elements in HTML documents, but sites also read
// attributes by mixed-case names. Apply the same lookup as getNamedItem() when looking up a single property.
bool NamedNodeMap::is_supported_property_name(Utf16FlyString const& name) const
{
    return associated_element().find_attribute_index(name).has_value();
}

static Attr* as_attr(Node const* node)
{
    return static_cast<Attr*>(const_cast<Node*>(node));
}

// https://dom.spec.whatwg.org/#dom-namednodemap-item
GC::Ptr<Attr> NamedNodeMap::item(u32 index) const
{
    // NB: libweb_rust runs the method steps, see Rust/src/dom/attr.rs, as for the method below.
    return as_attr(RustFFI::rust_dom_named_node_map_item(&associated_element(), index));
}

// https://dom.spec.whatwg.org/#dom-namednodemap-getnameditem
GC::Ptr<Attr> NamedNodeMap::get_named_item(Utf16FlyString const& qualified_name) const
{
    // The getNamedItem(qualifiedName) method steps are to return the result of getting an attribute given qualifiedName
    // and element.
    return as_attr(RustFFI::rust_dom_named_node_map_attribute_node_by_name(&associated_element(), qualified_name.raw_identity(), RustFFI::GetOrRemove::Get));
}

void NamedNodeMap::move_attribute_nodes_to_document(Badge<Element>, Document& document)
{
    for (auto const& attribute : attribute_nodes())
        attribute->set_document(Badge<NamedNodeMap> {}, document);
}

}
