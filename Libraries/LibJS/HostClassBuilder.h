/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/BitCast.h>
#include <AK/StdLibExtras.h>
#include <AK/StringView.h>
#include <LibGC/RootVector.h>
#include <LibJS/HostObjectABI.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/HostObject.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/PropertyKey.h>
#include <LibJS/Runtime/Value.h>

// Builds the C tables of HostObjectABI.h from C++ traits classes. A traits class implements the get hook with a static
// member function of that name that takes and returns engine types. The other hooks stay null. A class is declared in a
// header and defined once:
//
//     struct LocationTraits {
//         static ThrowCompletionOr<Value> get(HostObject const&, PropertyKey const&, Value receiver, CacheableGetPropertyMetadata*, Object::PropertyLookupPhase);
//     };
//
//     extern JSHostClass const location_class;
//
//     static constexpr JSHostObjectHooks location_hooks = make_host_object_hooks<LocationTraits>();
//     constexpr JSHostClass location_class = make_host_class(JS_HOST_CLASS_OBJECT, "Location"sv, nullptr, &location_hooks, nullptr, 0);

namespace JS::HostABI {

static_assert(sizeof(JSCompletion) == 16);
static_assert(offsetof(JSPropertyDescriptor, property_offset) == 24);
static_assert(offsetof(JSPropertyDescriptor, flags) == 28);
static_assert(sizeof(JSPropertyDescriptor) == 32);
static_assert(offsetof(JSHostClass, flags) == 4);
static_assert(offsetof(JSHostClass, name) == 8);
static_assert(offsetof(JSHostClass, user_data) == 40);
static_assert(sizeof(JSHostClass) == 48);

static_assert(sizeof(JSValue) == sizeof(Value));
static_assert(sizeof(JSPropertyKey) == sizeof(PropertyKey));
static_assert(alignof(JSPropertyKey) == alignof(PropertyKey));
static_assert(offsetof(JSPropertyKey, bits) == 0);
static_assert(to_underlying(Object::PropertyLookupPhase::OwnProperty) == JS_PROPERTY_LOOKUP_PHASE_OWN_PROPERTY);
static_assert(to_underlying(Object::PropertyLookupPhase::PrototypeChain) == JS_PROPERTY_LOOKUP_PHASE_PROTOTYPE_CHAIN);

inline JSValue value_to_abi(Value value)
{
    return value.encoded();
}

inline Value value_from_abi(JSValue value)
{
    return bit_cast<Value>(value);
}

inline JSObject* object_to_abi(Object const* object)
{
    return reinterpret_cast<JSObject*>(const_cast<Object*>(object));
}

inline Object* object_from_abi(JSObject* object)
{
    return reinterpret_cast<Object*>(object);
}

// The key is borrowed: no reference count changes hands, and the engine's key outlives the hook call.
inline PropertyKey const& property_key_from_abi(JSPropertyKey const& property_key)
{
    return *reinterpret_cast<PropertyKey const*>(&property_key);
}

inline CacheableGetPropertyMetadata* get_cache_metadata_from_abi(JSGetCacheMetadata* metadata)
{
    return reinterpret_cast<CacheableGetPropertyMetadata*>(metadata);
}

inline Object::PropertyLookupPhase lookup_phase_from_abi(u8 phase)
{
    VERIFY(phase == JS_PROPERTY_LOOKUP_PHASE_OWN_PROPERTY || phase == JS_PROPERTY_LOOKUP_PHASE_PROTOTYPE_CHAIN);
    return static_cast<Object::PropertyLookupPhase>(phase);
}

inline JSCompletion normal_completion_to_abi(u64 payload)
{
    return { payload, JS_COMPLETION_NORMAL };
}

inline JSCompletion throw_completion_to_abi(Value error)
{
    return { value_to_abi(error), JS_COMPLETION_THROW };
}

template<typename T>
JSCompletion completion_to_abi(ThrowCompletionOr<T> const& completion)
{
    if (completion.is_error())
        return throw_completion_to_abi(completion.error_value());
    if constexpr (IsSame<T, void>) {
        return normal_completion_to_abi(0);
    } else if constexpr (IsSame<T, bool>) {
        return normal_completion_to_abi(completion.value() ? 1 : 0);
    } else if constexpr (IsSame<T, Value>) {
        return normal_completion_to_abi(value_to_abi(completion.value()));
    } else if constexpr (IsSame<T, Object*>) {
        return normal_completion_to_abi(reinterpret_cast<FlatPtr>(object_to_abi(completion.value())));
    } else {
        static_assert(IsSame<T, GC::Ref<Object>>);
        return normal_completion_to_abi(reinterpret_cast<FlatPtr>(object_to_abi(completion.value().ptr())));
    }
}

template<typename Traits>
struct HostObjectHookThunks {
    static HostObject& host_object_from_abi(JSObject* object)
    {
        return static_cast<HostObject&>(*object_from_abi(object));
    }

    static JSCompletion get(JSObject* object, JSPropertyKey property_key, JSValue receiver, JSGetCacheMetadata* metadata, u8 phase)
    {
        return completion_to_abi(Traits::get(host_object_from_abi(object), property_key_from_abi(property_key), value_from_abi(receiver), get_cache_metadata_from_abi(metadata), lookup_phase_from_abi(phase)));
    }
};

}

namespace JS {

template<typename Traits>
consteval JSHostObjectHooks make_host_object_hooks()
{
    using Thunks = HostABI::HostObjectHookThunks<Traits>;
    JSHostObjectHooks hooks {};
    if constexpr (requires { &Traits::get; })
        hooks.get = &Thunks::get;
    return hooks;
}

consteval JSHostClass make_host_class(u8 kind, StringView name, JSHostClass const* parent, void const* hooks, void const* user_data, u32 flags)
{
    constexpr u32 flags_copied_into_objects = JS_HOST_CLASS_IS_PLATFORM_OBJECT
        | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY
        | JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS
        | JS_HOST_CLASS_IS_HTMLDDA
        | JS_HOST_CLASS_IS_GLOBAL_OBJECT;
    constexpr u32 host_object_flags = JS_HOST_CLASS_IMMUTABLE_PROTOTYPE
        | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE
        | JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE
        | JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS
        | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH;

    u32 allowed_flags = 0;
    switch (kind) {
    case JS_HOST_CLASS_OBJECT:
        allowed_flags |= flags_copied_into_objects | host_object_flags;
        break;
    case JS_HOST_CLASS_FUNCTION:
        allowed_flags |= flags_copied_into_objects | JS_HOST_CLASS_HAS_CONSTRUCTOR;
        break;
    case JS_HOST_CLASS_ARRAY:
        allowed_flags |= flags_copied_into_objects;
        break;
    case JS_HOST_CLASS_MODULE:
        break;
    default:
        VERIFY_NOT_REACHED();
    }
    VERIFY(!(flags & ~allowed_flags));

    return JSHostClass {
        .kind = kind,
        .flags = flags,
        .name = name.characters_without_null_termination(),
        .name_length = name.length(),
        .parent = parent,
        .hooks = hooks,
        .user_data = user_data,
    };
}

}
