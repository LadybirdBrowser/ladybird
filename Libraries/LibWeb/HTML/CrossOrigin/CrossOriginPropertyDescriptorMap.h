/*
 * Copyright (c) 2022, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/HashMap.h>
#include <AK/Traits.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/NanBoxedValue.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibGC/WeakContainer.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::HTML {

// NB: The property of a key is the index of its entry in CrossOriginProperties(O), as only the property of an entry has
//     a descriptor in the map.
struct CrossOriginKey {
    // AD-HOC: The current realm stands for the current settings object, which the realms of all wrapper worlds share.
    GC::Weak<GC::ForeignCell> current_realm;
    FlatPtr relevant_settings_object;
    u8 property;
};

// NB: A descriptor in the map is that of a method, whose [[Value]] is the first value, or that of an attribute, whose
//     [[Get]] and [[Set]] are the two values, each a function or undefined. The Rust bindings make descriptors of them,
//     see Libraries/LibWeb/Bindings/Rust/src/html/cross_origin.rs.
class CrossOriginDescriptorValue : public GC::NanBoxedValue {
public:
    CrossOriginDescriptorValue() = default;
    explicit CrossOriginDescriptorValue(u64 encoded) { m_value.encoded = encoded; }
    u64 encoded() const { return m_value.encoded; }
};

struct CrossOriginDescriptor {
    CrossOriginDescriptorValue first;
    CrossOriginDescriptorValue second;
};

// The [[CrossOriginPropertyDescriptorMap]] internal slot of a Location or Window object.
// AD-HOC: The functions of a descriptor are of the current realm of its key, which they keep alive. An entry lives only
//         while something else keeps that realm alive, so that the map does not keep alive the document of every script
//         that ever read a cross-origin property of the object.
class WEB_API CrossOriginPropertyDescriptorMap final
    : public GC::Cell
    , public GC::WeakContainer {
    GC_CELL(CrossOriginPropertyDescriptorMap, GC::Cell);
    GC_DECLARE_ALLOCATOR(CrossOriginPropertyDescriptorMap);

public:
    using JSValueConversionIsForbidden = void;

    Optional<CrossOriginDescriptor> get(CrossOriginKey const&) const;
    void set(CrossOriginKey const&, CrossOriginDescriptor);

private:
    CrossOriginPropertyDescriptorMap();

    virtual void visit_edges(Visitor&) override;
    virtual GC::Cell const& owner_cell(Badge<GC::Heap>) const override { return *this; }
    virtual void remove_dead_cells(Badge<GC::Heap>) override;

    HashMap<CrossOriginKey, CrossOriginDescriptor> m_descriptors;
};

}

namespace AK {

template<>
struct Traits<Web::HTML::CrossOriginKey> : public DefaultTraits<Web::HTML::CrossOriginKey> {
    static unsigned hash(Web::HTML::CrossOriginKey const& key)
    {
        return pair_int_hash(
            key.property,
            pair_int_hash(GC::weak_key_hash(key.current_realm.ptr().ptr()), ptr_hash(key.relevant_settings_object)));
    }

    static bool equals(Web::HTML::CrossOriginKey const& a, Web::HTML::CrossOriginKey const& b)
    {
        return a.current_realm.ptr() == b.current_realm.ptr()
            && a.relevant_settings_object == b.relevant_settings_object
            && a.property == b.property;
    }
};

}
