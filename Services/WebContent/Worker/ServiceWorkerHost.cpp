/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/Timer.h>
#include <LibGC/Heap.h>
#include <LibJS/HostClassBuilder.h>
#include <LibJS/Runtime/VM.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/ServiceWorkerGlobalScope.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/PolicyContainerFromFetchResponse.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/WorkerEnvironmentSettingsObject.h>
#include <LibWeb/HTML/WorkerDebugConsoleClient.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/ServiceWorker/ServiceWorkerGlobalScope.h>
#include <WebContent/Worker/PageHost.h>
#include <WebContent/Worker/ServiceWorkerHost.h>

namespace WebWorker {

ServiceWorkerHost::ServiceWorkerHost(Web::ServiceWorker::ServiceWorkerStartRequest request)
    : m_request(move(request))
{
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
    JS::VM::the().request_interrupt();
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
        .status = main_script->status,
        .header_list = main_script->header_list,
        .body = MUST(ByteBuffer::copy(main_script->body)),
    });
    m_global_scope->set_imported_script_resources(move(imported_scripts));
    auto response = Web::ServiceWorker::response_from_script_resource(*main_script);

    // https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-worker-script
    // 4. Let sourceText be the result of UTF-8 decoding bodyBytes.
    auto source_text = Utf16String::from_utf8_with_replacement_character(StringView { main_script->body.bytes() });

    // 5. Let script be the result of creating a classic script using sourceText, settingsObject, response's URL, and
    //    the default classic script fetch options.
    auto script = Web::HTML::ClassicScript::create(main_script->url.to_byte_string(), source_text, *m_settings_object, main_script->url);

    run_service_worker(page, script, response);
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
    if (!finish_setting_up_service_worker_global_scope(response)) {
        host.did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
        return;
    }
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
    // 5. Otherwise, if script is a module script, then:
    // FIXME: Run module scripts.
    auto* classic_script = as_if<Web::HTML::ClassicScript>(*script);
    if (!classic_script) {
        host.did_run_service_worker(Web::ServiceWorker::RunServiceWorkerResult::Failure, {});
        return;
    }
    m_settings_object->execution_ready = true;
    // NB: Only whether evaluationStatus is a normal completion is read.
    auto evaluation_status_is_normal = classic_script->run();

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
    host.did_run_service_worker(evaluation_status_is_normal ? Web::ServiceWorker::RunServiceWorkerResult::NormalCompletion : Web::ServiceWorker::RunServiceWorkerResult::AbruptCompletion, move(event_types_to_handle));
}

void ServiceWorkerHost::service_worker_state_changed(Web::ServiceWorker::ServiceWorkerDescriptor const& worker)
{
    if (m_global_scope)
        m_global_scope->service_worker_state_changed(worker);
}

void ServiceWorkerHost::registration_state_changed(Web::ServiceWorker::ServiceWorkerRegistrationId registration_id, Web::ServiceWorker::ServiceWorkerRegistrationSlot target, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> const& source)
{
    if (m_global_scope && registration_id == m_request.registration.id)
        m_global_scope->registration_state_changed(target, source);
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

void ServiceWorkerHost::pending_events_changed(bool has_pending_events)
{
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

    if (event == Web::ServiceWorker::ServiceWorkerLifecycleEvent::Install && !failed)
        m_global_scope->prune_script_resource_map();
    as<PageHost>(m_page->client()).did_finish_service_worker_lifecycle_event(event, !failed);
}

void ServiceWorkerHost::skip_waiting_finished(Web::ServiceWorker::ServiceWorkerRequestId request_id)
{
    if (m_global_scope)
        m_global_scope->skip_waiting_finished(request_id);
}

}
