/*
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/HostFunction.h>
#include <LibJS/Runtime/HostObject.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/PrimitiveString.h>
#include <LibWeb/Bindings/InterfaceObject.h>
#include <LibWeb/Bindings/Intrinsics.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>

namespace Web::Bindings {

GC_DEFINE_ALLOCATOR(Intrinsics);

void Intrinsics::visit_edges(JS::Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_realm);
}

JS::Object* Intrinsics::find(IntrinsicKind kind, Utf16FlyString const& name) const
{
    return JS::HostABI::object_from_abi(web_bindings_intrinsic(m_realm.ptr(), kind, name.raw_identity()));
}

void Intrinsics::remember(IntrinsicKind kind, Utf16FlyString const& name, JS::Object& object)
{
    web_bindings_set_intrinsic(m_realm.ptr(), kind, name.raw_identity(), JS::HostABI::object_to_abi(&object));
}

Intrinsics& host_defined_intrinsics(JS::Realm& realm)
{
    ASSERT(realm.host_defined());
    return host_defined_of(realm).intrinsics;
}

GC::Ref<JS::NativeFunction> Intrinsics::ensure_web_unforgeable_function(
    Utf16FlyString const& interface_name,
    Utf16FlyString const& attribute_name,
    JS::NativeFunctionPointer behaviour,
    UnforgeableFunctionType type)
{
    if (auto* function = web_bindings_unforgeable_function(m_realm.ptr(), interface_name.raw_identity(), attribute_name.raw_identity(), type))
        return static_cast<JS::NativeFunction&>(*JS::HostABI::object_from_abi(function));

    auto function = JS::NativeFunction::create(*m_realm, behaviour, type == UnforgeableFunctionType::Setter ? 1 : 0, attribute_name, m_realm, type == UnforgeableFunctionType::Setter ? "set"sv : "get"sv);
    web_bindings_set_unforgeable_function(m_realm.ptr(), interface_name.raw_identity(), attribute_name.raw_identity(), type, JS::HostABI::object_to_abi(function.ptr()));
    return *function;
}

void Intrinsics::create_web_prototype_and_constructor(InterfaceObjectMetadata const& metadata)
{
    auto& realm = *m_realm;
    auto prototype = JS::HostObject::create(realm, metadata.prototype_host_class, nullptr);
    metadata.initialize_prototype(realm, prototype);
    remember(IntrinsicKind::Prototype, Utf16FlyString::from_utf16(metadata.utf16_namespaced_name), prototype);

    create_web_constructor(metadata, prototype);
}

void Intrinsics::create_web_constructor(InterfaceObjectMetadata const& metadata, JS::Object& prototype)
{
    auto& realm = *m_realm;
    auto& vm = realm.vm();

    auto constructor = JS::HostFunction::create_without_own_properties(realm, metadata.constructor_host_class, Utf16FlyString::from_utf16(metadata.utf16_name));
    metadata.initialize_constructor(realm, constructor);
    remember(IntrinsicKind::Constructor, Utf16FlyString::from_utf16(metadata.utf16_namespaced_name), constructor);

    prototype.define_direct_property(vm.names.constructor, constructor.ptr(), JS::Attribute::Writable | JS::Attribute::Configurable);
}

// https://webidl.spec.whatwg.org/#legacy-factory-functions
void Intrinsics::create_legacy_factory_function(InterfaceObjectMetadata const& metadata)
{
    auto& realm = *m_realm;
    auto& vm = realm.vm();

    // https://webidl.spec.whatwg.org/#create-a-legacy-factory-function
    // 4. Let F be CreateBuiltinFunction(steps, length, id, « », realm).
    // NB: CreateBuiltinFunction() gives F an [[InitialName]] of id, which Function.prototype.toString() has to include.
    auto legacy_factory_function = JS::HostFunction::create_without_own_properties(realm, metadata.constructor_host_class, Utf16FlyString::from_utf16(metadata.utf16_name));
    legacy_factory_function->define_direct_property(vm.names.length, JS::Value(metadata.function_length), JS::Attribute::Configurable);
    legacy_factory_function->define_direct_property(vm.names.name, JS::PrimitiveString::create(vm, metadata.utf16_name), JS::Attribute::Configurable);
    legacy_factory_function->define_direct_property(vm.names.prototype, &metadata.ensure_interface_prototype_object(realm), 0);
    remember(IntrinsicKind::Constructor, Utf16FlyString::from_utf16(metadata.utf16_name), legacy_factory_function);
}

}
