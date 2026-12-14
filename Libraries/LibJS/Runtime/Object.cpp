/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/ObjectEmbeddingABIConversions.h>
#include <LibJS/Runtime/NativeFunction.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/VM.h>

namespace JS {

using namespace EmbeddingABI;

static_assert(Attribute::Writable == JS_ATTRIBUTE_WRITABLE);
static_assert(Attribute::Enumerable == JS_ATTRIBUTE_ENUMERABLE);
static_assert(Attribute::Configurable == JS_ATTRIBUTE_CONFIGURABLE);

static JSVM* vm_of(Object const& object)
{
    return vm_to_abi(object.vm());
}

GC::Ref<Object> Object::create(Realm& realm, GC::Ptr<Object> prototype)
{
    return object_from_abi(js_object_create(vm_to_abi(realm.vm()), cell_to_abi<JSRealm>(realm), optional_object_to_abi(prototype.ptr())));
}

// 7.3.2 Get ( O, P ), https://tc39.es/ecma262/#sec-get-o-p
ThrowCompletionOr<Value> Object::get(PropertyKey const& property_key) const
{
    return completion_from_abi<Value>(js_object_get(vm_of(*this), object_to_abi(*this), property_key_to_abi(property_key)));
}

// 7.3.4 Set ( O, P, V, Throw ), https://tc39.es/ecma262/#sec-set-o-p-v-throw
ThrowCompletionOr<void> Object::set(PropertyKey const& property_key, Value value, ShouldThrowExceptions throw_exceptions)
{
    return completion_from_abi<void>(js_object_set(vm_of(*this), object_to_abi(*this), property_key_to_abi(property_key), value_to_abi(value), throw_exceptions == ShouldThrowExceptions::Yes));
}

// 7.3.13 HasOwnProperty ( O, P ), https://tc39.es/ecma262/#sec-hasownproperty
ThrowCompletionOr<bool> Object::has_own_property(PropertyKey const& property_key) const
{
    return completion_from_abi<bool>(js_object_has_own_property(vm_of(*this), object_to_abi(*this), property_key_to_abi(property_key)));
}

void Object::define_direct_property(PropertyKey const& property_key, Value value, PropertyAttributes attributes)
{
    js_object_define_direct_property(vm_of(*this), object_to_abi(*this), property_key_to_abi(property_key), value_to_abi(value), attributes.bits());
}

void Object::define_native_function(Realm& realm, PropertyKey const& property_key, NativeFunctionPointer native_function, i32 length, PropertyAttributes attributes)
{
    js_object_define_native_function(vm_of(*this), object_to_abi(*this), cell_to_abi<JSRealm>(realm), property_key_to_abi(property_key), native_function_to_abi(native_function), length, attributes.bits());
}

u32 Object::indexed_array_like_size() const
{
    return js_array_indexed_array_like_size(object_to_abi(*this));
}

void Object::indexed_append(Value value, PropertyAttributes attributes)
{
    VERIFY(attributes == default_attributes);
    js_array_indexed_append(object_to_abi(*this), value_to_abi(value));
}

void Object::indexed_take_first()
{
    js_array_indexed_take_first(object_to_abi(*this));
}

}
