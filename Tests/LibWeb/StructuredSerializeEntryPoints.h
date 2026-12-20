/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Utf16String.h>
#include <LibGC/Ptr.h>
#include <LibGC/Root.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>
#include <LibWeb/HTML/Window.h>

// How the tests run StructuredSerialize, StructuredSerializeForStorage and StructuredDeserialize: through the typed
// functions of LibWeb/Bindings/Testing.h, which evaluate the values to serialize from source text, and keep the values
// that they deserialize in globals of the realm, which the tests inspect through script.

using Web::Bindings::AllowSharedArrayBuffersForTesting;
using Web::Bindings::ScriptResultForTesting;

// A window for the tests. The realm of the window that create_test_window() created last is the current realm.
struct TestWindow {
    AK_ALLOC_WITH_KMALLOC;
    GC::Root<Web::HTML::Window> window;

    Web::HTML::EnvironmentSettingsObject& settings() const { return window->relevant_settings_object(); }
};

inline TestWindow create_test_window(URL::Origin top_level_origin = URL::Origin::create_opaque())
{
    return { GC::make_root(Web::Bindings::create_a_window_for_testing(move(top_level_origin))) };
}

// What the source text completes with in the realm of the settings object, which must not throw.
inline ScriptResultForTesting evaluate_for_testing(Web::HTML::EnvironmentSettingsObject& settings, StringView source)
{
    auto result = Web::Bindings::evaluate_script_for_testing(settings, Utf16String::from_utf8(source));
    if (result.type == ScriptResultForTesting::Type::Throw)
        warnln("The script of a test threw: {}", result.string);
    VERIFY(result.type != ScriptResultForTesting::Type::Throw);
    return result;
}

// A name for a new global of a realm, which holds a value of a test.
inline Utf16String next_test_value_name()
{
    static u64 next_id = 0;
    return Utf16String::formatted("testValue{}", next_id++);
}

// A value that a test created or deserialized, which a global of the realm of the settings object holds. The test reads
// it through script.
struct TestValue {
    GC::Ptr<Web::HTML::EnvironmentSettingsObject> settings;
    Utf16String name;
    ScriptResultForTesting result;

    // What the function of the source text returns when it is called with the value.
    ScriptResultForTesting apply(StringView function_source) const
    {
        return evaluate_for_testing(*settings, ByteString::formatted("({})({})", function_source, name));
    }

    double number(StringView function_source) const
    {
        auto result = apply(function_source);
        VERIFY(result.type == ScriptResultForTesting::Type::Number);
        return result.number;
    }

    bool boolean(StringView function_source) const
    {
        auto result = apply(function_source);
        VERIFY(result.type == ScriptResultForTesting::Type::Boolean);
        return result.boolean;
    }

    Utf16String string(StringView function_source) const
    {
        auto result = apply(function_source);
        VERIFY(result.type == ScriptResultForTesting::Type::String);
        return result.string;
    }

    // A new test value of what the function of the source text returns when it is called with the value.
    TestValue derived(StringView function_source) const;

    bool is_undefined() const { return result.type == ScriptResultForTesting::Type::Undefined; }
    bool is_null() const { return result.type == ScriptResultForTesting::Type::Null; }
    bool is_object() const { return result.type == ScriptResultForTesting::Type::Object; }
    bool is_string() const { return result.type == ScriptResultForTesting::Type::String; }

    bool as_bool() const
    {
        VERIFY(result.type == ScriptResultForTesting::Type::Boolean);
        return result.boolean;
    }

    double as_double() const
    {
        VERIFY(result.type == ScriptResultForTesting::Type::Number);
        return result.number;
    }

    Utf16String const& as_string() const
    {
        VERIFY(result.type == ScriptResultForTesting::Type::String);
        return result.string;
    }
};

// A new global of a new name in the realm of the settings object, whose value is what the source text completes with.
inline TestValue create_test_value(Web::HTML::EnvironmentSettingsObject& settings, StringView source)
{
    auto name = next_test_value_name();
    auto result = Web::Bindings::evaluate_script_into_global_for_testing(settings, Utf16String::from_utf8(source), Utf16FlyString { name });
    if (result.type == ScriptResultForTesting::Type::Throw)
        warnln("The script of a test threw: {}", result.string);
    VERIFY(result.type != ScriptResultForTesting::Type::Throw);
    return { &settings, move(name), move(result) };
}

inline TestValue TestValue::derived(StringView function_source) const
{
    return create_test_value(*settings, ByteString::formatted("({})({})", function_source, name));
}

// The value of the property of the name on the value.
inline TestValue property_of(TestValue const& value, StringView name)
{
    return value.derived(ByteString::formatted("v => v[\"{}\"]", name));
}

inline double number_property(TestValue const& value, StringView name)
{
    return value.number(ByteString::formatted("v => v[\"{}\"]", name));
}

inline Utf16String string_property(TestValue const& value, StringView name)
{
    return value.string(ByteString::formatted("v => v[\"{}\"]", name));
}

// The name of the interface of a class of LibWeb whose objects are those of an interface implemented in Rust, as the
// tests name it.
template<typename T>
constexpr StringView interface_name_for_testing();

// The object that the platform object that the script result is wraps, whose interface must be that of the class.
template<typename T>
requires(IsBaseOf<Web::Bindings::Wrappable, T> || Web::Bindings::RustInterfaceHandle<T>)
inline T& unwrap_wrappable(ScriptResultForTesting const& result)
{
    if constexpr (IsBaseOf<Web::Bindings::Wrappable, T>) {
        VERIFY(result.wrappable);
        return as<T>(*result.wrappable);
    } else {
        VERIFY(result.rust_interface_cell);
        VERIFY(result.string == Utf16String::formatted("[object {}]", interface_name_for_testing<T>()));
        return static_cast<T&>(*result.rust_interface_cell);
    }
}

template<typename T>
requires(IsBaseOf<Web::Bindings::Wrappable, T> || Web::Bindings::RustInterfaceHandle<T>)
inline T& unwrap_wrappable(TestValue const& value)
{
    return unwrap_wrappable<T>(value.result);
}

// StructuredSerialize, in the realm of the settings object, of what the source text completes with.
inline ErrorOr<Web::HTML::IPCSerializationRecord, ScriptResultForTesting> structured_serialize(Web::HTML::EnvironmentSettingsObject& settings, StringView source, AllowSharedArrayBuffersForTesting allow_shared_array_buffers = AllowSharedArrayBuffersForTesting::CrossOriginIsolatedOnly)
{
    return Web::Bindings::structured_serialize_for_testing(settings, Utf16String::from_utf8(source), allow_shared_array_buffers);
}

inline ErrorOr<Web::HTML::IPCSerializationRecord, ScriptResultForTesting> structured_serialize(TestValue const& value, AllowSharedArrayBuffersForTesting allow_shared_array_buffers = AllowSharedArrayBuffersForTesting::CrossOriginIsolatedOnly)
{
    return Web::Bindings::structured_serialize_for_testing(*value.settings, value.name, allow_shared_array_buffers);
}

// StructuredSerializeForStorage, in the realm of the settings object, of what the source text completes with.
inline ErrorOr<Web::HTML::StorageSerializationRecord, ScriptResultForTesting> structured_serialize_for_storage(Web::HTML::EnvironmentSettingsObject& settings, StringView source)
{
    return Web::Bindings::structured_serialize_for_storage_for_testing(settings, Utf16String::from_utf8(source));
}

inline ErrorOr<Web::HTML::StorageSerializationRecord, ScriptResultForTesting> structured_serialize_for_storage(TestValue const& value)
{
    return Web::Bindings::structured_serialize_for_storage_for_testing(*value.settings, value.name);
}

// StructuredDeserialize of the record in the realm of the settings object, into a new test value.
template<typename Record>
inline ErrorOr<TestValue, ScriptResultForTesting> structured_deserialize(Record const& record, Web::HTML::EnvironmentSettingsObject& settings)
{
    auto name = next_test_value_name();
    auto result = Web::Bindings::structured_deserialize_for_testing(settings, record, Utf16FlyString { name });
    if (result.type == ScriptResultForTesting::Type::Throw)
        return result;
    return TestValue { &settings, move(name), move(result) };
}
