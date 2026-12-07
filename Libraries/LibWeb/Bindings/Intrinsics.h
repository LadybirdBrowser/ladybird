/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Ptr.h>
#include <LibJS/Forward.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/Export.h>

namespace Web::Bindings {

// `IntrinsicKind` of Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
enum class IntrinsicKind : u8 {
    Namespace = 0,
    Prototype = 1,
    Constructor = 2,
};

// `UnforgeableFunctionType` of Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
enum class UnforgeableFunctionType : u8 {
    Getter = 0,
    Setter = 1,
};

// NB: The generated bindings create the objects of each interface implemented in C++ in a realm on first use, and
//     remember them in the Rust data of the realm.
template<typename NamespaceType>
void create_web_namespace(JS::Realm&);
template<typename PrototypeType>
void create_web_prototype_and_constructor(JS::Realm&);

// NB: The Rust bindings create the interface prototype object and the interface object of an interface implemented in
//     C++, which the initialize functions of its generated prototype and constructor classes then set up, and its
//     legacy factory function, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" {
void web_bindings_create_interface_prototype_object_and_interface_object(void* realm, JSHostClass const& prototype_host_class, JSHostClass const& constructor_host_class, FlatPtr name, FlatPtr namespaced_name, void (*initialize_prototype)(void* realm, JSObject*), void (*initialize_constructor)(void* realm, JSObject*));
void web_bindings_create_legacy_factory_function(void* realm, JSHostClass const& constructor_host_class, FlatPtr name, i32 length, JSObject* prototype);
}

WEB_API JS::Object* find_intrinsic(JS::Realm&, IntrinsicKind, Utf16FlyString const& name);
WEB_API void remember_intrinsic(JS::Realm&, IntrinsicKind, Utf16FlyString const& name, JS::Object&);

template<typename T>
[[nodiscard]] JS::Object& ensure_web_namespace(JS::Realm& realm, Utf16FlyString const& namespace_name)
{
    if (auto* object = find_intrinsic(realm, IntrinsicKind::Namespace, namespace_name))
        return *object;

    create_web_namespace<T>(realm);
    return *find_intrinsic(realm, IntrinsicKind::Namespace, namespace_name);
}

template<typename T>
[[nodiscard]] JS::Object& ensure_web_prototype(JS::Realm& realm, Utf16FlyString const& class_name)
{
    if (auto* object = find_intrinsic(realm, IntrinsicKind::Prototype, class_name))
        return *object;

    create_web_prototype_and_constructor<T>(realm);
    return *find_intrinsic(realm, IntrinsicKind::Prototype, class_name);
}

// NB: The Rust bindings create the wrappers of the interfaces implemented in C++, with the interface prototype object
//     that `ensure_prototype` ensures, which they keep in the table of interfaces of the realm, and the accessor
//     functions of their [LegacyUnforgeable] attributes, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" JSObject* web_bindings_create_wrapper_of_interface(void* realm, u16 interface_name, JSHostClass const& host_class, void* wrappable, bool keeps_shape, JSObject* (*ensure_prototype)(void* realm));

template<typename T>
[[nodiscard]] JS::FunctionObject& ensure_web_constructor(JS::Realm& realm, Utf16FlyString const& class_name)
{
    if (auto* object = find_intrinsic(realm, IntrinsicKind::Constructor, class_name))
        return static_cast<JS::FunctionObject&>(*object);

    create_web_prototype_and_constructor<T>(realm);
    return static_cast<JS::FunctionObject&>(*find_intrinsic(realm, IntrinsicKind::Constructor, class_name));
}

}
