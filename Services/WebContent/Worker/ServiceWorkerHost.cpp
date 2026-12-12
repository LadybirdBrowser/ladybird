/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NeverDestroyed.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
#include <LibGC/Heap.h>
#include <LibHTTP/HeaderList.h>
#include <LibJS/HostClassBuilder.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/ServiceWorkerGlobalScope.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/AbortController.h>
#include <LibWeb/Fetch/Fetching/BodyStreamPullSource.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/Fetch/Request.h>
#include <LibWeb/Fetch/Response.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/PolicyContainerFromFetchResponse.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/ModuleScript.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Scripting/WorkerEnvironmentSettingsObject.h>
#include <LibWeb/HTML/WorkerDebugConsoleClient.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <LibWeb/Streams/ReadableStream.h>
#include <LibWeb/Streams/ReadableStreamDefaultReader.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWeb/WebIDL/ExceptionOr.h>
#include <LibWeb/WebIDL/Promise.h>
#include <WebContent/Worker/PageHost.h>
#include <WebContent/Worker/ServiceWorkerFetchConnection.h>
#include <WebContent/Worker/ServiceWorkerHost.h>
#include <WebContent/Worker/ServiceWorkerResponseBodySource.h>

namespace WebWorker {

static WeakPtr<ServiceWorkerHost>& fetch_event_host()
{
    // A worker's thread runs one service worker.
    static thread_local NeverDestroyed<WeakPtr<ServiceWorkerHost>> host;
    return *host;
}

ServiceWorkerHost::ServiceWorkerHost(Web::ServiceWorker::ServiceWorkerStartRequest request)
    : m_request(move(request))
{
    fetch_event_host() = make_weak_ptr();
}

ServiceWorkerHost::~ServiceWorkerHost() = default;

void ServiceWorkerHost::start(GC::Ref<Web::Page> page)
{
    m_page = page;
    set_up_service_worker_global_scope(page);
    run_service_worker_from_its_script_resources(page);
}

// https://w3c.github.io/ServiceWorker/#terminate-service-worker
void ServiceWorkerHost::terminate()
{
    // 1. Run the following steps in parallel with serviceWorker's main loop:
    //    1. Let serviceWorkerGlobalScope be serviceWorker's global object.
    //    2. Set serviceWorkerGlobalScope's closing flag to true.
    //    3. Remove all the items from serviceWorker's set of extended events.
    //    4. If there are any tasks, whose task source is either the handle fetch task source or the handle functional
    //       event task source, queued in serviceWorkerGlobalScope's event loop's task queues, queue them to
    //       serviceWorker's containing service worker registration's corresponding task queues in the same order using
    //       their original task sources, and discard all the tasks (including tasks whose task source is neither the
    //       handle fetch task source nor the handle functional event task source) from serviceWorkerGlobalScope's
    //       event loop's task queues without processing them.
    //    5. Abort the script currently running in serviceWorker.
    //    6. Set serviceWorker's start status to null.
    // NB: The Hub holds the start status and the registration's task queues. Closing the worker discards its
    //     tasks, and aborts its script.
    if (m_global_scope) {
        m_global_scope->terminate_a_worker();
        return;
    }
    Web::Bindings::request_interrupt_of_surrounding_agent();
    Web::HTML::current_event_loop().destroy_once_script_has_finished();
}

void ServiceWorkerHost::run_closing_steps()
{
    if (m_global_scope) {
        m_global_scope->clear_map_of_active_timers();
        m_global_scope->forcibly_close_all_event_sources();
        Web::HTML::MessagePort::disentangle_ports_of_environment(Web::HTML::relevant_settings_object(*m_global_scope));
        if (m_settings_object)
            Web::FileAPI::remove_entries_of_environment(*m_settings_object, *m_global_scope->page());
    }

    if (m_lifecycle_event_deadline_timer)
        m_lifecycle_event_deadline_timer->stop();
    m_lifecycle_event_deadline_timer = nullptr;
    for (auto& [event_id, timer] : m_extended_event_deadline_timers)
        timer->stop();
    m_extended_event_deadline_timers.clear();

    // The channels of clients and of response bodies close with the worker, whose thread watches their sockets.
    for (auto& fetch_event : m_fetch_events) {
        if (fetch_event->response_body)
            fetch_event->response_body->stop();
    }
    m_fetch_events.clear();
    m_navigation_preloads.clear();
    fetch_event_host() = nullptr;
    auto fetch_connections = move(m_fetch_connections);
    for (auto& connection : fetch_connections)
        connection->shutdown();

    // The roots have to go before the heap does.
    m_page = nullptr;
    m_global_scope = nullptr;
    m_settings_object = nullptr;
}

// https://w3c.github.io/ServiceWorker/#setup-serviceworkerglobalscope
void ServiceWorkerHost::set_up_service_worker_global_scope(GC::Ref<Web::Page> page)
{
    // 1. Let unsafeCreationTime be the unsafe shared current time.
    auto unsafe_creation_time = Web::HighResolutionTime::unsafe_shared_current_time();

    // 2. If serviceWorker is running, then return serviceWorker's global object.
    // 3. If serviceWorker's state is "redundant", then return null.
    // 4. If serviceWorker's global object is not null, then return serviceWorker's global object.
    // 5. Assert: serviceWorker's start status is null.
    // NB: A service worker's process sets its global object up once, when it starts.

    // 6. Let setupFailed be false.
    // 7. Let globalObject be null.

    // 8. Let agent be the result of obtaining a service worker agent, and run the following steps in that context:
    // NB: This process's agent is a service worker agent.

    // 1. Let realmExecutionContext be the result of creating a new realm given agent and the following customizations:
    //    - For the global object, create a new ServiceWorkerGlobalScope object. Let workerGlobalScope be the created
    //      object.
    auto global = GC::Heap::the().allocate<Web::ServiceWorker::ServiceWorkerGlobalScope>(page);
    auto realm_execution_context = Web::Bindings::create_a_new_javascript_realm(Web::HTML::CrossOriginIsolationMode::None, global);
    auto worker_global_scope = GC::Ref { as<Web::ServiceWorker::ServiceWorkerGlobalScope>(Web::Bindings::global_of_realm_execution_context(realm_execution_context)) };
    m_global_scope = worker_global_scope;

    Web::ServiceWorker::set_on_extended_event_left_set(this, [](void* ctx, u64 event_id) {
        static_cast<ServiceWorkerHost*>(ctx)->extended_event_did_end(event_id);
    });

    // 4. Set workerGlobalScope's url to serviceWorker's script url.
    // AD-HOC: This is set before the settings object, whose API base URL and creation URL are the global object's url.
    worker_global_scope->set_url(m_request.worker.script_url);

    // 2. Let settingsObject be a new environment settings object whose algorithms are defined as follows:
    //    The realm execution context
    //        Return realmExecutionContext.
    //    The module map
    //        Return workerGlobalScope's module map.
    //    The API base URL
    //        Return serviceWorker's script url.
    //    The origin
    //        Return its registering service worker client's origin.
    //    The has cross-site ancestor
    //        Return its registering service worker client's has cross-site ancestor.
    //    The policy container
    //        Return workerGlobalScope's policy container.
    //    The time origin
    //        Return the result of coarsening unsafeCreationTime given workerGlobalScope's cross-origin isolated
    //        capability.
    // 3. Set settingsObject's id to a new unique opaque string, creation URL to serviceWorker's script url, top-level
    //    creation URL to null, top-level origin to an implementation-defined value, target browsing context to null,
    //    and active service worker to null.
    // NB: The Hub generates the id. The top-level origin is that of the client that registered the worker.
    m_settings_object = Web::HTML::WorkerEnvironmentSettingsObject::create_for_service_worker(page, move(realm_execution_context), m_request.origin, m_request.has_cross_site_ancestor, m_request.top_level_origin, unsafe_creation_time, m_request.environment_id);

    // AD-HOC: Create a console object for the worker.
    Web::HTML::install_worker_debug_console_client(*m_settings_object);

    m_global_scope->set_service_worker(m_request.worker);
    m_global_scope->set_registration(m_request.registration);
    m_global_scope->set_force_bypass_cache_for_import_scripts(m_request.force_bypass_cache_for_import_scripts);
    m_global_scope->set_registration_is_stale(m_request.registration_is_stale);

    // NB: The rest of the steps run with the response of the worker's script resource.
}

// https://w3c.github.io/ServiceWorker/#setup-serviceworkerglobalscope
bool ServiceWorkerHost::finish_setting_up_service_worker_global_scope(GC::Ref<Web::Fetch::Infrastructure::ResponseView> response)
{
    auto& worker_global_scope = *m_global_scope;

    // 8.5. Set workerGlobalScope's policy container to serviceWorker's script resource's policy container.
    worker_global_scope.set_policy_container(Web::HTML::create_a_policy_container_from_a_fetch_response(response, m_settings_object.ptr()));

    // 8.6. Set workerGlobalScope's type to serviceWorker's type.
    worker_global_scope.set_type(m_request.worker_type);

    // 8.7. Create a new WorkerLocation object and associate it with workerGlobalScope.
    worker_global_scope.set_location(Web::HTML::WorkerLocation::create(worker_global_scope));

    // 8.8. If the run CSP initialization for a global object algorithm returns "Blocked" when executed upon
    //      workerGlobalScope, set setupFailed to true and abort these steps.
    // 8.9. Set globalObject to workerGlobalScope.
    // 9. Wait for globalObject is not null, or for setupFailed to be true.
    // 10. If setupFailed is true, then return null.
    // 11. Return globalObject.
    return worker_global_scope.run_csp_initialization() != Web::ContentSecurityPolicy::Directives::Directive::Result::Blocked;
}

void ServiceWorkerHost::run_service_worker_from_its_script_resources(GC::Ref<Web::Page> page)
{
    Optional<Web::ServiceWorker::ServiceWorkerScriptResource> main_script;
    Vector<Web::ServiceWorker::ServiceWorkerScriptResource> imported_scripts;
    for (auto& resource : m_request.script_resources) {
        if (!main_script.has_value() && resource.url == m_request.worker.script_url)
            main_script = move(resource);
        else
            imported_scripts.append(move(resource));
    }
    m_request.script_resources.clear();
    if (!main_script.has_value()) {
        as<PageHost>(page->client()).did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
        return;
    }
    // NB: The service worker's script resource map has the response of its own script too.
    imported_scripts.append(Web::ServiceWorker::ServiceWorkerScriptResource {
        .url = main_script->url,
        .response_url = main_script->response_url,
        .status = main_script->status,
        .header_list = main_script->header_list,
        .body = MUST(ByteBuffer::copy(main_script->body)),
    });
    m_global_scope->set_imported_script_resources(move(imported_scripts));
    auto response = Web::ServiceWorker::response_from_script_resource(*main_script);
    if (m_request.worker_type == Web::HTML::WorkerType::Module) {
        run_module_service_worker(page, response, Core::ImmutableBytes::adopt(move(main_script->body)));
        return;
    }

    // https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
    // 4. Let sourceText be the result of UTF-8 decoding bodyBytes.
    auto source_text = Utf16String::from_utf8_with_replacement_character(StringView { main_script->body.bytes() });

    // 5. Let script be the result of creating a classic script using sourceText, settingsObject, response's URL, and
    //    the default script fetch options.
    auto script = Web::HTML::ClassicScript::create(main_script->url.to_byte_string(), source_text, *m_settings_object, main_script->url);

    run_service_worker(page, script, response);
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
// AD-HOC: The graph of a module worker's script is fetched here, as the worker is run, and not by Update. An update
//         that finds the worker's script unchanged fetches no graph.
//         https://github.com/w3c/ServiceWorker/issues/1866
void ServiceWorkerHost::run_module_service_worker(GC::Ref<Web::Page> page, GC::Ref<Web::Fetch::Infrastructure::ResponseView> response, Core::ImmutableBytes body)
{
    // NB: The module scripts that the worker's script imports are fetched with the worker's environment settings
    //     object, whose policy container is that of the worker's script resource.
    if (!finish_setting_up_service_worker_global_scope(response)) {
        as<PageHost>(page->client()).did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
        return;
    }
    m_global_scope_is_set_up = true;

    // 7. Switching on job's worker type, run these substeps with the following options:
    //    -> "module"
    //       Fetch a module worker script graph given job's serialized script url, job's client, "serviceworker",
    //       "same-origin", and the to-be-created environment settings object for this service worker.
    // AD-HOC: The fetch client is the worker's environment settings object rather than job's client, which another
    //         process hosts, and which a worker that runs again has none of.
    auto perform_the_fetch_hook = m_global_scope->module_scripts_perform_the_fetch_hook(response, move(body));
    Web::HTML::OnFetchScriptComplete on_complete = GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *this }, page, response), [](auto& host, auto& page, auto& response, GC::Ptr<Web::HTML::Script> script) -> void {
        // 8. If script is null or Is Async Module with script's record, script's base URL, and « » is true, then:
        //    1. Invoke Reject Job Promise with job and TypeError.
        // NB: The Hub rejects the job of a worker that does not run.
        auto* module_script = as_if<Web::HTML::ModuleScript>(script.ptr());
        if (!module_script || host->m_global_scope->is_async_module(*module_script)) {
            as<PageHost>(page->client()).did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
            return;
        }
        host->run_service_worker(page, *script, response);
    });
    Web::HTML::FetchClient fetch_client { GC::Ref<Web::HTML::EnvironmentSettingsObject> { *m_settings_object } };
    if (Web::HTML::fetch_module_worker_script_graph(m_request.worker.script_url, fetch_client, Web::Fetch::Infrastructure::Request::Destination::ServiceWorker, *m_settings_object, perform_the_fetch_hook, on_complete).is_error())
        as<PageHost>(page->client()).did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
}

// https://w3c.github.io/ServiceWorker/#run-service-worker-algorithm
void ServiceWorkerHost::run_service_worker(GC::Ref<Web::Page> page, GC::Ref<Web::HTML::Script> script, GC::Ref<Web::Fetch::Infrastructure::ResponseView> response)
{
    auto& host = as<PageHost>(page->client());

    // 1. If serviceWorker is running, then return serviceWorker's start status.
    // 2. If serviceWorker's state is "redundant", then return failure.
    // 3. Assert: serviceWorker's start status is null.
    // 4. Let script be serviceWorker's script resource.
    // 5. Assert: script is not null.
    // 6. Let startFailed be false.
    // 7. Let workerGlobalScope be serviceWorker's global object.
    // 8. If workerGlobalScope is null:
    //    1. Set workerGlobalScope to be the result of running the Setup ServiceWorkerGlobalScope algorithm with
    //       serviceWorker.
    //    2. If workerGlobalScope is null, then return failure.
    //    3. Set serviceWorker's global object to workerGlobalScope.
    // NB: The worker's process sets the global object up when it starts, and finishes the setup with the response of
    //     the worker's script resource.
    if (!m_global_scope_is_set_up && !finish_setting_up_service_worker_global_scope(response)) {
        host.did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
        return;
    }
    m_global_scope_is_set_up = true;
    auto& worker_global_scope = *m_global_scope;

    // 9. Obtain agent for workerGlobalScope's realm execution context, and run the following steps in that context:
    // 1. Set workerGlobalScope's force bypass cache for import scripts flag if forceBypassCache is true.
    // NB: The setup of the global object sets the flag.
    // 2. If serviceWorker is an active worker, and there are any tasks queued in serviceWorker's containing service
    //    worker registration's task queues, queue them to serviceWorker's event loop's task queues in the same order
    //    using their original task sources.
    // AD-HOC: A registration has no task queues. A fetch event whose service worker stops before it settles is sent
    //         again once the service worker runs.

    // 3. Let evaluationStatus be null.
    // 4. If script is a classic script, then:
    //    1. Set evaluationStatus to the result of running the classic script script.
    //    2. If evaluationStatus.[[Value]] is empty, this means the script was not evaluated. Set startFailed to true
    //       and abort these steps.
    m_settings_object->execution_ready = true;
    // NB: Only whether evaluationStatus is a normal completion is read.
    bool evaluation_status_is_normal = false;
    if (auto* classic_script = as_if<Web::HTML::ClassicScript>(*script)) {
        evaluation_status_is_normal = classic_script->run();
    }
    // 5. Otherwise, if script is a module script, then:
    else {
        // 1. Let evaluationPromise be the result of running the module script script, with report errors set to false.
        auto evaluation_promise = as<Web::HTML::ModuleScript>(*script).run(Web::HTML::ModuleScript::PreventErrorReporting::Yes);

        // 2. Assert: evaluationPromise.[[PromiseState]] is not "pending".
        auto evaluation_promise_state = Web::WebIDL::promise_state(*evaluation_promise);
        VERIFY(evaluation_promise_state != Web::WebIDL::PromiseState::Pending);

        // 3. If evaluationPromise.[[PromiseState]] is "rejected":
        if (evaluation_promise_state == Web::WebIDL::PromiseState::Rejected) {
            // 1. Set evaluationStatus to ThrowCompletion(evaluationPromise.[[PromiseResult]]).
            evaluation_status_is_normal = false;
        }
        // 4. Otherwise:
        else {
            // 1. Set evaluationStatus to NormalCompletion(undefined).
            evaluation_status_is_normal = true;
        }
    }

    // 6. If the script was aborted by the Terminate Service Worker algorithm, set startFailed to true and abort these
    //    steps.
    // 7. Set serviceWorker's start status to evaluationStatus.
    // NB: The Hub rejects the job of a worker whose start status is an abrupt completion.

    // 8. If script's has ever been evaluated flag is unset, then:
    //    1. For each eventType of settingsObject's global object's associated list of event listeners' event types:
    //       1. Append eventType to workerGlobalScope's associated service worker's set of event types to handle.
    //    2. Set script's has ever been evaluated flag.
    //    3. Unset the serviceWorker's all fetch listeners are empty flag.
    //    FIXME: 4. The user agent may, if the All Fetch Listeners Are Empty algorithm with workerGlobalScope returns
    //              true, set serviceWorker's all fetch listeners are empty flag.
    Vector<String> event_types_to_handle;
    for (auto const& event_type : worker_global_scope.event_types_of_event_listeners())
        event_types_to_handle.append(event_type.to_utf16_string().to_utf8());

    // 9. Run the responsible event loop specified by settingsObject until it is destroyed.
    m_settings_object->responsible_event_loop().schedule();

    // 10. Clear workerGlobalScope's map of active timers.
    // NB: The closing steps clear it.

    // 10. Wait for serviceWorker to be running, or for startFailed to be true.
    // 11. If startFailed is true, then return failure.
    // 12. Return serviceWorker's start status.
    m_is_running = true;
    host.did_run_service_worker(evaluation_status_is_normal ? Web::ServiceWorker::RunServiceWorkerResult::NormalCompletion : Web::ServiceWorker::RunServiceWorkerResult::AbruptCompletion, move(event_types_to_handle));
    dispatch_waiting_fetch_events();
}

void ServiceWorkerHost::service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor const& worker)
{
    if (m_global_scope)
        m_global_scope->service_worker_state_changed(worker);
    if (worker.id != m_request.worker.id)
        return;

    // https://w3c.github.io/ServiceWorker/#installation-algorithm
    // 13. Let map be registration's installing worker's script resource map.
    // 14. Let usedSet be registration's installing worker's set of used scripts.
    // 15. For each url of map:
    //     1. If usedSet does not contain url, then remove map[url].
    // NB: The Hub prunes the map that it holds, and this process its copy.
    if (m_global_scope && m_request.worker.state == Web::ServiceWorker::ServiceWorkerState::Installing && worker.state == Web::ServiceWorker::ServiceWorkerState::Installed)
        m_global_scope->prune_script_resource_map();
    m_request.worker.state = worker.state;
    dispatch_waiting_fetch_events();
}

void ServiceWorkerHost::registration_state_changed(Web::ServiceWorker::ServiceWorkerRegistrationId registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> const& source)
{
    if (m_global_scope && registration_id == m_request.registration.id)
        m_global_scope->registration_state_changed(target, source);
}

void ServiceWorkerHost::registration_update_via_cache_changed(Web::ServiceWorker::ServiceWorkerRegistrationId registration_id, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache)
{
    if (m_global_scope && registration_id == m_request.registration.id)
        m_global_scope->registration_update_via_cache_changed(update_via_cache);
}

// https://w3c.github.io/ServiceWorker/#service-worker-postmessage-options
void ServiceWorkerHost::dispatch_message_event(Web::ServiceWorker::ServiceWorkerMessageSource source, URL::Origin const& origin, Web::HTML::SerializedTransferRecord message, AK::Duration timeout)
{
    if (!m_global_scope)
        return;

    // 6.2. Queue a task on the DOM manipulation task source to run the following steps:
    auto record = make<Web::HTML::SerializedTransferRecord>(move(message));
    Web::HTML::queue_global_task(Web::HTML::Task::Source::DOMManipulation, Web::HTML::relevant_settings_object(*m_global_scope), GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *this }, move(source), origin, move(record), timeout), [](auto& protected_this, auto& source, auto& origin, auto& record, auto timeout) {
        auto event_id = Web::ServiceWorker::dispatch_message_event(*protected_this->m_global_scope, source, origin, move(*record), protected_this.ptr(), [](void* ctx, bool has_pending_events) {
            static_cast<ServiceWorkerHost*>(ctx)->pending_events_changed(has_pending_events);
        });
        if (event_id == 0)
            return;

        // NB: An extendable event's timed out flag is set after an optional user agent imposed delay if the pending
        //     promises count is greater than zero, which this is.
        auto timer = Core::Timer::create_single_shot(timeout, [protected_this, event_id] {
            Web::ServiceWorker::time_out_extended_event(event_id);
            Core::deferred_invoke([protected_this, event_id] {
                protected_this->m_extended_event_deadline_timers.remove(event_id);
            });
        });
        timer->start();
        protected_this->m_extended_event_deadline_timers.set(event_id, move(timer));
    }));
}

void ServiceWorkerHost::extended_event_did_end(u64 event_id)
{
    auto timer = m_extended_event_deadline_timers.get(event_id);
    if (!timer.has_value())
        return;
    (*timer)->stop();

    // An event that timed out ends from its timer's handler, which the timer outlives.
    Core::deferred_invoke([protected_this = NonnullRefPtr { *this }, event_id] {
        protected_this->m_extended_event_deadline_timers.remove(event_id);
    });
}

void ServiceWorkerHost::pending_events_changed(bool has_pending_events)
{
    m_has_active_extended_events = has_pending_events;
    report_pending_events();
}

// https://w3c.github.io/ServiceWorker/#service-worker-has-no-pending-events
void ServiceWorkerHost::report_pending_events()
{
    // AD-HOC: A worker that still delivers the body of a response is treated as one that has a pending event, so that
    //         it is not stopped, or replaced by a waiting worker, before the body's reader has all of it.
    auto has_pending_events = m_has_active_extended_events || any_of(m_fetch_events, [](auto const& fetch_event) { return fetch_event->response_body; });
    if (has_pending_events == m_reported_pending_events || !m_page)
        return;
    m_reported_pending_events = has_pending_events;
    as<PageHost>(m_page->client()).did_change_service_worker_pending_events(has_pending_events);
}

void ServiceWorkerHost::dispatch_lifecycle_event(Web::ServiceWorker::ServiceWorkerLifecycleEvent event, AK::Duration timeout)
{
    if (!m_global_scope || m_lifecycle_event_in_flight.has_value())
        return;
    m_lifecycle_event_in_flight = event;

    // https://w3c.github.io/ServiceWorker/#installation-algorithm
    // 11.3.1. Queue a task task on installingWorker's event loop using the DOM manipulation task source to run the
    //         following steps:
    // https://w3c.github.io/ServiceWorker/#activation-algorithm
    // 10.1.1. Queue a task task on activeWorker's event loop using the DOM manipulation task source to run the
    //         following steps:
    Web::HTML::queue_global_task(Web::HTML::Task::Source::DOMManipulation, Web::HTML::relevant_settings_object(*m_global_scope), GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *this }, event), [](auto& host, auto event) {
        Web::ServiceWorker::dispatch_lifecycle_event(*host->m_global_scope, event, host.ptr(), [](void* ctx, bool failed) {
            static_cast<ServiceWorkerHost*>(ctx)->lifecycle_event_finished(failed);
        });
    }));

    m_lifecycle_event_deadline_timer = Core::Timer::create_single_shot(timeout, [] {
        Web::ServiceWorker::time_out_lifecycle_event();
    });
    m_lifecycle_event_deadline_timer->start();
}

void ServiceWorkerHost::lifecycle_event_finished(bool failed)
{
    auto event = m_lifecycle_event_in_flight.release_value();
    if (m_lifecycle_event_deadline_timer)
        m_lifecycle_event_deadline_timer->stop();

    as<PageHost>(m_page->client()).did_finish_service_worker_lifecycle_event(event, !failed);
}

void ServiceWorkerHost::skip_waiting_finished(Web::ServiceWorker::ServiceWorkerRequestId request_id)
{
    if (m_global_scope)
        m_global_scope->skip_waiting_finished(request_id);
}

void ServiceWorkerHost::connect_fetch_channel(IPC::TransportHandle handle, Optional<Web::HTML::EnvironmentId> client, Optional<Web::HTML::EnvironmentId> script_request_client)
{
    auto transport = handle.create_transport();
    if (transport.is_error()) {
        dbgln("Unable to take up a service worker fetch channel: {}", transport.error());
        return;
    }
    m_fetch_connections.append(ServiceWorkerFetchConnection::construct(transport.release_value(), *this, move(client), move(script_request_client)));
}

void ServiceWorkerHost::fetch_connection_closed(ServiceWorkerFetchConnection& connection)
{
    Vector<u64> dispatch_ids;
    for (auto const& fetch_event : m_fetch_events) {
        if (fetch_event->connection.ptr() == &connection)
            dispatch_ids.append(fetch_event->dispatch_id);
    }
    for (auto dispatch_id : dispatch_ids) {
        if (auto* fetch_event = fetch_event_with_dispatch_id(dispatch_id))
            abort_fetch_event(*fetch_event, {});
    }

    m_navigation_preloads.remove_all_matching([&](auto const& preload) { return preload->connection.ptr() == &connection; });

    // The connection is closing, so it is let go once it has.
    Core::deferred_invoke([protected_this = NonnullRefPtr { *this }, connection = NonnullRefPtr { connection }] {
        protected_this->m_fetch_connections.remove_all_matching([&](auto const& fetch_connection) { return fetch_connection == connection; });
    });
}

ServiceWorkerHost::FetchEventInFlight* ServiceWorkerHost::fetch_event_in_flight(ServiceWorkerFetchConnection const& connection, Web::ServiceWorker::FetchEventId fetch_id)
{
    for (auto& fetch_event : m_fetch_events) {
        if (fetch_event->connection.ptr() == &connection && fetch_event->fetch_id == fetch_id)
            return fetch_event.ptr();
    }
    return nullptr;
}

ServiceWorkerHost::FetchEventInFlight* ServiceWorkerHost::fetch_event_with_dispatch_id(u64 dispatch_id)
{
    for (auto& fetch_event : m_fetch_events) {
        if (fetch_event->dispatch_id == dispatch_id)
            return fetch_event.ptr();
    }
    return nullptr;
}

void ServiceWorkerHost::forget_fetch_event(FetchEventInFlight const& fetch_event)
{
    m_fetch_events.remove_first_matching([&](auto const& in_flight) { return in_flight.ptr() == &fetch_event; });
    report_pending_events();
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
void ServiceWorkerHost::abort_fetch_event(FetchEventInFlight& fetch_event, Optional<ByteBuffer> const& serialized_abort_reason)
{
    auto abort_controller = move(fetch_event.abort_controller);
    auto response_body = move(fetch_event.response_body);

    // NB: An event whose task never ran has no end, at which the preload of its navigation would be let go.
    m_navigation_preloads.remove_all_matching([&](auto const& preload) {
        return preload->dispatch_id == fetch_event.dispatch_id && !preload->preload_response;
    });
    forget_fetch_event(fetch_event);

    // https://w3c.github.io/ServiceWorker/#fetch-event-respondwith
    // 10.2.5.3. Let cancelAlgorithm be an action that cancels reader.
    // NB: The channel of the body can still be open, so it is not the close of that channel that cancels reader.
    if (response_body)
        response_body->stop_and_cancel_stream();
    if (!abort_controller || !m_settings_object)
        return;

    // 17.4.20. If fetchController state is "terminated" or "aborted", then:
    // 1. Let deserializedError be the result of deserialize a serialized abort reason given fetchController's
    //    serialized abort reason and workerRealm.
    // 2. Queue a task to signal abort on abortController with deserializedError.
    // NB: The task deserializes the abort reason in workerRealm, as nothing else uses the result.
    Web::HTML::queue_global_task(Web::HTML::Task::Source::HandleFetch, Web::HTML::relevant_settings_object(*m_global_scope), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref<Web::DOM::AbortController> { *abort_controller }, GC::Ref<Web::HTML::EnvironmentSettingsObject> { *m_settings_object }, serialized_abort_reason), [](auto& abort_controller, auto& settings, auto& serialized_abort_reason) {
        Web::HTML::TemporaryExecutionContext const execution_context { settings, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
        abort_controller->abort_with_serialized_reason(settings, serialized_abort_reason);
    }));
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
bool ServiceWorkerHost::can_dispatch_fetch_events() const
{
    // 15. If activeWorker's state is "activating", wait for activeWorker's state to become "activated".
    // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
    //     handleFetchFailed to true.
    // NB: The Hub runs the worker, which runs once its script has been evaluated.
    return m_is_running && m_request.worker.state == Web::ServiceWorker::ServiceWorkerState::Activated;
}

void ServiceWorkerHost::dispatch_fetch_event(ServiceWorkerFetchConnection& connection, Web::ServiceWorker::FetchEventId fetch_id, Web::ServiceWorker::FetchEventRequest request)
{
    if (fetch_event_in_flight(connection, fetch_id)) {
        connection.did_misbehave("A client sent a fetch event twice");
        return;
    }
    auto fetch_event = make<FetchEventInFlight>();
    fetch_event->connection = connection.make_weak_ptr<ServiceWorkerFetchConnection>();
    fetch_event->fetch_id = fetch_id;
    fetch_event->dispatch_id = ++m_next_fetch_dispatch_id;

    // https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
    // 15.1. If registration's navigation preload enabled flag is set then:
    // NB: The Hub fetches navigation requests, and preloads them. The process of a client has no preload to
    //     give.
    if (request.navigation_is_preloaded) {
        if (connection.client().has_value()) {
            connection.did_misbehave("A client said that a navigation is preloaded");
            return;
        }
        auto preload = make<NavigationPreload>();
        preload->connection = connection.make_weak_ptr<ServiceWorkerFetchConnection>();
        preload->fetch_id = fetch_id;
        preload->dispatch_id = fetch_event->dispatch_id;
        m_navigation_preloads.append(move(preload));
    }

    fetch_event->request_waiting_for_dispatch = move(request);
    auto& in_flight = *fetch_event;
    m_fetch_events.append(move(fetch_event));
    if (can_dispatch_fetch_events())
        run_fetch_event_task(in_flight);
}

void ServiceWorkerHost::dispatch_waiting_fetch_events()
{
    // https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
    // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
    //     handleFetchFailed to true.
    // 21. If respondWithEntered is false, then:
    //     4. Return null.
    if ((m_settings_object && !m_is_running && !m_lifecycle_event_in_flight.has_value() && m_request.worker.state != Web::ServiceWorker::ServiceWorkerState::Parsed)
        || m_request.worker.state == Web::ServiceWorker::ServiceWorkerState::Redundant) {
        m_fetch_events.remove_all_matching([](auto const& fetch_event) {
            if (!fetch_event->request_waiting_for_dispatch.has_value())
                return false;
            if (auto connection = fetch_event->connection.strong_ref())
                connection->async_fetch_event_settled(fetch_event->fetch_id, Web::ServiceWorker::FetchEventOutcome::Fallback, {}, {});
            return true;
        });
        return;
    }
    if (!can_dispatch_fetch_events())
        return;

    // NB: Running an event's task can forget the event, so each event is looked up when its turn comes.
    Vector<u64> dispatch_ids;
    for (auto const& fetch_event : m_fetch_events) {
        if (fetch_event->request_waiting_for_dispatch.has_value())
            dispatch_ids.append(fetch_event->dispatch_id);
    }
    for (auto dispatch_id : dispatch_ids) {
        if (auto* fetch_event = fetch_event_with_dispatch_id(dispatch_id); fetch_event && fetch_event->request_waiting_for_dispatch.has_value())
            run_fetch_event_task(*fetch_event);
    }
}

static void fetch_event_settled(void* ctx, u8 outcome, void* response, void* response_body_reader);
static void fetch_event_ended(void* ctx);

void ServiceWorkerHost::run_fetch_event_task(FetchEventInFlight& fetch_event)
{
    auto descriptor = fetch_event.request_waiting_for_dispatch.release_value();
    auto connection = fetch_event.connection.strong_ref();
    if (!connection) {
        forget_fetch_event(fetch_event);
        return;
    }

    // https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
    // 17.4.8. If client is not null, initialize e's clientId attribute to client's id.
    // 17.4.9. If request is a non-subresource request, request's destination is not "report", and reservedClient is not
    //         null, initialize e's resultingClientId attribute to reservedClient's id.
    // 17.4.10. If request is a navigation request, initialize e's replacesClientId attribute to request's replaces
    //          client id.
    // NB: The Hub names the clients of the requests that it fetches itself, navigations among them. The fetch events
    //     on any other channel are those of the client that the Hub set it up for, and replace no client.
    auto client_id = move(descriptor.client_id);
    auto resulting_client_id = move(descriptor.resulting_client_id);
    auto replaces_client_id = move(descriptor.replaces_client_id);

    // NB: The request of a client's process is of the client's origin, so its origin is left as "client". Only a
    //     request that the Hub fetches can be of another origin.
    if (connection->client().has_value())
        descriptor.origin = {};
    auto request = Web::ServiceWorker::request_from(move(descriptor));
    if (auto const& client = connection->client(); client.has_value()) {
        client_id = {};
        resulting_client_id = {};
        replaces_client_id = {};
        if (request->is_non_subresource_request() && request->destination() != Web::Fetch::Infrastructure::Request::Destination::Report) {
            resulting_client_id = client->to_string();
            if (auto const& script_request_client = connection->script_request_client(); script_request_client.has_value())
                client_id = script_request_client->to_string();
        } else {
            client_id = client->to_string();
        }
    }

    // 17.4. Queue a task task to run the following substeps:
    //       The task must use activeWorker's event loop and the handle fetch task source.
    auto dispatch_id = fetch_event.dispatch_id;
    Web::HTML::queue_global_task(Web::HTML::Task::Source::HandleFetch, Web::HTML::relevant_settings_object(*m_global_scope), GC::create_function(GC::Heap::the(), GC::captures(NonnullRefPtr { *this }, dispatch_id, request, move(client_id), move(resulting_client_id), move(replaces_client_id)), [](auto& protected_this, auto& dispatch_id, auto& request, auto& client_id, auto& resulting_client_id, auto& replaces_client_id) {
        auto* fetch_event = protected_this->fetch_event_with_dispatch_id(dispatch_id);
        if (!fetch_event)
            return;
        // 2. Let abortController be a new AbortController object with workerRealm.
        GC::Ref<Web::DOM::AbortController> abort_controller = [&] {
            Web::HTML::TemporaryExecutionContext const execution_context { *protected_this->m_settings_object };
            return Web::DOM::AbortController::create();
        }();
        fetch_event->abort_controller = GC::make_root(abort_controller);

        // 3. Let requestObject be the result of creating a Request object, given request, a new Headers object's guard
        //    which is "immutable", abortController's signal, and workerRealm.
        // NB: The request's body crossed into this process as its bytes, which requestObject reads its body from.
        GC::Ptr<Web::Fetch::Infrastructure::Body> body;
        if (auto const* fetch_body = request->body().template get_pointer<Web::Fetch::Infrastructure::FetchBody>(); fetch_body && fetch_body->source().has_value()) {
            auto bytes = fetch_body->source()->bytes();
            auto& settings_object = *protected_this->m_settings_object;
            auto stream = Web::Streams::ReadableStream::create(settings_object);
            {
                Web::HTML::TemporaryExecutionContext const execution_context { settings_object, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
                stream->set_up_with_byte_reading_support();
            }
            body = Web::Fetch::Infrastructure::byte_sequence_as_body(stream, bytes);
        }
        auto request_object = [&] {
            Web::HTML::TemporaryExecutionContext const execution_context { *protected_this->m_settings_object };
            return Web::Fetch::Request::create(request, Web::Fetch::Headers::Guard::Immutable, abort_controller->signal(), body);
        }();

        // https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
        // 4. Let preloadResponse be a new promise.
        // NB: The Hub settles the promise if it preloads the navigation. Its result can have arrived already.
        GC::Ptr<Web::WebIDL::Promise> preload_response;
        if (auto* preload = protected_this->navigation_preload_with_dispatch_id(dispatch_id)) {
            {
                Web::HTML::TemporaryExecutionContext const execution_context { *protected_this->m_settings_object };
                preload_response = Web::WebIDL::create_promise_for(*protected_this->m_settings_object);
            }

            // AD-HOC: A service worker that never reads preloadResponse cannot handle its rejection, which is then
            //         not reported as an unhandled one.
            Web::WebIDL::mark_promise_as_handled(*preload_response);
            preload->preload_response = GC::make_root(*preload_response);
            if (auto result = move(preload->result_waiting_for_dispatch); result.has_value())
                protected_this->settle_navigation_preload(*preload, result.release_value());
        }

        // 1. Let e be the result of creating an event with FetchEvent.
        // [...]
        // 14. Invoke Update Service Worker Extended Events Set with activeWorker and e.
        // NB: The service worker's Rust bindings run these substeps, and the steps after the task.
        auto extended_event_id = Web::ServiceWorker::dispatch_fetch_event(
            *protected_this->m_global_scope, *request_object,
            client_id.bytes(), resulting_client_id.bytes(), replaces_client_id.bytes(), preload_response.ptr(),
            bit_cast<void*>(static_cast<FlatPtr>(dispatch_id)), fetch_event_settled, fetch_event_ended,
            protected_this.ptr(), [](void* ctx, bool has_pending_events) {
                static_cast<ServiceWorkerHost*>(ctx)->pending_events_changed(has_pending_events);
            });
        if (extended_event_id == 0)
            return;

        auto timer = Core::Timer::create_single_shot(AK::Duration::from_milliseconds(protected_this->m_request.extendable_event_timeout_ms), [protected_this, extended_event_id] {
            Web::ServiceWorker::time_out_extended_event(extended_event_id);
            Core::deferred_invoke([protected_this, extended_event_id] {
                protected_this->m_extended_event_deadline_timers.remove(extended_event_id);
            });
        });
        timer->start();
        protected_this->m_extended_event_deadline_timers.set(extended_event_id, move(timer));
    }));
}

static void fetch_event_settled(void* ctx, u8 outcome, void* response, void* response_body_reader)
{
    auto dispatch_id = static_cast<u64>(bit_cast<FlatPtr>(ctx));
    if (auto host = fetch_event_host().strong_ref())
        host->fetch_event_did_settle(dispatch_id, static_cast<Web::ServiceWorker::FetchEventOutcome>(outcome), static_cast<Web::Fetch::Infrastructure::ResponseView*>(response), static_cast<Web::Streams::ReadableStreamDefaultReader*>(response_body_reader));
}

static void fetch_event_ended(void* ctx)
{
    auto dispatch_id = static_cast<u64>(bit_cast<FlatPtr>(ctx));
    if (auto host = fetch_event_host().strong_ref())
        host->fetch_event_did_end(dispatch_id);
}

ServiceWorkerHost::NavigationPreload* ServiceWorkerHost::navigation_preload_with_dispatch_id(u64 dispatch_id)
{
    for (auto& preload : m_navigation_preloads) {
        if (preload->dispatch_id == dispatch_id)
            return preload.ptr();
    }
    return nullptr;
}

void ServiceWorkerHost::navigation_preload_settled(ServiceWorkerFetchConnection& connection, Web::ServiceWorker::FetchEventId fetch_id, Optional<Web::ServiceWorker::FetchEventResponse> response, Optional<IPC::TransportHandle> body)
{
    if (connection.client().has_value()) {
        connection.did_misbehave("A client sent the response of a navigation preload");
        return;
    }

    // A preload whose fetch event is no longer active is unused. Its body's channel closes as the handle goes.
    auto preload = m_navigation_preloads.find_if([&](auto const& preload) { return preload->connection.ptr() == &connection && preload->fetch_id == fetch_id; });
    if (preload == m_navigation_preloads.end())
        return;

    NavigationPreloadResult result { .response = move(response), .body = move(body) };
    if (!(*preload)->preload_response) {
        (*preload)->result_waiting_for_dispatch = move(result);
        return;
    }
    settle_navigation_preload(**preload, move(result));
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void ServiceWorkerHost::settle_navigation_preload(NavigationPreload& preload, NavigationPreloadResult result)
{
    // 15.1.7.1. Set preloadFetchController to the result of fetching preloadRequest.
    //           To processResponse for navigationPreloadResponse, run these substeps:
    // NB: The Hub fetches preloadRequest, and these are the substeps for the response it got.
    Web::HTML::TemporaryExecutionContext const execution_context { *m_settings_object, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    auto preload_response = GC::Ref { *preload.preload_response };

    // 1. If navigationPreloadResponse's type is "error", reject preloadResponse with a TypeError and terminate these
    //    substeps.
    if (!result.response.has_value() || result.response->type == Web::Fetch::Infrastructure::Response::Type::Error) {
        Web::WebIDL::reject_promise(preload_response, Web::WebIDL::SimpleException { Web::WebIDL::SimpleExceptionType::TypeError, "The navigation preload failed"_utf16 });
        m_navigation_preloads.remove_first_matching([&](auto const& candidate) { return candidate.ptr() == &preload; });
        return;
    }
    auto internal_response = Web::ServiceWorker::internal_response_from(*result.response);
    GC::Ptr<Web::Fetch::Infrastructure::Body> body;
    if (result.body.has_value()) {
        auto reader = Web::ServiceWorker::ResponseBodyReader::create(*result.body, nullptr);
        if (reader.is_error()) {
            dbgln("Unable to take up the channel of a navigation preload response's body: {}", reader.error());
            Web::WebIDL::reject_promise(preload_response, Web::WebIDL::SimpleException { Web::WebIDL::SimpleExceptionType::TypeError, "The navigation preload failed"_utf16 });
            m_navigation_preloads.remove_first_matching([&](auto const& candidate) { return candidate.ptr() == &preload; });
            return;
        }
        internal_response->set_body(Web::Fetch::Infrastructure::ResponseBody { reader.value()->channel(), {} });
        reader.value()->set_response(internal_response);
        body = Web::Fetch::Fetching::create_body_from_channel(Web::Streams::ReadableStream::create(*m_settings_object), nullptr, reader.value()->channel());
    }
    auto navigation_preload_response = Web::Fetch::Infrastructure::ResponseView::create(Web::ServiceWorker::response_of_type(result.response->type, move(internal_response)), body);

    // 15.1.3. Let preloadResponseObject be a new Response object associated with a new Headers object whose guard
    //         is "immutable".
    // NB: It is created once there is a response to associate it with.
    // 2. Associate preloadResponseObject with navigationPreloadResponse.
    auto preload_response_object = Web::Fetch::Response::create(navigation_preload_response, Web::Fetch::Headers::Guard::Immutable);
    preload.preload_response_object = GC::make_root(preload_response_object);

    // 3. Resolve preloadResponse with preloadResponseObject.
    Web::WebIDL::resolve_promise(preload_response, Web::Bindings::InterfaceName::Response, preload_response_object);
}

// AD-HOC: The preload of a fetch event that is no longer active ends, so that a preload that nothing reads does not
//         hold its transfer for as long as the worker runs.
void ServiceWorkerHost::fetch_event_did_end(u64 dispatch_id)
{
    auto index = m_navigation_preloads.find_first_index_if([&](auto const& preload) { return preload->dispatch_id == dispatch_id; });
    if (!index.has_value())
        return;
    auto preload = m_navigation_preloads.take(*index);
    if (!preload->preload_response)
        return;

    Web::HTML::TemporaryExecutionContext const execution_context { *m_settings_object, Web::HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    if (!preload->preload_response_object) {
        auto error = Web::WebIDL::AbortError::create("The navigation preload was cancelled because its fetch event ended. Extend the event's lifetime until preloadResponse settles to use it."_utf16);
        Web::WebIDL::reject_promise(*preload->preload_response, error);
        if (auto connection = preload->connection.strong_ref())
            connection->async_navigation_preload_is_unused(preload->fetch_id);
        return;
    }
    if (auto body = preload->preload_response_object->response()->body()) {
        // NB: A stream is cancelled through a reader, with undefined as the reason.
        if (auto stream = body->stream(); !stream->is_locked() && !stream->is_disturbed()) {
            if (auto reader = stream->get_a_reader(); !reader.is_exception())
                Web::WebIDL::mark_promise_as_handled(reader.value()->cancel());
        }
    }
}

void ServiceWorkerHost::fetch_event_did_settle(u64 dispatch_id, Web::ServiceWorker::FetchEventOutcome outcome, Web::Fetch::Infrastructure::ResponseView* response, Web::Streams::ReadableStreamDefaultReader* response_body_reader)
{
    auto* fetch_event = fetch_event_with_dispatch_id(dispatch_id);
    if (!fetch_event)
        return;
    auto connection = fetch_event->connection.strong_ref();
    if (!connection) {
        forget_fetch_event(*fetch_event);
        return;
    }
    VERIFY(response || outcome != Web::ServiceWorker::FetchEventOutcome::Response);
    if (outcome != Web::ServiceWorker::FetchEventOutcome::Response) {
        connection->async_fetch_event_settled(fetch_event->fetch_id, outcome, {}, {});
        forget_fetch_event(*fetch_event);
        return;
    }

    // https://w3c.github.io/ServiceWorker/#fetch-event-respondwith
    // 10.2.4. Let potentialResponse be a copy of response's associated response, except for its body.
    // NB: The process that sent the fetch event makes potentialResponse from what this says of the response.
    auto descriptor = Web::ServiceWorker::describe_response(*response->record());

    // 10.2.5. If response's body is non-null, run these substeps:
    // NB: An opaque filtered response has no body, but the process that sent the fetch event reads the body of its
    //     internal response.
    VERIFY((response->unsafe_response()->body() != nullptr) == (response_body_reader != nullptr));
    if (!response_body_reader) {
        connection->async_fetch_event_settled(fetch_event->fetch_id, outcome, descriptor, {});
        forget_fetch_event(*fetch_event);
        return;
    }

    auto started = ServiceWorkerResponseBodySource::start(*response_body_reader, [weak_this = make_weak_ptr(), dispatch_id] {
        auto host = weak_this.strong_ref();
        if (!host)
            return;

        // NB: The source can finish from one of its own handlers, so it is let go once that has returned.
        Core::deferred_invoke([host, dispatch_id] {
            if (auto* fetch_event = host->fetch_event_with_dispatch_id(dispatch_id))
                host->forget_fetch_event(*fetch_event);
        });
    });
    if (started.is_error()) {
        dbgln("Unable to set up the channel of a service worker's response body: {}", started.error());
        connection->async_fetch_event_settled(fetch_event->fetch_id, Web::ServiceWorker::FetchEventOutcome::NetworkError, {}, {});
        forget_fetch_event(*fetch_event);
        return;
    }
    fetch_event->response_body = started.value().source;
    report_pending_events();
    connection->async_fetch_event_settled(fetch_event->fetch_id, outcome, descriptor, move(started.value().reader_end));
}

void ServiceWorkerHost::cancel_fetch(ServiceWorkerFetchConnection& connection, Web::ServiceWorker::FetchEventId fetch_id, Optional<ByteBuffer> serialized_abort_reason)
{
    if (auto* fetch_event = fetch_event_in_flight(connection, fetch_id))
        abort_fetch_event(*fetch_event, serialized_abort_reason);
}

}
