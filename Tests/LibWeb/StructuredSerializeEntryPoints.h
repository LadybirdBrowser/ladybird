/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Span.h>
#include <LibGC/Root.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>
#include <LibJS/Runtime/Value.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>
#include <LibWeb/HTML/Window.h>

// The entry points through which script runs StructuredSerialize, StructuredSerializeForStorage and
// StructuredDeserialize, in Libraries/LibWeb/Bindings/Rust/src/html/structured_serialize/exports.rs. The tests call
// them directly, as LibWeb's C++ code never handles the JavaScript values they take and return.

extern "C" {
JSCompletion web_rust_structured_serialize(JSValue, u8 allow_shared_array_buffers, Web::HTML::IPCSerializationRecord*);
JSCompletion web_rust_structured_serialize_for_storage(JSValue, Web::HTML::StorageSerializationRecord*);
JSCompletion web_rust_structured_deserialize(JS::Realm* target_realm, Web::HTML::IPCSerializationRecord const*);
JSCompletion web_rust_structured_deserialize_for_storage(JS::Realm* target_realm, ReadonlyBytes);
}

// A window for the tests, and its realm, which is the current realm once it is created.
struct TestWindow {
    AK_ALLOC_WITH_KMALLOC;
    GC::Root<Web::HTML::Window> window;
    GC::Root<JS::Realm> realm;
};

inline HashMap<JS::Realm const*, GC::Root<Web::HTML::Window>>& test_windows_by_realm()
{
    static auto& test_windows_by_realm = *new HashMap<JS::Realm const*, GC::Root<Web::HTML::Window>>;
    return test_windows_by_realm;
}

inline TestWindow create_test_window()
{
    auto& window = Web::Bindings::create_a_window_for_testing();
    auto& realm = *JS::VM::the().current_realm();
    test_windows_by_realm().set(&realm, GC::make_root(window));
    return { GC::make_root(window), GC::make_root(realm) };
}

// The settings object of the realm of a window that create_test_window() created.
inline Web::HTML::EnvironmentSettingsObject& test_settings_of(JS::Realm const& realm)
{
    return test_windows_by_realm().get(&realm).value()->relevant_settings_object();
}

// AllowSharedArrayBuffers of exports.rs. SameAgentAlways bypasses the cross-origin isolated capability gate of
// serializing a SharedArrayBuffer, for internal clones that never leave the surrounding agent.
enum class AllowSharedArrayBuffers : u8 {
    CrossOriginIsolatedOnly,
    SameAgentAlways,
};

inline JS::ThrowCompletionOr<Web::HTML::IPCSerializationRecord> structured_serialize(JS::Value value, AllowSharedArrayBuffers allow_shared_array_buffers = AllowSharedArrayBuffers::CrossOriginIsolatedOnly)
{
    Web::HTML::IPCSerializationRecord record;
    TRY(JS::HostABI::completion_from_abi<JS::Value>(web_rust_structured_serialize(JS::HostABI::value_to_abi(value), to_underlying(allow_shared_array_buffers), &record)));
    return record;
}

inline JS::ThrowCompletionOr<Web::HTML::StorageSerializationRecord> structured_serialize_for_storage(JS::Value value)
{
    Web::HTML::StorageSerializationRecord record;
    TRY(JS::HostABI::completion_from_abi<JS::Value>(web_rust_structured_serialize_for_storage(JS::HostABI::value_to_abi(value), &record)));
    return record;
}

inline JS::ThrowCompletionOr<JS::Value> structured_deserialize(Web::HTML::IPCSerializationRecord const& record, JS::Realm& target_realm)
{
    Web::HTML::TemporaryExecutionContext execution_context { test_settings_of(target_realm) };
    return JS::HostABI::completion_from_abi<JS::Value>(web_rust_structured_deserialize(&target_realm, &record));
}

inline JS::ThrowCompletionOr<JS::Value> structured_deserialize(Web::HTML::StorageSerializationRecord const& record, JS::Realm& target_realm)
{
    Web::HTML::TemporaryExecutionContext execution_context { test_settings_of(target_realm) };
    return JS::HostABI::completion_from_abi<JS::Value>(web_rust_structured_deserialize_for_storage(&target_realm, record.data.bytes()));
}
