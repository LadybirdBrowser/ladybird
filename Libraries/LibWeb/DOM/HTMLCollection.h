/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibGC/Weak.h>
#include <LibGC/WeakContainer.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/ClassNames.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Forward.h>

namespace Web::Internals {

class Internals;

}

namespace Web::DOM {

// NOTE: HTMLCollection is in the DOM namespace because it's part of the DOM specification.

// This class implements a live, filtered view of a DOM subtree.
// NB: libweb_rust walks the subtree, matches the filter and keeps the collection's state, see
//     Rust/src/dom/collection.rs.

class HTMLCollection
    : public Bindings::GCAllocatedWrappable
    , public GC::WeakContainer {
    WEB_WRAPPABLE(HTMLCollection, Bindings::GCAllocatedWrappable);
    GC_DECLARE_ALLOCATOR(HTMLCollection);

public:
    enum class Scope : u8 {
        Children = to_underlying(RustFFI::CollectionScope::Children),
        Descendants = to_underlying(RustFFI::CollectionScope::Descendants),
    };

    // See RustFFI::CollectionFilter for what each filter compares with its names.
    struct Filter {
        RustFFI::CollectionFilter filter { RustFFI::CollectionFilter::All };
        Optional<Utf16FlyString> name {};
        Optional<Utf16FlyString> other_name {};
        ClassNames class_names {};
        bool in_quirks_mode { false };
    };

    [[nodiscard]] static GC::Ref<HTMLCollection> create(ParentNode& root, Scope, Filter);

    // NB: The core forgets the nodes the collection found when the collection is swept, not when it is finalized, as
    //     the C++ members that held them did, so that the finalizer of another dead cell can still read them.
    GC_ALLOW_CELL_DESTRUCTOR virtual ~HTMLCollection() override;

    size_t length() const;
    Element* item(size_t index) const;
    Element* named_item(Utf16View key) const;

    GC::RootVector<GC::Ref<Element>> collect_matching_elements() const;

    virtual Vector<Utf16FlyString> supported_property_names() const override;
    virtual bool is_supported_property_name(Utf16FlyString const&) const override;

protected:
    HTMLCollection(ParentNode& root, Scope, Filter);

    GC::Ref<ParentNode> root();
    GC::Ref<ParentNode const> root() const;

    virtual void visit_edges(GC::Cell::Visitor&) override;

private:
    // ^GC::WeakContainer
    virtual GC::Cell const& owner_cell(Badge<GC::Heap>) const override;
    virtual void remove_dead_cells(Badge<GC::Heap>) override;

    void update_name_to_element_mappings_if_needed() const;

    friend class Web::Internals::Internals;

    bool cache_is_valid() const;

    // https://dom.spec.whatwg.org/#concept-collection
    // NB: libweb_rust reads and writes this in place, see Rust/src/dom/collection.rs.
    mutable RustFFI::CollectionCore m_core {};
    RustFFI::CollectionNames m_names;

    struct NameToElementMappings {
        // NB: The collection holds the elements weakly, see remove_dead_cells().
        OrderedHashMap<Utf16FlyString, GC::Weak<Element>> map;
        // The versions the mappings were found at.
        u64 tree_version { 0 };
        u64 attribute_version { 0 };
        u64 id_or_name_version { 0 };
    };
    // The state only some collections need.
    struct RareData {
        AK_ALLOC_WITH_KMALLOC;

        Optional<NameToElementMappings> name_to_element_mappings;
    };
    RareData& ensure_rare_data() const;
    mutable OwnPtr<RareData> m_rare_data;
};

}
