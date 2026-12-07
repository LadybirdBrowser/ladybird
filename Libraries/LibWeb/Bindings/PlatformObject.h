/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StringView.h>
#include <AK/Utf16FlyString.h>
#include <AK/Weakable.h>
#include <LibJS/HostObjectABI.h>
#include <LibJS/Runtime/HostObject.h>
#include <LibJS/Runtime/Object.h>
#include <LibURL/Origin.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM::RustFFI {

struct HookException;

}

namespace Web::Bindings {

// The engine flags of every platform object's host class.
constexpr u32 platform_object_host_class_flags = JS_HOST_CLASS_IS_PLATFORM_OBJECT
    | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY
    | JS_HOST_CLASS_NOT_ELIGIBLE_FOR_OWN_PROPERTY_ENUMERATION_FAST_PATH;

// What the internal methods of a legacy platform object need to know about the interfaces it implements, accumulated
// over its interface's inheritance chain. A wrapper's host class points at it through its user data, which is null
// for wrappers that are not legacy platform objects. The internal methods, which the Rust bindings define in
// Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs, read it with the same layout.
//
// The functions perform the special operations of the interfaces on the wrapped implementation object. Each one comes
// from the nearest interface in the chain that declares the operation, and is null if none does. Names are
// AK::Utf16FlyStrings that the caller keeps alive.
struct LegacyPlatformObjectInfo {
    // Writes the value of the indexed or named property and returns true, if the index is a supported property index or
    // the name a supported property name.
    using IndexedPropertyGetter = bool (*)(JSObject* wrapper, u32 index, JSValue* value);
    using NamedPropertyGetter = bool (*)(JSObject* wrapper, FlatPtr name, JSValue* value);
    using IndexedPropertySetter = JSCompletion (*)(JSObject* wrapper, u32 index, JSValue value);
    using NamedPropertySetter = JSCompletion (*)(JSObject* wrapper, FlatPtr name, JSValue value);
    // Its normal completion is the value false if the steps indicated that the deletion failed.
    using NamedPropertyDeleter = JSCompletion (*)(JSObject* wrapper, FlatPtr name);
    // Calls append with each supported property name, whose reference it transfers.
    using SupportedPropertyNames = void (*)(JSObject* wrapper, void* names, void (*append)(void* names, FlatPtr name));

    bool supports_indexed_properties { false };
    bool supports_named_properties { false };
    bool has_indexed_property_setter { false };
    bool has_named_property_setter { false };
    bool has_named_property_deleter { false };
    bool has_legacy_unenumerable_named_properties_interface_extended_attribute { false };
    bool has_legacy_override_built_ins_interface_extended_attribute { false };
    bool has_global_interface_extended_attribute { false };
    bool indexed_property_setter_has_identifier { false };
    bool named_property_setter_has_identifier { false };
    bool named_property_deleter_has_identifier { false };

    IndexedPropertyGetter item_value { nullptr };
    NamedPropertyGetter named_item_value { nullptr };

    // The steps to set the value of a new or an existing indexed property, for an indexed property setter declared
    // without an identifier, and the method steps of one declared with an identifier.
    IndexedPropertySetter set_value_of_new_indexed_property { nullptr };
    IndexedPropertySetter set_value_of_existing_indexed_property { nullptr };
    IndexedPropertySetter set_value_of_indexed_property { nullptr };

    // The same for the named property setter.
    NamedPropertySetter set_value_of_new_named_property { nullptr };
    NamedPropertySetter set_value_of_existing_named_property { nullptr };
    NamedPropertySetter set_value_of_named_property { nullptr };

    NamedPropertyDeleter delete_value { nullptr };

    SupportedPropertyNames supported_property_names { nullptr };

    // The special operations of the interfaces implemented in C++, which take the wrapped implementation object in
    // place of the wrapper and leave converting between IDL values and JS values to the Rust bindings, in the realm of
    // the wrapper. The getters return the object that is the value of the property, or null if the index is not a
    // supported property index or the property has no value. The indexed property setters take the nullable Element
    // that the value converts to, and put what they throw into the slot of the exception and return false.
    using WrappableIndexedPropertyGetter = Wrappable* (*)(Wrappable*, u32 index);
    using WrappableNamedPropertyGetter = Wrappable* (*)(Wrappable*, FlatPtr name);
    using WrappableIndexedPropertySetter = bool (*)(Wrappable*, u32 index, Wrappable* value, DOM::RustFFI::HookException*);

    WrappableIndexedPropertyGetter wrappable_item { nullptr };
    WrappableNamedPropertyGetter wrappable_named_item { nullptr };
    WrappableIndexedPropertySetter wrappable_set_value_of_new_indexed_property { nullptr };
    WrappableIndexedPropertySetter wrappable_set_value_of_existing_indexed_property { nullptr };
};

// A name that the internal methods of legacy platform objects lend to a special operation as the raw word of an
// AK::Utf16FlyString, which it reads for the duration of the call without taking a reference of its own.
class LentUtf16FlyString {
    AK_MAKE_NONCOPYABLE(LentUtf16FlyString);
    AK_MAKE_NONMOVABLE(LentUtf16FlyString);

public:
    explicit LentUtf16FlyString(FlatPtr raw)
        : m_string(Utf16FlyString::adopt_raw(raw))
    {
    }

    ~LentUtf16FlyString() { (void)move(m_string).into_raw(); }

    Utf16FlyString const& operator*() const { return m_string; }

private:
    Utf16FlyString m_string;
};

// The object that a special operation of an interface implemented in C++ hands up: a Wrappable, or null.
template<typename Value>
[[nodiscard]] Wrappable* legacy_platform_object_property_value(Value const& value)
{
    if constexpr (requires { value.ptr(); })
        return const_cast<Wrappable*>(static_cast<Wrappable const*>(value.ptr()));
    else
        return const_cast<Wrappable*>(static_cast<Wrappable const*>(value));
}

// The internal methods of wrapper host classes, which the Rust bindings define in
// Libraries/LibWeb/Bindings/Rust/src/bindings/platform_object.rs.
extern "C" {
extern JSHostObjectHooks const web_bindings_platform_object_hooks;
extern JSHostObjectHooks const web_bindings_global_platform_object_hooks;
extern JSHostObjectHooks const web_bindings_legacy_platform_object_hooks;
extern JSHostObjectHooks const web_bindings_indexed_legacy_platform_object_hooks;
extern JSHostObjectHooks const web_bindings_dom_exception_wrapper_hooks;
}

// The hooks of legacy platform objects, for wrapper host classes outside LibWeb.
WEB_API JSHostObjectHooks const* legacy_platform_object_hooks();

// https://webidl.spec.whatwg.org/#dfn-platform-object
// Only host classes give objects the platform object flag, so every platform object is a host object: a wrapper, whose
// wrappable slot holds its implementation object, or a WindowProxy, whose wrappable slot is null.
[[nodiscard]] inline JS::HostObject* as_platform_object(JS::Object& object)
{
    if (!object.is_platform_object())
        return nullptr;
    return static_cast<JS::HostObject*>(&object);
}

[[nodiscard]] inline JS::HostObject const* as_platform_object(JS::Object const& object)
{
    if (!object.is_platform_object())
        return nullptr;
    return static_cast<JS::HostObject const*>(&object);
}

// https://webidl.spec.whatwg.org/#dfn-named-property-visibility
// The wrapper must be the wrapper of a Window, and the key one that the caller keeps alive.
extern "C" JSCompletion web_bindings_is_named_property_exposed_on_object(JSObject* wrapper, JSPropertyKey);

}
