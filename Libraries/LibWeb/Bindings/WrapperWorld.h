/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Ptr.h>
#include <LibGC/Root.h>
#include <LibGC/WeakHashMap.h>
#include <LibGC/WeakHashSet.h>
#include <LibGC/WeakInlines.h>
#include <LibURL/Origin.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

// The identity of one observable world of wrappers. Each Window has one realm per world: its principal realm in the main
// world, and in a world other than the main one a realm that the Rust bindings create the first time script of that
// world needs it, see Bindings/Rust/src/bindings/world_realms.rs. An object has one wrapper per world, in the realm that
// its relevant global object has in the world. See Documentation/WrapperArchitecture.md.
class WEB_API WrapperWorld final : public GC::Cell {
    GC_CELL(WrapperWorld, GC::Cell);
    GC_DECLARE_ALLOCATOR(WrapperWorld);

public:
    using Type = WrapperWorldType;

    explicit WrapperWorld(Type);
    virtual ~WrapperWorld() override;

    [[nodiscard]] Type type() const { return m_type; }
    [[nodiscard]] bool is_main_world() const { return m_type == Type::Main; }

    // NB: The cell that the Rust bindings keep for a world other than the main one, which only they read and write.
    GC::Ptr<GC::Cell> bindings_data() const { return m_bindings_data; }
    void set_bindings_data(GC::Ref<GC::Cell> bindings_data) { m_bindings_data = bindings_data; }

    // NB: An origin of the world's own, other than that of its window, which the requests of its script to URLs of that
    //     origin have, as the security origin of an isolated world does in other browsers. Its owner decides it once.
    Optional<URL::Origin> const& origin() const { return m_origin; }
    bool origin_is_decided() const { return m_origin_is_decided; }
    void decide_origin(Optional<URL::Origin> origin)
    {
        m_origin = move(origin);
        m_origin_is_decided = true;
    }

private:
    virtual void visit_edges(Visitor&) override;

    // NB: The wrappers that a world remembers are in the Rust bindings
    //     (Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs): the main world's in a slot of each wrappable, and
    //     any other world's in the bindings data of the world, which every realm of the world shares.
    Type m_type { Type::Main };
    GC::Ptr<GC::Cell> m_bindings_data;
    Optional<URL::Origin> m_origin;
    bool m_origin_is_decided { false };
};

// NB: Whether the cell is of the principal realm of the window: the realm itself, or an object whose shape has it.
WEB_API bool is_of_principal_realm_of_window(GC::Cell const&, HTML::Window const&);
// NB: Whether the cell is an object that holds the other cell as its host data, as the wrapper of an object that is
//     implemented in Rust does.
WEB_API bool is_wrapper_with_host_data(GC::Cell const&, GC::Cell const& host_data);

template<typename T>
class WrapperWorldWeakValueCache {
public:
    AK_ALLOC_WITH_KMALLOC;

    [[nodiscard]] GC::Ptr<T> get(WrapperWorld const& wrapper_world)
    {
        return m_values.get(wrapper_world);
    }

    void set(WrapperWorld const& wrapper_world, GC::Ptr<T> value)
    {
        if (value)
            m_values.set(wrapper_world, *value);
        else
            m_values.remove(wrapper_world);
    }

    template<typename Callback>
    void for_each(Callback callback)
    {
        m_values.for_each_live_value([&](T& live_value) {
            auto value = GC::make_root(live_value);
            callback(*value);
        });
    }

    void clear()
    {
        m_values.clear();
    }

private:
    GC::WeakHashMap<WrapperWorld, T> m_values;
};

}
