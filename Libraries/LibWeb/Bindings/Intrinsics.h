/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <AK/Utf16FlyString.h>
#include <LibGC/Heap.h>
#include <LibJS/Forward.h>
#include <LibJS/Heap/Cell.h>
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

// NB: The Rust bindings keep the objects of each realm, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" {
JSObject* web_bindings_intrinsic(void* realm, IntrinsicKind, FlatPtr name);
void web_bindings_set_intrinsic(void* realm, IntrinsicKind, FlatPtr name, JSObject*);
JSObject* web_bindings_unforgeable_function(void* realm, FlatPtr interface_name, FlatPtr attribute_name, UnforgeableFunctionType);
void web_bindings_set_unforgeable_function(void* realm, FlatPtr interface_name, FlatPtr attribute_name, UnforgeableFunctionType, JSObject*);
}

class WEB_API Intrinsics final : public JS::Cell {
    GC_CELL(Intrinsics, JS::Cell);
    GC_DECLARE_ALLOCATOR(Intrinsics);

public:
    Intrinsics(JS::Realm& realm)
        : m_realm(realm)
    {
    }

    template<typename NamespaceType>
    JS::Object& ensure_web_namespace(Utf16FlyString const& namespace_name)
    {
        if (auto* object = find(IntrinsicKind::Namespace, namespace_name))
            return *object;

        create_web_namespace<NamespaceType>();
        return *find(IntrinsicKind::Namespace, namespace_name);
    }

    template<typename PrototypeType>
    JS::Object& ensure_web_prototype(Utf16FlyString const& class_name)
    {
        if (auto* object = find(IntrinsicKind::Prototype, class_name))
            return *object;

        create_web_prototype_and_constructor<PrototypeType>();
        return *find(IntrinsicKind::Prototype, class_name);
    }

    template<typename PrototypeType>
    JS::FunctionObject& ensure_web_constructor(Utf16FlyString const& class_name)
    {
        if (auto* object = find(IntrinsicKind::Constructor, class_name))
            return static_cast<JS::FunctionObject&>(*object);

        create_web_prototype_and_constructor<PrototypeType>();
        return static_cast<JS::FunctionObject&>(*find(IntrinsicKind::Constructor, class_name));
    }

    GC::Ref<JS::NativeFunction> ensure_web_unforgeable_function(
        Utf16FlyString const& interface_name,
        Utf16FlyString const& attribute_name,
        JS::NativeFunctionPointer behaviour,
        UnforgeableFunctionType);

private:
    virtual void visit_edges(JS::Cell::Visitor&) override;

    template<typename NamespaceType>
    void create_web_namespace();

    template<typename PrototypeType>
    void create_web_prototype_and_constructor();
    void create_web_prototype_and_constructor(InterfaceObjectMetadata const&);
    void create_web_constructor(InterfaceObjectMetadata const&, JS::Object& prototype);
    void create_legacy_factory_function(InterfaceObjectMetadata const&);

    JS::Object* find(IntrinsicKind, Utf16FlyString const& name) const;
    void remember(IntrinsicKind, Utf16FlyString const& name, JS::Object&);

    GC::Ref<JS::Realm> m_realm;
};

WEB_API Intrinsics& host_defined_intrinsics(JS::Realm& realm);

template<typename T>
[[nodiscard]] JS::Object& ensure_web_namespace(JS::Realm& realm, Utf16FlyString const& namespace_name)
{
    return host_defined_intrinsics(realm).ensure_web_namespace<T>(namespace_name);
}

template<typename T>
[[nodiscard]] JS::Object& ensure_web_prototype(JS::Realm& realm, Utf16FlyString const& class_name)
{
    return host_defined_intrinsics(realm).ensure_web_prototype<T>(class_name);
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

template<typename T>
[[nodiscard]] JS::FunctionObject& ensure_web_constructor(JS::Realm& realm, Utf16FlyString const& class_name)
{
    return host_defined_intrinsics(realm).ensure_web_constructor<T>(class_name);
}

}
