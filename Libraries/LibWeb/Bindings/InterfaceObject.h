/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <AK/Utf16View.h>
#include <LibJS/HostObjectABI.h>
#include <LibJS/Runtime/HostFunction.h>
#include <LibJS/Runtime/Object.h>

namespace Web::Bindings {

struct InterfaceObjectMetadata {
    using ConstructFunction = JS::ThrowCompletionOr<GC::Ref<JS::Object>> (*)(JS::HostFunction&, JS::FunctionObject&);

    StringView namespaced_name;
    ConstructFunction construct { nullptr };
    // The classes of the interface prototype object and of the interface object or legacy factory function, whose user
    // data is this metadata.
    JSHostClass prototype_host_class {};
    JSHostClass constructor_host_class {};
};

// The [[Call]] and [[Construct]] behavior of every interface object and legacy factory function.
extern JSHostFunctionHooks const interface_constructor_hooks;

// The parents of every interface's prototype_host_class and constructor_host_class. Those classes share the parents'
// allocators, as each of them has only one object per realm.
extern JSHostClass const interface_prototype_object_parent_host_class;
extern JSHostClass const interface_constructor_parent_host_class;

}
