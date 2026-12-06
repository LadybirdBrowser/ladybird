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

namespace Web::Bindings {

// NB: The Rust bindings keep the objects of each realm, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
extern "C" {
JSObject* web_bindings_intrinsic(void* realm, IntrinsicKind, FlatPtr name);
void web_bindings_set_intrinsic(void* realm, IntrinsicKind, FlatPtr name, JSObject*);
JSObject* web_bindings_unforgeable_function(void* realm, FlatPtr interface_name, FlatPtr attribute_name, UnforgeableFunctionType);
void web_bindings_set_unforgeable_function(void* realm, FlatPtr interface_name, FlatPtr attribute_name, UnforgeableFunctionType, JSObject*);
JSObject* web_bindings_interface_prototype(void* realm, u16 interface_name);
void web_bindings_set_interface_prototype(void* realm, u16 interface_name, JSObject* prototype);
JSObject* web_bindings_create_wrapper_with_kept_shape(void* realm, u16 interface_name, JSHostClass const* host_class, void* wrappable);
JSObject* web_bindings_create_wrapper_and_keep_shape(void* realm, u16 interface_name, JSHostClass const* host_class, JSObject* prototype, void* wrappable);
}

JS::Object* find_intrinsic(JS::Realm& realm, IntrinsicKind kind, Utf16FlyString const& name)
{
    return JS::HostABI::object_from_abi(web_bindings_intrinsic(&realm, kind, name.raw_identity()));
}

void remember_intrinsic(JS::Realm& realm, IntrinsicKind kind, Utf16FlyString const& name, JS::Object& object)
{
    web_bindings_set_intrinsic(&realm, kind, name.raw_identity(), JS::HostABI::object_to_abi(&object));
}

JS::Object* find_web_prototype_in_table(JS::Realm& realm, InterfaceName interface_name)
{
    return JS::HostABI::object_from_abi(web_bindings_interface_prototype(&realm, to_underlying(interface_name)));
}

void add_web_prototype_to_table(JS::Realm& realm, InterfaceName interface_name, JS::Object& prototype)
{
    web_bindings_set_interface_prototype(&realm, to_underlying(interface_name), JS::HostABI::object_to_abi(&prototype));
}

JS::HostObject* create_wrapper_with_kept_shape(JS::Realm& realm, InterfaceName interface_name, JSHostClass const& host_class, GC::Cell& wrappable)
{
    auto* wrapper = web_bindings_create_wrapper_with_kept_shape(&realm, to_underlying(interface_name), &host_class, &wrappable);
    return static_cast<JS::HostObject*>(JS::HostABI::object_from_abi(wrapper));
}

GC::Ref<JS::HostObject> create_wrapper_and_keep_shape(JS::Realm& realm, InterfaceName interface_name, JSHostClass const& host_class, JS::Object& prototype, GC::Cell& wrappable)
{
    auto* wrapper = web_bindings_create_wrapper_and_keep_shape(&realm, to_underlying(interface_name), &host_class, JS::HostABI::object_to_abi(&prototype), &wrappable);
    return static_cast<JS::HostObject&>(*JS::HostABI::object_from_abi(wrapper));
}

GC::Ref<JS::NativeFunction> ensure_web_unforgeable_function(
    JS::Realm& realm,
    Utf16FlyString const& interface_name,
    Utf16FlyString const& attribute_name,
    JS::NativeFunctionPointer behaviour,
    UnforgeableFunctionType type)
{
    if (auto* function = web_bindings_unforgeable_function(&realm, interface_name.raw_identity(), attribute_name.raw_identity(), type))
        return static_cast<JS::NativeFunction&>(*JS::HostABI::object_from_abi(function));

    auto function = JS::NativeFunction::create(realm, behaviour, type == UnforgeableFunctionType::Setter ? 1 : 0, attribute_name, &realm, type == UnforgeableFunctionType::Setter ? "set"sv : "get"sv);
    web_bindings_set_unforgeable_function(&realm, interface_name.raw_identity(), attribute_name.raw_identity(), type, JS::HostABI::object_to_abi(function.ptr()));
    return *function;
}

static void create_web_constructor(JS::Realm& realm, InterfaceObjectMetadata const& metadata, JS::Object& prototype)
{
    auto& vm = realm.vm();

    auto constructor = JS::HostFunction::create_without_own_properties(realm, metadata.constructor_host_class, Utf16FlyString::from_utf16(metadata.utf16_name));
    metadata.initialize_constructor(realm, constructor);
    remember_intrinsic(realm, IntrinsicKind::Constructor, Utf16FlyString::from_utf16(metadata.utf16_namespaced_name), constructor);

    prototype.define_direct_property(vm.names.constructor, constructor.ptr(), JS::Attribute::Writable | JS::Attribute::Configurable);
}

void create_web_prototype_and_constructor(JS::Realm& realm, InterfaceObjectMetadata const& metadata)
{
    auto prototype = JS::HostObject::create(realm, metadata.prototype_host_class, nullptr);
    metadata.initialize_prototype(realm, prototype);
    remember_intrinsic(realm, IntrinsicKind::Prototype, Utf16FlyString::from_utf16(metadata.utf16_namespaced_name), prototype);

    create_web_constructor(realm, metadata, prototype);
}

// https://webidl.spec.whatwg.org/#legacy-factory-functions
void create_legacy_factory_function(JS::Realm& realm, InterfaceObjectMetadata const& metadata)
{
    auto& vm = realm.vm();

    // https://webidl.spec.whatwg.org/#create-a-legacy-factory-function
    // 4. Let F be CreateBuiltinFunction(steps, length, id, « », realm).
    // NB: CreateBuiltinFunction() gives F an [[InitialName]] of id, which Function.prototype.toString() has to include.
    auto legacy_factory_function = JS::HostFunction::create_without_own_properties(realm, metadata.constructor_host_class, Utf16FlyString::from_utf16(metadata.utf16_name));
    legacy_factory_function->define_direct_property(vm.names.length, JS::Value(metadata.function_length), JS::Attribute::Configurable);
    legacy_factory_function->define_direct_property(vm.names.name, JS::PrimitiveString::create(vm, metadata.utf16_name), JS::Attribute::Configurable);
    legacy_factory_function->define_direct_property(vm.names.prototype, &metadata.ensure_interface_prototype_object(realm), 0);
    remember_intrinsic(realm, IntrinsicKind::Constructor, Utf16FlyString::from_utf16(metadata.utf16_name), legacy_factory_function);
}

}
