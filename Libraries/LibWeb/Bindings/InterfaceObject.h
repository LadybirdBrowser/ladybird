/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <AK/Utf16View.h>
#include <LibJS/HostObjectABI.h>

namespace Web::Bindings {

struct InterfaceObjectMetadata {
    // The [[Construct]] steps, which complete with the new object as a value.
    using ConstructFunction = JSCompletion (*)(JSObject* constructor, JSObject* new_target);

    StringView namespaced_name;
    ConstructFunction construct { nullptr };
    // The classes of the interface prototype object and of the interface object or legacy factory function, whose user
    // data is this metadata.
    JSHostClass prototype_host_class {};
    JSHostClass constructor_host_class {};
};

// The [[Call]] and [[Construct]] behavior of every interface object and legacy factory function, which the Rust
// bindings define in Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" JSHostFunctionHooks const web_bindings_interface_object_hooks;

// The parents of every interface's prototype_host_class and constructor_host_class, which the Rust bindings define in
// Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs. Those classes share the parents' allocators, as each of
// them has only one object per realm.
extern "C" JSHostClass const web_bindings_interface_prototype_object_parent_host_class;
extern "C" JSHostClass const web_bindings_interface_constructor_parent_host_class;

}
