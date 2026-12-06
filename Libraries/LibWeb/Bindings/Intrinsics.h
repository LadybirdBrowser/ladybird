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

struct InterfaceObjectMetadata;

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
WEB_API void create_web_prototype_and_constructor(JS::Realm&, InterfaceObjectMetadata const&);
WEB_API void create_legacy_factory_function(JS::Realm&, InterfaceObjectMetadata const&);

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

// The table of interface prototype objects of the realm, by the value of InterfaceName, which the Rust bindings keep.
WEB_API JS::Object* find_web_prototype_in_table(JS::Realm&, InterfaceName);
WEB_API void add_web_prototype_to_table(JS::Realm&, InterfaceName, JS::Object& prototype);

// ensure_web_prototype() by name for the interface that `interface_name` names, whose namespaced name is `class_name`.
// OPTIMIZATION: Each new wrapper needs the interface prototype object of its interface, which the table of interfaces
//               gives by the value of InterfaceName, without making a fly string of the name and hashing it.
template<typename T>
[[nodiscard]] JS::Object& ensure_web_prototype(JS::Realm& realm, InterfaceName interface_name, StringView class_name)
{
    if (auto* prototype = find_web_prototype_in_table(realm, interface_name))
        return *prototype;

    auto& prototype = ensure_web_prototype<T>(realm, Utf16FlyString::from_utf8_without_validation(class_name));
    add_web_prototype_to_table(realm, interface_name, prototype);
    return prototype;
}

template<typename T>
[[nodiscard]] JS::FunctionObject& ensure_web_constructor(JS::Realm& realm, Utf16FlyString const& class_name)
{
    if (auto* object = find_intrinsic(realm, IntrinsicKind::Constructor, class_name))
        return static_cast<JS::FunctionObject&>(*object);

    create_web_prototype_and_constructor<T>(realm);
    return static_cast<JS::FunctionObject&>(*find_intrinsic(realm, IntrinsicKind::Constructor, class_name));
}

WEB_API GC::Ref<JS::NativeFunction> ensure_web_unforgeable_function(
    JS::Realm&,
    Utf16FlyString const& interface_name,
    Utf16FlyString const& attribute_name,
    JS::NativeFunctionPointer behaviour,
    UnforgeableFunctionType);

}
