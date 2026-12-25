/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/RustIntegration.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>

namespace Web::ServiceWorker {

extern "C" {
// Defined in Bindings/Rust/src/service_worker/service_worker_global_scope.rs.
GC::ForeignCell* web_service_worker_global_scope_create(ServiceWorkerGlobalScope&, GC::ForeignCell& worker_global_scope);
void web_service_worker_global_scope_set_service_worker(GC::ForeignCell&, FfiServiceWorkerDescriptor const&);
void web_service_worker_global_scope_set_registration(GC::ForeignCell&, FfiServiceWorkerRegistrationSnapshot const&);
void web_service_worker_global_scope_service_worker_state_changed(GC::ForeignCell&, u64 id, u8 state);
void web_service_worker_global_scope_registration_state_changed(GC::ForeignCell&, u8 target, FfiServiceWorkerDescriptor const& source);
void web_service_worker_global_scope_registration_update_via_cache_changed(GC::ForeignCell&, u8 update_via_cache);
void web_service_worker_global_scope_prune_script_resource_map(GC::ForeignCell&);
void web_service_worker_global_scope_set_force_bypass_cache_for_import_scripts(GC::ForeignCell&, bool);
void web_service_worker_global_scope_set_registration_is_stale(GC::ForeignCell&, bool);
void web_service_worker_global_scope_set_imported_script_resource(GC::ForeignCell&, URL::FFI::RustUrl const&, Fetch::Infrastructure::ResponseView&, Core::ImmutableBytes const& body);
void web_service_worker_global_scope_set_module_script_resource(GC::ForeignCell&, Fetch::Infrastructure::ResponseView&, Core::ImmutableBytes const& body);
void web_service_worker_global_scope_import_scripts_perform_the_fetch_hook(GC::ForeignCell&, Fetch::Infrastructure::Request&, GC::Cell& process_custom_fetch_response);
void web_service_worker_global_scope_module_scripts_perform_the_fetch_hook(GC::ForeignCell&, Fetch::Infrastructure::Request&, bool is_top_level, GC::Cell& process_custom_fetch_response);

// Defined in Bindings/Rust/src/service_worker/is_async_module.rs.
bool web_rust_service_worker_is_async_module(HTML::ModuleScript&);

// Called by Bindings/Rust/src/service_worker/service_worker_global_scope.rs.
HTML::PerformTheFetchHookFunction* web_service_worker_create_import_scripts_perform_the_fetch_hook(GC::ForeignCell&);
void web_service_worker_run_process_custom_fetch_response(Fetch::Fetching::ProcessResponseConsumeBodyFunction&, Fetch::Infrastructure::ResponseView&, Core::ImmutableBytes const* body);
}

GC_DEFINE_ALLOCATOR(ServiceWorkerGlobalScope);

ServiceWorkerGlobalScope::~ServiceWorkerGlobalScope() = default;

ServiceWorkerGlobalScope::ServiceWorkerGlobalScope(GC::Ref<Web::Page> page)
    : HTML::WorkerGlobalScope(page)
{
    // NB: Rust reads a ServiceWorkerGlobalScope as the ServiceWorkerGlobalScopePrefix it starts with.
    static_assert(offsetof(ServiceWorkerGlobalScope, m_core) == offsetof(DOM::RustFFI::ServiceWorkerGlobalScopePrefix, core));
    static_assert(offsetof(ServiceWorkerGlobalScope, m_core) >= sizeof(HTML::WorkerGlobalScope));

    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE);
    m_core.state = *web_service_worker_global_scope_create(*this, state());
}

void ServiceWorkerGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_core.state);
}

void ServiceWorkerGlobalScope::set_service_worker(ServiceWorkerDescriptor const& service_worker)
{
    String script_url;
    web_service_worker_global_scope_set_service_worker(service_worker_state(), descriptor_to_ffi(service_worker, script_url));
}

void ServiceWorkerGlobalScope::set_registration(ServiceWorkerRegistrationSnapshot const& registration)
{
    SerializedRegistrationSnapshotURLs urls;
    web_service_worker_global_scope_set_registration(service_worker_state(), snapshot_to_ffi(registration, urls));
}

void ServiceWorkerGlobalScope::service_worker_state_changed(ServiceWorkerDescriptor const& worker)
{
    web_service_worker_global_scope_service_worker_state_changed(service_worker_state(), worker.id, to_underlying(worker.state));
}

void ServiceWorkerGlobalScope::registration_state_changed(ServiceWorkerRegistrationSlot target, Optional<ServiceWorkerDescriptor> const& source)
{
    String script_url;
    web_service_worker_global_scope_registration_state_changed(service_worker_state(), to_underlying(target), descriptor_to_ffi(source, script_url));
}

void ServiceWorkerGlobalScope::registration_update_via_cache_changed(ServiceWorkerUpdateViaCache update_via_cache)
{
    web_service_worker_global_scope_registration_update_via_cache_changed(service_worker_state(), to_underlying(update_via_cache));
}

void ServiceWorkerGlobalScope::prune_script_resource_map()
{
    web_service_worker_global_scope_prune_script_resource_map(service_worker_state());
}

void ServiceWorkerGlobalScope::set_force_bypass_cache_for_import_scripts(bool force_bypass_cache_for_import_scripts)
{
    web_service_worker_global_scope_set_force_bypass_cache_for_import_scripts(service_worker_state(), force_bypass_cache_for_import_scripts);
}

void ServiceWorkerGlobalScope::set_registration_is_stale(bool registration_is_stale)
{
    web_service_worker_global_scope_set_registration_is_stale(service_worker_state(), registration_is_stale);
}

void ServiceWorkerGlobalScope::set_imported_script_resources(Vector<ServiceWorkerScriptResource> resources)
{
    for (auto& resource : resources) {
        auto response = response_from_script_resource(resource);
        auto body = Core::ImmutableBytes::adopt(move(resource.body));
        web_service_worker_global_scope_set_imported_script_resource(service_worker_state(), resource.url.to_rust(), response, body);
    }
}

ServiceWorkerScriptResource script_resource_from_response(URL::URL url, Fetch::Infrastructure::ResponseView const& response, ReadonlyBytes body)
{
    auto unsafe_response = response.record()->unsafe_response();

    // A module script's base URL is its response's URL, which a redirect makes another than the script's.
    Optional<URL::URL> response_url;
    if (auto url_of_response = unsafe_response->url(); url_of_response.has_value() && *url_of_response != url)
        response_url = *url_of_response;
    return ServiceWorkerScriptResource {
        .url = move(url),
        .response_url = move(response_url),
        .status = unsafe_response->status(),
        .header_list = unsafe_response->header_list()->headers(),
        .body = MUST(ByteBuffer::copy(body)),
        .is_cors_cross_origin = response.is_cors_cross_origin(),
    };
}

GC::Ref<Fetch::Infrastructure::ResponseView> response_from_script_resource(ServiceWorkerScriptResource const& resource)
{
    auto response = Fetch::Infrastructure::Response::create();
    response->set_url_list({ resource.response_url.value_or(resource.url) });
    response->set_status(resource.status);
    response->set_header_list(HTTP::HeaderList::create(resource.header_list));
    if (resource.is_cors_cross_origin)
        return Fetch::Infrastructure::ResponseView::create(Fetch::Infrastructure::OpaqueFilteredResponse::create(response), nullptr);
    return Fetch::Infrastructure::ResponseView::create(response, nullptr);
}

bool ServiceWorkerGlobalScope::is_async_module(HTML::ModuleScript& script) const
{
    return web_rust_service_worker_is_async_module(script);
}

HTML::PerformTheFetchHookFunction* web_service_worker_create_import_scripts_perform_the_fetch_hook(GC::ForeignCell& state)
{
    return GC::create_function(GC::Heap::the(), GC::captures(GC::Ref { state }), [](auto& state, NonnullRefPtr<Fetch::Infrastructure::Request> request, HTML::TopLevelModule, HTML::ProcessCustomFetchResponse process_custom_fetch_response) {
        web_service_worker_global_scope_import_scripts_perform_the_fetch_hook(state, request.leak_ref(), process_custom_fetch_response);
    }).ptr();
}

HTML::PerformTheFetchHook ServiceWorkerGlobalScope::module_scripts_perform_the_fetch_hook(GC::Ref<Fetch::Infrastructure::ResponseView> script_response, Core::ImmutableBytes const& script_body)
{
    web_service_worker_global_scope_set_module_script_resource(service_worker_state(), script_response, script_body);
    return GC::create_function(heap(), GC::captures(service_worker_state()), [](auto& state, NonnullRefPtr<Fetch::Infrastructure::Request> request, HTML::TopLevelModule top_level, HTML::ProcessCustomFetchResponse process_custom_fetch_response) {
        web_service_worker_global_scope_module_scripts_perform_the_fetch_hook(state, request.leak_ref(), top_level == HTML::TopLevelModule::Yes, process_custom_fetch_response);
    });
}

void web_service_worker_run_process_custom_fetch_response(Fetch::Fetching::ProcessResponseConsumeBodyFunction& process_custom_fetch_response, Fetch::Infrastructure::ResponseView& response, Core::ImmutableBytes const* body)
{
    if (body)
        process_custom_fetch_response.function()(response, *body);
    else
        process_custom_fetch_response.function()(response, Empty {});
}

}
