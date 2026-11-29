/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Rootable.h>
#include <LibWeb/DOM/Node.h>
#include <LibWeb/DOM/RootedNodeList.h>

namespace Web::DOM {

// NB: The Rust definition of the core asserts the same layout.
static_assert(sizeof(RustFFI::RootedNodeListCore) == 24 && alignof(RustFFI::RootedNodeListCore) == 8);

RootedNodeList::~RootedNodeList()
{
    RustFFI::rust_dom_rooted_node_list_destroy(&m_core);
}

void RootedNodeList::gather_roots(HashMap<GC::Cell*, GC::HeapRoot>& roots) const
{
    for (size_t index = 0; index < m_core.length; ++index)
        GC::Detail::gather_root(roots, m_core.nodes[index], GC::HeapRoot::Type::RootVector);
}

// The root of the lists of nodes that Rust code makes in frames of its own, which it keeps on a stack of its own.
class RustRootedNodeLists final : public GC::RootVectorBase {
    AK_ALLOC_WITH_KMALLOC;

public:
    virtual void gather_roots(HashMap<GC::Cell*, GC::HeapRoot>& roots) const override
    {
        for (auto const* list = RustFFI::rust_dom_rust_rooted_node_lists(); list; list = list->next) {
            for (size_t index = 0; index < list->core.length; ++index)
                GC::Detail::gather_root(roots, list->core.nodes[index], GC::HeapRoot::Type::RootVector);
        }
    }
};

void register_rust_rooted_node_lists()
{
    // NB: The root lives as long as the heap of the main thread, which lives as long as the process.
    static RustRootedNodeLists* s_root = nullptr;
    VERIFY(!s_root);
    s_root = new RustRootedNodeLists;
}

}
