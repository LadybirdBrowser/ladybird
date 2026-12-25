/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/RefPtr.h>
#include <LibFetch/HTML/Scripting/RemoteEnvironmentSettings.h>
#include <LibGC/Heap.h>
#include <LibIPC/File.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Fetch/Fetching/ClientContextSnapshots.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/ResponseView.h>
#include <LibWeb/FileAPI/BlobURLStore.h>
#include <LibWeb/HTML/DedicatedWorkerGlobalScope.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/MessageEvent.h>
#include <LibWeb/HTML/MessagePort.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Fetching.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Scripting/WorkerEnvironmentSettingsObject.h>
#include <LibWeb/HTML/SharedWorkerGlobalScope.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/HTML/WorkerDebugConsoleClient.h>
#include <LibWeb/HTML/WorkerGlobalScope.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Loader/ResourceLoader.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <WebContent/Worker/PageHost.h>
#include <WebContent/Worker/WorkerHost.h>

namespace WebWorker {

WorkerHost::WorkerHost(URL::URL url, Web::HTML::WorkerType type, String name)
    : m_url(move(url))
    , m_type(type)
    , m_name(Utf16String::from_utf8(name))
{
}

WorkerHost::~WorkerHost() = default;

void WorkerHost::terminate()
{
    m_worker_global_scope->terminate_a_worker();
}

// https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
void WorkerHost::run_closing_steps()
{
    // 16. Clear the worker global scope's map of active timers.
    Web::HTML::clear_map_of_active_timers(Web::HTML::relevant_settings_object(*m_worker_global_scope));

    // NB: The connection of an EventSource goes with the worker.
    Web::HTML::forcibly_close_all_event_sources(Web::HTML::relevant_settings_object(*m_worker_global_scope));

    // 17. Disentangle all the ports in the list of the worker's ports.
    Web::HTML::MessagePort::disentangle_ports_of_environment(Web::HTML::relevant_settings_object(*m_worker_global_scope));

    // 18. Empty worker global scope's owner set.
    m_worker_global_scope->clear_owner_set();

    // AD-HOC: As a document does when it is destroyed, the worker leaves the owner sets of the workers it owns.
    m_inside_settings->release_owned_worker_agents();

    // AD-HOC: The File API only has these steps for a Document, but the blob URLs of a worker go away with it as well.
    Web::FileAPI::remove_entries_of_environment(*m_inside_settings, *m_worker_global_scope->page());

    // NB: The roots have to go before the heap does, and on_complete keeps this object alive until then.
    m_worker_global_scope = nullptr;
    m_inside_settings = nullptr;
    m_pending_shared_worker_connections.clear();
    m_on_script_ready = nullptr;
}

void WorkerHost::notify_script_ran()
{
    m_script_has_run = true;
    if (auto callback = move(m_on_script_ready))
        callback->function()();
}

// https://html.spec.whatwg.org/multipage/workers.html#relevant-owner-to-add
static Web::HTML::WorkerGlobalScope::Owner relevant_owner_to_add(Web::HTML::SerializedEnvironmentSettingsObject const& outside_settings)
{
    // Given an environment settings object o when creating or obtaining a worker, the relevant owner to add depends on the type of global object specified by o.
    return outside_settings.global.visit(
        // If o's global object is a WorkerGlobalScope object (i.e., if we are creating a nested dedicated worker), then the relevant owner is that global object.
        [](Web::HTML::SerializedWorkerGlobalScope const& worker) -> Web::HTML::WorkerGlobalScope::Owner { return worker; },
        // Otherwise, o's global object is a Window object, and the relevant owner is that Window's associated Document.
        [](Web::HTML::SerializedWindow const& window) -> Web::HTML::WorkerGlobalScope::Owner { return window.associated_document; });
}

static GC::Ref<Web::Fetch::Infrastructure::ResponseView> response_from_worker_script_response(Web::HTML::WorkerScriptResponse const& script_response)
{
    auto response = Web::Fetch::Infrastructure::Response::create();
    response->set_url_list({ script_response.url });
    response->set_status(script_response.status);
    response->set_header_list(HTTP::HeaderList::create(script_response.header_list));
    return Web::Fetch::Infrastructure::ResponseView::create(response, nullptr);
}

// https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
static void process_main_script_response(GC::Ref<Web::HTML::WorkerGlobalScope> worker_global_scope, GC::Ref<Web::HTML::WorkerEnvironmentSettingsObject> inside_settings, Web::HTML::RemoteEnvironmentSettings const& outside_settings, bool is_shared, bool has_process_to_itself, Web::HTML::ProcessCustomFetchResponse process_custom_fetch_response, GC::Ref<Web::Fetch::Infrastructure::ResponseView> response, Web::Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes)
{
    // 3. Initialize worker global scope's policy container given worker global scope, response, and inside
    //    settings.
    worker_global_scope->initialize_policy_container(response, inside_settings);

    // 4. If the Run CSP initialization for a global object algorithm returns "Blocked" when executed upon
    //    worker global scope, set response to a network error. [CSP]
    // AD-HOC: The only directive with an initialization algorithm is sandbox, whose algorithm blocks a worker when the
    //         directive sets the sandboxed scripts or the sandboxed origin browsing context flag. No browser blocks a
    //         worker that way, and WPT expects a worker under such a policy to run with its own origin, so this blocks
    //         nothing. See https://github.com/w3c/webappsec-csp/issues/279.

    // 5. If worker global scope's embedder policy's value is compatible with cross-origin isolation and is
    //    shared is true, then set agent's agent cluster's cross-origin isolation mode to "logical" or
    //    "concrete". The one chosen is implementation-defined.
    // AD-HOC: Nothing sets worker global scope's embedder policy. This reads its policy container's embedder
    //         policy instead. See https://github.com/whatwg/html/issues/11316.
    // NB: This chooses "concrete", as the Hub does for a browsing context group, for a worker that has a
    //     process to itself. The response comes too late to move a worker, and a process with anything else in it
    //     cannot give this worker what "concrete" stands for.
    if (Web::HTML::is_compatible_with_cross_origin_isolation(worker_global_scope->policy_container()->embedder_policy.value) && is_shared)
        inside_settings->set_agent_cluster_cross_origin_isolation_mode(has_process_to_itself ? Web::HTML::CrossOriginIsolationMode::Concrete : Web::HTML::CrossOriginIsolationMode::Logical);

    // 6. If the result of checking a global object's embedder policy with worker global scope, outside settings,
    //    and response is false, then set response to a network error.
    if (!worker_global_scope->check_embedder_policy(outside_settings.settings.policy_container.embedder_policy))
        response = Web::Fetch::Infrastructure::ResponseView::network_error("Blocked by Cross-Origin-Embedder-Policy"_string);

    // 7. Set worker global scope's cross-origin isolated capability to true if agent's agent cluster's
    //    cross-origin isolation mode is "concrete".
    worker_global_scope->set_cross_origin_isolated_capability(inside_settings->agent_cluster_cross_origin_isolation_mode() == Web::HTML::CrossOriginIsolationMode::Concrete);

    if (!is_shared) {
        // 8. If is shared is false and owner's cross-origin isolated capability is false, then set worker
        //    global scope's cross-origin isolated capability to false.
        // NB: owner's relevant settings object is outside settings.
        if (outside_settings.settings.cross_origin_isolated_capability == Web::HTML::CanUseCrossOriginIsolatedAPIs::No)
            worker_global_scope->set_cross_origin_isolated_capability(false);

        // 9. If is shared is false and response's URL's scheme is "data", then set worker global scope's
        //    cross-origin isolated capability to false.
        if (auto const& response_url = response->url(); response_url.has_value() && response_url->scheme() == "data"sv)
            worker_global_scope->set_cross_origin_isolated_capability(false);
    }

    // 10. Run processCustomFetchResponse with response and bodyBytes.
    process_custom_fetch_response->function()(response, body_bytes);
}

// https://html.spec.whatwg.org/multipage/workers.html#run-a-worker
// NB: A shared worker runs "run a worker from a main script response" of https://github.com/whatwg/html/pull/12837
void WorkerHost::run(GC::Ref<Web::Page> page, Web::HTML::TransferDataEncoder message_port_data, Web::HTML::SerializedEnvironmentSettingsObject const& outside_settings_snapshot, Web::HTML::RequestCredentials credentials, bool is_shared, URL::Origin origin, Web::HTML::EnvironmentId environment_id, bool has_process_to_itself, Web::HighResolutionTime::DOMHighResTimeStamp unsafe_worker_creation_time, Optional<Web::ServiceWorker::ServiceWorkerDescriptor> active_service_worker, Optional<Web::HTML::WorkerScriptResponse> script_response)
{
    m_is_shared = is_shared;

    // 1. Let is shared be true if worker is a SharedWorker object, and false otherwise.
    // 2. Let owner be the relevant owner to add given outside settings.
    auto owner = relevant_owner_to_add(outside_settings_snapshot);

    // 3. Let unsafeWorkerCreationTime be the unsafe shared current time.
    // NB: The Hub takes it.

    // 5. Let realm execution context be the result of creating a new realm given agent and the following customizations:
    // NB: A dedicated worker's agent is in its owner's agent cluster. A shared worker's is in a new one, whose
    //     cross-origin isolation mode is "none" until the worker's response sets it.
    auto agent_cluster_cross_origin_isolation_mode = is_shared ? Web::HTML::CrossOriginIsolationMode::None : outside_settings_snapshot.agent_cluster_cross_origin_isolation_mode;
    // For the global object, if is shared is true, create a new SharedWorkerGlobalScope object.
    // Otherwise, create a new DedicatedWorkerGlobalScope object.
    GC::Ref<Web::HTML::WorkerGlobalScope> global = is_shared
        ? GC::Ref<Web::HTML::WorkerGlobalScope> { GC::Heap::the().allocate<Web::HTML::SharedWorkerGlobalScope>(page) }
        : GC::Ref<Web::HTML::WorkerGlobalScope> { GC::Heap::the().allocate<Web::HTML::DedicatedWorkerGlobalScope>(page) };
    auto realm_execution_context = Web::Bindings::create_a_new_javascript_realm(agent_cluster_cross_origin_isolation_mode, global);

    // 6. Let worker global scope be the global object of realm execution context's Realm component.
    // NOTE: This is the DedicatedWorkerGlobalScope or SharedWorkerGlobalScope object wrapped in the previous step.
    auto worker_global_scope = GC::Ref { as<Web::HTML::WorkerGlobalScope>(Web::Bindings::global_of_realm_execution_context(realm_execution_context)) };
    m_worker_global_scope = worker_global_scope;

    // AD-HOC: The spec assumes when setting up the worker environment settings object that the URL is already set on
    //         the worker global scope. This is not the case. This URL is only known after performing the fetch, and in
    //         particular after redirects. See spec issue: https://github.com/whatwg/html/issues/11340. The main part
    //         which will need some rework to fix in a nice way is setting up a temporary environment for use in
    //         performing the initial fetch.
    //
    //         As a workaround for now, set the URL of a dedicated worker here before setting up the environment
    //         settings object.
    worker_global_scope->set_url(script_response.has_value() ? script_response->url : m_url);

    // 9. Append owner to worker global scope's owner set.
    // AD-HOC: We need to do this slightly out of order compared to the spec. We initialize
    //         web interfaces as part of step 7, which checks SecureContext for interface
    //         exposure which itself requires owner set to be populated.
    worker_global_scope->append_to_owner_set(owner);

    // 7. Set up a worker environment settings object with realm execution context, outside settings, and
    //    unsafeWorkerCreationTime, and let inside settings be the result.
    auto inside_settings = Web::HTML::WorkerEnvironmentSettingsObject::setup(page, move(realm_execution_context), outside_settings_snapshot, unsafe_worker_creation_time, origin, environment_id);
    m_inside_settings = inside_settings;

    // NB: The Hub determines the worker's active service worker.
    inside_settings->active_service_worker = move(active_service_worker);

    // AD-HOC: Create a console object for the worker.
    Web::HTML::install_worker_debug_console_client(*inside_settings);

    // 8. Set worker global scope's name to options["name"].
    worker_global_scope->set_name(m_name);

    auto outside_settings = Web::HTML::RemoteEnvironmentSettings::create(outside_settings_snapshot);

    // 10. If is shared is true, then:
    if (is_shared) {
        // 1. Set worker global scope's constructor storage key to the result of running obtain a storage key for
        //    non-storage purposes given outside settings.
        // 2. Set worker global scope's constructor URL to url.
        // NB: The Hub holds them, as it finds the global that a SharedWorker constructor obtains.

        // 3. Set worker global scope's type to options["type"].
        worker_global_scope->set_type(m_type);

        // 4. Set worker global scope's credentials to options["credentials"].
        // NB: The Hub holds them as well.

        // FIXME: 5. Set worker global scope's extended lifetime to options["extendedLifetime"].
    }
    // AD-HOC: The spec only sets a shared worker's type, which leaves a dedicated module worker "classic" and lets it
    //         call importScripts().
    else {
        worker_global_scope->set_type(m_type);
    }

    // 11. Let destination be "sharedworker" if is shared is true, and "worker" otherwise.
    auto destination = is_shared ? Web::Fetch::Infrastructure::Request::Destination::SharedWorker
                                 : Web::Fetch::Infrastructure::Request::Destination::Worker;

    // In both cases, let performFetch be the following perform the fetch hook given request, isTopLevel, and processCustomFetchResponse:
    Web::HTML::PerformTheFetchHook perform_fetch = GC::create_function(inside_settings->heap(), GC::captures(inside_settings, outside_settings, worker_global_scope, is_shared, has_process_to_itself, move(script_response)), [](auto& inside_settings, auto& outside_settings, auto& worker_global_scope, auto& is_shared, auto& has_process_to_itself, auto& script_response, NonnullRefPtr<Web::Fetch::Infrastructure::Request> request, Web::HTML::TopLevelModule is_top_level, Web::HTML::ProcessCustomFetchResponse process_custom_fetch_response) {
        // 1. If isTopLevel is false, fetch request with processResponseConsumeBody set to processCustomFetchResponse,
        //    and abort these steps.
        if (is_top_level == Web::HTML::TopLevelModule::No) {
            Web::Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
            fetch_algorithms_input.process_response_consume_body = process_custom_fetch_response;
            Web::Fetch::Fetching::fetch(*inside_settings, request, Web::Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
            return;
        }

        // NB: As fetch does, this processes the response in a task.
        if (script_response.has_value()) {
            Web::HTML::queue_global_task(Web::HTML::Task::Source::Networking, *inside_settings, GC::create_function(GC::Heap::the(), GC::captures(worker_global_scope, process_custom_fetch_response, inside_settings, outside_settings, is_shared, has_process_to_itself, script_response.release_value()), [](auto& worker_global_scope, auto& process_custom_fetch_response, auto& inside_settings, auto& outside_settings, auto& is_shared, auto& has_process_to_itself, auto& script_response) {
                auto response = response_from_worker_script_response(script_response);
                process_main_script_response(worker_global_scope, inside_settings, outside_settings, is_shared, has_process_to_itself, process_custom_fetch_response, response, Core::ImmutableBytes::adopt(move(script_response.body)));
            }));
            return;
        }

        // 2. Set request's reserved client to inside settings.
        request->set_reserved_client_snapshot(Web::Fetch::Fetching::snapshot_reserved_client_context(*inside_settings));

        // 3. Fetch request with processResponseConsumeBody set to the following steps given response response and
        //    null, failure, or a byte sequence bodyBytes:
        Web::Fetch::Infrastructure::FetchAlgorithms::Input fetch_algorithms_input { Web::Fetch::Engine::BodyIntent::ConsumeForCallback };
        fetch_algorithms_input.process_response_consume_body = GC::create_function(GC::Heap::the(), GC::captures(worker_global_scope, process_custom_fetch_response, inside_settings, outside_settings, is_shared, has_process_to_itself), [](auto& worker_global_scope, auto& process_custom_fetch_response, auto& inside_settings, auto& outside_settings, auto& is_shared, auto& has_process_to_itself, GC::Ref<Web::Fetch::Infrastructure::ResponseView> response, Web::Fetch::Infrastructure::FetchAlgorithms::BodyBytes body_bytes) {
            // 1. Set worker global scope's url to response's URL.
            worker_global_scope->set_url(response->url().value_or({}));

            // 2. Set inside settings's creation URL to response's URL.
            inside_settings->set_creation_url(worker_global_scope->url());

            process_main_script_response(worker_global_scope, inside_settings, outside_settings, is_shared, has_process_to_itself, process_custom_fetch_response, response, body_bytes);
        });

        Web::Fetch::Fetching::fetch(*inside_settings, request, Web::Fetch::Infrastructure::FetchAlgorithms::create(move(fetch_algorithms_input)));
    });

    // In both cases, let onComplete given script be the following steps:
    RefPtr<WorkerHost> protected_this { *this };
    auto on_complete = GC::create_function(GC::Heap::the(), GC::captures(protected_this, page, inside_settings, worker_global_scope, move(message_port_data), outside_settings_snapshot, m_url, is_shared), [](auto& protected_this, auto& page, auto& inside_settings, auto& worker_global_scope, auto& message_port_data, auto& outside_settings_snapshot, auto& url, auto& is_shared, GC::Ptr<Web::HTML::Script> script) {
        // NB: A worker that was told to close while it fetched its script never runs it.
        if (worker_global_scope->is_closing())
            return;

        // 1. If script is null or if script's error to rethrow is non-null, then:
        if (!script || script->has_error_to_rethrow()) {
            // 1. Queue a global task on the DOM manipulation task source given worker's relevant global object to fire an event named error at worker.
            as<WebWorker::PageHost>(page->client()).did_fail_loading_worker_script();

            // 2. Run the environment discarding steps for inside settings.
            inside_settings->discard_environment();

            // 3. Abort these steps.
            auto reason = script ? script->error_to_rethrow_description().to_utf8() : "script was null"_string;
            dbgln("DedicatedWorkerHost: Unable to fetch script {} because {}", url, reason);
            return;
        }

        // FIXME: 2. Associate worker with worker global scope.
        // What does this even mean?

        GC::Ptr<Web::HTML::MessagePort> inside_port;

        // 3. Let inside port be a new MessagePort object in inside settings's realm.
        // 4. If is shared is false, then:
        // 5. Entangle outside port and inside port.
        // AD-HOC: For shared workers we defer the inside port creation (step 3) and entanglement
        //         (step 5) to connect_shared_worker_impl. Each connecting page gets its own pair
        //         since the connect event fires once per owner, not once at worker startup.
        if (!is_shared) {
            inside_port = Web::HTML::MessagePort::create_from_transfer(*inside_settings, move(message_port_data));

            // 1. Set inside port's message event target to worker global scope.
            inside_port->set_message_event_target(*worker_global_scope);

            // 2. Set worker global scope's inside port to inside port.
            worker_global_scope->set_internal_port(*inside_port);
        }

        // 6. Create a new WorkerLocation object and associate it with worker global scope.
        // NB: The location getter creates it on first use, which cannot be observed from script.

        // FIXME: 7. Closing orphan workers: Start monitoring the worker such that no sooner than it
        //     stops being a protected worker, and no later than it stops being a permissible worker,
        //     worker global scope's closing flag is set to true.

        // FIXME: 8. Suspending workers: Start monitoring the worker, such that whenever worker global scope's
        //     closing flag is false and the worker is a suspendable worker, the user agent suspends
        //     execution of script in that worker until such time as either the closing flag switches to
        //     true or the worker stops being a suspendable worker

        // 9. Set inside settings's execution ready flag.
        // NB: The Hub needs the creation URL before the script runs, as it gives it to the workers that the script starts.
        inside_settings->set_execution_ready(true);
        as<WebWorker::PageHost>(page->client()).did_set_execution_ready_flag(inside_settings->creation_url());

        // 10. If script is a classic script, then run the classic script script.
        //     Otherwise, it is a module script; run the module script script.
        if (auto* classic_script = as_if<Web::HTML::ClassicScript>(*script))
            (void)classic_script->run();
        else
            as<Web::HTML::ModuleScript>(*script).run();
        protected_this->notify_script_ran();

        as<WebWorker::PageHost>(page->client()).did_finish_loading_worker_script();

        // FIXME: 11. Enable outside port's port message queue.

        // 12. If is shared is false, enable the port message queue of the worker's implicit port.
        if (!is_shared) {
            inside_port->enable();
        }

        // 13. If is shared is true, then queue a global task on the DOM manipulation task source given worker
        //     global scope to fire an event named connect at worker global scope, using MessageEvent,
        //     with the data attribute initialized to the empty string, the ports attribute initialized
        //     to a new frozen array containing inside port, and the source attribute initialized to inside port.
        if (is_shared) {
            protected_this->m_accepting_shared_worker_connections = true;
            protected_this->connect_shared_worker_impl(move(message_port_data), outside_settings_snapshot, ShouldAppendOwner::No);
            protected_this->flush_pending_shared_worker_connections();
        }

        // 14. Enable the client message queue of the ServiceWorkerContainer object whose associated service worker
        //     client is worker global scope's relevant settings object.
        Web::ServiceWorker::enable_client_message_queue(*inside_settings);

        // 15. Event loop: Run the responsible event loop specified by inside settings until it is destroyed.
        // NB: The event loop runs on from here, and the steps after it are in run_closing_steps().
        inside_settings->responsible_event_loop().schedule();
    });

    // 12. Obtain script by switching on the value of options's type member:
    if (m_type == Web::HTML::WorkerType::Classic) {
        // -> "classic":
        //    Fetch a classic worker script given url, outside settings, destination, inside settings, and with
        //    onComplete and performFetch as defined below.
        Web::HTML::fetch_classic_worker_script(m_url, outside_settings, destination, inside_settings, perform_fetch, on_complete);
    } else {
        // -> "module":
        //    Fetch a module worker script graph given url, outside settings, destination, the value of the credentials
        //    member of options, inside settings, and with onComplete and performFetch as defined below.
        VERIFY(m_type == Web::HTML::WorkerType::Module);
        Web::HTML::fetch_module_worker_script_graph(m_url, outside_settings, destination, inside_settings, perform_fetch, on_complete, static_cast<Web::Fetch::Infrastructure::Request::CredentialsMode>(credentials));
    }
}

void WorkerHost::connect_shared_worker(Web::HTML::TransferDataEncoder message_port_data, Web::HTML::SerializedEnvironmentSettingsObject outside_settings)
{
    if (!m_is_shared || !m_accepting_shared_worker_connections) {
        m_pending_shared_worker_connections.append(PendingSharedWorkerConnection {
            .message_port_data = move(message_port_data),
            .outside_settings = move(outside_settings),
        });
        return;
    }

    connect_shared_worker_impl(move(message_port_data), outside_settings, ShouldAppendOwner::Yes);
}

// https://html.spec.whatwg.org/multipage/workers.html#dom-sharedworker
void WorkerHost::connect_shared_worker_impl(Web::HTML::TransferDataEncoder message_port_data, Web::HTML::SerializedEnvironmentSettingsObject const& outside_settings, ShouldAppendOwner should_append_owner)
{
    VERIFY(m_worker_global_scope);
    VERIFY(m_inside_settings);

    // 11.5.5. Let insidePort be a new MessagePort in insideSettings's realm.
    // 11.5.6. Entangle outsidePort and insidePort.
    auto inside_port = Web::HTML::MessagePort::create_from_transfer(*m_inside_settings, move(message_port_data));

    // 11.5.7. Queue a global task on the DOM manipulation task source given workerGlobalScope to
    //         fire an event named connect at workerGlobalScope, using MessageEvent, with the data
    //         attribute initialized to the empty string, the ports attribute initialized to a new
    //         frozen array containing only insidePort, and the source attribute initialized to
    //         insidePort.
    Web::HTML::queue_global_task(Web::HTML::Task::Source::DOMManipulation, Web::HTML::relevant_settings_object(*m_worker_global_scope), GC::create_function(GC::Heap::the(), GC::captures(GC::Root { *m_worker_global_scope }, inside_port), [](auto& worker_global_scope, auto& inside_port) {
        auto& settings_object = Web::HTML::relevant_settings_object(*worker_global_scope);
        Web::HTML::TemporaryExecutionContext const context(settings_object);

        Web::HTML::MessageEventInit event_init {};
        event_init.ports.append(inside_port);
        event_init.source = inside_port;

        auto message_event = Web::HTML::create_message_event(Web::HighResolutionTime::current_high_resolution_time(settings_object), Web::HTML::EventNames::connect, event_init);
        worker_global_scope->dispatch_event(message_event);
    }));

    // 11.5.8. Append the relevant owner to add given outsideSettings to workerGlobalScope's owner set.
    if (should_append_owner == ShouldAppendOwner::Yes) {
        auto owner = relevant_owner_to_add(outside_settings);
        m_worker_global_scope->append_to_owner_set(owner);
    }
}

void WorkerHost::flush_pending_shared_worker_connections()
{
    auto pending_connections = move(m_pending_shared_worker_connections);
    for (auto& connection : pending_connections)
        connect_shared_worker_impl(move(connection.message_port_data), connection.outside_settings, ShouldAppendOwner::Yes);
}

}
