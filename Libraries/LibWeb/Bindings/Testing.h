/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Utf16FlyString.h>
#include <AK/Utf16String.h>
#include <LibGC/Forward.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/WebIDL/ExceptionOr.h>

// What the C++ unit tests of LibWeb do with script, which the Rust bindings run, in
// Libraries/LibWeb/Bindings/Rust/src/bindings/testing.rs.

namespace Web::Bindings {

enum class InterfaceName : u16;
class RustInterfaceCell;

// The value that a script that a test evaluated completed with, or what it threw.
struct ScriptResultForTesting {
    enum class Type : u8 {
        Undefined,
        Null,
        Boolean,
        Number,
        String,
        Object,
        Throw,
    };

    Type type { Type::Undefined };
    bool boolean { false };
    double number { 0 };
    // The string, or what the object or the thrown value converts to without side effects. A syntax error throws its
    // message.
    Utf16String string;
    // The wrappable that the object wraps, if it wraps one.
    GC::Ptr<Wrappable> wrappable;
    // The object of an interface implemented in Rust that the object wraps, if it wraps one.
    GC::Ptr<RustInterfaceCell> rust_interface_cell;
};

// Parses the source text as a classic script in the realm of the settings object, and runs it with the settings object
// prepared to run script. Afterwards, the kept objects of the agent are cleared, as a microtask checkpoint would, so
// that the targets of WeakRefs can be collected once nothing else references them.
WEB_API ScriptResultForTesting evaluate_script_for_testing(HTML::EnvironmentSettingsObject&, Utf16String const& source);

// The same, in the realm of a realm execution context from create_a_realm_of_wrapper_world_for_window(), such as one of
// a world other than the main one, with the context pushed onto the execution context stack while the script runs.
WEB_API ScriptResultForTesting evaluate_script_in_realm_for_testing(GC::Cell& realm_execution_context, Utf16String const& source);

// Defines a property of the name on the global object of the realm of the settings object, whose value is the wrapper
// of the wrappable in that realm.
WEB_API void define_global_for_testing(HTML::EnvironmentSettingsObject&, Utf16FlyString const& name, Wrappable&);

// The same, in the realm of a realm execution context from create_a_realm_of_wrapper_world_for_window().
WEB_API void define_global_in_realm_for_testing(GC::Cell& realm_execution_context, Utf16FlyString const& name, Wrappable&);

// Whether the wrappable has a wrapper in the realm of the settings object, or of a realm execution context from
// create_a_realm_of_wrapper_world_for_window(), without creating one. Unlike a WeakRef, which keeps the identity of the
// wrapper of its target, this lets a test see that a wrapper that nothing references is collected.
WEB_API bool has_wrapper_for_testing(HTML::EnvironmentSettingsObject&, Wrappable&);
WEB_API bool has_wrapper_in_realm_for_testing(GC::Cell& realm_execution_context, Wrappable&);

// The same as define_global_for_testing(), for an object of an interface implemented in Rust.
WEB_API void define_global_for_testing(HTML::EnvironmentSettingsObject&, Utf16FlyString const& name, InterfaceName, RustInterfaceCell&);

// Defines a property of the name on the global object of the realm of the settings object, whose value is the wrapper
// in that realm of a new RTCEncodedAudioFrame of the payload and the fields of an RTP packet, as a frame enters a
// script transform.
WEB_API void define_rtc_encoded_audio_frame_global_for_testing(HTML::EnvironmentSettingsObject&, Utf16FlyString const& name, ReadonlyBytes payload, u32 ssrc, u8 payload_type, u32 rtp_timestamp, u16 sequence_number);

// StructuredSerializeWithTransfer, in the realm of the settings object, of what the first source text completes with,
// with the transfer list of the elements of the array that the second one completes with. Each is evaluated as by
// evaluate_script_for_testing(), and must not throw.
WEB_API WebIDL::ExceptionOr<HTML::SerializedTransferRecord> structured_serialize_with_transfer_for_testing(HTML::EnvironmentSettingsObject&, Utf16String const& value_source, Utf16String const& transfer_source);

// StructuredDeserializeWithTransfer of the record in the realm of the settings object, which defines a property of the
// name on the global object of that realm whose value is a new array of [[TransferredValues]], and returns how many
// there are.
WEB_API WebIDL::ExceptionOr<size_t> structured_deserialize_with_transfer_for_testing(HTML::EnvironmentSettingsObject&, HTML::SerializedTransferRecord&, Utf16FlyString const& name);

template<typename T>
requires(IsBaseOf<RustInterfaceCell, T>)
void define_global_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16FlyString const& name, T& object)
{
    define_global_for_testing(settings_object, name, T::s_interface_name, object);
}

}
