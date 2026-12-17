/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibJS/Runtime/ExternalMemory.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/DOM/StaticNodeList.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(StaticNodeList);

// NB: The getIntersectionList() and getEnclosureList() of SVGSVGElement return this, see
//     Bindings/Rust/src/svg/svgsvg_element.rs.
extern "C" NodeList* web_dom_create_empty_static_node_list();
NodeList* web_dom_create_empty_static_node_list()
{
    return StaticNodeList::create(ReadonlySpan<GC::Ref<Node>> {}).ptr();
}

GC::Ref<NodeList> StaticNodeList::create(ReadonlySpan<GC::Ref<Node>> nodes)
{
    return GC::Heap::the().allocate<StaticNodeList>(nodes);
}

GC::Ref<NodeList> StaticNodeList::create(GC::RootVector<GC::Ref<Node>>&& nodes)
{
    return GC::Heap::the().allocate<StaticNodeList>(move(nodes));
}

StaticNodeList::StaticNodeList(ReadonlySpan<GC::Ref<Node>> nodes)
    : NodeList(Storage::Static)
    , m_static_nodes(nodes)
{
    static_assert(offsetof(StaticNodeList, m_static_nodes) + decltype(m_static_nodes)::offset_of_size() == RustFFI::STATIC_NODE_LIST_LENGTH_OFFSET);
    static_assert(offsetof(StaticNodeList, m_static_nodes) + decltype(m_static_nodes)::offset_of_outline_buffer() == RustFFI::STATIC_NODE_LIST_ITEMS_OFFSET);
    static_assert(sizeof(GC::Ref<Node>) == sizeof(Node*));
}

StaticNodeList::StaticNodeList(Vector<GC::Ref<Node>>&& nodes)
    : NodeList(Storage::Static)
    , m_static_nodes(move(nodes))
{
}

StaticNodeList::~StaticNodeList() = default;

void StaticNodeList::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_static_nodes);
}

size_t StaticNodeList::external_memory_size() const
{
    return Base::external_memory_size() + JS::vector_external_memory_size(m_static_nodes);
}

// https://dom.spec.whatwg.org/#dom-nodelist-length
u32 StaticNodeList::length() const
{
    return m_static_nodes.size();
}

// https://dom.spec.whatwg.org/#dom-nodelist-item
Node const* StaticNodeList::item(u32 index) const
{
    // The item(index) method must return the indexth node in the collection. If there is no indexth node in the collection, then the method must return null.
    if (index >= m_static_nodes.size())
        return nullptr;
    return m_static_nodes[index].ptr();
}

}
