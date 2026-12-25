/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16String.h>
#include <LibGC/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

// The wrapper world other than the main one of the name, as that of a browser extension, of the surrounding agent. Every
// Window of the agent has a realm in it. The first call for a name creates the world, which the agent keeps from then
// on.
// NB: The Rust bindings implement wrapper worlds, in Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper_world.rs.
WEB_API GC::ForeignCell& extension_world(Utf16String const& name);

// NB: Whether the cell is of the principal realm of the window: the realm itself, or an object whose shape has it.
WEB_API bool is_of_principal_realm_of_window(GC::Cell const&, HTML::Window const&);
// NB: Whether the cell is an object that holds the other cell as its host data, as the wrapper of an object that is
//     implemented in Rust does.
WEB_API bool is_wrapper_with_host_data(GC::Cell const&, GC::Cell const& host_data);

}
