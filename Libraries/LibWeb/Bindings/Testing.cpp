/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>

namespace Web::Bindings {

struct ScriptResultForTestingABI {
    ScriptResultForTesting::Type type;
    bool boolean;
    double number;
    FlatPtr string;
    void* wrappable;
    void* rust_interface_cell;
};

extern "C" {
void web_bindings_evaluate_script_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr source, ScriptResultForTestingABI*);
void web_bindings_evaluate_script_into_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr source, FlatPtr name, ScriptResultForTestingABI*);
void web_bindings_evaluate_script_in_realm_for_testing(GC::Cell& realm_execution_context, FlatPtr source, ScriptResultForTestingABI*);
void web_bindings_define_global_in_realm_for_testing(GC::Cell& realm_execution_context, FlatPtr name, Wrappable*);
bool web_bindings_has_wrapper_for_testing(HTML::EnvironmentSettingsObject&, Wrappable*);
bool web_bindings_has_wrapper_in_realm_for_testing(GC::Cell& realm_execution_context, Wrappable*);
HTML::EnvironmentSettingsObject* web_bindings_callback_context_of_event_listener_for_testing(DOM::EventTarget&, size_t index);
void web_bindings_define_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name, Wrappable*);
void web_bindings_define_rust_interface_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name, u16 interface_name, RustInterfaceCell*);
void web_bindings_define_rtc_encoded_audio_frame_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name, ReadonlyBytes payload, u32 ssrc, u8 payload_type, u32 rtp_timestamp, u16 sequence_number);
bool web_bindings_structured_serialize_with_transfer_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr value_source, FlatPtr transfer_source, HTML::SerializedTransferRecord** out_record);
bool web_bindings_structured_serialize_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr value_source, bool record_is_for_storage, u8 allow_shared_array_buffers, void* record, ScriptResultForTestingABI* thrown);
bool web_bindings_structured_serialize_rejects_empty_value_for_testing(HTML::EnvironmentSettingsObject&);
void web_bindings_structured_deserialize_for_testing(HTML::EnvironmentSettingsObject&, HTML::IPCSerializationRecord const*, ReadonlyBytes const* storage_bytes, FlatPtr name, ScriptResultForTestingABI*);
void web_bindings_define_shared_array_buffer_constructor_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name);
bool web_bindings_structured_deserialize_with_transfer_for_testing(HTML::EnvironmentSettingsObject&, HTML::SerializedTransferRecord*, FlatPtr name, size_t* out_count);
}

static ScriptResultForTesting script_result_from_abi(ScriptResultForTestingABI const& abi)
{
    auto has_string = abi.type == ScriptResultForTesting::Type::String || abi.type == ScriptResultForTesting::Type::Object || abi.type == ScriptResultForTesting::Type::Throw;
    return {
        .type = abi.type,
        .boolean = abi.boolean,
        .number = abi.number,
        .string = has_string ? Utf16String::adopt_raw(abi.string) : Utf16String {},
        .wrappable = static_cast<Wrappable*>(abi.wrappable),
        .rust_interface_cell = static_cast<RustInterfaceCell*>(abi.rust_interface_cell),
    };
}

ScriptResultForTesting evaluate_script_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16String const& source)
{
    ScriptResultForTestingABI abi {};
    web_bindings_evaluate_script_for_testing(settings_object, source.raw_identity(), &abi);
    return script_result_from_abi(abi);
}

ScriptResultForTesting evaluate_script_into_global_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16String const& source, Utf16FlyString const& name)
{
    ScriptResultForTestingABI abi {};
    web_bindings_evaluate_script_into_global_for_testing(settings_object, source.raw_identity(), name.raw_identity(), &abi);
    return script_result_from_abi(abi);
}

ScriptResultForTesting evaluate_script_in_realm_for_testing(GC::Cell& realm_execution_context, Utf16String const& source)
{
    ScriptResultForTestingABI abi {};
    web_bindings_evaluate_script_in_realm_for_testing(realm_execution_context, source.raw_identity(), &abi);
    return script_result_from_abi(abi);
}

bool has_wrapper_for_testing(HTML::EnvironmentSettingsObject& settings_object, Wrappable& wrappable)
{
    return web_bindings_has_wrapper_for_testing(settings_object, &wrappable);
}

bool has_wrapper_in_realm_for_testing(GC::Cell& realm_execution_context, Wrappable& wrappable)
{
    return web_bindings_has_wrapper_in_realm_for_testing(realm_execution_context, &wrappable);
}

HTML::EnvironmentSettingsObject& callback_context_of_event_listener_for_testing(DOM::EventTarget& event_target, size_t index)
{
    return *web_bindings_callback_context_of_event_listener_for_testing(event_target, index);
}

void define_global_in_realm_for_testing(GC::Cell& realm_execution_context, Utf16FlyString const& name, Wrappable& wrappable)
{
    web_bindings_define_global_in_realm_for_testing(realm_execution_context, name.raw_identity(), &wrappable);
}

void define_global_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16FlyString const& name, Wrappable& wrappable)
{
    web_bindings_define_global_for_testing(settings_object, name.raw_identity(), &wrappable);
}

void define_global_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16FlyString const& name, InterfaceName interface_name, RustInterfaceCell& cell)
{
    web_bindings_define_rust_interface_global_for_testing(settings_object, name.raw_identity(), to_underlying(interface_name), &cell);
}

void define_rtc_encoded_audio_frame_global_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16FlyString const& name, ReadonlyBytes payload, u32 ssrc, u8 payload_type, u32 rtp_timestamp, u16 sequence_number)
{
    web_bindings_define_rtc_encoded_audio_frame_global_for_testing(settings_object, name.raw_identity(), payload, ssrc, payload_type, rtp_timestamp, sequence_number);
}

WebIDL::ExceptionOr<HTML::SerializedTransferRecord> structured_serialize_with_transfer_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16String const& value_source, Utf16String const& transfer_source)
{
    // NB: Rust creates the record, and hands it over with the result.
    HTML::SerializedTransferRecord* record = nullptr;
    if (!web_bindings_structured_serialize_with_transfer_for_testing(settings_object, value_source.raw_identity(), transfer_source.raw_identity(), &record))
        return WebIDL::PendingJavaScriptException {};
    auto owned_record = adopt_own(*record);
    return move(*owned_record);
}

WebIDL::ExceptionOr<size_t> structured_deserialize_with_transfer_for_testing(HTML::EnvironmentSettingsObject& settings_object, HTML::SerializedTransferRecord& record, Utf16FlyString const& name)
{
    size_t count = 0;
    if (!web_bindings_structured_deserialize_with_transfer_for_testing(settings_object, &record, name.raw_identity(), &count))
        return WebIDL::PendingJavaScriptException {};
    return count;
}

ErrorOr<HTML::IPCSerializationRecord, ScriptResultForTesting> structured_serialize_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16String const& value_source, AllowSharedArrayBuffersForTesting allow_shared_array_buffers)
{
    HTML::IPCSerializationRecord record;
    ScriptResultForTestingABI thrown {};
    if (!web_bindings_structured_serialize_for_testing(settings_object, value_source.raw_identity(), false, to_underlying(allow_shared_array_buffers), &record, &thrown))
        return script_result_from_abi(thrown);
    return record;
}

ErrorOr<HTML::StorageSerializationRecord, ScriptResultForTesting> structured_serialize_for_storage_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16String const& value_source)
{
    HTML::StorageSerializationRecord record;
    ScriptResultForTestingABI thrown {};
    if (!web_bindings_structured_serialize_for_testing(settings_object, value_source.raw_identity(), true, to_underlying(AllowSharedArrayBuffersForTesting::CrossOriginIsolatedOnly), &record, &thrown))
        return script_result_from_abi(thrown);
    return record;
}

bool structured_serialize_rejects_empty_value_for_testing(HTML::EnvironmentSettingsObject& settings_object)
{
    return web_bindings_structured_serialize_rejects_empty_value_for_testing(settings_object);
}

ScriptResultForTesting structured_deserialize_for_testing(HTML::EnvironmentSettingsObject& settings_object, HTML::IPCSerializationRecord const& record, Utf16FlyString const& name)
{
    ScriptResultForTestingABI abi {};
    web_bindings_structured_deserialize_for_testing(settings_object, &record, nullptr, name.raw_identity(), &abi);
    return script_result_from_abi(abi);
}

ScriptResultForTesting structured_deserialize_for_testing(HTML::EnvironmentSettingsObject& settings_object, HTML::StorageSerializationRecord const& record, Utf16FlyString const& name)
{
    ScriptResultForTestingABI abi {};
    auto bytes = record.data.bytes();
    web_bindings_structured_deserialize_for_testing(settings_object, nullptr, &bytes, name.raw_identity(), &abi);
    return script_result_from_abi(abi);
}

void define_shared_array_buffer_constructor_global_for_testing(HTML::EnvironmentSettingsObject& settings_object, Utf16FlyString const& name)
{
    web_bindings_define_shared_array_buffer_constructor_global_for_testing(settings_object, name.raw_identity());
}

}
