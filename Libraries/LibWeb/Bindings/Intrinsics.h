/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <LibJS/HostObjectABI.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/Export.h>

namespace Web::Bindings {

// NB: The Rust bindings create the wrappers of the interfaces implemented in C++, with the interface prototype object
//     of the interface, which they keep in the table of interfaces of the realm, and the members of their
//     [LegacyUnforgeable] attributes, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" JSObject* web_bindings_create_wrapper_of_interface(void* realm, u16 interface_name, JSHostClass const& host_class, void* wrappable, bool keeps_shape);

}
