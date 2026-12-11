/*
 * Copyright (c) 2024-2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibURL/Parser.h>
#include <LibWeb/CookieStore/CookieStore.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ModuleMap.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/Clients.h>
#include <LibWeb/ServiceWorker/EventNames.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRegistration.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>

namespace Web::ServiceWorker {

GC_DEFINE_ALLOCATOR(ServiceWorkerGlobalScope);

ServiceWorkerGlobalScope::~ServiceWorkerGlobalScope() = default;

ServiceWorkerGlobalScope::ServiceWorkerGlobalScope(GC::Ref<Web::Page> page)
    : HTML::WorkerGlobalScope(page)
{
    set_event_target_core_flag(DOM::RustFFI::EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE);
}

void ServiceWorkerGlobalScope::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);

    visitor.visit(m_cookie_store);
    visitor.visit(m_clients);
    for (auto const& [url, resource] : m_script_resource_map)
        visitor.visit(resource.response);
    if (m_module_script_resource.has_value())
        visitor.visit(m_module_script_resource->response);
    visitor.visit(m_skip_waiting_promises);
}

// https://cookiestore.spec.whatwg.org/#ServiceWorkerGlobalScope
GC::Ref<CookieStore::CookieStore> ServiceWorkerGlobalScope::cookie_store()
{
    // The cookieStore getter steps are to return this’s associated CookieStore.
    if (!m_cookie_store)
        m_cookie_store = CookieStore::CookieStore::create(relevant_settings_object(*this));
    return *m_cookie_store;
}

// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-clients
GC::Ref<Clients> ServiceWorkerGlobalScope::clients()
{
    // The clients getter steps are to return the Clients object that is associated with this.
    if (!m_clients)
        m_clients = create_clients(HTML::relevant_settings_object(*this));
    return *m_clients;
}

// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-registration
GC::Ref<ServiceWorkerRegistration> ServiceWorkerGlobalScope::registration()
{
    // The registration getter steps are to return the result of getting the service worker registration object
    // representing this's service worker's containing service worker registration in this's relevant settings object.
    return get_the_service_worker_registration_object(HTML::relevant_settings_object(*this), m_registration);
}

// https://w3c.github.io/ServiceWorker/#service-worker-global-scope-serviceworker
GC::Ref<ServiceWorker> ServiceWorkerGlobalScope::service_worker()
{
    // The serviceWorker getter steps are to return the result of getting the service worker object that represents
    // this's service worker in this's relevant settings object.
    return get_the_service_worker_object(HTML::relevant_settings_object(*this), m_service_worker);
}

void ServiceWorkerGlobalScope::service_worker_state_changed(ServiceWorkerDescriptor const& worker)
{
    for (auto* descriptor : { &m_service_worker, m_registration.installing_worker.ptr(), m_registration.waiting_worker.ptr(), m_registration.active_worker.ptr() }) {
        if (descriptor && descriptor->id == worker.id)
            descriptor->state = worker.state;
    }
}

void ServiceWorkerGlobalScope::registration_state_changed(ServiceWorkerRegistrationSlot target, Optional<ServiceWorkerDescriptor> source)
{
    switch (target) {
    case ServiceWorkerRegistrationSlot::Installing:
        m_registration.installing_worker = move(source);
        break;
    case ServiceWorkerRegistrationSlot::Waiting:
        m_registration.waiting_worker = move(source);
        break;
    case ServiceWorkerRegistrationSlot::Active:
        m_registration.active_worker = move(source);
        break;
    }
}

// https://w3c.github.io/ServiceWorker/#dom-serviceworkerglobalscope-skipwaiting
GC::Ref<WebIDL::Promise> ServiceWorkerGlobalScope::skip_waiting()
{
    // NOTE: The skipWaiting() method allows this service worker to progress from the registration's waiting position to
    //       active even while service worker clients are using the registration.

    // 1. Let promise be a new promise.
    auto promise = WebIDL::create_promise_for(HTML::relevant_settings_object(*this));

    // 2. Run the following substeps in parallel:
    //    1. Set service worker's skip waiting flag.
    //    2. Invoke Try Activate with service worker's containing service worker registration.
    //    3. Queue a task on service worker's responsible event loop, to resolve promise with undefined.
    // NB: The Hub runs the substeps, and skip_waiting_finished() queues the task.
    auto request_id = ++m_next_skip_waiting_request_id;
    m_skip_waiting_promises.set(request_id, promise);
    page()->client().page_did_call_service_worker_skip_waiting(request_id);

    // 3. Return promise.
    return promise;
}

void ServiceWorkerGlobalScope::skip_waiting_finished(ServiceWorkerRequestId request_id)
{
    auto promise = m_skip_waiting_promises.take(request_id);
    if (!promise.has_value())
        return;
    HTML::queue_a_task(HTML::Task::Source::Unspecified, HTML::relevant_settings_object(*this).responsible_event_loop(), nullptr, GC::create_function(heap(), GC::captures(GC::Ref { *this }, *promise), [](auto& self, auto& promise) {
        HTML::TemporaryExecutionContext const context { HTML::relevant_settings_object(*self), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        WebIDL::resolve_promise(promise);
    }));
}

// https://w3c.github.io/ServiceWorker/#installation-algorithm
void ServiceWorkerGlobalScope::prune_script_resource_map()
{
    // 13. Let map be registration's installing worker's script resource map.
    // 14. Let usedSet be registration's installing worker's set of used scripts.
    // 15. For each url of map:
    //     1. If usedSet does not contain url, then remove map[url].
    m_script_resource_map.remove_all_matching([&](auto const& url, auto const&) {
        return !m_set_of_used_scripts.contains_slow(url);
    });
}

void ServiceWorkerGlobalScope::set_imported_script_resources(Vector<ServiceWorkerScriptResource> resources)
{
    for (auto& resource : resources) {
        auto response = response_from_script_resource(resource);
        m_script_resource_map.set(resource.url, ScriptResource { .response = response, .body = Core::ImmutableBytes::adopt(move(resource.body)) });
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

// https://w3c.github.io/ServiceWorker/#dfn-bad-import-script-response
static bool is_a_bad_import_script_response(Fetch::Infrastructure::ResponseView const& response, bool is_imported_by_a_module_script)
{
    // A bad import script response is a response for which any of the following conditions are met:
    // - response's type is "error"
    // - response's status is not an ok status
    // - The result of extracting a MIME type from response's header list is not a JavaScript MIME type
    if (response.type() == Fetch::Infrastructure::Response::Type::Error || !Fetch::Infrastructure::is_ok_status(response.status()))
        return true;

    // AD-HOC: A module script can import a module that is not JavaScript. The steps that fetch a module script check
    //         the MIME type against the type of the module.
    if (is_imported_by_a_module_script)
        return false;
    auto mime_type = Fetch::Infrastructure::extract_mime_type(response.header_list());
    return !mime_type.has_value() || !mime_type->is_javascript();
}

extern "C" {
// Called by Bindings/Rust/src/service_worker/is_async_module.rs.
HTML::ModuleScript* web_service_worker_module_map_module_script(HTML::Script&, FlatPtr url, FlatPtr module_type);

// Defined in Bindings/Rust/src/service_worker/is_async_module.rs.
bool web_rust_service_worker_is_async_module(HTML::ModuleScript&);
}

// The module script that the module map of the script's settings object holds for the URL, serialized, and the module
// type, which the caller lends, or null if the map holds none.
HTML::ModuleScript* web_service_worker_module_map_module_script(HTML::Script& script, FlatPtr url, FlatPtr module_type)
{
    auto url_string = Utf16String::from_raw(url);
    auto parsed_url = URL::Parser::basic_parse(url_string.utf16_view());
    VERIFY(parsed_url.has_value());
    auto entry = script.settings_object().module_map().get(*parsed_url, Utf16String::from_raw(module_type));
    auto const* module_script = entry.has_value() ? entry->get_pointer<GC::Ref<HTML::ModuleScript>>() : nullptr;
    return module_script ? module_script->ptr() : nullptr;
}

// https://w3c.github.io/ServiceWorker/#is-async-module
bool ServiceWorkerGlobalScope::is_async_module(HTML::ModuleScript& script) const
{
    return web_rust_service_worker_is_async_module(script);
}

// https://w3c.github.io/ServiceWorker/#importscripts
HTML::PerformTheFetchHook ServiceWorkerGlobalScope::import_scripts_perform_the_fetch_hook()
{
    // When the importScripts(urls) method is called on a ServiceWorkerGlobalScope object, the user agent must import
    // scripts into worker global scope, given this ServiceWorkerGlobalScope object and urls, and with the following
    // perform the fetch hook steps, given the request request:
    return GC::create_function(heap(), GC::captures(GC::Ref { *this }), [](auto& self, NonnullRefPtr<Fetch::Infrastructure::Request> request, HTML::TopLevelModule, HTML::ProcessCustomFetchResponse process_custom_fetch_response) -> WebIDL::ExceptionOr<void> {
        self->fetch_imported_script(move(request), process_custom_fetch_response, ImportedScriptKind::Classic);
        return {};
    });
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
HTML::PerformTheFetchHook ServiceWorkerGlobalScope::module_scripts_perform_the_fetch_hook(GC::Ref<Fetch::Infrastructure::ResponseView> script_response, Core::ImmutableBytes script_body)
{
    m_module_script_resource = ScriptResource { .response = script_response, .body = move(script_body) };

    // 7. Switching on job's worker type, run these substeps with the following options:
    //    -> "module"
    //       Fetch a module worker script graph given job's serialized script url, job's client, "serviceworker",
    //       "same-origin", and the to-be-created environment settings object for this service worker.
    //    To perform the fetch hook given request, run the following steps:
    // NB: The Hub fetched the worker's script, with the steps of the hook for it. The module scripts that the
    //     script imports are fetched here.
    // AD-HOC: Their requests have no `Service-Worker` header, matching other engines.
    //         https://github.com/w3c/ServiceWorker/issues/1574
    return GC::create_function(heap(), GC::captures(GC::Ref { *this }), [](auto& self, NonnullRefPtr<Fetch::Infrastructure::Request> request, HTML::TopLevelModule top_level, HTML::ProcessCustomFetchResponse process_custom_fetch_response) -> WebIDL::ExceptionOr<void> {
        if (top_level == HTML::TopLevelModule::Yes) {
            process_custom_fetch_response->function()(self->m_module_script_resource->response, self->m_module_script_resource->body);
            return {};
        }
        self->fetch_imported_script(move(request), process_custom_fetch_response, ImportedScriptKind::Module);
        return {};
    });
}

// https://w3c.github.io/ServiceWorker/#importscripts
// AD-HOC: The module scripts that a module worker's script imports go through these steps too, so that they are in
//         the worker's script resource map.
void ServiceWorkerGlobalScope::fetch_imported_script(NonnullRefPtr<Fetch::Infrastructure::Request> request, HTML::ProcessCustomFetchResponse process_custom_fetch_response, ImportedScriptKind kind)
{
    auto stored_response = [&](ScriptResource const& resource) {
        process_custom_fetch_response->function()(resource.response, resource.body);
    };

    // 1. Let serviceWorker be request's client's global object's service worker.
    // 2. Let map be serviceWorker's script resource map.
    // 3. Let url be request's url.
    auto url = request->url();

    // 4. If serviceWorker's state is not "parsed" or "installing":
    if (!first_is_one_of(m_service_worker.state, ServiceWorkerState::Parsed, ServiceWorkerState::Installing)) {
        // 1. Return map[url] if it exists and a network error otherwise.
        if (auto resource = m_script_resource_map.get(url); resource.has_value())
            stored_response(*resource);
        else
            process_custom_fetch_response->function()(Fetch::Infrastructure::ResponseView::network_error("The service worker has no stored script for this URL"_string), Empty {});
        return;
    }

    // 5. If map[url] exists:
    if (auto resource = m_script_resource_map.get(url); resource.has_value()) {
        // 1. Append url to serviceWorker's set of used scripts.
        // NB: The Hub prunes the map that it holds by the set, so it is told of each script that is used.
        if (!m_set_of_used_scripts.contains_slow(url)) {
            m_set_of_used_scripts.append(url);
            page()->client().page_did_use_service_worker_script(url);
        }

        // 2. Return map[url].
        stored_response(*resource);
        return;
    }

    // 6. Let registration be serviceWorker's containing service worker registration.
    // 7. Set request's service-workers mode to "none".
    request->set_service_workers_mode(Fetch::Infrastructure::Request::ServiceWorkersMode::None);

    // 8. Set request's cache mode to "no-cache" if any of the following are true:
    //    - registration's update via cache mode is "none".
    //    - The current global object's force bypass cache for import scripts flag is set.
    //    - registration is stale.
    // https://w3c.github.io/ServiceWorker/#update-algorithm
    // 7.2. Set request's cache mode to "no-cache" if any of the following are true:
    //      - registration's update via cache mode is not "all".
    //      - job's force bypass cache flag is set.
    //      - newestWorker is not null and registration is stale.
    // NB: The second set of conditions is that of the hook that a module script is fetched with.
    auto bypasses_cache_for_update_via_cache_mode = kind == ImportedScriptKind::Classic
        ? m_registration.update_via_cache == ServiceWorkerUpdateViaCache::None
        : m_registration.update_via_cache != ServiceWorkerUpdateViaCache::All;
    if (bypasses_cache_for_update_via_cache_mode || m_force_bypass_cache_for_import_scripts || m_registration_is_stale)
        request->set_cache_mode(HTTP::CacheMode::NoCache);

    // 9. Let response be the result of fetching request.
    Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Fetch::Engine::BodyIntent::ConsumeForCallback };
    fetch_algorithms_input.process_response_consume_body = GC::create_function(heap(), GC::captures(GC::Ref { *this }, url, process_custom_fetch_response, kind), [](auto& self, auto const& url, auto& process_custom_fetch_response_function, auto kind, GC::Ref<Fetch::Infrastructure::ResponseView> response, Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
        // 10. If response's cache state is not "local", set registration's last update check time to the current time.
        // NB: The Hub holds the registration. A registration that was checked this moment is not stale.
        if (response->cache_state() != Fetch::Infrastructure::Response::CacheState::Local) {
            self->m_registration_is_stale = false;
            self->page()->client().page_did_fetch_imported_service_worker_script_from_network();
        }

        // 11. If response's unsafe response is a bad import script response, then return a network error.
        if (is_a_bad_import_script_response(*response->unsafe_response(), kind == ImportedScriptKind::Module) || !body_bytes.has<Core::ImmutableBytes>()) {
            process_custom_fetch_response_function->function()(Fetch::Infrastructure::ResponseView::network_error("The imported script is a bad import script response"_string), Empty {});
            return;
        }

        // AD-HOC: A script whose body has more bytes than a service worker's script can have is a network error too.
        if (body_bytes.get<Core::ImmutableBytes>().size() > MAX_SCRIPT_SIZE) {
            process_custom_fetch_response_function->function()(Fetch::Infrastructure::ResponseView::network_error("The imported script is larger than a service worker's script can be"_string), Empty {});
            return;
        }

        // 12. Set map[url] to response.
        // NB: The Hub holds the worker's script resource map, so it is told of the script.
        auto const& body = body_bytes.get<Core::ImmutableBytes>();
        self->m_script_resource_map.set(url, ScriptResource { .response = response, .body = body });
        self->page()->client().page_did_import_service_worker_script(script_resource_from_response(url, *response, body.bytes()));

        // 13. Append url to serviceWorker's set of used scripts.
        if (!self->m_set_of_used_scripts.contains_slow(url))
            self->m_set_of_used_scripts.append(url);

        // 14. Set serviceWorker's classic scripts imported flag.
        // NB: The Hub holds the scripts that the worker imported, so it has no need of the flag.

        // 15. Return response.
        process_custom_fetch_response_function->function()(response, move(body_bytes));
    });
    Fetch::Fetching::fetch(HTML::relevant_settings_object(*this), request, Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
}

}
