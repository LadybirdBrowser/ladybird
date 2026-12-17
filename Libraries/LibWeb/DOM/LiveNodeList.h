/*
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibGC/Function.h>
#include <LibGC/WeakContainer.h>
#include <LibWeb/DOM/NodeList.h>
#include <LibWeb/DOM/RustFFI.h>

namespace Web::DOM {

class Document;

// NB: libweb_rust walks the subtree and keeps the list's state, see Rust/src/dom/collection.rs.
class LiveNodeList
    : public NodeList
    , public GC::WeakContainer {
    WEB_NON_IDL_WRAPPABLE(LiveNodeList, NodeList);
    GC_DECLARE_ALLOCATOR(LiveNodeList);

public:
    enum class Scope : u8 {
        Children = to_underlying(RustFFI::CollectionScope::Children),
        Descendants = to_underlying(RustFFI::CollectionScope::Descendants),
    };

    [[nodiscard]] static GC::Ref<NodeList> create(Node const& root, Scope, RustFFI::CollectionFilter, Optional<Utf16FlyString> name = {});
    // A list of the children of root, as Node::child_nodes() returns it.
    [[nodiscard]] static GC::Ref<NodeList> create_child_nodes(Node const& root);
    // NB: The core forgets the nodes the collection found when the collection is swept, not when it is finalized, as
    //     the C++ members that held them did, so that the finalizer of another dead cell can still read them.
    GC_ALLOW_CELL_DESTRUCTOR virtual ~LiveNodeList() override;

    virtual u32 length() const override;
    virtual Node const* item(u32 index) const override;

protected:
    LiveNodeList(Node const& root, Scope, RustFFI::CollectionFilter, Optional<Utf16FlyString> name = {});

private:
    virtual void visit_edges(GC::Cell::Visitor&) override;

    // ^GC::WeakContainer
    virtual GC::Cell const& owner_cell(Badge<GC::Heap>) const override;
    virtual void remove_dead_cells(Badge<GC::Heap>) override;

    // https://dom.spec.whatwg.org/#concept-collection
    // NB: libweb_rust reads and writes this in place, see Rust/src/dom/collection.rs.
    mutable RustFFI::CollectionCore m_core {};
    RustFFI::CollectionNames m_names;
};

}
