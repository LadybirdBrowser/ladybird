/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/HTML/Window.h>

namespace Web::Bindings {

extern "C" {
// Defined on the Rust side, see Bindings/Rust/src/bindings/wrapper.rs.
bool web_bindings_is_of_main_world_wrapper_realm(GC::Cell const*, bool cell_is_object, Wrappable const*);
bool web_bindings_is_wrapper_with_host_data(GC::Cell const*, GC::Cell const* host_data);

// For the Rust bindings, see Bindings/Rust/src/bindings/realm_data.rs.
GC::Cell* web_bindings_wrapper_world_bindings_data(WrapperWorld*);
void web_bindings_set_wrapper_world_bindings_data(WrapperWorld*, GC::Cell*);
}

GC_DEFINE_ALLOCATOR(WrapperWorld);

WrapperWorld::WrapperWorld(Type type)
    : m_type(type)
{
}

WrapperWorld::~WrapperWorld() = default;

void WrapperWorld::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_bindings_data);
}

// The cell that the Rust bindings keep for the world, or null if they keep none yet.
GC::Cell* web_bindings_wrapper_world_bindings_data(WrapperWorld* wrapper_world)
{
    return wrapper_world->bindings_data().ptr();
}

// Makes the cell that the Rust bindings created the one they keep for the world, which keeps none yet.
void web_bindings_set_wrapper_world_bindings_data(WrapperWorld* wrapper_world, GC::Cell* bindings_data)
{
    VERIFY(!wrapper_world->bindings_data());
    wrapper_world->set_bindings_data(*bindings_data);
}

// NB: The principal realm of a window is the realm of its wrapper in the main world.
bool is_of_principal_realm_of_window(GC::Cell const& cell, HTML::Window const& window)
{
    return web_bindings_is_of_main_world_wrapper_realm(&cell, cell.cell_kind() == GC::CellKind::Object, &window);
}

bool is_wrapper_with_host_data(GC::Cell const& cell, GC::Cell const& host_data)
{
    if (cell.cell_kind() != GC::CellKind::Object)
        return false;
    return web_bindings_is_wrapper_with_host_data(&cell, &host_data);
}

}
