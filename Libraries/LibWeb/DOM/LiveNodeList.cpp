/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/LiveNodeList.h>
#include <LibWeb/DOM/Node.h>

namespace Web::DOM {

GC_DEFINE_ALLOCATOR(LiveNodeList);

GC::Ref<NodeList> LiveNodeList::create(Node const& root, Scope scope, RustFFI::CollectionFilter filter, Optional<Utf16FlyString> name)
{
    return GC::Heap::the().allocate<LiveNodeList>(root, scope, filter, move(name));
}

GC::Ref<NodeList> LiveNodeList::create_child_nodes(Node const& root)
{
    return create(root, Scope::Children, RustFFI::CollectionFilter::All);
}

LiveNodeList::LiveNodeList(Node const& root, Scope scope, RustFFI::CollectionFilter filter, Optional<Utf16FlyString> name)
    : NodeList(Storage::Live)
    , GC::WeakContainer(heap())
    , m_names { .name = move(name), .other_name = {}, .class_names = {} }
{
    // NB: libweb_rust finds the core and the names of a list at these offsets into the list's cell.
    static_assert(offsetof(LiveNodeList, m_core) == RustFFI::COLLECTION_CORE_OFFSET);
    static_assert(offsetof(LiveNodeList, m_names) == RustFFI::COLLECTION_NAMES_OFFSET);

    // NB: The fields libweb_rust reads start after all of the base class, where every C++ ABI places them, and not in
    //     its tail padding, where only the Itanium ABI could.
    static_assert(offsetof(LiveNodeList, m_core) >= sizeof(Bindings::GCAllocatedWrappable));

    RustFFI::rust_dom_collection_construct_core(&m_core, &root, static_cast<RustFFI::CollectionScope>(to_underlying(scope)), filter, RustFFI::COLLECTION_OF_NODES);
}

LiveNodeList::~LiveNodeList()
{
    RustFFI::rust_dom_collection_forget_nodes(this);
}

void LiveNodeList::visit_edges(GC::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    RustFFI::rust_dom_trace_collection_core(&m_core, reinterpret_cast<GCVisitor*>(&visitor));
}

GC::Cell const& LiveNodeList::owner_cell(Badge<GC::Heap>) const
{
    return *this;
}

// NB: The list holds the nodes it found weakly. While the versions they were found at are current, they are all in the
//     tree below the root, which it keeps alive, so one that died means the list has to find them again anyway.
void LiveNodeList::remove_dead_cells(Badge<GC::Heap>)
{
    auto is_dead = [&](Node const* node) { return node && (!heap().is_live_cell(node) || !node->is_marked()); };
    bool found_dead_node = is_dead(m_core.cursor.ptr());
    for (u32 index = 0; m_core.list && !found_dead_node && index < m_core.length; ++index)
        found_dead_node = is_dead(m_core.list[index].ptr());
    if (found_dead_node)
        RustFFI::rust_dom_collection_forget_nodes(this);
}

// https://dom.spec.whatwg.org/#dom-nodelist-length
u32 LiveNodeList::length() const
{
    return RustFFI::rust_dom_collection_length(this);
}

// https://dom.spec.whatwg.org/#dom-nodelist-item
Node const* LiveNodeList::item(u32 index) const
{
    // The item(index) method must return the indexth node in the collection. If there is no indexth node in the collection, then the method must return null.
    if (index >= RustFFI::COLLECTION_LENGTH_UNKNOWN)
        return nullptr;
    return RustFFI::rust_dom_collection_item(this, index);
}

}
