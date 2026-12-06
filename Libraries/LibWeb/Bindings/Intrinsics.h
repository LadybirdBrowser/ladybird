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
#include <LibJS/Runtime/AbstractOperations.h>
#include <LibJS/Runtime/FunctionObject.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/PlatformObject.h>
#include <LibWeb/Bindings/Wrappable.h>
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

// https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
// Steps from "internally create a new object implementing the interface"
template<typename PrototypeType>
JS::ThrowCompletionOr<void> set_prototype_from_new_target(JS::Realm& target_realm, JS::Value prototype, Utf16FlyString const& interface_name, JS::Object& object)
{
    // 3.3. If Type(prototype) is not Object, then:
    if (!prototype.is_object()) {
        // 2. Set prototype to the interface prototype object for interface in targetRealm.
        prototype = &ensure_web_prototype<PrototypeType>(target_realm, interface_name);
    }

    // 9. Set instance.[[Prototype]] to prototype.
    VERIFY(prototype.is_object());
    TRY(object.internal_set_prototype_of(&prototype.as_object()));

    // If the installed prototype differs from this wrapper's own-realm interface
    // prototype, the wrapper carries realm-specific identity that must stay stable
    // for the lifetime of the implementation object. This covers a subclass
    // constructor installing a custom prototype (and private elements), and also
    // the cross-realm case where new.target resolves to a different realm than the
    // wrapper's own (e.g. Reflect.construct with a bound function from another
    // realm), so target_realm's default prototype is not the wrapper realm's.
    if (auto* wrapper = as_platform_object(object)) {
        auto& interface_prototype = ensure_web_prototype<PrototypeType>(wrapper->shape().realm(), interface_name);
        if (&prototype.as_object() != &interface_prototype) {
            web_bindings_preserve_identity_of_platform_object(reinterpret_cast<JSObject*>(wrapper));
        }
    }
    return {};
}

template<typename PrototypeType>
JS::ThrowCompletionOr<void> set_prototype_from_new_target(JS::VM& vm, JS::FunctionObject& new_target, Utf16FlyString const& interface_name, JS::Object& object)
{
    // 3.2. Let prototype be ? Get(newTarget, "prototype").
    auto prototype = TRY(new_target.get(vm.names.prototype));

    JS::Realm* realm_for_default_prototype = nullptr;

    // 3.3. If Type(prototype) is not Object, then:
    if (!prototype.is_object()) {
        // 1. Let targetRealm be ? GetFunctionRealm(newTarget).
        realm_for_default_prototype = TRY(JS::get_function_realm(vm, new_target));
        VERIFY(realm_for_default_prototype);
    } else {
        // The shared helper only needs a realm when it must recover the default
        // interface prototype. Passing the explicit prototype's realm keeps the
        // call equivalent without another overload.
        realm_for_default_prototype = &prototype.as_object().shape().realm();
    }

    return set_prototype_from_new_target<PrototypeType>(*realm_for_default_prototype, prototype, interface_name, object);
}

WEB_API GC::Ref<JS::NativeFunction> ensure_web_unforgeable_function(
    JS::Realm&,
    Utf16FlyString const& interface_name,
    Utf16FlyString const& attribute_name,
    JS::NativeFunctionPointer behaviour,
    UnforgeableFunctionType);

}
