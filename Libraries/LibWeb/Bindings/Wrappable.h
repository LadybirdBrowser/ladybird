/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/TypeCasts.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibWeb/DOM/NodeClassId.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

// What C++ asks of the wrapper of a wrappable in the main world, which the Rust bindings own, see
// Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs.
extern "C" {
void* web_bindings_main_world_wrapper_settings_object(Wrappable const*);
void web_bindings_preserve_main_world_wrapper_of_node(DOM::Node*);
// Sets up the web interfaces of a global other than a window in the realm of its wrapper in the main world, whose
// global object that wrapper is: the interfaces exposed to it and the members of its interface.
void web_bindings_initialize_web_interfaces(Wrappable*);
}

// The classes of the global objects, whose EVENT_TARGET_* flag tells their objects apart.
template<typename T>
concept HasEventTargetCoreFlag = requires { T::event_target_core_flag; };

// Base class for internal implementation objects that can be reflected into JS
// by a wrapper, a host object that holds the implementation object in its wrappable slot.
class WEB_API Wrappable : public GC::Cell {
    GC_CELL(Wrappable, GC::Cell);

public:
    using JSValueConversionIsForbidden = void;

    virtual ~Wrappable() override = default;

    template<typename T>
    requires(DOM::HasNodeClassId<T> || HasEventTargetCoreFlag<T>)
    bool fast_is() const
    {
        if constexpr (DOM::HasNodeClassId<T>)
            return DOM::node_class_id_is_a<T>(node_class_id());
        else
            return T::wrappable_has_event_target_core_flag(*this, T::event_target_core_flag);
    }

    template<typename T>
    requires(DOM::HasNodeClassId<T> || HasEventTargetCoreFlag<T>)
    T* fast_as()
    {
        if (!fast_is<T>())
            return nullptr;
        return static_cast<T*>(this);
    }

    template<typename T>
    requires(DOM::HasNodeClassId<T> || HasEventTargetCoreFlag<T>)
    T const* fast_as() const
    {
        if (!fast_is<T>())
            return nullptr;
        return static_cast<T const*>(this);
    }

    static constexpr size_t main_world_wrapper_offset() { return offsetof(Wrappable, m_main_world_wrapper); }

    // The class of the node this is, or DOM::NodeClassId::NotANode if it is no node. See DOM/NodeClassId.h. It is the
    // embedder type id of the cell, where libweb_rust reads it.
    DOM::NodeClassId node_class_id() const { return static_cast<DOM::NodeClassId>(embedder_type_id()); }

protected:
    Wrappable();
    explicit Wrappable(EmbedderTypeIdIsWritten);

    virtual void visit_edges(GC::Cell::Visitor&) override;

private:
    friend class GCAllocatedWrappable;
    // NB: libweb_rust writes the id of a node's class before C++ constructs the node, see DOM::RustMadePrefix. Only
    //     GC::CellConstructionHook in DOM/Node.h writes it, into the probes of element classes.
    void set_node_class_id(DOM::NodeClassId id) { set_embedder_type_id(to_underlying(id)); }

    // NB: The weak reference to the wrapper of this object in the main world, which the Rust bindings own: they read
    //     and write it in place (Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs), and C++ only constructs and
    //     destroys it. Main-world preservation intentionally survives document navigation: an adopted node may still
    //     be observed through its original wrapper realm, and clearing this edge would make wrapper state depend on
    //     bfcache-like resurrection timing.
    GC::Weak<GC::Cell> m_main_world_wrapper;
};

static_assert(sizeof(Wrappable) == 24);

// Current LibWeb implementation objects are GC-owned. Keeping that ownership
// and its preservation flags in a separate base lets classes migrate to other
// ownership models individually.
class WEB_API GCAllocatedWrappable : public Wrappable {
    GC_CELL(GCAllocatedWrappable, Wrappable);

public:
    virtual ~GCAllocatedWrappable() override = default;

protected:
    GCAllocatedWrappable() = default;
    explicit GCAllocatedWrappable(EmbedderTypeIdIsWritten tag)
        : Wrappable(tag)
    {
    }

    virtual void visit_edges(GC::Cell::Visitor&) override;

    // Visits the wrappers the object preserves.
    void visit_preserved_wrapper_edges(GC::Cell::Visitor&);

private:
    // NB: The flag of the embedder flags of the cell that says that the wrapper in the main world is preserved, which
    //     the Rust bindings set (Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs), and which this reads to visit
    //     the wrapper. DOM::EventTarget also keeps a flag there.
    static constexpr u8 main_world_wrapper_is_preserved_flag = 1 << 0;

    bool main_world_wrapper_is_preserved() const { return embedder_flags() & main_world_wrapper_is_preserved_flag; }
};

static_assert(sizeof(GCAllocatedWrappable) == sizeof(Wrappable));

}
