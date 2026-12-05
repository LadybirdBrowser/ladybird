/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/HostModule.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/WebAssembly/WebAssembly.h>

extern "C" {

// The entry points of the WebAssembly JavaScript Interface, in Libraries/LibWeb/Bindings/Rust/src/web_assembly.
JSCompletion web_rust_web_assembly_parse_a_webassembly_module(JSVM*, void* realm, u8 const* bytes, size_t length, u8 const* filename, size_t filename_length, void* host_defined, JSModule** module_record);

// What the WebAssembly JavaScript Interface asks of LibWeb, declared on the Rust side in
// Libraries/LibWeb/Bindings/Rust/src/web_assembly.
bool web_bindings_current_agent_cluster(u64* agent_cluster);
bool web_bindings_agent_cluster_of_realm(void* realm, u64* agent_cluster);
}

namespace Web::WebAssembly {

using namespace JS::HostABI;

JS::ThrowCompletionOr<GC::Ref<JS::HostModule>> parse_a_webassembly_module(ReadonlyBytes bytes, JS::Realm& realm, StringView filename, GC::Ptr<GC::Cell> host_defined)
{
    JSModule* module_record = nullptr;
    auto completion = web_rust_web_assembly_parse_a_webassembly_module(vm_to_abi(realm.vm()), &realm, bytes.data(), bytes.size(),
        reinterpret_cast<u8 const*>(filename.characters_without_null_termination()), filename.length(), host_defined.ptr(), &module_record);
    TRY(completion_from_abi<void>(completion));
    return static_cast<JS::HostModule&>(*module_from_abi(module_record));
}

}

extern "C" {

static bool write_agent_cluster(Optional<u64> agent_cluster_id, u64* agent_cluster)
{
    if (!agent_cluster_id.has_value())
        return false;
    *agent_cluster = *agent_cluster_id;
    return true;
}

// The current Realm's corresponding agent cluster.
bool web_bindings_current_agent_cluster(u64* agent_cluster)
{
    return write_agent_cluster(Web::HTML::current_settings_object().agent_cluster_id(), agent_cluster);
}

// The realm's corresponding agent cluster.
bool web_bindings_agent_cluster_of_realm(void* realm, u64* agent_cluster)
{
    auto& settings = Web::Bindings::principal_host_defined_environment_settings_object(*static_cast<JS::Realm*>(realm));
    return write_agent_cluster(settings.agent_cluster_id(), agent_cluster);
}
}
