/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibFetch/Fetch/Fetching/Checks.h>
#include <LibGC/Weak.h>
#include <LibURL/Parser.h>
#include <LibURL/RustIntegration.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedWorkerGlobalScope.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/ServiceWorker.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/ServiceWorker/ServiceWorkerRegistration.h>
#include <LibWeb/TrustedTypes/RequireTrustedTypesForDirective.h>
#include <LibWeb/TrustedTypes/TrustedScriptURL.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWebCommon/Fetch/Infrastructure/URL.h>

// What the Rust implementation of the service worker interfaces asks of LibWeb's C++ code, declared on the Rust side
// in Libraries/LibWeb/Bindings/Rust/src/service_worker.

namespace Web::ServiceWorker {

struct FfiServiceWorkerDescriptor {
    bool exists { false };
    u64 id { 0 };
    ReadonlyBytes script_url;
    u8 state { 0 };
};

struct FfiServiceWorkerClientSnapshot {
    ReadonlyBytes id;
    ReadonlyBytes url;
    u8 type { 0 };
    u8 frame_type { 0 };
    u8 visibility_state { 0 };
    bool focused { false };
    ReadonlySpan<ReadonlyBytes> ancestor_origins;
};

struct FfiServiceWorkerRegistrationSnapshot {
    u64 id { 0 };
    ReadonlyBytes scope_url;
    u8 update_via_cache { 0 };
    FfiServiceWorkerDescriptor installing_worker;
    FfiServiceWorkerDescriptor waiting_worker;
    FfiServiceWorkerDescriptor active_worker;
};

extern "C" {

void web_service_worker_service_worker_client(HTML::EnvironmentSettingsObject* settings_object, void* ctx, void (*on_client)(void*, ReadonlyBytes, URL::FFI::FfiOrigin const*));
void web_service_worker_active_service_worker(HTML::EnvironmentSettingsObject* settings_object, void* ctx, void (*on_service_worker)(void*, u64, ReadonlyBytes, u8));
void web_service_worker_schedule_job(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, u8 job_type, ReadonlyBytes scope_url, ReadonlyBytes script_url, u8 worker_type, u8 update_via_cache, bool has_registration_id, u64 registration_id);
void web_service_worker_request_registrations(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, ReadonlyBytes client_url);
void web_service_worker_request_ready(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback);
void web_service_worker_post_message_to_service_worker(HTML::EnvironmentSettingsObject* settings_object, u64 service_worker_id, HTML::SerializedTransferRecord* record);
void web_service_worker_post_message_to_client(HTML::EnvironmentSettingsObject* settings_object, ReadonlyBytes client_id, HTML::SerializedTransferRecord* record);
void web_service_worker_request_navigation_preload(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, u64 registration_id, u8 operation, ReadonlyBytes header_value);
void web_service_worker_request_clients(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, ReadonlyBytes client_id, bool is_get, bool include_uncontrolled, u8 type);
bool web_service_worker_claim(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback);
void web_service_worker_navigate_client(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, ReadonlyBytes client_id, ReadonlyBytes url);
bool web_service_worker_global_scope_is_installing(HTML::EnvironmentSettingsObject* settings_object);
bool web_service_worker_response_is_blocked_by_cross_origin_resource_policy(HTML::EnvironmentSettingsObject* settings_object, Fetch::Infrastructure::ResponseView*);

// Defined on the Rust side.
void web_rust_service_worker_job_settled(GC::Cell& callback, u8 kind, FfiServiceWorkerRegistrationSnapshot const*, bool boolean);
void web_rust_service_worker_registration_lookup_finished(GC::Cell& callback, ReadonlySpan<FfiServiceWorkerRegistrationSnapshot>);
void web_rust_service_worker_registration_state_changed(u64 registration_id, u8 target, FfiServiceWorkerDescriptor const*);
void web_rust_service_worker_state_changed(FfiServiceWorkerDescriptor const*);
void web_rust_service_worker_update_found(u64 registration_id);
void web_rust_service_worker_registration_update_via_cache_changed(u64 registration_id, u8 update_via_cache);
void web_rust_service_worker_ready(GC::Cell& callback, FfiServiceWorkerRegistrationSnapshot const*);
void web_rust_service_worker_message_to_client(HTML::EnvironmentSettingsObject&, FfiServiceWorkerDescriptor const* source, ReadonlyBytes origin, HTML::SerializedTransferRecord* record);
void web_rust_service_worker_enable_client_message_queue(HTML::EnvironmentSettingsObject&);
void web_rust_service_worker_notify_controller_change(HTML::EnvironmentSettingsObject&);
void web_rust_service_worker_dispatch_lifecycle_event(HTML::EnvironmentSettingsObject&, DOM::EventTarget* global, u8 kind, void* ctx, void (*on_finished)(void*, bool failed));
void web_rust_service_worker_time_out_lifecycle_event();
u64 web_rust_service_worker_dispatch_message_event(HTML::EnvironmentSettingsObject&, DOM::EventTarget* global, FfiServiceWorkerClientSnapshot const*, FfiServiceWorkerDescriptor const*, URL::FFI::FfiOrigin const* origin, HTML::SerializedTransferRecord* record, void* ctx, void (*on_pending_events_changed)(void*, bool));
u64 web_rust_service_worker_dispatch_fetch_event(HTML::EnvironmentSettingsObject&, DOM::EventTarget* global, Fetch::Request* request, ReadonlyBytes client_id, ReadonlyBytes resulting_client_id, ReadonlyBytes replaces_client_id, WebIDL::Promise* preload_response, void* ctx, void (*on_settled)(void*, u8 outcome, void* response, void* response_body_reader), void (*on_ended)(void*), void* pending_events_ctx, void (*on_pending_events_changed)(void*, bool));
void web_rust_service_worker_time_out_extended_event(u64 event_id);
void web_rust_service_worker_set_on_extended_event_left_set(void* ctx, void (*on_extended_event_left_set)(void*, u64 event_id));
u64 web_rust_service_worker_id(ServiceWorker const*);
void web_rust_service_worker_navigation_preload_settled(GC::Cell& callback, bool succeeded, bool enabled, ReadonlyBytes header_value);
void web_rust_service_worker_clients_matched(GC::Cell& callback, ReadonlySpan<FfiServiceWorkerClientSnapshot>);
void web_rust_service_worker_claim_finished(GC::Cell& callback, bool succeeded);
void web_rust_service_worker_client_navigated(GC::Cell& callback, u8 error, FfiServiceWorkerClientSnapshot const*);
void* web_rust_service_worker_registration_object(HTML::EnvironmentSettingsObject&, FfiServiceWorkerRegistrationSnapshot const*);
void* web_rust_service_worker_service_worker_object(HTML::EnvironmentSettingsObject&, FfiServiceWorkerDescriptor const*);
}

static Page& page_of(HTML::EnvironmentSettingsObject& settings)
{
    return settings.page();
}

void web_service_worker_service_worker_client(HTML::EnvironmentSettingsObject* settings_object, void* ctx, void (*on_client)(void*, ReadonlyBytes, URL::FFI::FfiOrigin const*))
{
    auto& settings = *settings_object;
    auto api_base_url = settings.api_base_url().serialize();
    URL::RustIntegration::lend_origin_to_ffi(settings.origin(), [&](URL::FFI::FfiOrigin const& origin) {
        on_client(ctx, api_base_url.bytes(), &origin);
    });
}

void web_service_worker_active_service_worker(HTML::EnvironmentSettingsObject* settings_object, void* ctx, void (*on_service_worker)(void*, u64, ReadonlyBytes, u8))
{
    auto const& active_service_worker = settings_object->active_service_worker;
    if (!active_service_worker.has_value())
        return;
    auto script_url = active_service_worker->script_url.serialize();
    on_service_worker(ctx, active_service_worker->id, script_url.bytes(), to_underlying(active_service_worker->state));
}

static bool has_dispatched_dom_content_loaded_for_service_worker_jobs(HTML::EnvironmentSettingsObject& settings)
{
    auto* window = as_if<HTML::Window>(settings.global_object_impl());
    if (!window)
        return true;

    auto& document = window->associated_document();
    if (document.load_timing_info().dom_content_loaded_event_end_time != 0 || document.readiness() == HTML::DocumentReadyState::Complete)
        return true;

    document.set_has_service_worker_jobs_waiting_for_dom_content_loaded();
    return false;
}

static void service_worker_job_settled(GC::Cell& callback, ServiceWorkerJobResult result);
static void service_worker_registration_lookup_finished(GC::Cell& callback, Vector<ServiceWorkerRegistrationSnapshot> registrations);
static void service_worker_ready(GC::Cell& callback, ServiceWorkerRegistrationSnapshot registration);
static void service_worker_clients_matched(GC::Cell& callback, Vector<ServiceWorkerClientSnapshot> const& clients);
static void service_worker_client_navigated(GC::Cell& callback, Optional<ServiceWorkerJobError> error, Optional<ServiceWorkerClientSnapshot> const& client);
static void navigation_preload_settled(GC::Cell& callback, Optional<ServiceWorkerNavigationPreloadState> const& state);

void web_service_worker_schedule_job(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, u8 job_type, ReadonlyBytes scope_url, ReadonlyBytes script_url, u8 worker_type, u8 update_via_cache, bool has_registration_id, u64 registration_id)
{
    auto& settings = *settings_object;
    ServiceWorkerJobRequest request {
        .job_type = static_cast<ServiceWorkerJobType>(job_type),
        .client = settings.settings_for_the_hub(),
        .scope_url = URL::Parser::basic_parse(StringView { scope_url }).release_value(),
        .script_url = script_url.is_empty() ? Optional<URL::URL> {} : URL::Parser::basic_parse(StringView { script_url }),
        .worker_type = static_cast<HTML::WorkerType>(worker_type),
        .update_via_cache = static_cast<ServiceWorkerUpdateViaCache>(update_via_cache),
        .client_has_dispatched_dom_content_loaded = has_dispatched_dom_content_loaded_for_service_worker_jobs(settings),
        .registration_id = has_registration_id ? Optional<ServiceWorkerRegistrationId> { registration_id } : Optional<ServiceWorkerRegistrationId> {},
    };
    page_of(*settings_object).client().page_did_schedule_service_worker_job(request, [callback = GC::Weak { callback }](auto result) {
        if (callback)
            service_worker_job_settled(*callback, result.is_error() ? ServiceWorkerJobResult { ServiceWorkerJobError::TypeError } : result.release_value());
    });
}

void web_service_worker_request_ready(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback)
{
    auto& settings = *settings_object;
    page_of(*settings_object).client().page_did_request_service_worker_ready(settings.id, settings.creation_url, [callback = GC::Weak { callback }](auto registration) {
        if (!callback)
            return;
        if (registration.is_error())
            return web_rust_service_worker_ready(*callback, nullptr);
        service_worker_ready(*callback, registration.release_value());
    });
}

void web_service_worker_request_registrations(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, ReadonlyBytes client_url)
{
    auto& settings = *settings_object;
    auto& client = page_of(*settings_object).client();
    auto on_lookup = [callback = GC::Weak { callback }](auto registrations) {
        if (callback)
            service_worker_registration_lookup_finished(*callback, registrations.is_error() ? Vector<ServiceWorkerRegistrationSnapshot> {} : registrations.release_value());
    };
    if (client_url.is_empty()) {
        client.page_did_request_service_worker_registrations(settings.id, move(on_lookup));
        return;
    }
    client.page_did_request_service_worker_registration(settings.id, URL::Parser::basic_parse(StringView { client_url }).release_value(), move(on_lookup));
}

// https://w3c.github.io/ServiceWorker/#get-frametype-algorithm
static Bindings::FrameType get_frame_type(HTML::Navigable const& navigable)
{
    // 1. If navigable's parent is not null, then return "nested".
    // NB: A navigable of a frame that another process hosts has no parent in this process, but is not a top-level
    //     traversable.
    if (!navigable.is_top_level_traversable())
        return Bindings::FrameType::Nested;

    // 2. If navigable's active browsing context is an auxiliary browsing context, then return "auxiliary".
    if (navigable.active_browsing_context_is_auxiliary())
        return Bindings::FrameType::Auxiliary;

    // 3. Return "top-level".
    return Bindings::FrameType::TopLevel;
}

static ServiceWorkerClientSnapshot client_snapshot_of(HTML::EnvironmentSettingsObject& settings)
{
    ServiceWorkerClientSnapshot snapshot {
        .id = settings.id,
        .url = settings.creation_url,
        .type = Bindings::ClientType::Worker,
        .frame_type = Bindings::FrameType::None,
        .visibility_state = Bindings::DocumentVisibilityState::Hidden,
        .focused = false,
        .ancestor_origins = {},
    };
    auto& global = settings.global_object_impl();
    if (auto* window = as_if<HTML::Window>(global)) {
        auto& document = window->associated_document();
        snapshot.type = Bindings::ClientType::Window;
        if (auto navigable = document.navigable())
            snapshot.frame_type = get_frame_type(*navigable);
        snapshot.visibility_state = document.visibility_state();
        snapshot.focused = document.has_focus();
        if (auto const& ancestor_origins = document.internal_ancestor_origin_objects_list(); ancestor_origins.has_value()) {
            for (auto const& origin : *ancestor_origins)
                snapshot.ancestor_origins.append(origin.serialize());
        }
    } else if (is<HTML::SharedWorkerGlobalScope>(global)) {
        snapshot.type = Bindings::ClientType::Sharedworker;
    }
    return snapshot;
}

void web_service_worker_post_message_to_service_worker(HTML::EnvironmentSettingsObject* settings_object, u64 service_worker_id, HTML::SerializedTransferRecord* record)
{
    auto message = adopt_own(*record);

    // https://w3c.github.io/ServiceWorker/#service-worker-postmessage-options
    // 2. Let incumbentSettings be the incumbent settings object.
    // AD-HOC: This is the relevant settings object of the ServiceWorker object instead, which is the client that web
    //         content expects the reply to go to.
    // NB: The Hub substitutes the service worker for the client of a ServiceWorkerGlobalScope.
    auto& settings = *settings_object;
    page_of(*settings_object).client().page_did_post_message_to_service_worker(client_snapshot_of(settings), service_worker_id, move(*message));
}

void web_service_worker_post_message_to_client(HTML::EnvironmentSettingsObject* settings_object, ReadonlyBytes client_id, HTML::SerializedTransferRecord* record)
{
    auto message = adopt_own(*record);
    page_of(*settings_object).client().page_did_post_message_to_service_worker_client(String::from_utf8_without_validation(client_id), move(*message));
}

void web_service_worker_request_navigation_preload(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, u64 registration_id, u8 operation, ReadonlyBytes header_value)
{
    auto& settings = *settings_object;
    page_of(*settings_object).client().page_did_request_navigation_preload(settings.id, registration_id, static_cast<ServiceWorkerNavigationPreloadOperation>(operation), ByteString { header_value }, [callback = GC::Weak { callback }](auto state) {
        if (callback)
            navigation_preload_settled(*callback, state.is_error() ? Optional<ServiceWorkerNavigationPreloadState> {} : state.release_value());
    });
}

void web_service_worker_request_clients(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, ReadonlyBytes client_id, bool is_get, bool include_uncontrolled, u8 type)
{
    page_of(*settings_object).client().page_did_request_service_worker_clients(String::from_utf8_without_validation(client_id), is_get, include_uncontrolled, static_cast<Bindings::ClientType>(type), [callback = GC::Weak { callback }](auto clients) {
        if (callback)
            service_worker_clients_matched(*callback, clients.is_error() ? Vector<ServiceWorkerClientSnapshot> {} : clients.release_value());
    });
}

bool web_service_worker_global_scope_is_installing(HTML::EnvironmentSettingsObject* settings_object)
{
    auto* global_scope = as_if<ServiceWorkerGlobalScope>(settings_object->global_object_impl());
    return global_scope && global_scope->service_worker_descriptor().state == ServiceWorkerState::Installing;
}

// https://w3c.github.io/ServiceWorker/#cache-matchall
bool web_service_worker_response_is_blocked_by_cross_origin_resource_policy(HTML::EnvironmentSettingsObject* settings_object, Fetch::Infrastructure::ResponseView* response)
{
    // 5.4.1. If response's type is "opaque" and cross-origin resource policy check with promise's relevant settings
    //        object's origin, promise's relevant settings object, "", and response's internal response returns
    //        blocked, then reject promise with a TypeError and abort these steps.
    if (response->type() != Fetch::Infrastructure::Response::Type::Opaque)
        return false;
    auto const& settings = *settings_object;
    return Fetch::Fetching::cross_origin_resource_policy_check(settings.origin(), settings.policy_container()->embedder_policy, *response->record()->unsafe_response()) == Fetch::Infrastructure::RequestOrResponseBlocking::Blocked;
}

bool web_service_worker_claim(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback)
{
    auto* global_scope = as_if<ServiceWorkerGlobalScope>(settings_object->global_object_impl());
    VERIFY(global_scope);

    // https://w3c.github.io/ServiceWorker/#clients-claim
    // 1. If the service worker is not an active worker, return a promise rejected with an "InvalidStateError"
    //    DOMException.
    if (!global_scope->is_active_worker())
        return false;
    page_of(*settings_object).client().page_did_request_service_worker_claim([callback = GC::Weak { callback }](auto claimed) {
        if (callback)
            web_rust_service_worker_claim_finished(*callback, !claimed.is_error() && claimed.value());
    });
    return true;
}

void web_service_worker_navigate_client(HTML::EnvironmentSettingsObject* settings_object, GC::Cell& callback, ReadonlyBytes client_id, ReadonlyBytes url)
{
    auto parsed_url = URL::Parser::basic_parse(StringView { url });
    VERIFY(parsed_url.has_value());
    page_of(*settings_object).client().page_did_request_service_worker_client_navigation(String::from_utf8_without_validation(client_id), parsed_url.release_value(), [callback = GC::Weak { callback }](auto error, auto client) {
        if (callback)
            service_worker_client_navigated(*callback, error, client);
    });
}

struct SerializedRegistrationSnapshotURLs {
    String scope_url;
    String installing_worker_script_url;
    String waiting_worker_script_url;
    String active_worker_script_url;
};

static FfiServiceWorkerDescriptor descriptor_to_ffi(Optional<ServiceWorkerDescriptor> const& descriptor, String& script_url)
{
    if (!descriptor.has_value())
        return {};
    script_url = descriptor->script_url.serialize();
    return FfiServiceWorkerDescriptor {
        .exists = true,
        .id = descriptor->id,
        .script_url = script_url.bytes(),
        .state = to_underlying(descriptor->state),
    };
}

static FfiServiceWorkerRegistrationSnapshot snapshot_to_ffi(ServiceWorkerRegistrationSnapshot const& snapshot, SerializedRegistrationSnapshotURLs& urls)
{
    urls.scope_url = snapshot.scope_url.serialize();
    return FfiServiceWorkerRegistrationSnapshot {
        .id = snapshot.id,
        .scope_url = urls.scope_url.bytes(),
        .update_via_cache = to_underlying(snapshot.update_via_cache),
        .installing_worker = descriptor_to_ffi(snapshot.installing_worker, urls.installing_worker_script_url),
        .waiting_worker = descriptor_to_ffi(snapshot.waiting_worker, urls.waiting_worker_script_url),
        .active_worker = descriptor_to_ffi(snapshot.active_worker, urls.active_worker_script_url),
    };
}

// The steps that the Hub asks a process to queue a task for run in the order the process is told of them.
static void queue_a_task_for_state_change(GC::Ref<GC::Function<void()>> steps)
{
    HTML::queue_a_task(HTML::Task::Source::DOMManipulation, HTML::current_event_loop(), nullptr, steps);
}

void service_worker_registration_state_changed(ServiceWorkerRegistrationId registration_id, ServiceWorkerRegistrationSlot target, Optional<ServiceWorkerDescriptor> source)
{
    queue_a_task_for_state_change(GC::create_function(GC::Heap::the(), GC::captures(registration_id, target, move(source)), [](auto registration_id, auto target, auto const& source) {
        String script_url;
        auto worker = descriptor_to_ffi(source, script_url);
        web_rust_service_worker_registration_state_changed(registration_id, to_underlying(target), &worker);
    }));
}

void service_worker_state_changed(ServiceWorkerDescriptor worker)
{
    queue_a_task_for_state_change(GC::create_function(GC::Heap::the(), GC::captures(move(worker)), [](auto const& worker) {
        // NB: A client's active service worker is the worker, whose state this process only knows from these messages.
        HTML::current_event_loop().for_each_related_environment_settings_object([&](auto& settings) {
            if (settings.active_service_worker.has_value() && settings.active_service_worker->id == worker.id)
                settings.active_service_worker->state = worker.state;
        });

        String script_url;
        auto ffi_worker = descriptor_to_ffi(worker, script_url);
        web_rust_service_worker_state_changed(&ffi_worker);
    }));
}

void service_worker_update_found(ServiceWorkerRegistrationId registration_id)
{
    queue_a_task_for_state_change(GC::create_function(GC::Heap::the(), GC::captures(registration_id), [](auto registration_id) {
        web_rust_service_worker_update_found(registration_id);
    }));
}

void service_worker_registration_update_via_cache_changed(ServiceWorkerRegistrationId registration_id, ServiceWorkerUpdateViaCache update_via_cache)
{
    queue_a_task_for_state_change(GC::create_function(GC::Heap::the(), GC::captures(registration_id, update_via_cache), [](auto registration_id, auto update_via_cache) {
        web_rust_service_worker_registration_update_via_cache_changed(registration_id, to_underlying(update_via_cache));
    }));
}

// https://w3c.github.io/ServiceWorker/#client-postmessage-options
void service_worker_message_to_client(HTML::EnvironmentId const& client_id, ServiceWorkerDescriptor source, URL::Origin const& origin, HTML::SerializedTransferRecord message)
{
    // 4.4. Let destination be the ServiceWorkerContainer object whose associated service worker client is targetClient.
    // 4.5. Add a task that runs the following steps to destination's client message queue:
    auto settings = HTML::environment_settings_object_with_id(client_id);
    if (!settings)
        return;
    String script_url;
    auto ffi_source = descriptor_to_ffi(source, script_url);
    auto serialized_origin = origin.serialize();
    web_rust_service_worker_message_to_client(*settings, &ffi_source, serialized_origin.bytes(), new HTML::SerializedTransferRecord(move(message)));
}

void service_worker_controller_changed(HTML::EnvironmentId const& client_id, ServiceWorkerDescriptor controller)
{
    auto settings = HTML::environment_settings_object_with_id(client_id);
    if (!settings)
        return;

    // https://w3c.github.io/ServiceWorker/#activation-algorithm
    // 8.1. Set client's active worker to registration's active worker.
    // https://w3c.github.io/ServiceWorker/#clients-claim
    // 3.1.6.2. Set client's active service worker to service worker.
    settings->active_service_worker = move(controller);

    // 8.2. Invoke Notify Controller Change algorithm with client as the argument.
    web_rust_service_worker_notify_controller_change(*settings);
}

void enable_client_message_queue(HTML::EnvironmentSettingsObject& settings)
{
    web_rust_service_worker_enable_client_message_queue(settings);
}

// https://w3c.github.io/ServiceWorker/#get-the-service-worker-object
GC::Ref<ServiceWorker> get_the_service_worker_object(HTML::EnvironmentSettingsObject& settings, ServiceWorkerDescriptor const& worker)
{
    String script_url;
    auto ffi_worker = descriptor_to_ffi(worker, script_url);
    return *static_cast<ServiceWorker*>(web_rust_service_worker_service_worker_object(settings, &ffi_worker));
}

// https://w3c.github.io/ServiceWorker/#get-the-service-worker-registration-object
GC::Ref<ServiceWorkerRegistration> get_the_service_worker_registration_object(HTML::EnvironmentSettingsObject& settings, ServiceWorkerRegistrationSnapshot const& registration)
{
    SerializedRegistrationSnapshotURLs urls;
    auto ffi_registration = snapshot_to_ffi(registration, urls);
    return *static_cast<ServiceWorkerRegistration*>(web_rust_service_worker_registration_object(settings, &ffi_registration));
}

void dispatch_lifecycle_event(ServiceWorkerGlobalScope& global, ServiceWorkerLifecycleEvent event, void* ctx, void (*on_finished)(void*, bool failed))
{
    web_rust_service_worker_dispatch_lifecycle_event(HTML::relevant_settings_object(global), &global, to_underlying(event), ctx, on_finished);
}

void time_out_lifecycle_event()
{
    web_rust_service_worker_time_out_lifecycle_event();
}

u64 dispatch_message_event(ServiceWorkerGlobalScope& global, ServiceWorkerMessageSource const& source, URL::Origin const& origin, HTML::SerializedTransferRecord message, void* ctx, void (*on_pending_events_changed)(void*, bool))
{
    auto& settings_object = HTML::relevant_settings_object(global);
    auto* record = new HTML::SerializedTransferRecord(move(message));
    u64 event_id = 0;
    URL::RustIntegration::lend_origin_to_ffi(origin, [&](URL::FFI::FfiOrigin const& ffi_origin) {
        event_id = source.visit(
            [&](ServiceWorkerClientSnapshot const& client) {
                auto url = client.url.serialize();
                Vector<ReadonlyBytes> ancestor_origins;
                for (auto const& ancestor_origin : client.ancestor_origins)
                    ancestor_origins.append(ancestor_origin.bytes());
                FfiServiceWorkerClientSnapshot ffi_client {
                    .id = client.id.to_string().bytes(),
                    .url = url.bytes(),
                    .type = to_underlying(client.type),
                    .frame_type = to_underlying(client.frame_type),
                    .visibility_state = to_underlying(client.visibility_state),
                    .focused = client.focused,
                    .ancestor_origins = ancestor_origins.span(),
                };
                return web_rust_service_worker_dispatch_message_event(settings_object, &global, &ffi_client, nullptr, &ffi_origin, record, ctx, on_pending_events_changed);
            },
            [&](ServiceWorkerDescriptor const& worker) {
                String script_url;
                auto ffi_worker = descriptor_to_ffi(worker, script_url);
                return web_rust_service_worker_dispatch_message_event(settings_object, &global, nullptr, &ffi_worker, &ffi_origin, record, ctx, on_pending_events_changed);
            });
    });
    return event_id;
}

u64 dispatch_fetch_event(ServiceWorkerGlobalScope& global, Fetch::Request& request, ReadonlyBytes client_id, ReadonlyBytes resulting_client_id, ReadonlyBytes replaces_client_id, WebIDL::Promise* preload_response, void* ctx, void (*on_settled)(void*, u8 outcome, void* response, void* response_body_reader), void (*on_ended)(void*), void* pending_events_ctx, void (*on_pending_events_changed)(void*, bool))
{
    return web_rust_service_worker_dispatch_fetch_event(HTML::relevant_settings_object(global), &global, &request, client_id, resulting_client_id, replaces_client_id, preload_response, ctx, on_settled, on_ended, pending_events_ctx, on_pending_events_changed);
}

void time_out_extended_event(u64 event_id)
{
    web_rust_service_worker_time_out_extended_event(event_id);
}

void set_on_extended_event_left_set(void* ctx, void (*on_extended_event_left_set)(void*, u64 event_id))
{
    web_rust_service_worker_set_on_extended_event_left_set(ctx, on_extended_event_left_set);
}

ServiceWorkerId service_worker_id(ServiceWorker const& worker)
{
    return web_rust_service_worker_id(&worker);
}

struct SerializedClientSnapshotStrings {
    String url;
    Vector<ReadonlyBytes> ancestor_origins;
};

static FfiServiceWorkerClientSnapshot client_snapshot_to_ffi(ServiceWorkerClientSnapshot const& client, SerializedClientSnapshotStrings& strings)
{
    strings.url = client.url.serialize();
    for (auto const& ancestor_origin : client.ancestor_origins)
        strings.ancestor_origins.append(ancestor_origin.bytes());
    return FfiServiceWorkerClientSnapshot {
        .id = client.id.to_string().bytes(),
        .url = strings.url.bytes(),
        .type = to_underlying(client.type),
        .frame_type = to_underlying(client.frame_type),
        .visibility_state = to_underlying(client.visibility_state),
        .focused = client.focused,
        .ancestor_origins = strings.ancestor_origins.span(),
    };
}

// https://w3c.github.io/ServiceWorker/#clients-matchall
Vector<ServiceWorkerClientSnapshot> service_worker_client_snapshots(Vector<HTML::EnvironmentId> const& client_ids)
{
    Vector<ServiceWorkerClientSnapshot> snapshots;
    for (auto const& client_id : client_ids) {
        auto settings = HTML::environment_settings_object_with_id(client_id);

        // 2.2.1. If client's execution ready flag is unset or client's discarded flag is set, continue.
        if (!settings || !settings->execution_ready)
            continue;

        // 2.2.2. If client is not a secure context, continue.
        // AD-HOC: This holds for Clients.get() too, which then resolves with undefined, matching other engines. Resolve
        //         Get Client Promise rejects with a "SecurityError" DOMException for such a client.
        //         https://github.com/w3c/ServiceWorker/issues/791
        if (HTML::is_non_secure_context(*settings))
            continue;

        // 2.5.1.6.2. If client is a window client and client's associated document is not browsingContext's active
        //            document, then set isClientEnumerable to false and abort these steps.
        if (auto* window = as_if<HTML::Window>(settings->global_object_impl()); window && !window->associated_document().is_active())
            continue;

        // 2.5.1.6.3. Set windowData["frameType"] to the result of running Get Frame Type with browsingContext.
        // 2.5.1.6.4. Set windowData["visibilityState"] to browsingContext's active document's visibilityState
        //            attribute value.
        // 2.5.1.6.5. Set windowData["focusState"] to the result of running the has focus steps with browsingContext's
        //            active document as the argument.
        // 2.5.1.6.6. If client is a window client, then set windowData["ancestorOriginsList"] to browsingContext's
        //            active document's ancestor origins list's associated list.
        snapshots.append(client_snapshot_of(*settings));
    }
    return snapshots;
}

// https://w3c.github.io/ServiceWorker/#client-navigate
void navigate_window_client(HTML::EnvironmentId const& client_id, URL::URL const& url, WindowClientNavigationCallback on_complete)
{
    // 7. Queue a task to run the following steps on this's associated service worker client's responsible event loop
    //    using the user interaction task source:
    auto settings = HTML::environment_settings_object_with_id(client_id);
    auto* window = settings ? as_if<HTML::Window>(settings->global_object_impl()) : nullptr;
    if (!window) {
        on_complete->function()(ServiceWorkerJobError::TypeError, {});
        return;
    }
    HTML::queue_global_task(HTML::Task::Source::UserInteraction, *settings, GC::create_function(settings->heap(), GC::captures(GC::Weak<DOM::Document> { window->associated_document() }, url, on_complete), [](auto& document, auto& url, auto& on_complete) {
        // 1. Let browsingContext be this's browsing context.
        // 2. If browsingContext's associated document is not fully active, queue a task to reject promise with a
        //    TypeError, on serviceWorkerEventLoop using the DOM manipulation task source, and abort these steps.
        // NB: The service worker's process queues the tasks that settle the promise.
        auto navigable = document ? document->navigable() : nullptr;
        if (!document || !document->is_fully_active() || !navigable) {
            on_complete->function()(ServiceWorkerJobError::TypeError, {});
            return;
        }

        // AD-HOC: Navigating to such a URL makes no document, so the promise is rejected, as in other engines.
        if (!Fetch::Infrastructure::is_fetch_scheme(url.scheme()) || (url.scheme() == "file"sv && document->url().scheme() != "file"sv)) {
            on_complete->function()(ServiceWorkerJobError::TypeError, {});
            return;
        }

        // 3. HandleNavigate: Navigate browsingContext to url, using browsingContext's associated document, with
        //    exceptionsEnabled true.
        auto result = navigable->navigate({ .url = url, .source_document = document.ptr(), .exceptions_enabled = true });

        // 4. If the algorithm steps invoked in the step labeled HandleNavigate throws an exception, queue a task to
        //    reject promise with the exception, on serviceWorkerEventLoop using the DOM manipulation task source, and
        //    abort these steps.
        // NB: The exceptions that navigating throws are "SecurityError" DOMExceptions.
        if (result.is_exception()) {
            on_complete->function()(ServiceWorkerJobError::SecurityError, {});
            return;
        }

        // AD-HOC: A navigation to a fragment is done once navigating returns, and resolves the promise with the window
        //         client. A URL that navigating starts no navigation to rejects the promise with a TypeError, as in
        //         other engines.
        if (!navigable->ongoing_navigation().template has<Utf16String>()) {
            if (!document->is_active() || document->url() != url) {
                on_complete->function()(ServiceWorkerJobError::TypeError, {});
                return;
            }
            on_complete->function()({}, {});
            return;
        }

        // AD-HOC: The Hub resolves the promise with the window client of the navigable's new active document, as
        //         in other engines. The steps that follow describe the window client that was navigated away from.
        // FIXME: Reject the promise with a TypeError when the navigation ends without a new document, as it does for a
        //        response with the status 204 and for a download.
        on_complete->function()({}, navigable->ongoing_navigation().template get<Utf16String>());
    }));
}

static void service_worker_job_settled(GC::Cell& callback, ServiceWorkerJobResult result)
{
    result.visit(
        [&](ServiceWorkerRegistrationSnapshot const& registration) {
            SerializedRegistrationSnapshotURLs urls;
            auto snapshot = snapshot_to_ffi(registration, urls);
            web_rust_service_worker_job_settled(callback, 0, &snapshot, false);
        },
        [&](bool value) {
            web_rust_service_worker_job_settled(callback, 1, nullptr, value);
        },
        [&](ServiceWorkerJobError error) {
            web_rust_service_worker_job_settled(callback, error == ServiceWorkerJobError::TypeError ? 2 : 3, nullptr, false);
        });
}

static void service_worker_registration_lookup_finished(GC::Cell& callback, Vector<ServiceWorkerRegistrationSnapshot> registrations)
{
    Vector<SerializedRegistrationSnapshotURLs> urls;
    urls.resize(registrations.size());
    Vector<FfiServiceWorkerRegistrationSnapshot> snapshots;
    snapshots.ensure_capacity(registrations.size());
    for (size_t i = 0; i < registrations.size(); ++i)
        snapshots.unchecked_append(snapshot_to_ffi(registrations[i], urls[i]));
    web_rust_service_worker_registration_lookup_finished(callback, snapshots.span());
}

static void service_worker_ready(GC::Cell& callback, ServiceWorkerRegistrationSnapshot registration)
{
    SerializedRegistrationSnapshotURLs urls;
    auto snapshot = snapshot_to_ffi(registration, urls);
    web_rust_service_worker_ready(callback, &snapshot);
}

static void service_worker_clients_matched(GC::Cell& callback, Vector<ServiceWorkerClientSnapshot> const& clients)
{
    Vector<SerializedClientSnapshotStrings> strings;
    strings.resize(clients.size());
    Vector<FfiServiceWorkerClientSnapshot> ffi_clients;
    for (size_t i = 0; i < clients.size(); ++i)
        ffi_clients.append(client_snapshot_to_ffi(clients[i], strings[i]));
    web_rust_service_worker_clients_matched(callback, ffi_clients.span());
}

static void service_worker_client_navigated(GC::Cell& callback, Optional<ServiceWorkerJobError> error, Optional<ServiceWorkerClientSnapshot> const& client)
{
    auto error_code = error.has_value() ? static_cast<u8>(to_underlying(*error) + 1) : 0;
    if (!client.has_value()) {
        web_rust_service_worker_client_navigated(callback, error_code, nullptr);
        return;
    }
    SerializedClientSnapshotStrings strings;
    auto ffi_client = client_snapshot_to_ffi(*client, strings);
    web_rust_service_worker_client_navigated(callback, error_code, &ffi_client);
}

static void navigation_preload_settled(GC::Cell& callback, Optional<ServiceWorkerNavigationPreloadState> const& state)
{
    if (!state.has_value()) {
        web_rust_service_worker_navigation_preload_settled(callback, false, false, {});
        return;
    }
    web_rust_service_worker_navigation_preload_settled(callback, true, state->enabled, state->header_value.bytes());
}

}
