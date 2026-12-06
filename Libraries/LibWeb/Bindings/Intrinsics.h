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
