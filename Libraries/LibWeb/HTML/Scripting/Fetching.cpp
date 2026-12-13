/*
 * Copyright (c) 2022-2023, networkException <networkexception@serenityos.org>
 * Copyright (c) 2024, Tim Ledbetter <timledbetter@gmail.com>
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibCore/ImmutableBytes.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibHTTP/Cache/Utilities.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWebCommon/HTML/PolicyContainers.h>

namespace Web::HTML {

// A fetch client that the Rust bindings are lent, one of whose members is null.
// NB: Laid out as RawFetchClient in Libraries/LibWeb/Bindings/Rust/src/html/fetch_client.rs.
struct RawFetchClient {
    GC::Ptr<EnvironmentSettingsObject> settings_object;
    RemoteEnvironmentSettings const* remote_settings;
};

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs.
FlatPtr web_html_resolve_a_module_integrity_metadata(URL::FFI::RustUrl const&, EnvironmentSettingsObject const&);
void web_html_set_up_the_module_script_request(Fetch::Infrastructure::Request*, RawScriptFetchOptions);
void web_html_fetch_a_classic_script(URL::FFI::RustUrl const&, EnvironmentSettingsObject&, RawScriptFetchOptions, u8 cors_setting, FlatPtr character_encoding, GC::Cell& on_complete);
void web_html_fetch_a_classic_worker_script(URL::FFI::RustUrl const&, RawFetchClient, u8 destination, EnvironmentSettingsObject&, GC::Cell* perform_fetch, GC::Cell& on_complete);
ClassicScript* web_html_fetch_a_classic_worker_imported_script(URL::FFI::RustUrl const&, EnvironmentSettingsObject&, GC::Cell* perform_fetch);
bool web_html_classic_worker_imported_script_has_response(GC::Cell& process_response_consume_body);
void web_html_fetch_a_worklet_module_worker_script_graph(URL::FFI::RustUrl const&, RawFetchClient, u8 destination, u8 credentials_mode, EnvironmentSettingsObject&, GC::Cell* perform_fetch, GC::Cell& on_complete);
void web_html_fetch_an_external_module_script_graph(URL::FFI::RustUrl const&, EnvironmentSettingsObject&, RawScriptFetchOptions, GC::Cell& on_complete);
void web_html_fetch_a_modulepreload_module_script_graph(URL::FFI::RustUrl const&, u8 destination, EnvironmentSettingsObject&, RawScriptFetchOptions, GC::Cell& on_complete);
void web_html_fetch_an_inline_module_script_graph(FlatPtr filename, FlatPtr source_text, URL::FFI::RustUrl const& base_url, EnvironmentSettingsObject&, RawScriptFetchOptions, size_t source_line_number, GC::Cell& on_complete);
void web_html_process_response_consume_body(GC::Cell& process_response_consume_body, Fetch::Infrastructure::ResponseView&, bool has_body_bytes, ReadonlyBytes body_bytes);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/fetching.rs.
EnvironmentSettingsObject* web_html_script_settings_object(Script&);
void web_html_script_base_url(Script&, void* base_url, void (*on_url)(void*, URL::FFI::RustUrl const*));
void web_html_run_on_fetch_script_complete(GC::Function<void(GC::Ptr<Script>)>&, Script*);
void web_html_fetch_script(EnvironmentSettingsObject&, Fetch::Infrastructure::Request&, PerformTheFetchHookFunction*, bool is_top_level, bool pauses, GC::Cell& process_response_consume_body);
void web_html_wait_for_classic_worker_imported_script(EnvironmentSettingsObject&, bool spin, GC::Cell& process_response_consume_body);
Fetch::Infrastructure::Request* web_html_create_potential_cors_request(URL::FFI::RustUrl const*, u8 destination, u8 cors_attribute_state);
void web_html_set_up_module_script_request_of_world_realm(Fetch::Infrastructure::Request&, EnvironmentSettingsObject&);
bool web_html_compiled_script_cache_partition(Fetch::Infrastructure::Request const&, Fetch::Infrastructure::ResponseView const&, FlatPtr* partition);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/fetch_client.rs.
void web_html_remote_environment_settings_ref(RemoteEnvironmentSettings const&);
void web_html_remote_environment_settings_unref(RemoteEnvironmentSettings const&);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/module_loading.rs.
bool web_html_global_object_is_worklet_or_service_worker_global_scope(EnvironmentSettingsObject&);
}

static RawFetchClient raw_fetch_client(FetchClient const& fetch_client)
{
    return fetch_client.visit(
        [](GC::Ref<EnvironmentSettingsObject> const& settings_object) { return RawFetchClient { settings_object.ptr(), nullptr }; },
        [](NonnullRefPtr<RemoteEnvironmentSettings const> const& settings) { return RawFetchClient { nullptr, settings.ptr() }; });
}

ScriptFetchOptions default_script_fetch_options()
{
    // The default script fetch options are a script fetch options whose cryptographic nonce is the empty string,
    // integrity metadata is the empty string, parser metadata is "not-parser-inserted", credentials mode is "same-origin",
    // referrer policy is the empty string, and fetch priority is "auto".
    return ScriptFetchOptions {
        .cryptographic_nonce = {},
        .integrity_metadata = {},
        .parser_metadata = Fetch::Infrastructure::Request::ParserMetadata::NotParserInserted,
        .credentials_mode = Fetch::Infrastructure::Request::CredentialsMode::SameOrigin,
        .referrer_policy = {},
        .fetch_priority = Fetch::Infrastructure::Request::Priority::Auto
    };
}

ScriptFetchOptions ScriptFetchOptions::from_raw(RawScriptFetchOptions const& options)
{
    return {
        .cryptographic_nonce = Utf16String::adopt_raw(options.cryptographic_nonce),
        .integrity_metadata = Utf16String::adopt_raw(options.integrity_metadata),
        .parser_metadata = static_cast<Fetch::Infrastructure::Request::ParserMetadata>(options.parser_metadata),
        .credentials_mode = static_cast<Fetch::Infrastructure::Request::CredentialsMode>(options.credentials_mode),
        .referrer_policy = static_cast<ReferrerPolicy::ReferrerPolicy>(options.referrer_policy),
        .render_blocking = options.render_blocking,
        .fetch_priority = static_cast<Fetch::Infrastructure::Request::Priority>(options.fetch_priority),
    };
}

RawScriptFetchOptions ScriptFetchOptions::into_raw() &&
{
    return {
        .cryptographic_nonce = move(cryptographic_nonce).into_raw(),
        .integrity_metadata = move(integrity_metadata).into_raw(),
        .parser_metadata = static_cast<u8>(parser_metadata),
        .credentials_mode = static_cast<u8>(credentials_mode),
        .referrer_policy = static_cast<u8>(referrer_policy),
        .render_blocking = render_blocking,
        .fetch_priority = static_cast<u8>(fetch_priority),
    };
}

EnvironmentSettingsObject* web_html_script_settings_object(Script& script)
{
    return &script.settings_object();
}

void web_html_script_base_url(Script& script, void* base_url, void (*on_url)(void*, URL::FFI::RustUrl const*))
{
    if (!script.base_url().has_value())
        return;
    auto rust_url = script.base_url()->to_rust();
    on_url(base_url, &rust_url);
}

// Whether the global object of the settings object implements WorkletGlobalScope or ServiceWorkerGlobalScope.
bool web_html_global_object_is_worklet_or_service_worker_global_scope(EnvironmentSettingsObject& settings_object)
{
    auto const& global_object = settings_object.global_object_impl();
    return global_object.implements_interface("WorkletGlobalScope"_string) || global_object.implements_interface("ServiceWorkerGlobalScope"_string);
}

void web_html_run_on_fetch_script_complete(GC::Function<void(GC::Ptr<Script>)>& on_complete, Script* script)
{
    on_complete.function()(script);
}

void web_html_remote_environment_settings_ref(RemoteEnvironmentSettings const& settings)
{
    settings.ref();
}

void web_html_remote_environment_settings_unref(RemoteEnvironmentSettings const& settings)
{
    settings.unref();
}

void web_html_fetch_script(EnvironmentSettingsObject& settings_object, Fetch::Infrastructure::Request& request, PerformTheFetchHookFunction* perform_fetch, bool is_top_level, bool pauses, GC::Cell& steps)
{
    auto process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { steps }), [](GC::Ref<GC::Cell>& steps, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        auto const* bytes = body_bytes.get_pointer<Core::ImmutableBytes>();
        web_html_process_response_consume_body(steps, response, bytes != nullptr, bytes ? bytes->bytes() : ReadonlyBytes {});
    });

    if (perform_fetch) {
        perform_fetch->function()(request, is_top_level ? TopLevelModule::Yes : TopLevelModule::No, process_response_consume_body);
        return;
    }

    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { pauses ? Fetch::Engine::BodyIntent::SyncAccumulate : Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = process_response_consume_body;
    Fetch::Fetching::fetch(settings_object, request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)), pauses ? Fetch::Fetching::UseParallelQueue::Yes : Fetch::Fetching::UseParallelQueue::No);
}

void web_html_wait_for_classic_worker_imported_script(EnvironmentSettingsObject& settings_object, bool spin, GC::Cell& steps)
{
    auto& event_loop = settings_object.responsible_event_loop();
    auto response_is_not_null = GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { steps }), [](GC::Ref<GC::Cell>& steps) -> bool {
        return web_html_classic_worker_imported_script_has_response(steps);
    });
    if (spin) {
        event_loop.spin_until(response_is_not_null);
        return;
    }
    auto pause_handle = event_loop.pause(EventLoop::UpdateTheRendering::No);
    Platform::EventLoopPlugin::the().spin_until(response_is_not_null);
}

Fetch::Infrastructure::Request* web_html_create_potential_cors_request(URL::FFI::RustUrl const* rust_url, u8 destination, u8 cors_attribute_state)
{
    URL::URL url;
    url.set_from_rust(*rust_url);
    return &create_potential_CORS_request(url, static_cast<Fetch::Infrastructure::Request::Destination>(destination), static_cast<CORSSettingAttribute>(cors_attribute_state)).leak_ref();
}

void web_html_set_up_module_script_request_of_world_realm(Fetch::Infrastructure::Request& request, EnvironmentSettingsObject& settings_object)
{
    auto policy_container = settings_object.policy_container()->clone();
    policy_container->csp_list = {};
    policy_container->integrity_policy = {};
    policy_container->report_only_integrity_policy = {};
    request.set_policy_container(move(policy_container));
    request.set_service_workers_mode(Fetch::Infrastructure::Request::ServiceWorkersMode::None);
}

bool web_html_compiled_script_cache_partition(Fetch::Infrastructure::Request const& request, Fetch::Infrastructure::ResponseView const& response, FlatPtr* raw_partition)
{
    if (!Fetch::Fetching::http_memory_cache_enabled() || request.cache_mode() == HTTP::CacheMode::NoStore)
        return false;
    if (!HTTP::is_cacheable(request.method(), request.header_list()) || !HTTP::is_cacheable(response.status(), response.header_list()))
        return false;

    auto partition = Fetch::Fetching::determine_the_http_cache_partition(request);
    if (!partition.has_value())
        return false;

    *raw_partition = partition.release_value().into_raw();
    return true;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#set-up-the-module-script-request
void set_up_module_script_request(Fetch::Infrastructure::Request& request, ScriptFetchOptions const& options)
{
    web_html_set_up_the_module_script_request(&NonnullRefPtr { request }.leak_ref(), ScriptFetchOptions { options }.into_raw());
}

// https://html.spec.whatwg.org/multipage/webappapis.html#resolving-a-module-integrity-metadata
Utf16String resolve_a_module_integrity_metadata(URL::URL const& url, EnvironmentSettingsObject& settings_object)
{
    return Utf16String::adopt_raw(web_html_resolve_a_module_integrity_metadata(url.to_rust(), settings_object));
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-script
void fetch_classic_script(URL::URL const& url, EnvironmentSettingsObject& settings_object, ScriptFetchOptions options, CORSSettingAttribute cors_setting, Utf16String const& character_encoding, OnFetchScriptComplete on_complete)
{
    web_html_fetch_a_classic_script(url.to_rust(), settings_object, move(options).into_raw(), to_underlying(cors_setting), character_encoding.raw_identity(), on_complete);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
void fetch_classic_worker_script(URL::URL const& url, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch, OnFetchScriptComplete on_complete)
{
    web_html_fetch_a_classic_worker_script(url.to_rust(), raw_fetch_client(fetch_client), static_cast<u8>(destination), settings_object, perform_fetch.ptr(), on_complete);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-imported-script
WebIDL::ExceptionOr<GC::Ref<ClassicScript>> fetch_a_classic_worker_imported_script(URL::URL const& url, HTML::EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch)
{
    auto* script = web_html_fetch_a_classic_worker_imported_script(url.to_rust(), settings_object, perform_fetch.ptr());
    if (!script)
        return WebIDL::NetworkError::create("Network error"_utf16);
    return GC::Ref { *script };
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-worker-script-tree
void fetch_module_worker_script_graph(URL::URL const& url, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch, OnFetchScriptComplete on_complete, Fetch::Infrastructure::Request::CredentialsMode credentials_mode)
{
    fetch_worklet_module_worker_script_graph(url, fetch_client, destination, settings_object, perform_fetch, on_complete, credentials_mode);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-worklet/module-worker-script-graph
void fetch_worklet_module_worker_script_graph(URL::URL const& url, FetchClient const& fetch_client, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, PerformTheFetchHook perform_fetch, OnFetchScriptComplete on_complete, Fetch::Infrastructure::Request::CredentialsMode credentials_mode)
{
    web_html_fetch_a_worklet_module_worker_script_graph(url.to_rust(), raw_fetch_client(fetch_client), static_cast<u8>(destination), static_cast<u8>(credentials_mode), settings_object, perform_fetch.ptr(), on_complete);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-script-tree
void fetch_external_module_script_graph(URL::URL const& url, EnvironmentSettingsObject& settings_object, ScriptFetchOptions options, OnFetchScriptComplete on_complete)
{
    web_html_fetch_an_external_module_script_graph(url.to_rust(), settings_object, move(options).into_raw(), on_complete);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-modulepreload-module-script-graph
void fetch_modulepreload_module_script_graph(URL::URL const& url, Fetch::Infrastructure::Request::Destination destination, EnvironmentSettingsObject& settings_object, ScriptFetchOptions options, OnFetchScriptComplete on_complete)
{
    web_html_fetch_a_modulepreload_module_script_graph(url.to_rust(), static_cast<u8>(destination), settings_object, move(options).into_raw(), on_complete);
}

// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-an-inline-module-script-graph
void fetch_inline_module_script_graph(ByteString const& filename, Utf16String source_text, URL::URL const& base_url, EnvironmentSettingsObject& settings_object, ScriptFetchOptions options, size_t source_line_number, OnFetchScriptComplete on_complete)
{
    web_html_fetch_an_inline_module_script_graph(Utf16String::from_utf8(filename).into_raw(), move(source_text).into_raw(), base_url.to_rust(), settings_object, move(options).into_raw(), source_line_number, on_complete);
}

}
