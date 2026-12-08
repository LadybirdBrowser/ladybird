/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/RustInterface.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/HTML/Scripting/Environments.h>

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
void web_bindings_evaluate_script_in_realm_for_testing(GC::Cell& realm_execution_context, FlatPtr source, ScriptResultForTestingABI*);
void web_bindings_define_global_in_realm_for_testing(GC::Cell& realm_execution_context, FlatPtr name, Wrappable*);
bool web_bindings_has_wrapper_for_testing(HTML::EnvironmentSettingsObject&, Wrappable*);
bool web_bindings_has_wrapper_in_realm_for_testing(GC::Cell& realm_execution_context, Wrappable*);
void web_bindings_define_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name, Wrappable*);
void web_bindings_define_rust_interface_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name, u16 interface_name, RustInterfaceCell*);
void web_bindings_define_rtc_encoded_audio_frame_global_for_testing(HTML::EnvironmentSettingsObject&, FlatPtr name, ReadonlyBytes payload, u32 ssrc, u8 payload_type, u32 rtp_timestamp, u16 sequence_number);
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

}
