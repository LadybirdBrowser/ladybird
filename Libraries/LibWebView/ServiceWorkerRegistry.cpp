/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/QuickSort.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Process.h>
#include <LibCore/Timer.h>
#include <LibHTTP/Header.h>
#include <LibIPC/TransportHandle.h>
#include <LibURL/Site.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/MIME.h>
#include <LibWebCommon/Fetch/Infrastructure/HTTP/Statuses.h>
#include <LibWebCommon/SecureContexts/AbstractOperations.h>
#include <LibWebView/Application.h>
#include <LibWebView/CanonicalDocument.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/CanonicalNavigable.h>
#include <LibWebView/CanonicalWindow.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerRegistry.h>
#include <LibWebView/ServiceWorkerStore.h>
#include <LibWebView/WebContentClient.h>
#include <LibWebView/WebContentPage.h>
#include <LibWebView/WebWorkerClient.h>
#include <LibWebView/WorkerAgentManager.h>

namespace WebView {

using namespace Web::ServiceWorker;

static constexpr auto new_service_worker_start_deadline = AK::Duration::from_seconds(5 * 60);
static constexpr auto lifecycle_event_deadline_grace_period = AK::Duration::from_seconds(10);

static constexpr auto installed_service_worker_start_deadline = AK::Duration::from_seconds(60);

static bool is_test_mode()
{
    return Application::web_content_options().is_test_mode == IsTestMode::Yes;
}

static AK::Duration lifecycle_event_deadline()
{
    if (is_test_mode())
        return AK::Duration::from_seconds(3);
    return AK::Duration::from_seconds(5 * 60);
}

static AK::Duration termination_delay()
{
    if (is_test_mode())
        return AK::Duration::from_milliseconds(100);
    return AK::Duration::from_seconds(10);
}

static AK::Duration heartbeat_interval()
{
    if (is_test_mode())
        return AK::Duration::from_seconds(1);
    return AK::Duration::from_seconds(60);
}

static Vector<ServiceWorkerRegistry*>& live_registries()
{
    static auto& registries = *new Vector<ServiceWorkerRegistry*>;
    return registries;
}

// https://w3c.github.io/ServiceWorker/#should-skip-event-algorithm
static bool should_skip_event(StringView event_name, Vector<String> const& set_of_event_types_to_handle)
{
    // 1. If serviceWorker's set of event types to handle does not contain eventName, then the user agent may return
    //    true.
    if (!set_of_event_types_to_handle.contains_slow(event_name))
        return true;

    // 2. Return false.
    return false;
}

ServiceWorkerClientConnection::ServiceWorkerClientConnection(WebContentClient& client)
    : m_connection(WeakPtr<WebContentClient> { client })
{
}

ServiceWorkerClientConnection::ServiceWorkerClientConnection(WebWorkerClient& client)
    : m_connection(WeakPtr<WebWorkerClient> { client })
{
}

void const* ServiceWorkerClientConnection::identity() const
{
    return m_connection.visit([](auto const& connection) -> void const* { return connection.ptr(); });
}

void ServiceWorkerClientConnection::service_worker_job_settled(ServiceWorkerRequestId request_id, ServiceWorkerJobResult const& result) const
{
    m_connection.visit([&](auto const& connection) {
        if (connection && connection->is_open())
            connection->async_service_worker_job_settled(request_id, result);
    });
}

void ServiceWorkerClientConnection::service_worker_registration_lookup_finished(ServiceWorkerRequestId request_id, Vector<ServiceWorkerRegistrationSnapshot> const& registrations) const
{
    m_connection.visit([&](auto const& connection) {
        if (connection && connection->is_open())
            connection->async_service_worker_registration_lookup_finished(request_id, registrations);
    });
}

void ServiceWorkerClientConnection::report_violation_of_environment(Web::HTML::EnvironmentId const& environment_id, u64 policy_index, Web::ContentSecurityPolicy::RemoteViolationDirective directive, URL::URL const& resource) const
{
    m_connection.visit(
        [&](WeakPtr<WebContentClient> const& connection) {
            if (!connection || !connection->is_open())
                return;
            connection->for_each_page([&](WebContentPage& page) {
                if (!page.hosted_environment(environment_id).has_value())
                    return IterationDecision::Continue;
                page.async_report_violation_of_environment(environment_id, policy_index, directive, resource);
                return IterationDecision::Break;
            });
        },
        [&](WeakPtr<WebWorkerClient> const& connection) {
            if (connection && connection->is_open() && connection->hosted_environment(environment_id).has_value())
                connection->async_report_violation_of_environment(environment_id, policy_index, directive, resource);
        });
}

unsigned ServiceWorkerRegistry::RegistrationKeyTraits::hash(RegistrationKey const& key)
{
    auto hash = pair_int_hash(Traits<Web::StorageAPI::StorageKey>::hash(key.partition.storage_key), key.serialized_scope_url.hash());
    if (key.partition.top_level_site.has_value())
        hash = pair_int_hash(hash, key.partition.top_level_site->hash());
    return pair_int_hash(hash, static_cast<unsigned>(key.partition.has_cross_site_ancestor));
}

ServiceWorkerRegistry::ServiceWorkerRegistry(BrowsingSession& session)
    : m_session(session)
{
    live_registries().append(this);
}

ServiceWorkerRegistry::~ServiceWorkerRegistry()
{
    store_changed_registrations();
    live_registries().remove_first_matching([this](auto* registry) { return registry == this; });

    for (auto& ongoing_update : m_ongoing_updates)
        ongoing_update.script_fetch->cancel();
    for (auto& [id, worker] : m_service_workers) {
        if (worker->agent_id.has_value())
            WorkerAgentManager::the().close_service_worker_agent(*worker->agent_id);
    }
}

void ServiceWorkerRegistry::environment_was_discarded(Web::HTML::EnvironmentId const& environment_id)
{
    for (auto* registry : live_registries()) {
        registry->client_did_dispatch_dom_content_loaded(environment_id);
        registry->m_ready_requests.remove_all_matching([&](ReadyRequest const& ready_request) {
            return ready_request.environment_id == environment_id;
        });
        registry->m_cache_storage.client_was_discarded(environment_id);

        Vector<u64> clients_requests_to_check;
        registry->m_clients_queries.remove_all_matching([&](auto& query) {
            query.clients.remove_all_matching([&](auto const& client) { return client == environment_id; });
            if (!query.clients.is_empty())
                return false;
            clients_requests_to_check.append(query.request_id);
            return true;
        });
        for (auto clients_request_id : clients_requests_to_check)
            registry->finish_clients_request_if_described(clients_request_id);

        registry->handle_service_worker_client_unload(environment_id);
        registry->finish_clients_gets_waiting_for(environment_id);

        // The environment's records are only now going away, so the clients that remain are counted after.
        Core::deferred_invoke([weak_registry = registry->make_weak_ptr()] {
            if (auto* registry = weak_registry.ptr())
                registry->stop_workers_of_partitions_without_clients();
        });
    }
}

// https://w3c.github.io/ServiceWorker/#on-client-unload-algorithm
void ServiceWorkerRegistry::handle_service_worker_client_unload(Web::HTML::EnvironmentId const& client)
{
    // 1. Run the following steps atomically.
    // 2. Let registration be the service worker registration used by client.
    auto index = m_controlled_clients.find_first_index_if([&](ControlledClient const& controlled_client) { return controlled_client.id == client; });

    // 3. If registration is null, abort these steps.
    if (!index.has_value())
        return;
    auto unloaded_client = m_controlled_clients.take(*index);
    auto worker = m_service_workers.get(unloaded_client.active_service_worker);
    auto* registration = worker.has_value() ? registration_by_id((*worker)->registration_id) : nullptr;
    forget_service_worker_if_unused(unloaded_client.active_service_worker);
    if (!registration)
        return;

    // 4. If any other service worker client is using registration, abort these steps.
    if (any_service_worker_client_is_using(*registration))
        return;

    // 5. If registration is unregistered, invoke Try Clear Registration with registration.
    if (is_unregistered(*registration)) {
        auto registration_id = registration->id;
        try_clear_registration(*registration);

        // NB: Nothing refers to a registration that Try Clear Registration cleared.
        registration = registration_by_id(registration_id);
        if (!registration)
            return;
    }

    // 6. Invoke Try Activate with registration.
    try_activate(*registration);
}

// https://w3c.github.io/ServiceWorker/#dfn-use
bool ServiceWorkerRegistry::is_using(ControlledClient const& client, Registration const& registration) const
{
    // When a service worker client is controlled by a service worker, it is said that the service worker client is
    // using the service worker's containing service worker registration.
    auto worker = m_service_workers.get(client.active_service_worker);
    return worker.has_value() && (*worker)->registration_id == registration.id;
}

bool ServiceWorkerRegistry::any_service_worker_client_is_using(Registration const& registration) const
{
    return any_of(m_controlled_clients, [&](ControlledClient const& client) { return is_using(client, registration); });
}

void ServiceWorkerRegistry::for_each_hosted_client(Function<IterationDecision(HostedClient const&)> const& callback) const
{
    auto decision = IterationDecision::Continue;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (&client.session() != &m_session)
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            page.for_each_hosted_environment([&](CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor) {
                decision = callback(HostedClient {
                    .connection = ServiceWorkerClientConnection { client },
                    .settings = settings,
                    .has_cross_site_ancestor = has_cross_site_ancestor,
                    .is_window = true,
                    .agent_type = {},
                    .outside_settings_id = {},
                });
                return decision;
            });
            return decision;
        });
        return decision;
    });
    if (decision == IterationDecision::Break)
        return;

    WorkerAgentManager::the().for_each_agent_environment([&](WebWorkerClient& client, CanonicalWorkerEnvironmentSettingsObject const& settings, BrowsingSession const* session, Web::HTML::AgentType agent_type) {
        if (decision == IterationDecision::Break || agent_type == Web::HTML::AgentType::ServiceWorker || session != &m_session)
            return;
        decision = callback(HostedClient {
            .connection = ServiceWorkerClientConnection { client },
            .settings = settings,
            .has_cross_site_ancestor = settings.has_cross_site_ancestor(),
            .is_window = false,
            .agent_type = agent_type,
            .outside_settings_id = settings.outside_settings_id(),
        });
    });
}

Optional<ServiceWorkerClientConnection> ServiceWorkerRegistry::connection_of_client(Web::HTML::EnvironmentId const& client_id) const
{
    Optional<ServiceWorkerClientConnection> connection;
    for_each_hosted_client([&](HostedClient const& client) {
        if (client.settings.id() != client_id)
            return IterationDecision::Continue;
        connection = client.connection;
        return IterationDecision::Break;
    });
    return connection;
}

// https://w3c.github.io/ServiceWorker/#notify-controller-change-algorithm
void ServiceWorkerRegistry::notify_controller_change(Web::HTML::EnvironmentId const& client, ServiceWorkerDescriptor const& controller)
{
    // 1. Assert: client is not null.
    // 2. If client is an environment settings object, queue a task to fire an event named controllerchange at the
    //    ServiceWorkerContainer object that client is associated with.
    // NB: Only an environment settings object has a canonical record. The process that hosts it queues the task.
    auto connection = connection_of_client(client);
    if (!connection.has_value())
        return;
    connection->visit_open_connection([&](auto& process) { process.async_service_worker_controller_changed(client, controller); });
}

Optional<ServiceWorkerRegistry::Partition> ServiceWorkerRegistry::partition_of_reserved_client_of_navigation(Web::Fetch::Infrastructure::ReservedClientContext const& reserved_client)
{
    auto origin = reserved_client.environment.creation_url.origin();
    auto storage_key = Web::StorageAPI::obtain_a_storage_key(origin);
    if (!storage_key.has_value())
        return {};

    Optional<URL::Origin> top_level_origin = origin;
    bool has_cross_site_ancestor = false;
    auto const& environment = reserved_client.kind.get<Web::Fetch::Infrastructure::ReservedClientContext::Environment>();
    if (environment.target_browsing_context == Web::Fetch::Infrastructure::ReservedClientContext::TargetBrowsingContext::Nested) {
        top_level_origin = reserved_client.environment.top_level_origin;
        auto const& parent = environment.parent;
        has_cross_site_ancestor = !parent.has_value()
            || parent->active_document_has_cross_site_ancestor == Web::Fetch::Infrastructure::HasCrossSiteAncestor::Yes
            || !parent->active_document_origin.has_value()
            || !parent->active_document_origin->is_same_site(origin);
    }
    return Partition {
        .storage_key = storage_key.release_value(),
        .top_level_site = top_level_origin.has_value() ? URL::Site::serialize_for_partitioning(*top_level_origin) : Optional<Utf16String> {},
        .has_cross_site_ancestor = has_cross_site_ancestor,
    };
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
Optional<ServiceWorkerRegistry::NavigationFetchEventId> ServiceWorkerRegistry::handle_fetch_of_navigation(Web::Fetch::Infrastructure::ReservedClientContext const& reserved_client, Web::Fetch::Infrastructure::Request const& request, Function<void(Web::ServiceWorker::FetchEventResult)> on_complete)
{
    // 9.5. Let storage key be the result of running obtain a storage key given reservedClient.
    // 9.6. Set registration to the result of running Match Service Worker Registration given storage key and request's
    //      url.
    // 9.7. If registration is null or registration's active worker is null, return null.
    // 9.8. If request's destination is not "report", set reservedClient's active service worker to registration's
    //      active worker.
    // AD-HOC: This is the request's current URL, so that a registration can match the URL a redirect leads to.
    auto match = match_reserved_client(partition_of_reserved_client_of_navigation(reserved_client), reserved_client.id, request.current_url());
    if (!match.has_value()) {
        on_complete(Web::ServiceWorker::FetchEventFallback {});
        return {};
    }
    auto& active_worker = **m_service_workers.get(match->active_worker.id);

    // 11. Let activeWorker be registration's active worker.
    // 12. Let shouldSoftUpdate be true if any of the following are true, and false otherwise:
    //     - request is a non-subresource request.
    //     - request is a subresource request and registration is stale.
    // NB: A navigation request is a non-subresource request, for which the match scheduled Soft Update.
    // FIXME: 13. If activeWorker's list of router rules is not empty:
    // 14. Let responseForAutoPreload be null.
    // 15. If request is a navigation request, request's method is `GET`, registration's active worker's set of event
    //     types to handle contains fetch, and registration's active worker's all fetch listeners are empty flag is not
    //     set then:
    //     1. If registration's navigation preload enabled flag is set then:
    // NB: The steps below preload the navigation, once the fetch event that the preload is for is sent.
    // 16. Else, resolve preloadResponse with undefined.
    // NB: The worker's process creates the fetch event's preloadResponse, and resolves it with undefined unless the
    //     navigation is preloaded.

    // 17. Let fetchResult be the result of Create Fetch Event and Dispatch with request, registration,
    //     useHighResPerformanceTimers, timingInfo, workerRealm, reservedClient, preloadResponse, and
    //     responseForAutoPreload.
    // FIXME: 18. If timingInfo's worker final router source is not an empty string:
    // 19. Return fetchResult.

    // https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
    // 11. If the result of running the Should Skip Event algorithm with "fetch" and activeWorker is true, then:
    if (should_skip_event("fetch"sv, active_worker.set_of_event_types_to_handle)) {
        // 1. If shouldSoftUpdate is true, then in parallel run the Soft Update algorithm with registration.
        // 2. Return null.
        on_complete(Web::ServiceWorker::FetchEventFallback {});
        return {};
    }

    // FIXME: 12. If activeWorker's all fetch listeners are empty flag is set:
    // FIXME: 13. If useHighResPerformanceTimers is true, then set useHighResPerformanceTimers to activeWorker's global
    //            object's cross-origin isolated capability.
    // FIXME: 14. Let timingInfo's start time be the coarsened shared current time given useHighResPerformanceTimers.
    // 15. If activeWorker's state is "activating", wait for activeWorker's state to become "activated".
    // NB: The worker's process holds the fetch event until the worker is "activated".
    // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
    //     handleFetchFailed to true.
    // 21. If respondWithEntered is false, then:
    //     4. Return null.
    auto channel = run_service_worker(active_worker) ? fetch_channel_of_hub(active_worker) : nullptr;
    if (!channel) {
        on_complete(Web::ServiceWorker::FetchEventFallback {});
        return {};
    }

    // 17.4.8. If client is not null, initialize e's clientId attribute to client's id.
    // AD-HOC: A navigation request's fetch event has an empty clientId, even when the navigation has an initiating
    //         client.
    // 17.4.9. If request is a non-subresource request, request's destination is not "report", and reservedClient is not
    //         null, initialize e's resultingClientId attribute to reservedClient's id.
    // FIXME: A navigation that reuses the window of an initial about:blank document discards reservedClient, whose id
    //        then names no client.
    //        https://github.com/w3c/ServiceWorker/issues/1245
    auto descriptor = Web::ServiceWorker::describe_request(request);
    descriptor.resulting_client_id = reserved_client.id.to_string();

    // AD-HOC: A navigation from the browser's UI has no client, and its request's origin is a new opaque origin. A
    //         request that the service worker makes from it would be cross-site if it kept that origin, so its origin
    //         is left as "client".
    if (!request.client_snapshot())
        descriptor.origin = {};

    // https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
    // 15. If request is a navigation request, request's method is `GET`, registration's active worker's set of event
    //     types to handle contains fetch, and registration's active worker's all fetch listeners are empty flag is not
    //     set then:
    //     1. If registration's navigation preload enabled flag is set then:
    // NB: A request that reaches these steps is a navigation request whose registration's active worker handles
    //     fetch.
    auto const* registration = registration_by_id(active_worker.registration_id);
    auto navigation_is_preloaded = registration && registration->navigation_preload_enabled && request.method() == "GET"sv;
    descriptor.navigation_is_preloaded = navigation_is_preloaded;

    // 17.4. Queue a task task to run the following substeps:
    // NB: The worker's process queues the task, and runs the steps that follow it.
    auto navigation_fetch_event_id = ++m_next_navigation_fetch_event_id;
    m_navigation_fetch_events.set(navigation_fetch_event_id, NavigationFetchEvent { .service_worker = active_worker.id, .fetch_id = 0, .reserved_client = reserved_client.id, .on_complete = move(on_complete) });
    auto fetch_id = channel->dispatch_fetch_event(
        move(descriptor),
        [weak_this = make_weak_ptr(), navigation_fetch_event_id](Web::ServiceWorker::FetchEventResult result) {
            auto* registry = weak_this.ptr();
            if (!registry)
                return;
            if (auto fetch_event = registry->m_navigation_fetch_events.take(navigation_fetch_event_id); fetch_event.has_value())
                fetch_event->on_complete(move(result));
        },
        [weak_this = make_weak_ptr(), navigation_fetch_event_id](Web::ServiceWorker::FetchEventRequest) {
            // NB: The channel closes as the worker is terminated, so the steps run once that is done.
            Core::deferred_invoke([weak_this, navigation_fetch_event_id] {
                if (auto* registry = weak_this.ptr())
                    registry->service_worker_stopped_before_navigation_fetch_event_settled(navigation_fetch_event_id);
            });
        });
    m_navigation_fetch_events.get(navigation_fetch_event_id)->fetch_id = fetch_id;

    // https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
    // 15.1.1. Let preloadRequest be the result of cloning the request request.
    // [...]
    // 15.1.7. Run the following substeps in parallel, but abort when fetchController's state is "terminated" or
    //         "aborted":
    // NB: The worker's process settles the event's preloadResponse with the response.
    if (navigation_is_preloaded) {
        auto preload = ServiceWorkerNavigationPreload::start(
            m_session, request, registration->navigation_preload_header_value,
            [weak_channel = channel->make_weak_ptr(), fetch_id](Optional<Web::ServiceWorker::FetchEventResponse> response, Optional<IPC::TransportHandle> body) {
                if (auto channel = weak_channel.strong_ref())
                    channel->settle_navigation_preload(fetch_id, move(response), move(body));
            },
            [weak_this = make_weak_ptr(), navigation_fetch_event_id] {
                if (auto* registry = weak_this.ptr())
                    registry->m_navigation_preloads.remove(navigation_fetch_event_id);
            });
        m_navigation_preloads.set(navigation_fetch_event_id, NavigationPreload { .preload = move(preload), .service_worker = active_worker.id, .fetch_id = fetch_id });
    }
    return navigation_fetch_event_id;
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
void ServiceWorkerRegistry::service_worker_stopped_before_navigation_fetch_event_settled(NavigationFetchEventId navigation_fetch_event_id)
{
    auto fetch_event = m_navigation_fetch_events.take(navigation_fetch_event_id);
    if (!fetch_event.has_value())
        return;

    // 22.2. Return networkError.
    // AD-HOC: A navigation whose service worker stopped with the fetch event unsettled is fetched as if there were no
    //         service worker, as in other engines. Its reserved client stops using the registration.
    cancel_navigation_preload(navigation_fetch_event_id);
    handle_service_worker_client_unload(fetch_event->reserved_client);
    fetch_event->on_complete(Web::ServiceWorker::FetchEventFallback {});
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void ServiceWorkerRegistry::cancel_navigation_preload(NavigationFetchEventId navigation_fetch_event_id)
{
    // 15.1.8. If aborted, then:
    //         2. Abort preloadFetchController with deserializedError.
    if (auto preload = m_navigation_preloads.take(navigation_fetch_event_id); preload.has_value())
        preload->preload->cancel();
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
void ServiceWorkerRegistry::cancel_fetch_event_of_navigation(NavigationFetchEventId navigation_fetch_event_id)
{
    auto fetch_event = m_navigation_fetch_events.take(navigation_fetch_event_id);
    if (!fetch_event.has_value())
        return;

    // 17.4.20. If fetchController state is "terminated" or "aborted", then:
    // NB: The worker's process signals abort on abortController once it is told.
    auto worker = m_service_workers.get(fetch_event->service_worker);
    if (worker.has_value() && (*worker)->fetch_channel_of_hub)
        (*worker)->fetch_channel_of_hub->cancel_fetch(fetch_event->fetch_id, {});
}

RefPtr<Web::ServiceWorker::FetchEventChannel> ServiceWorkerRegistry::fetch_channel_of_hub(ServiceWorkerRecord& worker)
{
    if (worker.fetch_channel_of_hub && worker.fetch_channel_of_hub->is_open())
        return worker.fetch_channel_of_hub;
    if (!worker.process || !worker.process->is_open())
        return nullptr;

    auto pair = IPC::TransportHandle::create_pair();
    if (pair.is_error()) {
        dbgln("Unable to create a service worker fetch channel: {}", pair.error());
        return nullptr;
    }
    auto channel = Web::ServiceWorker::FetchEventChannel::create(pair.value().second);
    if (channel.is_error()) {
        dbgln("Unable to take up a service worker fetch channel: {}", channel.error());
        return nullptr;
    }
    worker.process->async_connect_service_worker_fetch_channel(move(pair.value().first), {}, {});
    worker.fetch_channel_of_hub = channel.release_value();

    worker.fetch_channel_of_hub->on_navigation_preload_unused = [weak_this = make_weak_ptr(), worker_id = worker.id](Web::ServiceWorker::FetchEventId fetch_id) {
        auto* registry = weak_this.ptr();
        if (!registry)
            return;
        Optional<NavigationFetchEventId> unused_preload;
        for (auto const& [navigation_fetch_event_id, preload] : registry->m_navigation_preloads) {
            if (preload.service_worker == worker_id && preload.fetch_id == fetch_id)
                unused_preload = navigation_fetch_event_id;
        }
        if (unused_preload.has_value())
            registry->cancel_navigation_preload(*unused_preload);
    };
    return worker.fetch_channel_of_hub;
}

Optional<ServiceWorkerControllerMatch> ServiceWorkerRegistry::match_reserved_client_of_worker(ServiceWorkerClientEnvironment const& client, URL::URL const& url)
{
    // A worker's reserved client is the worker's own environment settings object.
    return match_reserved_client(partition_of(client.settings, client.has_cross_site_ancestor), client.settings.id(), url);
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
Optional<ServiceWorkerControllerMatch> ServiceWorkerRegistry::match_reserved_client(Optional<Partition> const& partition, Web::HTML::EnvironmentId const& reserved_client, URL::URL const& url)
{
    // AD-HOC: Obtaining a storage key can fail, which Handle Fetch does not expect. A request is of its reserved
    //         client's origin, as a navigation discards a reserved client of another origin.
    if (!partition.has_value() || !url.origin().is_same_origin(partition->storage_key.origin)) {
        handle_service_worker_client_unload(reserved_client);
        return {};
    }

    // 9.6. Set registration to the result of running Match Service Worker Registration given storage key and request's
    //      url.
    auto* registration = match_service_worker_registration(*partition, url);

    // AD-HOC: A reserved client that used another registration stops using it here. A redirect can lead out of the
    //         scope of the registration that matched the URL before it, and the client would otherwise keep using
    //         that registration.
    auto has_active_worker = registration && registration->active_worker.has_value();
    auto used_registration = m_controlled_clients.find_if([&](ControlledClient const& client) { return client.id == reserved_client; });
    if (used_registration != m_controlled_clients.end() && (!has_active_worker || !is_using(*used_registration, *registration)))
        handle_service_worker_client_unload(reserved_client);

    // 9.7. If registration is null or registration's active worker is null, return null.
    if (!has_active_worker)
        return {};
    auto& active_worker = **m_service_workers.get(*registration->active_worker);

    // 9.8. If request's destination is not "report", set reservedClient's active service worker to registration's
    //      active worker.
    // NB: Nothing fetches with the "report" destination.
    auto existing_client = m_controlled_clients.find_if([&](ControlledClient const& client) { return client.id == reserved_client; });
    if (existing_client != m_controlled_clients.end()) {
        existing_client->active_service_worker = active_worker.id;
    } else {
        m_controlled_clients.append(ControlledClient {
            .id = reserved_client,
            .active_service_worker = active_worker.id,
        });
    }

    // 12. Let shouldSoftUpdate be true if any of the following are true, and false otherwise:
    //     - request is a non-subresource request.
    //     - request is a subresource request and registration is stale.
    // NB: A request with a reserved client is a non-subresource request.
    schedule_soft_update(*registration);

    // NOTE: From this point, the service worker client starts to use its active service worker's containing service
    //       worker registration.
    return ServiceWorkerControllerMatch {
        .active_worker = *descriptor_of(active_worker.id),
        .registration = snapshot_of(*registration),
    };
}

// https://w3c.github.io/ServiceWorker/#clients-get
void ServiceWorkerRegistry::environment_became_execution_ready(Web::HTML::EnvironmentId const& environment_id)
{
    for (auto* registry : live_registries()) {
        auto client_id = environment_id.to_string();
        Vector<WaitingClientsGet> waiting_gets;
        registry->m_clients_gets_waiting_for_execution_ready.remove_all_matching([&](WaitingClientsGet const& waiting_get) {
            if (waiting_get.client_id != client_id)
                return false;
            waiting_gets.append(waiting_get);
            return true;
        });

        // 2.1.3. If client's execution ready flag is set, queue a task on promise's relevant settings object's
        //        responsible event loop, using the DOM manipulation task source, to run the following steps:
        for (auto const& waiting_get : waiting_gets)
            registry->request_clients(waiting_get.agent_id, waiting_get.request_id, waiting_get.client_id, true, true, Web::Bindings::ClientType::All, waiting_get.is_client_navigation);
    }
}

// https://w3c.github.io/ServiceWorker/#clients-get
void ServiceWorkerRegistry::finish_clients_gets_waiting_for(Web::HTML::EnvironmentId const& environment_id)
{
    auto client_id = environment_id.to_string();
    Vector<WaitingClientsGet> waiting_gets;
    m_clients_gets_waiting_for_execution_ready.remove_all_matching([&](WaitingClientsGet const& waiting_get) {
        if (waiting_get.client_id != client_id)
            return false;
        waiting_gets.append(waiting_get);
        return true;
    });
    for (auto const& waiting_get : waiting_gets) {
        auto* worker = service_worker_of_agent(waiting_get.agent_id);
        if (!worker || !worker->process)
            continue;

        // 2.2. Queue a task on promise's relevant settings object's responsible event loop, using the DOM manipulation
        //      task source, to resolve promise with undefined.
        // NB: A WindowClient.navigate() whose new document went away before it could be described resolves with null.
        if (waiting_get.is_client_navigation)
            worker->process->async_service_worker_client_navigated(waiting_get.request_id, {}, {});
        else
            worker->process->async_service_worker_clients_matched(waiting_get.request_id, {});
    }
}

Optional<ServiceWorkerDescriptor> ServiceWorkerRegistry::active_service_worker_of_client(Web::HTML::EnvironmentId const& client_id)
{
    for (auto* registry : live_registries()) {
        for (auto const& client : registry->m_controlled_clients) {
            if (client.id == client_id)
                return registry->descriptor_of(client.active_service_worker);
        }
    }
    return {};
}

Optional<ServiceWorkerDescriptor> ServiceWorkerRegistry::client_inherits_active_service_worker(Web::HTML::EnvironmentId const& client_id, Web::HTML::EnvironmentId const& creator_id)
{
    for (auto* registry : live_registries()) {
        auto creator = registry->m_controlled_clients.find_if([&](ControlledClient const& client) { return client.id == creator_id; });
        if (creator == registry->m_controlled_clients.end())
            continue;
        auto active_service_worker = creator->active_service_worker;
        registry->m_controlled_clients.remove_all_matching([&](ControlledClient const& client) { return client.id == client_id; });
        registry->m_controlled_clients.append(ControlledClient {
            .id = client_id,
            .active_service_worker = active_service_worker,
        });
        return registry->descriptor_of(active_service_worker);
    }

    client_has_no_active_service_worker(client_id);
    return {};
}

void ServiceWorkerRegistry::client_has_no_active_service_worker(Web::HTML::EnvironmentId const& client_id)
{
    for (auto* registry : live_registries())
        registry->handle_service_worker_client_unload(client_id);
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#set-up-a-window-environment-settings-object
Optional<ServiceWorkerDescriptor> ServiceWorkerRegistry::reserved_client_became_window(Web::HTML::EnvironmentId const& reserved_client_id, Web::HTML::EnvironmentId const& window_id)
{
    Optional<ServiceWorkerDescriptor> active_service_worker;
    for (auto* registry : live_registries()) {
        // https://w3c.github.io/ServiceWorker/#control-and-use-window-client
        // NOTE: For an initial replacement navigation, the initial window client that was created when the browsing
        //       context was created is reused, but the active service worker is determined by the same behavior as
        //       above.
        // NB: A navigation that reuses the initial about:blank document's window keeps that window's id, so the window
        //     stops using what it used before.
        if (reserved_client_id != window_id) {
            registry->handle_service_worker_client_unload(window_id);

            // NB: The reserved client's id goes away with it, so nothing can wait for a client of that id any longer.
            registry->finish_clients_gets_waiting_for(reserved_client_id);
        }

        for (auto& client : registry->m_controlled_clients) {
            if (client.id != reserved_client_id)
                continue;

            // 4.1. Set settings object's id to reservedEnvironment's id, target browsing context to
            //      reservedEnvironment's target browsing context, and active service worker to reservedEnvironment's
            //      active service worker.
            client.id = window_id;
            active_service_worker = registry->descriptor_of(client.active_service_worker);
            break;
        }
    }
    return active_service_worker;
}

Optional<ServiceWorkerRegistry::Partition> ServiceWorkerRegistry::partition_of(CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor)
{
    auto storage_key = obtain_a_storage_key(settings);
    if (!storage_key.has_value())
        return {};
    return Partition {
        .storage_key = storage_key.release_value(),
        .top_level_site = network_isolation_top_level_site(settings),
        .has_cross_site_ancestor = has_cross_site_ancestor,
    };
}

ServiceWorkerRegistry::RegistrationKey ServiceWorkerRegistry::registration_key(Partition const& partition, URL::URL const& scope_url)
{
    return RegistrationKey {
        .partition = partition,
        .serialized_scope_url = scope_url.serialize(URL::ExcludeFragment::Yes),
    };
}

// https://w3c.github.io/ServiceWorker/#dfn-job-equivalent
bool ServiceWorkerRegistry::Job::is_equivalent_to(Job const& other) const
{
    // Two jobs are equivalent when their job type is the same and:
    if (job_type != other.job_type)
        return false;

    switch (job_type) {
    // For register and update jobs, their scope url, script url, worker type, and update via cache mode are the same.
    case ServiceWorkerJobType::Register:
    case ServiceWorkerJobType::Update:
        return scope_url == other.scope_url
            && script_url == other.script_url
            && worker_type == other.worker_type
            && update_via_cache == other.update_via_cache;
    // For unregister jobs, their scope url is the same.
    case ServiceWorkerJobType::Unregister:
        return scope_url == other.scope_url;
    }
    VERIFY_NOT_REACHED();
}

// https://w3c.github.io/ServiceWorker/#start-register-algorithm
static bool start_register_accepts(URL::URL const& url)
{
    // 3. If scriptURL's scheme is not one of "http" and "https", reject promise with a TypeError and abort these steps.
    // 8. If scopeURL's scheme is not one of "http" and "https", reject promise with a TypeError and abort these steps.
    if (!url.scheme().is_one_of("http"sv, "https"sv))
        return false;

    // 4. If any of the strings in scriptURL's path contains either ASCII case-insensitive "%2f" or ASCII
    //    case-insensitive "%5c", reject promise with a TypeError and abort these steps.
    // 9. If any of the strings in scopeURL's path contains either ASCII case-insensitive "%2f" or ASCII
    //    case-insensitive "%5c", reject promise with a TypeError and abort these steps.
    auto path = url.serialize_path();
    return !path.contains("%2f"sv, CaseSensitivity::CaseInsensitive) && !path.contains("%5c"sv, CaseSensitivity::CaseInsensitive);
}

// https://w3c.github.io/ServiceWorker/#schedule-job-algorithm
void ServiceWorkerRegistry::schedule_job(ServiceWorkerClientEnvironment const& client, ServiceWorkerJobRequest request)
{
    // NB: The client's process runs the steps up to the creation of its job.
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);
    if (!partition.has_value()) {
        // AD-HOC: Obtaining a storage key can fail, which the job algorithms do not expect.
        client.connection.service_worker_job_settled(request.request_id, ServiceWorkerJobError::TypeError);
        return;
    }

    // NB: The client's process is not trusted to have run the steps of Start Register, or to have named the script of a
    //     job that has one.
    bool job_has_a_script = request.job_type != ServiceWorkerJobType::Unregister;
    bool is_register_job = request.job_type == ServiceWorkerJobType::Register;
    if ((job_has_a_script && !request.script_url.has_value())
        || (is_register_job && (!start_register_accepts(*request.script_url) || !start_register_accepts(request.scope_url)))) {
        client.connection.service_worker_job_settled(request.request_id, ServiceWorkerJobError::TypeError);
        return;
    }

    request.client.origin = client.settings.origin();
    request.client.environment.top_level_origin = client.settings.top_level_origin();
    request.client.has_cross_site_ancestor = client.has_cross_site_ancestor;

    // https://w3c.github.io/ServiceWorker/#create-job-algorithm
    // 1. Let job be a new job.
    // 2. Set job's job type to jobType.
    // 3. Set job's storage key to storage key.
    // 4. Set job's scope url to scopeURL.
    // 5. Set job's script url to scriptURL.
    // 6. Set job's job promise to promise.
    // 7. Set job's client to client.
    // NB: The client's process holds the promise.
    // 8. If client is not null, set job's referrer to client's creation URL.
    // AD-HOC: Register compares only the referrer's origin, so the job keeps the origin of its client as this process
    //         knows it, rather than a creation URL that the client's process names.
    // 9. Return job.
    auto job = make<Job>(Job {
        .id = ++m_next_job_id,
        .job_type = request.job_type,
        .partition = partition.release_value(),
        .scope_url = move(request.scope_url),
        .script_url = move(request.script_url),
        .worker_type = request.worker_type,
        .update_via_cache = request.update_via_cache,
        .client = JobClient {
            .connection = client.connection,
            .environment_id = client.settings.id(),
            .request_id = request.request_id,
            .settings = move(request.client),
            .navigable_id = client.navigable_id,
            .top_level_traversable_id = client.top_level_traversable_id,
            .has_dispatched_dom_content_loaded = request.client_has_dispatched_dom_content_loaded,
        },
        .referrer_origin = client.settings.origin(),
        .force_bypass_cache = false,
        .list_of_equivalent_jobs = {},
        .job_promise_has_settled = false,
        .has_started = false,
    });

    // https://w3c.github.io/ServiceWorker/#service-worker-registration-update
    // 6. Let job be the result of running Create Job with update, registration's storage key, registration's scope
    //    url, newestWorker's script url, promise, and this's relevant settings object.
    // 7. Set job's worker type to newestWorker's type.
    // NB: The client's process took newestWorker from its ServiceWorkerRegistration object, which follows the
    //     registration in tasks. The registration is the one of that object, which another may have replaced in the
    //     registration map.
    if (job->job_type == ServiceWorkerJobType::Update && request.registration_id.has_value()) {
        if (auto* registration = registration_by_id(*request.registration_id); registration && registration->key.partition == job->partition && registration->scope_url == job->scope_url) {
            if (auto newest_worker = get_newest_worker(*registration); newest_worker.has_value()) {
                auto const& worker = *m_service_workers.get(*newest_worker);
                job->script_url = worker->script_url;
                job->worker_type = worker->type;
            }
            job->update_via_cache = registration->update_via_cache;
        }
    }

    schedule_job(move(job));
}

// https://w3c.github.io/ServiceWorker/#schedule-job-algorithm
void ServiceWorkerRegistry::schedule_job(NonnullOwnPtr<Job> job)
{
    // 1. Let jobQueue be null.
    // 2. Let jobScope be job's scope url, serialized.
    // AD-HOC: The job queues are keyed as the registrations are, so that clients in one partition never wait for the
    //         jobs of another.
    auto job_scope = registration_key(job->partition, job->scope_url);

    // 3. If scope to job queue map[jobScope] does not exist, set scope to job queue map[jobScope] to a new job queue.
    // 4. Set jobQueue to scope to job queue map[jobScope].
    auto& job_queue = m_scope_to_job_queue_map.ensure(job_scope);

    // 5. If jobQueue is empty, then:
    if (job_queue.is_empty()) {
        // 1. Set job's containing job queue to jobQueue, and enqueue job to jobQueue.
        job_queue.append(move(job));

        // 2. Invoke Run Job with jobQueue.
        run_job(job_scope);
        return;
    }

    // 6. Else:
    // 1. Let lastJob be the element at the back of jobQueue.
    auto& last_job = *job_queue.last();

    // 2. If job is equivalent to lastJob and lastJob's job promise has not settled, append job to lastJob's list of
    //    equivalent jobs.
    if (job->is_equivalent_to(last_job) && !last_job.job_promise_has_settled) {
        last_job.list_of_equivalent_jobs.append(move(job));
        return;
    }

    // 3. Else, set job's containing job queue to jobQueue, and enqueue job to jobQueue.
    job_queue.append(move(job));
}

// https://w3c.github.io/ServiceWorker/#run-job-algorithm
void ServiceWorkerRegistry::run_job(RegistrationKey const& job_queue_key)
{
    // 1. Assert: jobQueue is not empty.
    VERIFY(!m_scope_to_job_queue_map.get(job_queue_key)->is_empty());

    // 2. Queue a task to run these steps:
    Core::deferred_invoke([weak_this = make_weak_ptr(), job_queue_key] {
        auto* registry = weak_this.ptr();
        if (!registry)
            return;
        auto job_queue = registry->m_scope_to_job_queue_map.get(job_queue_key);
        if (!job_queue.has_value() || job_queue->is_empty())
            return;

        // 1. Let job be the first item in jobQueue.
        auto& job = *job_queue->first();
        if (job.has_started)
            return;

        switch (job.job_type) {
        // 2. If job's job type is register, run Register with job in parallel.
        case ServiceWorkerJobType::Register:
        // 3. Else if job's job type is update, run Update with job in parallel.
        case ServiceWorkerJobType::Update:
            // NOTE: For a register job and an update job, the user agent delays queuing a task for running the job
            //       until after a DOMContentLoaded event has been dispatched to the document that initiated the job.
            // NB: client_did_dispatch_dom_content_loaded() runs the job once its client reports DOMContentLoaded or is
            //     discarded.
            if (job.client.has_value() && !job.client->has_dispatched_dom_content_loaded)
                return;
            job.has_started = true;
            if (job.job_type == ServiceWorkerJobType::Register)
                registry->register_(job_queue_key, job);
            else
                registry->update(job_queue_key, job);
            break;

        // 4. Else if job's job type is unregister, run Unregister with job in parallel.
        case ServiceWorkerJobType::Unregister:
            job.has_started = true;
            registry->unregister(job_queue_key, job);
            break;
        }
    });
}

void ServiceWorkerRegistry::client_did_dispatch_dom_content_loaded(Web::HTML::EnvironmentId const& environment_id)
{
    Vector<RegistrationKey> job_queues_to_run;
    for (auto& [job_queue_key, job_queue] : m_scope_to_job_queue_map) {
        for (auto& job : job_queue) {
            if (job->client.has_value() && job->client->environment_id == environment_id)
                job->client->has_dispatched_dom_content_loaded = true;
        }
        if (!job_queue.is_empty() && !job_queue.first()->has_started)
            job_queues_to_run.append(job_queue_key);
    }

    for (auto const& job_queue_key : job_queues_to_run)
        run_job(job_queue_key);
}

// https://w3c.github.io/ServiceWorker/#finish-job-algorithm
void ServiceWorkerRegistry::finish_job(RegistrationKey const& job_queue_key, Job& job)
{
    // 1. Let jobQueue be job's containing job queue.
    auto& job_queue = *m_scope_to_job_queue_map.get(job_queue_key);

    // 2. Assert: the first item in jobQueue is job.
    VERIFY(job_queue.first().ptr() == &job);

    // 3. Dequeue from jobQueue.
    (void)job_queue.take_first();

    // 4. If jobQueue is not empty, invoke Run Job with jobQueue.
    if (!job_queue.is_empty())
        run_job(job_queue_key);
    else
        m_scope_to_job_queue_map.remove(job_queue_key);
}

void ServiceWorkerRegistry::settle_job_promise(Job& job, ServiceWorkerJobResult const& result)
{
    if (job.job_promise_has_settled)
        return;
    job.job_promise_has_settled = true;
    if (job.client.has_value())
        job.client->connection.service_worker_job_settled(job.client->request_id, result);
}

// https://w3c.github.io/ServiceWorker/#resolve-job-promise-algorithm
void ServiceWorkerRegistry::resolve_job_promise(Job& job, ServiceWorkerJobResult const& value)
{
    // 1. If job's client is not null, queue a task, on job's client's responsible event loop using the DOM manipulation
    //    task source, to run the following substeps:
    // NB: The client's process queues the task, and runs its substeps.
    settle_job_promise(job, value);

    // 2. For each equivalentJob in job's list of equivalent jobs:
    for (auto& equivalent_job : job.list_of_equivalent_jobs) {
        // 1. If equivalentJob's client is null, continue to the next iteration of the loop.
        // 2. Queue a task, on equivalentJob's client's responsible event loop using the DOM manipulation task source,
        //    to run the following substeps:
        settle_job_promise(*equivalent_job, value);
    }
}

// https://w3c.github.io/ServiceWorker/#reject-job-promise-algorithm
void ServiceWorkerRegistry::reject_job_promise(Job& job, ServiceWorkerJobError error_data)
{
    // 1. If job's client is not null, queue a task, on job's client's responsible event loop using the DOM manipulation
    //    task source, to reject job's job promise with a new exception with errorData, in job's client's Realm.
    settle_job_promise(job, error_data);

    // 2. For each equivalentJob in job's list of equivalent jobs:
    for (auto& equivalent_job : job.list_of_equivalent_jobs) {
        // 1. If equivalentJob's client is null, continue.
        // 2. Queue a task, on equivalentJob's client's responsible event loop using the DOM manipulation task source,
        //    to reject equivalentJob's job promise with a new exception with errorData, in equivalentJob's client's
        //    Realm.
        settle_job_promise(*equivalent_job, error_data);
    }
}

// https://w3c.github.io/ServiceWorker/#register-algorithm
void ServiceWorkerRegistry::register_(RegistrationKey const& job_queue_key, Job& job)
{
    auto script_origin = job.script_url->origin();
    auto scope_origin = job.scope_url.origin();

    // 1. If the result of running potentially trustworthy origin with the origin of job's script url as the argument is
    //    Not Trusted, then:
    if (Web::SecureContexts::is_origin_potentially_trustworthy(script_origin) == Web::SecureContexts::Trustworthiness::NotTrustworthy) {
        // 1. Invoke Reject Job Promise with job and "SecurityError" DOMException.
        reject_job_promise(job, ServiceWorkerJobError::SecurityError);

        // 2. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // 2. If job's script url's origin and job's referrer's origin are not same origin, then:
    if (!script_origin.is_same_origin(job.referrer_origin)) {
        // 1. Invoke Reject Job Promise with job and "SecurityError" DOMException.
        reject_job_promise(job, ServiceWorkerJobError::SecurityError);

        // 2. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // 3. If job's scope url's origin and job's referrer's origin are not same origin, then:
    if (!scope_origin.is_same_origin(job.referrer_origin)) {
        // 1. Invoke Reject Job Promise with job and "SecurityError" DOMException.
        reject_job_promise(job, ServiceWorkerJobError::SecurityError);

        // 2. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // 4. Let registration be the result of running Get Registration given job's storage key and job's scope url.
    auto* registration = get_registration(job.partition, job.scope_url);

    // 5. If registration is not null, then:
    if (registration) {
        // 1. Let newestWorker be the result of running the Get Newest Worker algorithm passing registration as the
        //    argument.
        auto newest_worker = get_newest_worker(*registration);

        // 2. If newestWorker is not null, job's script url equals newestWorker's script url, job's worker type equals
        //    newestWorker's type, and job's update via cache mode's value equals registration's update via cache mode,
        //    then:
        if (newest_worker.has_value()) {
            auto const& worker = m_service_workers.get(*newest_worker).value();
            if (job.script_url == worker->script_url && job.worker_type == worker->type && job.update_via_cache == registration->update_via_cache) {
                // 1. Invoke Resolve Job Promise with job and registration.
                resolve_job_promise(job, snapshot_of(*registration));

                // 2. Invoke Finish Job with job and abort these steps.
                finish_job(job_queue_key, job);
                return;
            }
        }

        // AD-HOC: Set registration's update via cache mode to job's update via cache mode before the update, so that
        //         the update fetches the scripts with the mode that the job asks for.
        //         https://github.com/w3c/ServiceWorker/issues/1189
        set_update_via_cache_mode(*registration, job.update_via_cache);
    }
    // 6. Else:
    else {
        // 1. Invoke Set Registration algorithm with job's storage key, job's scope url, and job's update via cache
        //    mode.
        set_registration(job);
    }

    // 7. Invoke Update algorithm passing job as the argument.
    update(job_queue_key, job);
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::update(RegistrationKey const& job_queue_key, Job& job)
{
    // 1. Let registration be the result of running Get Registration given job's storage key and job's scope url.
    auto* registration = get_registration(job.partition, job.scope_url);

    // 2. If registration is null, then:
    if (!registration) {
        // 1. Invoke Reject Job Promise with job and TypeError.
        reject_job_promise(job, ServiceWorkerJobError::TypeError);

        // 2. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // AD-HOC: The specification gives an update job no update via cache mode. It has the registration's as it runs, so
    //         it sets no other mode on the registration than a register job before it did.
    if (job.job_type == ServiceWorkerJobType::Update)
        job.update_via_cache = registration->update_via_cache;

    // 3. Let newestWorker be the result of running Get Newest Worker algorithm passing registration as the argument.
    auto newest_worker = get_newest_worker(*registration);

    // 4. If job's job type is update, and newestWorker is not null and its script url does not equal job's script url,
    //    then:
    if (job.job_type == ServiceWorkerJobType::Update && newest_worker.has_value() && m_service_workers.get(*newest_worker).value()->script_url != job.script_url) {
        // 1. Invoke Reject Job Promise with job and TypeError.
        reject_job_promise(job, ServiceWorkerJobError::TypeError);

        // 2. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // AD-HOC: The Hub holds the scripts that an update fetches, so the jobs of one pool run at most eight updates at
    //         once. A job past that fails as one whose script could not be fetched, rather than wait.
    size_t running_updates_of_pool = 0;
    for (auto const& ongoing_update : m_ongoing_updates) {
        if (ServiceWorkerCacheStorage::share_a_pool(ongoing_update.job_queue_key.partition, job.partition))
            ++running_updates_of_pool;
    }
    if (running_updates_of_pool >= MAX_RUNNING_UPDATES_PER_POOL) {
        // 8.1. Invoke Reject Job Promise with job and TypeError.
        reject_job_promise(job, ServiceWorkerJobError::TypeError);

        // 8.2. If newestWorker is null, then remove registration map[(registration's storage key, serialized scopeURL)].
        if (!newest_worker.has_value())
            remove_registration(*registration);

        // 8.3. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // 5. Let hasUpdatedResources be false.
    // 6. Let updatedResourceMap be an ordered map where the keys are URLs and the values are responses.
    // 7. Switching on job's worker type, run these substeps with the following options:
    //    -> "classic"
    //       Fetch a classic worker script given job's serialized script url, job's client, "serviceworker", and the
    //       to-be-created environment settings object for this service worker.
    //    -> "module"
    //       Fetch a module worker script graph given job's serialized script url, job's client, "serviceworker",
    //       "same-origin", and the to-be-created environment settings object for this service worker.
    // NB: The Hub fetches the script, with the steps of the perform the fetch hook, and the process that runs
    //     the service worker creates the script from what was fetched. For a module worker, that process fetches the
    //     rest of the script's graph.

    auto job_id = job.id;
    auto script_fetch = ServiceWorkerScriptFetch::start(m_session, script_fetch_job_of(job, *registration), script_fetch_client_of(job, *registration), [weak_this = make_weak_ptr(), job_id](ServiceWorkerScriptFetch::Result result) {
        if (auto* registry = weak_this.ptr())
            registry->continue_update(job_id, move(result));
    });

    m_ongoing_updates.append(OngoingUpdate {
        .job_id = job_id,
        .job_queue_key = job_queue_key,
        .newest_worker = newest_worker,
        .script_fetch = move(script_fetch),
        .updated_resource_map = {},
        .has_updated_resources = false,
        .imported_scripts_to_check = {},
    });
}

ServiceWorkerScriptFetch::Job ServiceWorkerRegistry::script_fetch_job_of(Job const& job, Registration const& registration) const
{
    return ServiceWorkerScriptFetch::Job {
        .script_url = *job.script_url,
        .scope_url = job.scope_url,
        .worker_type = job.worker_type,
        .update_via_cache = registration.update_via_cache,
        .force_bypass_cache = job.force_bypass_cache,
        .has_newest_worker = get_newest_worker(registration).has_value(),
        .registration_is_stale = is_stale(registration),
    };
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
ServiceWorkerScriptFetch::Client ServiceWorkerRegistry::script_fetch_client_of(Job const& job, Registration const& registration) const
{
    if (job.client.has_value()) {
        return ServiceWorkerScriptFetch::Client {
            .settings = job.client->settings,
            .navigable_id = job.client->navigable_id,
            .top_level_traversable_id = job.client->top_level_traversable_id,
            .report_violation = [connection = job.client->connection, environment_id = job.client->environment_id](auto directive, u64 policy_index, URL::URL const& resource) {
                connection.report_violation_of_environment(environment_id, policy_index, directive, resource);
            },
        };
    }

    // NOTE: job's client is null when passed from the Soft Update algorithm.
    // AD-HOC: Fetch needs a client. A job without one fetches with what describes the to-be-created environment
    //         settings object of the service worker.
    auto const& partition = registration.key.partition;
    Optional<URL::Origin> top_level_origin;
    if (auto newest_worker = get_newest_worker(registration); newest_worker.has_value())
        top_level_origin = (*m_service_workers.get(*newest_worker))->top_level_origin;
    Web::HTML::SerializedPolicyContainer policy_container {};
    return ServiceWorkerScriptFetch::Client {
        .settings = Web::HTML::SerializedEnvironmentSettingsObject {
            .id = Web::HTML::EnvironmentId::generate(),
            .environment = {
                .creation_url = *job.script_url,
                .top_level_creation_url = {},
                .top_level_origin = move(top_level_origin),
            },
            .api_base_url = *job.script_url,
            .origin = partition.storage_key.origin,
            .has_cross_site_ancestor = partition.has_cross_site_ancestor,
            .is_part_of_the_browser = false,
            .policy_container = policy_container,
            .cross_origin_isolated_capability = Web::HTML::CanUseCrossOriginIsolatedAPIs::No,
            .prohibits_mixed_security_contexts = Web::MixedContent::ProhibitsMixedSecurityContexts::ProhibitsMixedSecurityContexts,
            .agent_cluster_id = {},
            .agent_cluster_cross_origin_isolation_mode = Web::HTML::CrossOriginIsolationMode::None,
            .time_origin = 0,
            .global = Web::HTML::SerializedWorkerGlobalScope {
                .site_for_cookies = partition.has_cross_site_ancestor ? URL::Origin::create_opaque() : partition.storage_key.origin,
                .relevant_settings_object_is_secure_context = true,
                .relevant_settings_object_policy_container = policy_container,
                .is_supported_animation_frame_provider = false,
            },
        },
        .navigable_id = {},
        .top_level_traversable_id = {},
        .report_violation = {},
    };
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::continue_update(u64 job_id, ServiceWorkerScriptFetch::Result result)
{
    auto index = m_ongoing_updates.find_first_index_if([&](auto const& ongoing_update) { return ongoing_update.job_id == job_id; });
    if (!index.has_value())
        return;
    auto ongoing_update = m_ongoing_updates.take(*index);

    auto job_queue = m_scope_to_job_queue_map.get(ongoing_update.job_queue_key);
    VERIFY(job_queue.has_value() && !job_queue->is_empty());
    auto& job = *job_queue->first();
    VERIFY(job.id == ongoing_update.job_id);

    if (abandon_update_if_registration_was_removed(ongoing_update.job_queue_key, job))
        return;
    auto* registration = get_registration(job.partition, job.scope_url);

    // When the algorithm asynchronously completes, continue the rest of these steps, with script being the asynchronous
    // completion value.

    // 8. If script is null or Is Async Module with script's record, script's base URL, and « » is true, then:
    if (auto const* error = result.get_pointer<ServiceWorkerJobError>()) {
        // 1. Invoke Reject Job Promise with job and TypeError.
        // NOTE: This will do nothing if Reject Job Promise was previously invoked with "SecurityError" DOMException.
        // NB: The script fetch ends with the exception the job promise was first rejected with.
        reject_job_promise(job, *error);

        // 2. If newestWorker is null, then remove registration map[(registration's storage key, serialized scopeURL)].
        if (!ongoing_update.newest_worker.has_value())
            remove_registration(*registration);

        // 3. Invoke Finish Job with job and abort these steps.
        finish_job(ongoing_update.job_queue_key, job);
        return;
    }
    auto& script = result.get<ServiceWorkerScriptFetch::Script>();

    // NB: These are the steps of the perform the fetch hook that need the registration and its newest worker.
    // 7.17. Let url be request's url.
    auto const& url = *job.script_url;

    // 7.18. Set updatedResourceMap[url] to response.
    // NB: A script whose request was redirected is rejected, so the response's URL is url.
    ongoing_update.updated_resource_map.append(ServiceWorkerScriptResource {
        .url = url,
        .response_url = {},
        .status = script.response->status(),
        .header_list = script.response->header_list()->headers(),
        .body = move(script.body),
    });
    auto const& body = ongoing_update.updated_resource_map.first().body;

    // 7.19. If response's cache state is not "local", set registration's last update check time to the current time.
    if (script.response->cache_state() != Web::Fetch::Infrastructure::ResponseCacheState::Local)
        set_last_update_check_time(*registration);

    // 7.20. Set hasUpdatedResources to true if any of the following are true:
    //       - newestWorker is null.
    //       - newestWorker's script url is not url or newestWorker's type is not job's worker type.
    //       - newestWorker's script resource map[url]'s body is not byte-for-byte identical with response's body.
    auto const* newest_worker = ongoing_update.newest_worker.has_value() ? *m_service_workers.get(*ongoing_update.newest_worker) : nullptr;
    Vector<ServiceWorkerScriptResource> newest_worker_script_resource_map;
    if (newest_worker)
        newest_worker_script_resource_map = script_resource_map_of(*newest_worker).value_or({});
    auto stored_body_is_identical = any_of(newest_worker_script_resource_map, [&](auto const& resource) { return resource.url == url && resource.body == body; });
    ongoing_update.has_updated_resources = !newest_worker
        || newest_worker->script_url != url
        || newest_worker->type != job.worker_type
        || !stored_body_is_identical;

    // 7.21. If hasUpdatedResources is false and newestWorker's classic scripts imported flag is set, then:
    // NOTE: The following checks to see if an imported script has been updated, since the main script has not changed.
    // AD-HOC: Every worker's imported scripts are checked, as a worker that imports the scripts of updatedResourceMap
    //         without a fetch would leave the flag unset. That includes the module scripts that a module worker's
    //         script imports.
    if (!ongoing_update.has_updated_resources) {
        // 1. For each importUrl → storedResponse of newestWorker's script resource map:
        for (auto& resource : newest_worker_script_resource_map) {
            // 1. If importUrl is url, then continue.
            if (resource.url == url)
                continue;
            ongoing_update.imported_scripts_to_check.append(move(resource));
        }
    }
    m_ongoing_updates.append(move(ongoing_update));
    check_the_next_imported_script(job_id);
}

// A registration can be removed while its job runs, by the clearing of site data and by the test-web reset.
bool ServiceWorkerRegistry::abandon_update_if_registration_was_removed(RegistrationKey const& job_queue_key, Job& job)
{
    if (get_registration(job.partition, job.scope_url))
        return false;
    m_ongoing_updates.remove_all_matching([&](auto const& ongoing_update) {
        if (ongoing_update.job_id != job.id)
            return false;
        ongoing_update.script_fetch->cancel();
        return true;
    });

    // https://w3c.github.io/ServiceWorker/#update-algorithm
    // 2.1. Invoke Reject Job Promise with job and TypeError.
    reject_job_promise(job, ServiceWorkerJobError::TypeError);

    // 2.2. Invoke Finish Job with job and abort these steps.
    finish_job(job_queue_key, job);
    return true;
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::check_the_next_imported_script(u64 job_id)
{
    auto ongoing_update = m_ongoing_updates.find_if([&](auto const& ongoing_update) { return ongoing_update.job_id == job_id; });
    if (ongoing_update == m_ongoing_updates.end())
        return;
    auto& job = *m_scope_to_job_queue_map.get(ongoing_update->job_queue_key)->first();
    if (auto job_queue_key = ongoing_update->job_queue_key; abandon_update_if_registration_was_removed(job_queue_key, job))
        return;
    auto* registration = get_registration(job.partition, job.scope_url);

    // 7.22. Asynchronously complete these steps with response.
    if (ongoing_update->imported_scripts_to_check.is_empty()) {
        auto finished_update = m_ongoing_updates.take(ongoing_update.index());
        finish_update(move(finished_update));
        return;
    }

    // 7.21.1.2. Let importRequest be a new request whose url is importUrl, client is job's client, destination is
    //           "script", parser metadata is "not parser-inserted", and whose use-URL-credentials flag is set.
    // 7.21.1.3. Set importRequest's cache mode to "no-cache" if any of the following are true:
    // 7.21.1.4. Let fetchedResponse be the result of fetching importRequest.
    auto import_url = ongoing_update->imported_scripts_to_check.first().url;
    ongoing_update->script_fetch = ServiceWorkerScriptFetch::start_for_imported_script(m_session, move(import_url), script_fetch_job_of(job, *registration), script_fetch_client_of(job, *registration), [weak_this = make_weak_ptr(), job_id](ServiceWorkerScriptFetch::Result result) {
        if (auto* registry = weak_this.ptr())
            registry->did_fetch_imported_script_to_check(job_id, move(result));
    });
}

// https://w3c.github.io/ServiceWorker/#dfn-bad-import-script-response
static bool is_a_bad_import_script_response(Web::Fetch::Infrastructure::Response const& response, Web::HTML::WorkerType worker_type)
{
    // A bad import script response is a response for which any of the following conditions are met:
    // - response's type is "error"
    // - response's status is not an ok status
    // - The result of extracting a MIME type from response's header list is not a JavaScript MIME type
    if (response.type() == Web::Fetch::Infrastructure::Response::Type::Error || !Web::Fetch::Infrastructure::is_ok_status(response.status()))
        return true;

    // AD-HOC: The scripts that a module worker imported are modules, which need not be JavaScript.
    if (worker_type == Web::HTML::WorkerType::Module)
        return false;
    auto mime_type = Web::Fetch::Infrastructure::extract_mime_type(response.header_list());
    return !mime_type.has_value() || !mime_type->is_javascript();
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::did_fetch_imported_script_to_check(u64 job_id, ServiceWorkerScriptFetch::Result result)
{
    auto ongoing_update = m_ongoing_updates.find_if([&](auto const& ongoing_update) { return ongoing_update.job_id == job_id; });
    if (ongoing_update == m_ongoing_updates.end())
        return;
    auto& job = *m_scope_to_job_queue_map.get(ongoing_update->job_queue_key)->first();
    if (auto job_queue_key = ongoing_update->job_queue_key; abandon_update_if_registration_was_removed(job_queue_key, job))
        return;
    auto* registration = get_registration(job.partition, job.scope_url);
    auto stored_resource = ongoing_update->imported_scripts_to_check.take_first();

    // NB: A fetch that gave a network error is kept as a response whose status is 0.
    ServiceWorkerScriptResource fetched_resource {
        .url = stored_resource.url,
        .response_url = {},
        .status = 0,
        .header_list = {},
        .body = {},
    };
    if (auto* script = result.get_pointer<ServiceWorkerScriptFetch::Script>()) {
        // 7.21.1.6. Set fetchedResponse to fetchedResponse's unsafe response.
        // NB: The fetch completed with the unsafe response.
        auto const& fetched_response = *script->response;
        fetched_resource.status = fetched_response.status();
        fetched_resource.is_cors_cross_origin = script->is_cors_cross_origin;
        fetched_resource.header_list = fetched_response.header_list()->headers();
        if (auto response_url = fetched_response.url(); response_url.has_value() && *response_url != fetched_resource.url)
            fetched_resource.response_url = *response_url;

        // 7.21.1.7. If fetchedResponse's cache state is not "local", set registration's last update check time to the
        //           current time.
        if (fetched_response.cache_state() != Web::Fetch::Infrastructure::ResponseCacheState::Local)
            set_last_update_check_time(*registration);

        // 7.21.1.8. If fetchedResponse is a bad import script response, continue.
        // NOTE: Bad responses for importScripts() are ignored for the purpose of the byte-to-byte check. Only good
        //       responses for the incumbent worker and good responses for the potential update worker are considered.
        //       See issue #1374 for some rationale.
        auto body_is_identical = script->body == stored_resource.body;
        if (!is_a_bad_import_script_response(fetched_response, job.worker_type)) {
            // 7.21.1.9. If fetchedResponse's body is not byte-for-byte identical with storedResponse's unsafe
            //           response's body, set hasUpdatedResources to true.
            // NOTE: The control does not break the loop in this step to continue with all the imported scripts to
            //       populate the cache.
            if (!body_is_identical)
                ongoing_update->has_updated_resources = true;
        }

        // AD-HOC: An update check holds at most 64 MiB of imported scripts whose bodies differ from the newest
        //         worker's, and fails past that, as the Hub holds them in its memory.
        if (!body_is_identical) {
            ongoing_update->size_of_changed_imports += script->body.size();
            if (ongoing_update->size_of_changed_imports > m_max_size_of_changed_imports) {
                auto refused_update = m_ongoing_updates.take(ongoing_update.index());
                reject_job_promise(job, ServiceWorkerJobError::TypeError);
                finish_job(refused_update.job_queue_key, job);
                return;
            }
        }
        fetched_resource.body = move(script->body);
    } else {
        // 7.21.1.7. If fetchedResponse's cache state is not "local", set registration's last update check time to the
        //           current time.
        set_last_update_check_time(*registration);
    }

    // 7.21.1.5. Set updatedResourceMap[importRequest's url] to fetchedResponse.
    ongoing_update->updated_resource_map.append(move(fetched_resource));
    check_the_next_imported_script(job_id);
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::finish_update(OngoingUpdate ongoing_update)
{
    auto& job = *m_scope_to_job_queue_map.get(ongoing_update.job_queue_key)->first();
    VERIFY(job.id == ongoing_update.job_id);
    if (abandon_update_if_registration_was_removed(ongoing_update.job_queue_key, job))
        return;
    auto* registration = get_registration(job.partition, job.scope_url);

    // 9. If hasUpdatedResources is false, then:
    if (!ongoing_update.has_updated_resources) {
        // 1. Set registration's update via cache mode to job's update via cache mode.
        set_update_via_cache_mode(*registration, job.update_via_cache);

        // 2. Invoke Resolve Job Promise with job and registration.
        resolve_job_promise(job, snapshot_of(*registration));

        // 3. Invoke Finish Job with job and abort these steps.
        finish_job(ongoing_update.job_queue_key, job);
        return;
    }

    Optional<URL::Origin> top_level_origin;
    if (job.client.has_value())
        top_level_origin = job.client->settings.environment.top_level_origin;
    else if (ongoing_update.newest_worker.has_value())
        top_level_origin = (*m_service_workers.get(*ongoing_update.newest_worker))->top_level_origin;

    // 10. Let worker be a new service worker.
    // 11. Set worker's script url to job's script url, worker's script resource to script, worker's type to job's
    //     worker type, and worker's script resource map to updatedResourceMap.
    // 12. Append url to worker's set of used scripts.
    // 13. Set worker's script resource's policy container to policyContainer.
    // NB: The worker's process creates its script resource from the first script of its script resource map.
    auto worker_id = ++m_next_service_worker_id;
    auto& worker = *m_service_workers.ensure(worker_id, [&] {
        return make<ServiceWorkerRecord>(ServiceWorkerRecord {
            .id = worker_id,
            .registration_id = registration->id,
            .partition = registration->key.partition,
            .script_url = *job.script_url,
            .type = job.worker_type,
            .state = ServiceWorkerState::Parsed,
            .set_of_event_types_to_handle = {},
            .skip_waiting_flag = false,
            .has_pending_events = false,
            .agent_id = {},
            .process = {},
            .awaited_step = AwaitedStep::None,
            .job_in_progress = JobInProgress {
                .job_id = job.id,
                .job_queue_key = ongoing_update.job_queue_key,
                .newest_worker = ongoing_update.newest_worker,
            },
            .deadline_timer = {},
            .top_level_origin = move(top_level_origin),
            .script_resources = {},
            .script_resources_are_stored = false,
            .charged_size_of_scripts = 0,
            .refused_a_script = false,
            .set_of_used_scripts = { *job.script_url },
            .force_bypass_cache_for_import_scripts = job.force_bypass_cache,
            .messages_waiting_for_run = {},
            .activate_event_waits_for_run = false,
            .heartbeat_timer = {},
            .unanswered_heartbeat = {},
            .fetch_channel_of_hub = {},
        });
    });
    for (auto& script_resource : ongoing_update.updated_resource_map)
        record_script(worker, move(script_resource));

    // AD-HOC: A worker whose scripts the quotas of its partition have no room for is not run, and the job is rejected
    //         as for a script that could not be fetched.
    if (worker.refused_a_script) {
        fail_update(worker, ServiceWorkerJobError::TypeError);
        return;
    }

    // 14. Let forceBypassCache be true if job's force bypass cache flag is set, and false otherwise.
    // 15. Let runResult be the result of running the Run Service Worker algorithm with worker and forceBypassCache.
    // NB: The worker's process reports whether the worker runs, to service_worker_did_run(), which continues these
    //     steps.
    if (!run_service_worker(worker))
        fail_update(worker, ServiceWorkerJobError::TypeError);
}

void ServiceWorkerRegistry::set_last_update_check_time(Registration& registration)
{
    registration.last_update_check_time = UnixDateTime::now();
    schedule_storing(registration);
}

// https://w3c.github.io/ServiceWorker/#service-worker-registration-stale
bool ServiceWorkerRegistry::is_stale(Registration const& registration) const
{
    // A service worker registration is said to be stale if the registration's last update check time is non-null and
    // the time difference in seconds calculated by the current time minus the registration's last update check time is
    // greater than 86400.
    return registration.last_update_check_time.has_value()
        && (UnixDateTime::now() - *registration.last_update_check_time).to_seconds() > 86400;
}

// https://w3c.github.io/ServiceWorker/#soft-update-algorithm
void ServiceWorkerRegistry::soft_update(Registration& registration, bool force_bypass_cache)
{
    // 1. Let newestWorker be the result of running Get Newest Worker algorithm passing registration as its argument.
    auto newest_worker = get_newest_worker(registration);

    // 2. If newestWorker is null, abort these steps.
    if (!newest_worker.has_value())
        return;
    auto const& worker = **m_service_workers.get(*newest_worker);

    // 3. Let job be the result of running Create Job with update, registration's storage key, registration's scope url,
    //    newestWorker's script url, null, and null.
    // 4. Set job's worker type to newestWorker's type.
    // 5. Set job's force bypass cache flag if forceBypassCache is true.
    auto job = make<Job>(Job {
        .id = ++m_next_job_id,
        .job_type = ServiceWorkerJobType::Update,
        .partition = registration.key.partition,
        .scope_url = registration.scope_url,
        .script_url = worker.script_url,
        .worker_type = worker.type,
        .update_via_cache = registration.update_via_cache,
        .client = {},
        .referrer_origin = registration.key.partition.storage_key.origin,
        .force_bypass_cache = force_bypass_cache,
        .list_of_equivalent_jobs = {},
        .job_promise_has_settled = false,
        .has_started = false,
    });

    // 6. Invoke Schedule Job with job.
    schedule_job(move(job));
}

// AD-HOC: The Soft Update that a request triggers runs a moment later, so that its script fetch does not compete with
//         the request's own loading.
static AK::Duration soft_update_delay()
{
    if (is_test_mode())
        return AK::Duration::from_milliseconds(100);
    return AK::Duration::from_seconds(1);
}

void ServiceWorkerRegistry::schedule_soft_update(Registration& registration)
{
    auto registration_id = registration.id;
    if (any_of(m_scheduled_soft_updates, [&](auto const& scheduled) { return scheduled.registration_id == registration_id; }))
        return;
    auto timer = Core::Timer::create_single_shot(soft_update_delay(), [weak_this = make_weak_ptr(), registration_id] {
        auto* registry = weak_this.ptr();
        if (!registry)
            return;

        // The timer outlives its own handler.
        registry->m_scheduled_soft_updates.remove_all_matching([&](auto& scheduled) {
            if (scheduled.registration_id != registration_id)
                return false;
            Core::deferred_invoke([timer = scheduled.timer] { });
            return true;
        });
        if (auto* registration = registry->registration_by_id(registration_id); registration && !registry->is_unregistered(*registration))
            registry->soft_update(*registration);
    });
    timer->start();
    m_scheduled_soft_updates.append({ registration_id, move(timer) });
}

// A script is charged what the store keeps of it.
static u64 charged_size_of_script(ServiceWorkerScriptResource const& script)
{
    return ServiceWorkerStore::stored_size_of(script);
}

void ServiceWorkerRegistry::record_script(ServiceWorkerRecord& worker, ServiceWorkerScriptResource script)
{
    VERIFY(!worker.script_resources_are_stored);
    auto has_the_url_of_script = [&](ServiceWorkerScriptResource const& candidate) { return candidate.url == script.url; };
    auto recorded_script = worker.script_resources.find_if(has_the_url_of_script);
    auto released_size = recorded_script != worker.script_resources.end() ? charged_size_of_script(*recorded_script) : 0;
    auto charged_size = charged_size_of_script(script);

    // AD-HOC: The scripts of a worker count against the quotas of its partition, and the Hub refuses a script that they
    //         have no room for. A worker can take the room of the worker it replaces.
    u64 room_of_replaced_worker = 0;
    if (auto const& job_in_progress = worker.job_in_progress; job_in_progress.has_value() && job_in_progress->newest_worker.has_value()) {
        if (auto replaced_worker = m_service_workers.get(*job_in_progress->newest_worker); replaced_worker.has_value())
            room_of_replaced_worker = (*replaced_worker)->charged_size_of_scripts;
    }
    auto charged_size_of_worker = worker.charged_size_of_scripts - released_size + charged_size;
    auto taken_room_before = min(room_of_replaced_worker, worker.charged_size_of_scripts);
    auto taken_room_after = min(room_of_replaced_worker, charged_size_of_worker);
    auto own_size_before = worker.charged_size_of_scripts - taken_room_before;
    auto own_size_after = charged_size_of_worker - taken_room_after;
    if (!m_cache_storage.fits_the_quotas(worker.partition, own_size_before, own_size_after, taken_room_before)) {
        worker.refused_a_script = true;
        return;
    }
    set_charged_size_of_scripts(worker, charged_size_of_worker);

    if (recorded_script != worker.script_resources.end())
        *recorded_script = move(script);
    else
        worker.script_resources.append(move(script));
}

void ServiceWorkerRegistry::set_charged_size_of_scripts(ServiceWorkerRecord& worker, u64 charged_size)
{
    m_cache_storage.release_scripts(worker.partition, worker.charged_size_of_scripts);
    m_cache_storage.charge_scripts(worker.partition, charged_size);
    worker.charged_size_of_scripts = charged_size;
}

// https://w3c.github.io/ServiceWorker/#run-service-worker-algorithm
bool ServiceWorkerRegistry::run_service_worker(ServiceWorkerRecord& worker)
{
    // 1. If serviceWorker is running, then return serviceWorker's start status.
    if (worker.process)
        return worker.process->is_open();

    // 2. If serviceWorker's state is "redundant", then return failure.
    if (worker.state == ServiceWorkerState::Redundant)
        return false;

    // 3. Assert: serviceWorker's start status is null.
    // 4. Let script be serviceWorker's script resource.
    // 5. Assert: script is not null.
    auto* registration = registration_by_id(worker.registration_id);
    auto script_resources = script_resource_map_of(worker);
    if (!script_resources.has_value() || script_resources->is_empty() || !registration)
        return false;

    // 6. Let startFailed be false.
    // 7. Let workerGlobalScope be serviceWorker's global object.
    // 8. If workerGlobalScope is null:
    //    1. Set workerGlobalScope to be the result of running the Setup ServiceWorkerGlobalScope algorithm with
    //       serviceWorker.
    // NB: A process of the worker's own sets its global object up, and runs the worker from its scripts.
    auto const& origin = worker.partition.storage_key.origin;
    auto has_cross_site_ancestor = worker.partition.has_cross_site_ancestor;
    auto agent = WorkerAgentManager::the().start_service_worker_agent(m_session, origin, worker.top_level_origin, has_cross_site_ancestor);
    if (agent.is_error()) {
        dbgln("Unable to start a service worker process: {}", agent.error());
        return false;
    }
    worker.agent_id = agent.value().id;
    worker.process = agent.value().client;

    auto is_first_run = worker.state == ServiceWorkerState::Parsed;
    worker.awaited_step = is_first_run ? AwaitedStep::Start : AwaitedStep::Restart;
    worker.process->async_start_service_worker(ServiceWorkerStartRequest {
        .worker = ServiceWorkerDescriptor { .id = worker.id, .script_url = worker.script_url, .state = worker.state },
        .worker_type = worker.type,
        .registration = snapshot_of(*registration),
        .environment_id = agent.value().environment_id,
        .origin = origin,
        .has_cross_site_ancestor = has_cross_site_ancestor,
        .top_level_origin = worker.top_level_origin,
        .script_resources = script_resources.release_value(),
        .extendable_event_timeout_ms = static_cast<u64>(lifecycle_event_deadline().to_milliseconds()),
        .force_bypass_cache_for_import_scripts = worker.force_bypass_cache_for_import_scripts,
        .registration_is_stale = is_stale(*registration),
    });

    // 10. Wait for serviceWorker to be running, or for startFailed to be true.
    // NB: The worker's process reports whether the worker runs, to service_worker_did_run().
    auto worker_id = worker.id;
    auto start_deadline = is_first_run ? new_service_worker_start_deadline : installed_service_worker_start_deadline;
    worker.deadline_timer = Core::Timer::create_single_shot(start_deadline, [weak_this = make_weak_ptr(), worker_id] {
        auto* registry = weak_this.ptr();
        if (!registry)
            return;
        if (auto worker = registry->m_service_workers.get(worker_id); worker.has_value())
            registry->terminate_service_worker(**worker);
    });
    worker.deadline_timer->start();
    start_heartbeat(worker);
    return true;
}

ServiceWorkerRegistry::Job* ServiceWorkerRegistry::job_in_progress_of(ServiceWorkerRecord const& worker)
{
    if (!worker.job_in_progress.has_value())
        return nullptr;
    auto job_queue = m_scope_to_job_queue_map.get(worker.job_in_progress->job_queue_key);
    VERIFY(job_queue.has_value() && !job_queue->is_empty());
    auto& job = *job_queue->first();
    VERIFY(job.id == worker.job_in_progress->job_id);
    return &job;
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::fail_update(ServiceWorkerRecord& worker, ServiceWorkerJobError error)
{
    auto job_in_progress = worker.job_in_progress.release_value();
    worker.awaited_step = AwaitedStep::None;
    terminate_service_worker(worker);

    auto job_queue = m_scope_to_job_queue_map.get(job_in_progress.job_queue_key);
    auto& job = *job_queue->first();
    auto* registration = registration_by_id(worker.registration_id);

    // 8. If script is null or Is Async Module with script's record, script's base URL, and « » is true, then:
    // 1. Invoke Reject Job Promise with job and TypeError.
    // NOTE: This will do nothing if Reject Job Promise was previously invoked with "SecurityError" DOMException.
    // 16. If runResult is failure or an abrupt completion, then:
    // 1. Invoke Reject Job Promise with job and TypeError.
    // NB: The worker's process reports the exception the job promise was first rejected with.
    reject_job_promise(job, error);

    // 2. If newestWorker is null, then remove registration map[(registration's storage key, serialized scopeURL)].
    if (!job_in_progress.newest_worker.has_value() && registration)
        remove_registration(*registration);

    // 3. Invoke Finish Job with job and abort these steps.
    forget_service_worker_if_unused(worker.id);
    finish_job(job_in_progress.job_queue_key, job);
}

bool ServiceWorkerRegistry::is_service_worker_agent(Web::HTML::WorkerAgentId agent_id) const
{
    for (auto const& [id, worker] : m_service_workers) {
        if (worker->agent_id == agent_id)
            return true;
    }
    return false;
}

ServiceWorkerRegistry::ServiceWorkerRecord* ServiceWorkerRegistry::service_worker_of_agent(Web::HTML::WorkerAgentId agent_id)
{
    for (auto& [id, worker] : m_service_workers) {
        if (worker->agent_id == agent_id)
            return worker.ptr();
    }
    return nullptr;
}

// https://w3c.github.io/ServiceWorker/#importscripts
void ServiceWorkerRegistry::service_worker_did_import_script(Web::HTML::WorkerAgentId agent_id, ServiceWorkerScriptResource script)
{
    // 4. If serviceWorker's state is not "parsed" or "installing":
    //    1. Return map[url] if it exists and a network error otherwise.
    // NB: The Hub fetched the script at the worker's script url.
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker || !first_is_one_of(worker->state, ServiceWorkerState::Parsed, ServiceWorkerState::Installing) || script.url == worker->script_url)
        return;

    // AD-HOC: A worker that imports a script whose body has more bytes than a service worker's script can have fails to
    //         install, and the Hub records none of the scripts it imports from then on.
    if (script.body.size() > Web::ServiceWorker::MAX_SCRIPT_SIZE)
        worker->refused_a_script = true;
    if (worker->refused_a_script)
        return;

    // 12. Set map[url] to response.
    // 13. Append url to serviceWorker's set of used scripts.
    if (!worker->set_of_used_scripts.contains_slow(script.url))
        worker->set_of_used_scripts.append(script.url);
    record_script(*worker, move(script));
}

// https://w3c.github.io/ServiceWorker/#importscripts
void ServiceWorkerRegistry::service_worker_did_use_script(Web::HTML::WorkerAgentId agent_id, URL::URL url)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker || !first_is_one_of(worker->state, ServiceWorkerState::Parsed, ServiceWorkerState::Installing))
        return;

    // 5. If map[url] exists:
    //    1. Append url to serviceWorker's set of used scripts.
    // NB: The worker's process returned the script from its copy of the map.
    auto is_in_map = any_of(worker->script_resources, [&](auto const& script) { return script.url == url; });
    if (is_in_map && !worker->set_of_used_scripts.contains_slow(url))
        worker->set_of_used_scripts.append(move(url));
}

// https://w3c.github.io/ServiceWorker/#importscripts
void ServiceWorkerRegistry::service_worker_did_fetch_imported_script_from_network(Web::HTML::WorkerAgentId agent_id)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker || !first_is_one_of(worker->state, ServiceWorkerState::Parsed, ServiceWorkerState::Installing))
        return;

    // 10. If response's cache state is not "local", set registration's last update check time to the current time.
    if (auto* registration = registration_by_id(worker->registration_id))
        set_last_update_check_time(*registration);
}

// https://w3c.github.io/ServiceWorker/#update-algorithm
void ServiceWorkerRegistry::service_worker_did_run(Web::HTML::WorkerAgentId agent_id, Web::ServiceWorker::RunServiceWorkerResult result, Vector<String> event_types_to_handle)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (worker && worker->awaited_step == AwaitedStep::Restart) {
        worker->deadline_timer->stop();

        // https://w3c.github.io/ServiceWorker/#run-service-worker-algorithm
        // 11. If startFailed is true, then return failure.
        if (result == Web::ServiceWorker::RunServiceWorkerResult::Failure) {
            terminate_service_worker(*worker);
            return;
        }

        // 12. Return serviceWorker's start status.
        worker->awaited_step = AwaitedStep::None;
        if (exchange(worker->activate_event_waits_for_run, false))
            dispatch_lifecycle_event(*worker, ServiceWorkerLifecycleEvent::Activate);
        for (auto& waiting_message : exchange(worker->messages_waiting_for_run, {}))
            worker->process->async_dispatch_service_worker_message_event(move(waiting_message.source), waiting_message.origin, move(waiting_message.message), lifecycle_event_deadline().to_milliseconds());
        stop_workers_of_partitions_without_clients();
        return;
    }
    if (!worker || worker->awaited_step != AwaitedStep::Start)
        return;
    worker->deadline_timer->stop();

    if (!registration_by_id(worker->registration_id)) {
        fail_update(*worker, ServiceWorkerJobError::TypeError);
        return;
    }

    // 15. Let runResult be the result of running the Run Service Worker algorithm with worker and forceBypassCache.

    // 16. If runResult is failure or an abrupt completion, then:
    if (result != Web::ServiceWorker::RunServiceWorkerResult::NormalCompletion) {
        fail_update(*worker, ServiceWorkerJobError::TypeError);
        return;
    }

    // https://w3c.github.io/ServiceWorker/#run-service-worker-algorithm
    // 9.8.1.1. Append eventType to workerGlobalScope's associated service worker's set of event types to handle.
    worker->set_of_event_types_to_handle = move(event_types_to_handle);

    auto messages_waiting_for_run = exchange(worker->messages_waiting_for_run, {});
    if (!should_skip_event("message"sv, worker->set_of_event_types_to_handle)) {
        for (auto& waiting_message : messages_waiting_for_run)
            worker->process->async_dispatch_service_worker_message_event(move(waiting_message.source), waiting_message.origin, move(waiting_message.message), lifecycle_event_deadline().to_milliseconds());
    }

    // 17. Else, invoke Install algorithm with job, worker, and registration as its arguments.
    install(*worker);
}

// https://w3c.github.io/ServiceWorker/#service-worker-has-no-pending-events
bool ServiceWorkerRegistry::service_worker_has_no_pending_events(Optional<ServiceWorkerId> worker_id) const
{
    if (!worker_id.has_value())
        return true;
    auto worker = m_service_workers.get(*worker_id);

    // 1. For each event of worker's set of extended events:
    //    1. If event is active, return false.
    // NB: The worker's process reports whether its set holds an active event.
    if (worker.has_value() && (*worker)->has_pending_events)
        return false;

    // 2. Return true.
    return true;
}

// https://w3c.github.io/ServiceWorker/#installation-algorithm
void ServiceWorkerRegistry::install(ServiceWorkerRecord& worker)
{
    auto& job = *job_in_progress_of(worker);
    auto& registration = *registration_by_id(worker.registration_id);

    // 1. Let installFailed be false.
    // 2. Let newestWorker be the result of running Get Newest Worker algorithm passing registration as its argument.
    // NB: Update already took the newest worker, which it holds with the job.

    // 3. Set registration's update via cache mode to job's update via cache mode.
    set_update_via_cache_mode(registration, job.update_via_cache);

    // 4. Run the Update Registration State algorithm passing registration, "installing" and worker as the arguments.
    update_registration_state(registration, ServiceWorkerRegistrationSlot::Installing, worker.id);

    // 5. Run the Update Worker State algorithm passing registration's installing worker and "installing" as the
    //    arguments.
    update_worker_state(worker, ServiceWorkerState::Installing);

    // 6. Assert: job's job promise is not null.
    // 7. Invoke Resolve Job Promise with job and registration.
    resolve_job_promise(job, snapshot_of(registration));

    // 8. Let settingsObjects be all environment settings objects whose origin is registration's scope url's origin.
    // 9. For each settingsObject of settingsObjects, queue a task on settingsObject's responsible event loop in the DOM
    //    manipulation task source to run the following steps:
    // AD-HOC: The processes that host environments in the registration's partition run the task's steps.
    for_each_process_in_partition(registration.key.partition, [&](ServiceWorkerClientConnection const& connection) {
        connection.visit_open_connection([&](auto& client) { client.async_service_worker_update_found(registration.id); });
    });

    // 10. Let installingWorker be registration's installing worker.
    // 11. If the result of running the Should Skip Event algorithm with installingWorker and "install" is false, then:
    if (!should_skip_event("install"sv, worker.set_of_event_types_to_handle)) {
        // 1. Let forceBypassCache be true if job's force bypass cache flag is set, and false otherwise.
        // 2. If the result of running the Run Service Worker algorithm with installingWorker and forceBypassCache is
        //    failure, then:
        //    1. Set installFailed to true.
        // NB: The worker runs, as it ran in Update.

        // 3. Else:
        // 1. Queue a task task on installingWorker's event loop using the DOM manipulation task source to run the
        //    following steps:
        // 2. Wait for task to have executed or been discarded.
        // 3. Wait for the step labeled WaitForAsynchronousExtensions to complete.
        // NB: The worker's process runs the task, and reports to service_worker_did_finish_lifecycle_event() whether
        //     installFailed is true once the step labeled WaitForAsynchronousExtensions completes.
        dispatch_lifecycle_event(worker, ServiceWorkerLifecycleEvent::Install);
        return;
    }

    finish_install(worker, false);
}

// https://w3c.github.io/ServiceWorker/#installation-algorithm
void ServiceWorkerRegistry::finish_install(ServiceWorkerRecord& worker, bool install_failed)
{
    auto job_in_progress = worker.job_in_progress.release_value();
    worker.awaited_step = AwaitedStep::None;
    auto job_queue = m_scope_to_job_queue_map.get(job_in_progress.job_queue_key);
    auto& job = *job_queue->first();
    auto& registration = *registration_by_id(worker.registration_id);

    // AD-HOC: A worker that imported a script the Hub refused fails to install.
    if (worker.refused_a_script)
        install_failed = true;

    // 12. If installFailed is true, then:
    if (install_failed) {
        // AD-HOC: Step 2 runs before step 1, so that the worker has left the registration when its state changes to
        //         "redundant".
        //         https://github.com/w3c/ServiceWorker/issues/1273
        // 2. Run the Update Registration State algorithm passing registration, "installing" and null as the arguments.
        update_registration_state(registration, ServiceWorkerRegistrationSlot::Installing, {});

        // 1. Run the Update Worker State algorithm passing registration's installing worker and "redundant" as the
        //    arguments.
        update_worker_state(worker, ServiceWorkerState::Redundant);
        terminate_service_worker(worker);

        // 3. If newestWorker is null, then remove registration map[(registration's storage key, serialized
        //    registration's scope url)].
        if (!job_in_progress.newest_worker.has_value())
            remove_registration(registration);

        // 4. Invoke Finish Job with job and abort these steps.
        forget_service_worker_if_unused(worker.id);
        finish_job(job_in_progress.job_queue_key, job);
        return;
    }

    // 13. Let map be registration's installing worker's script resource map.
    // 14. Let usedSet be registration's installing worker's set of used scripts.
    // 15. For each url of map:
    //     1. If usedSet does not contain url, then remove map[url].
    // NB: The worker's process prunes its copy of the map once the install event has finished.
    VERIFY(!worker.script_resources_are_stored);
    worker.script_resources.remove_all_matching([&](auto const& script) { return !worker.set_of_used_scripts.contains_slow(script.url); });
    worker.set_of_used_scripts.clear();
    u64 charged_size_of_used_scripts = 0;
    for (auto const& script : worker.script_resources)
        charged_size_of_used_scripts += charged_size_of_script(script);
    set_charged_size_of_scripts(worker, charged_size_of_used_scripts);

    // 16. If registration's waiting worker is not null, then:
    if (registration.waiting_worker.has_value()) {
        auto& waiting_worker = **m_service_workers.get(*registration.waiting_worker);

        // 1. Terminate registration's waiting worker.
        terminate_service_worker(waiting_worker);

        // 2. Run the Update Worker State algorithm passing registration's waiting worker and "redundant" as the
        //    arguments.
        update_worker_state(waiting_worker, ServiceWorkerState::Redundant);
    }
    auto previous_waiting_worker = registration.waiting_worker;

    // 17. Run the Update Registration State algorithm passing registration, "waiting" and registration's installing
    //     worker as the arguments.
    update_registration_state(registration, ServiceWorkerRegistrationSlot::Waiting, registration.installing_worker);

    // 18. Run the Update Registration State algorithm passing registration, "installing" and null as the arguments.
    update_registration_state(registration, ServiceWorkerRegistrationSlot::Installing, {});

    // 19. Run the Update Worker State algorithm passing registration's waiting worker and "installed" as the arguments.
    update_worker_state(worker, ServiceWorkerState::Installed);
    if (previous_waiting_worker.has_value())
        forget_service_worker_if_unused(*previous_waiting_worker);

    // 20. Invoke Finish Job with job.
    finish_job(job_in_progress.job_queue_key, job);

    // 21. Wait for all the tasks queued by Update Worker State invoked in this algorithm to have executed.
    // NB: Each process queues the tasks of the state changes it is told of in the order it is told of them.

    // 22. Invoke Try Activate with registration.
    // NOTE: If Try Activate does not trigger Activate here, Activate is tried again when the last client controlled by
    //       the existing active worker is unloaded, skipWaiting() is asynchronously called, or the extend lifetime
    //       promises for the existing active worker settle.
    try_activate(registration);
}

// https://w3c.github.io/ServiceWorker/#try-activate-algorithm
void ServiceWorkerRegistry::try_activate(Registration& registration)
{
    // 1. If registration's waiting worker is null, return.
    if (!registration.waiting_worker.has_value())
        return;

    // 2. If registration's active worker is not null and registration's active worker's state is "activating", return.
    // NOTE: If the existing active worker is still in activating state, the activation of the waiting worker is
    //       delayed.
    if (registration.active_worker.has_value() && m_service_workers.get(*registration.active_worker).value()->state == ServiceWorkerState::Activating)
        return;

    // 3. Invoke Activate with registration if either of the following is true:
    //    - registration's active worker is null.
    //    - The result of running Service Worker Has No Pending Events with registration's active worker is true, and
    //      no service worker client is using registration or registration's waiting worker's skip waiting flag is set.
    auto const& waiting_worker = **m_service_workers.get(*registration.waiting_worker);
    if (!registration.active_worker.has_value()
        || (service_worker_has_no_pending_events(registration.active_worker) && (!any_service_worker_client_is_using(registration) || waiting_worker.skip_waiting_flag)))
        activate(registration);
}

// https://w3c.github.io/ServiceWorker/#activation-algorithm
void ServiceWorkerRegistry::activate(Registration& registration)
{
    // 1. If registration's waiting worker is null, abort these steps.
    if (!registration.waiting_worker.has_value())
        return;

    // 2. If registration's active worker is not null, then:
    auto previous_active_worker = registration.active_worker;
    if (previous_active_worker.has_value()) {
        auto& active_worker = **m_service_workers.get(*previous_active_worker);

        // 1. Terminate registration's active worker.
        terminate_service_worker(active_worker);

        // 2. Run the Update Worker State algorithm passing registration's active worker and "redundant" as the
        //    arguments.
        update_worker_state(active_worker, ServiceWorkerState::Redundant);
    }

    // 3. Run the Update Registration State algorithm passing registration, "active" and registration's waiting worker
    //    as the arguments.
    update_registration_state(registration, ServiceWorkerRegistrationSlot::Active, registration.waiting_worker);

    // 4. Run the Update Registration State algorithm passing registration, "waiting" and null as the arguments.
    update_registration_state(registration, ServiceWorkerRegistrationSlot::Waiting, {});

    // 5. Run the Update Worker State algorithm passing registration's active worker and "activating" as the arguments.
    // NOTE: Once an active worker is activating, neither a runtime script error nor a force termination of the active
    //       worker prevents the active worker from getting activated.
    auto& active_worker = **m_service_workers.get(*registration.active_worker);
    update_worker_state(active_worker, ServiceWorkerState::Activating);

    // 6. Let matchedClients be a list of service worker clients whose creation URL matches registration's storage key
    //    and registration's scope url.
    // 7. For each client of matchedClients, queue a task on client's responsible event loop, using the DOM manipulation
    //    task source, to run the following substeps:
    //    1. Let readyPromise be client's global object's ServiceWorkerContainer object's ready promise.
    //    2. If readyPromise is null, then continue.
    //    3. If readyPromise is pending, resolve readyPromise with the result of getting the service worker registration
    //       object that represents registration in readyPromise's relevant settings object.
    // NB: The clients whose ready promises are pending have asked for the registration to resolve them with.
    m_ready_requests.remove_all_matching([&](ReadyRequest const& ready_request) {
        if (match_service_worker_registration(ready_request.partition, ready_request.creation_url) != &registration)
            return false;
        ready_request.connection.visit_open_connection([&](auto& client) {
            client.async_service_worker_ready(ready_request.request_id, snapshot_of(registration));
        });
        return true;
    });

    // 8. For each service worker client client who is using registration:
    auto active_worker_descriptor = *descriptor_of(active_worker.id);
    for (auto& client : m_controlled_clients) {
        if (!is_using(client, registration))
            continue;

        // 1. Set client's active worker to registration's active worker.
        client.active_service_worker = active_worker.id;

        // 2. Invoke Notify Controller Change algorithm with client as the argument.
        notify_controller_change(client.id, active_worker_descriptor);
    }
    if (previous_active_worker.has_value())
        forget_service_worker_if_unused(*previous_active_worker);

    // 9. Let activeWorker be registration's active worker.
    dispatch_activate_event(active_worker);
}

// https://w3c.github.io/ServiceWorker/#activation-algorithm
void ServiceWorkerRegistry::dispatch_activate_event(ServiceWorkerRecord& active_worker)
{
    // 10. If the result of running the Should Skip Event algorithm with activeWorker and "activate" is false, then:
    //     1. If the result of running the Run Service Worker algorithm with activeWorker is not failure, then:
    if (!should_skip_event("activate"sv, active_worker.set_of_event_types_to_handle) && run_service_worker(active_worker)) {
        // NB: A worker that was not running gets the event once it runs.
        if (active_worker.awaited_step == AwaitedStep::Restart) {
            active_worker.activate_event_waits_for_run = true;
            return;
        }

        // 1. Queue a task task on activeWorker's event loop using the DOM manipulation task source to run the following
        //    steps:
        // 2. Wait for task to have executed or been discarded.
        // 3. Wait for the step labeled WaitForAsynchronousExtensions to complete.
        // NB: The worker's process runs the task, and reports to service_worker_did_finish_lifecycle_event() once the
        //     step labeled WaitForAsynchronousExtensions completes.
        dispatch_lifecycle_event(active_worker, ServiceWorkerLifecycleEvent::Activate);
        return;
    }

    finish_activate(active_worker);
}

// https://w3c.github.io/ServiceWorker/#activation-algorithm
void ServiceWorkerRegistry::finish_activate(ServiceWorkerRecord& worker)
{
    worker.awaited_step = AwaitedStep::None;

    // 11. Run the Update Worker State algorithm passing registration's active worker and "activated" as the arguments.
    update_worker_state(worker, ServiceWorkerState::Activated);
    stop_workers_of_partitions_without_clients();
}

void ServiceWorkerRegistry::dispatch_lifecycle_event(ServiceWorkerRecord& worker, ServiceWorkerLifecycleEvent event)
{
    worker.awaited_step = event == ServiceWorkerLifecycleEvent::Install ? AwaitedStep::InstallEvent : AwaitedStep::ActivateEvent;
    worker.process->async_dispatch_service_worker_lifecycle_event(event, lifecycle_event_deadline().to_milliseconds());

    // The worker's process ends the event at its deadline. One that does not report the event's end soon after is
    // terminated.
    auto worker_id = worker.id;
    worker.deadline_timer = Core::Timer::create_single_shot(lifecycle_event_deadline() + lifecycle_event_deadline_grace_period, [weak_this = make_weak_ptr(), worker_id] {
        auto* registry = weak_this.ptr();
        if (!registry)
            return;
        if (auto worker = registry->m_service_workers.get(worker_id); worker.has_value())
            registry->terminate_service_worker(**worker);
    });
    worker.deadline_timer->start();
}

void ServiceWorkerRegistry::service_worker_did_finish_lifecycle_event(Web::HTML::WorkerAgentId agent_id, ServiceWorkerLifecycleEvent event, bool succeeded)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker)
        return;
    if (event == ServiceWorkerLifecycleEvent::Install && worker->awaited_step == AwaitedStep::InstallEvent) {
        worker->deadline_timer->stop();
        finish_install(*worker, !succeeded);
    } else if (event == ServiceWorkerLifecycleEvent::Activate && worker->awaited_step == AwaitedStep::ActivateEvent) {
        worker->deadline_timer->stop();
        finish_activate(*worker);
    }
}

// https://w3c.github.io/ServiceWorker/#dom-serviceworkerglobalscope-skipwaiting
void ServiceWorkerRegistry::service_worker_did_call_skip_waiting(Web::HTML::WorkerAgentId agent_id, ServiceWorkerRequestId request_id)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker)
        return;

    // 2. Run the following substeps in parallel:
    // 1. Set service worker's skip waiting flag.
    worker->skip_waiting_flag = true;

    // 2. Invoke Try Activate with service worker's containing service worker registration.
    // NB: Try Activate may terminate service worker and forget its record, so worker is not used after this.
    if (auto* registration = registration_by_id(worker->registration_id))
        try_activate(*registration);

    // 3. Queue a task on service worker's responsible event loop, to resolve promise with undefined.
    // NB: The worker's process queues the task.
    if (auto* running_worker = service_worker_of_agent(agent_id))
        running_worker->process->async_service_worker_skip_waiting_finished(request_id);
}

void ServiceWorkerRegistry::service_worker_did_change_pending_events(Web::HTML::WorkerAgentId agent_id, bool has_pending_events)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker || worker->has_pending_events == has_pending_events)
        return;
    worker->has_pending_events = has_pending_events;
    if (has_pending_events)
        return;
    stop_workers_of_partitions_without_clients();
    pending_events_of_service_worker_ended(worker->registration_id);
}

// https://w3c.github.io/ServiceWorker/#extendableevent-add-lifetime-promise
void ServiceWorkerRegistry::pending_events_of_service_worker_ended(ServiceWorkerRegistrationId registration_id)
{
    // 5.2. If event's pending promises count is 0, then:
    // 1. Let registration be the current global object's associated service worker's containing service worker
    //    registration.
    auto* registration = registration_by_id(registration_id);
    if (!registration)
        return;

    // 2. If registration is unregistered, invoke Try Clear Registration with registration.
    if (is_unregistered(*registration)) {
        try_clear_registration(*registration);
        return;
    }

    // 3. If registration is not null, invoke Try Activate with registration.
    try_activate(*registration);
}

// https://w3c.github.io/ServiceWorker/#service-worker-postmessage-options
void ServiceWorkerRegistry::post_message_to_service_worker(ServiceWorkerClientEnvironment const& client, ServiceWorkerClientSnapshot source, ServiceWorkerId service_worker_id, Web::HTML::SerializedTransferRecord message)
{
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);
    if (!partition.has_value())
        return;

    // NB: The source's id is that of the canonical record of the environment that sent the message.
    source.id = client.settings.id();

    // 2. Let incumbentSettings be the incumbent settings object.
    // 6.2.2. Let origin be incumbentSettings's origin.
    dispatch_message_event(*partition, service_worker_id, move(source), client.settings.origin(), move(message));
}

void ServiceWorkerRegistry::service_worker_did_post_message_to_service_worker(Web::HTML::WorkerAgentId agent_id, ServiceWorkerId service_worker_id, Web::HTML::SerializedTransferRecord message)
{
    auto* sender = service_worker_of_agent(agent_id);
    if (!sender)
        return;

    // 6.2.1. Let source be determined by switching on the type of incumbentGlobal:
    //        ServiceWorkerGlobalScope
    //            The result of getting the service worker object that represents incumbentGlobal's service worker in
    //            the relevant settings object of serviceWorker's global object.
    // NB: The service worker's process gets the object from the descriptor.
    auto source = ServiceWorkerDescriptor { .id = sender->id, .script_url = sender->script_url, .state = sender->state };
    auto origin = sender->partition.storage_key.origin;
    dispatch_message_event(sender->partition, service_worker_id, move(source), origin, move(message));
}

// https://w3c.github.io/ServiceWorker/#service-worker-postmessage-options
void ServiceWorkerRegistry::dispatch_message_event(Partition const& sender_partition, ServiceWorkerId service_worker_id, ServiceWorkerMessageSource source, URL::Origin const& origin, Web::HTML::SerializedTransferRecord message)
{
    // 1. Let serviceWorker be the service worker represented by this.
    auto worker = m_service_workers.get(service_worker_id);
    if (!worker.has_value())
        return;
    auto& service_worker = **worker;

    // AD-HOC: Only an environment in the partition of the worker's registration can have an object for the worker.
    if (service_worker.partition != sender_partition)
        return;

    // 5. If the result of running the Should Skip Event algorithm with "message" and serviceWorker is true, then
    //    return.
    // NB: The set of event types to handle is empty until the service worker's script was evaluated for the first
    //     time. A message that the script posts to its own service worker waits for that.
    if (service_worker.awaited_step == AwaitedStep::Start) {
        service_worker.messages_waiting_for_run.append({ move(source), origin, move(message) });
        return;
    }
    if (should_skip_event("message"sv, service_worker.set_of_event_types_to_handle))
        return;

    // 6. Run these substeps in parallel:
    //    1. If the result of running the Run Service Worker algorithm with serviceWorker is failure, then return.
    if (!run_service_worker(service_worker))
        return;
    if (service_worker.awaited_step == AwaitedStep::Restart) {
        service_worker.messages_waiting_for_run.append({ move(source), origin, move(message) });
        return;
    }

    //    2. Queue a task on the DOM manipulation task source to run the following steps:
    // NB: The worker's process queues the task, and ends the event at its deadline.
    service_worker.process->async_dispatch_service_worker_message_event(move(source), origin, move(message), lifecycle_event_deadline().to_milliseconds());
}

// https://w3c.github.io/ServiceWorker/#client-postmessage-options
void ServiceWorkerRegistry::service_worker_did_post_message_to_client(Web::HTML::WorkerAgentId agent_id, String const& client_id, Web::HTML::SerializedTransferRecord message)
{
    auto* service_worker = service_worker_of_agent(agent_id);
    if (!service_worker)
        return;

    // 4.1. Let targetClient be null.
    Optional<ServiceWorkerClientConnection> target_connection;
    Optional<Web::HTML::EnvironmentId> target_client;

    // 4.2. For each service worker client client:
    //      1. If client is the contextObject's service worker client, set targetClient to client, and break.
    // AD-HOC: Only a client in the partition of the worker's registration can be one the worker has a Client object
    //         for.
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (&client.session() != &m_session)
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            page.for_each_hosted_environment([&](CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor) {
                if (settings.id().to_string() != client_id || partition_of(settings, has_cross_site_ancestor) != service_worker->partition)
                    return IterationDecision::Continue;
                target_connection = ServiceWorkerClientConnection { client };
                target_client = settings.id();
                return IterationDecision::Break;
            });
            return target_client.has_value() ? IterationDecision::Break : IterationDecision::Continue;
        });
        return target_client.has_value() ? IterationDecision::Break : IterationDecision::Continue;
    });
    if (!target_client.has_value()) {
        WorkerAgentManager::the().for_each_agent_environment([&](WebWorkerClient& client, CanonicalWorkerEnvironmentSettingsObject const& settings, BrowsingSession const* session, Web::HTML::AgentType agent_type) {
            if (target_client.has_value() || agent_type == Web::HTML::AgentType::ServiceWorker || session != &m_session)
                return;
            if (settings.id().to_string() != client_id || partition_of(settings, settings.has_cross_site_ancestor()) != service_worker->partition)
                return;
            target_connection = ServiceWorkerClientConnection { client };
            target_client = settings.id();
        });
    }

    // 4.3. If targetClient is null, return.
    if (!target_client.has_value())
        return;

    // 4.4. Let destination be the ServiceWorkerContainer object whose associated service worker client is targetClient.
    // 4.5. Add a task that runs the following steps to destination's client message queue:
    // NB: The target client's process adds the task.
    auto source = ServiceWorkerDescriptor { .id = service_worker->id, .script_url = service_worker->script_url, .state = service_worker->state };
    target_connection->visit_open_connection([&](auto& client) {
        client.async_service_worker_message_to_client(*target_client, source, service_worker->partition.storage_key.origin, move(message));
    });
}

void ServiceWorkerRegistry::start_heartbeat(ServiceWorkerRecord& worker)
{
    auto worker_id = worker.id;
    worker.heartbeat_timer = Core::Timer::create_repeating(heartbeat_interval(), [weak_this = make_weak_ptr(), worker_id] {
        auto* registry = weak_this.ptr();
        if (!registry)
            return;
        if (auto worker = registry->m_service_workers.get(worker_id); worker.has_value())
            registry->send_heartbeat(**worker);
    });
    worker.heartbeat_timer->start();
}

void ServiceWorkerRegistry::send_heartbeat(ServiceWorkerRecord& worker)
{
    // A worker that has yet to report that it runs has the deadline of its start.
    if (!worker.process || first_is_one_of(worker.awaited_step, AwaitedStep::Start, AwaitedStep::Restart))
        return;

    // The event loop of a worker that did not respond to the last heartbeat is stuck.
    if (worker.unanswered_heartbeat.has_value()) {
        dbgln("Service worker {} did not respond to a heartbeat, stopping it", worker.script_url);
        terminate_service_worker(worker);
        return;
    }
    worker.unanswered_heartbeat = ++m_next_heartbeat_id;
    worker.process->async_service_worker_heartbeat(*worker.unanswered_heartbeat);
}

void ServiceWorkerRegistry::service_worker_did_respond_to_heartbeat(Web::HTML::WorkerAgentId agent_id, u64 heartbeat_id)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (worker && worker->unanswered_heartbeat == heartbeat_id)
        worker->unanswered_heartbeat = {};
}

void ServiceWorkerRegistry::terminate_service_worker_for_testing(ServiceWorkerId service_worker_id, bool kill_process)
{
    auto worker = m_service_workers.get(service_worker_id);
    if (!worker.has_value() || !(*worker)->process)
        return;
    if (!kill_process) {
        terminate_service_worker(**worker);
        return;
    }
    // The worker stops as it does when its process crashes, once its connection closes.
    auto& process = *(*worker)->process;
    if (!WorkerAgentManager::the().runs_alone_in_its_host(process)) {
        dbgln("Not killing the process of a service worker that shares it");
        return;
    }
    if (auto result = Application::process_manager().terminate_child(process.host()->child_id(), Core::Process::TerminationMode::Forceful); result.is_error())
        dbgln("Unable to kill a service worker process: {}", result.error());
}

bool ServiceWorkerRegistry::has_client_in_partition(Partition const& partition) const
{
    // The reserved client of a navigation that the Hub fetches has no environment settings object yet, but is a
    // client of the worker whose registration it uses.
    for (auto const& client : m_controlled_clients) {
        if (auto worker = m_service_workers.get(client.active_service_worker); worker.has_value() && (*worker)->partition == partition)
            return true;
    }

    bool has_client = false;
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (&client.session() != &m_session)
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            page.for_each_hosted_environment([&](CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor) {
                has_client = partition_of(settings, has_cross_site_ancestor) == partition;
                return has_client ? IterationDecision::Break : IterationDecision::Continue;
            });
            return has_client ? IterationDecision::Break : IterationDecision::Continue;
        });
        return has_client ? IterationDecision::Break : IterationDecision::Continue;
    });
    if (has_client)
        return true;
    WorkerAgentManager::the().for_each_agent_environment([&](WebWorkerClient&, CanonicalWorkerEnvironmentSettingsObject const& settings, BrowsingSession const* session, Web::HTML::AgentType agent_type) {
        if (agent_type != Web::HTML::AgentType::ServiceWorker && session == &m_session && partition_of(settings, settings.has_cross_site_ancestor()) == partition)
            has_client = true;
    });
    return has_client;
}

// A running worker keeps running while a client in its partition exists, and stops a while after the last one goes
// away. A worker that has pending events keeps running until they end.
void ServiceWorkerRegistry::stop_workers_of_partitions_without_clients()
{
    Vector<Partition> partitions_with_running_workers;
    for (auto const& [id, worker] : m_service_workers) {
        if (worker->process && !partitions_with_running_workers.contains_slow(worker->partition))
            partitions_with_running_workers.append(worker->partition);
    }

    for (auto const& partition : partitions_with_running_workers) {
        auto termination = m_partition_terminations.find_if([&](auto const& termination) { return termination.partition == partition; });
        if (has_client_in_partition(partition)) {
            if (termination != m_partition_terminations.end())
                m_partition_terminations.remove(termination.index());
            continue;
        }
        if (termination != m_partition_terminations.end())
            continue;
        auto timer = Core::Timer::create_single_shot(termination_delay(), [weak_this = make_weak_ptr(), partition] {
            if (auto* registry = weak_this.ptr())
                registry->stop_idle_workers_of_partition(partition);
        });
        timer->start();
        m_partition_terminations.append({ partition, move(timer) });
    }
}

void ServiceWorkerRegistry::stop_idle_workers_of_partition(Partition const& partition)
{
    m_partition_terminations.remove_all_matching([&](auto& termination) {
        if (termination.partition != partition)
            return false;
        Core::deferred_invoke([timer = termination.timer] { });
        return true;
    });
    if (has_client_in_partition(partition))
        return;

    Vector<ServiceWorkerId> idle_workers;
    bool has_busy_worker = false;
    for (auto const& [id, worker] : m_service_workers) {
        if (worker->partition != partition || !worker->process)
            continue;
        if (worker->awaited_step == AwaitedStep::None && !worker->has_pending_events)
            idle_workers.append(id);
        else
            has_busy_worker = true;
    }
    for (auto id : idle_workers) {
        if (auto worker = m_service_workers.get(id); worker.has_value())
            terminate_service_worker(**worker);
    }

    // A worker that was busy stops once it is idle, which the next timer checks.
    if (has_busy_worker)
        stop_workers_of_partitions_without_clients();
}

// https://w3c.github.io/ServiceWorker/#navigation-preload-manager
void ServiceWorkerRegistry::navigation_preload(ServiceWorkerClientEnvironment const& client, ServiceWorkerRequestId request_id, ServiceWorkerRegistrationId registration_id, ServiceWorkerNavigationPreloadOperation operation, ByteString header_value)
{
    // 1. Let registration be this's associated service worker registration.
    // AD-HOC: Only an environment in the partition of the registration can have an object for it. The methods reject
    //         for a registration that was cleared, getState() too.
    auto* registration = registration_by_id(registration_id);
    if (registration && partition_of(client.settings, client.has_cross_site_ancestor) != registration->key.partition)
        registration = nullptr;

    // https://w3c.github.io/ServiceWorker/#navigation-preload-manager-setheadervalue
    // 2. If value is not a header value, return a promise rejected with a TypeError.
    // NB: The client's process rejects the promise. A value that it sends nonetheless would become part of the request
    //     that preloads a navigation.
    if (operation == ServiceWorkerNavigationPreloadOperation::SetHeaderValue && !HTTP::is_header_value(header_value))
        registration = nullptr;

    Optional<ServiceWorkerNavigationPreloadState> state;
    if (registration && operation == ServiceWorkerNavigationPreloadOperation::GetState) {
        // https://w3c.github.io/ServiceWorker/#navigation-preload-manager-getstate
        // 2.2. Let state be a new NavigationPreloadState dictionary.
        // 2.3. If registration's navigation preload enabled flag is set, set state["enabled"] to true.
        // 2.4. Set state["headerValue"] to registration's navigation preload header value.
        state = ServiceWorkerNavigationPreloadState { .enabled = registration->navigation_preload_enabled, .header_value = registration->navigation_preload_header_value };
    } else if (registration && registration->active_worker.has_value()) {
        // https://w3c.github.io/ServiceWorker/#navigation-preload-manager-enable
        // 2.2. If registration's active worker is null, queue a task on promise's relevant settings object's
        //      responsible event loop, using the DOM manipulation task source, to reject promise with an
        //      "InvalidStateError" DOMException, and abort these steps.
        switch (operation) {
        case ServiceWorkerNavigationPreloadOperation::Enable:
            // 2.3. Set registration's navigation preload enabled flag.
            registration->navigation_preload_enabled = true;
            break;
        case ServiceWorkerNavigationPreloadOperation::Disable:
            // https://w3c.github.io/ServiceWorker/#navigation-preload-manager-disable
            // 2.3. Unset registration's navigation preload enabled flag.
            registration->navigation_preload_enabled = false;
            break;
        case ServiceWorkerNavigationPreloadOperation::SetHeaderValue:
            // https://w3c.github.io/ServiceWorker/#navigation-preload-manager-setheadervalue
            // 4.3. Set registration's navigation preload header value to value.
            registration->navigation_preload_header_value = move(header_value);
            break;
        case ServiceWorkerNavigationPreloadOperation::GetState:
            VERIFY_NOT_REACHED();
        }
        schedule_storing(*registration);
        state = ServiceWorkerNavigationPreloadState {};
    }

    // NB: The client's process resolves the promise with the state, or rejects it when there is none.
    client.connection.visit_open_connection([&](auto& connection) {
        connection.async_navigation_preload_settled(request_id, state);
    });
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
void ServiceWorkerRegistry::connect_fetch_channel(ServiceWorkerClientConnection const& requester, ServiceWorkerRequestId request_id, Web::HTML::EnvironmentId const& client_id, ServiceWorkerId worker_id)
{
    auto reply = [&](bool should_skip_fetch_events, Optional<IPC::TransportHandle> handle) {
        requester.visit_open_connection([&](auto& client) { client.async_service_worker_fetch_channel_ready(request_id, should_skip_fetch_events, move(handle)); });
    };

    // NB: A client's controller may have changed since its process asked.
    auto worker = m_service_workers.get(worker_id);
    if (!is_active_service_worker_of_hosted_client(requester, client_id, worker_id) || !worker.has_value()) {
        reply(false, {});
        return;
    }

    // 11. If the result of running the Should Skip Event algorithm with "fetch" and activeWorker is true, then:
    //     2. Return null.
    // NB: The client's process returns null for the fetch events of this service worker from here on.
    if (should_skip_event("fetch"sv, (*worker)->set_of_event_types_to_handle)) {
        reply(true, {});
        return;
    }

    // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
    //     handleFetchFailed to true.
    if (!run_service_worker(**worker)) {
        reply(false, {});
        return;
    }

    auto channel = IPC::TransportHandle::create_pair();
    if (channel.is_error()) {
        dbgln("Unable to create a service worker fetch channel: {}", channel.error());
        reply(false, {});
        return;
    }

    // 17.4.8. If client is not null, initialize e's clientId attribute to client's id.
    // NB: The client of the request for a worker's script is the environment settings object that started the worker.
    //     The requests that the worker makes once it runs have the worker as their client.
    Optional<Web::HTML::EnvironmentId> script_request_client_id;
    for_each_hosted_client([&](HostedClient const& hosted_client) {
        if (hosted_client.settings.id() != client_id)
            return IterationDecision::Continue;
        script_request_client_id = hosted_client.outside_settings_id;
        return IterationDecision::Break;
    });
    (*worker)->process->async_connect_service_worker_fetch_channel(move(channel.value().first), client_id, move(script_request_client_id));
    reply(false, move(channel.value().second));
}

u64 ServiceWorkerRegistry::storage_usage(ServiceWorkerClientEnvironment const& client)
{
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);
    if (!partition.has_value())
        return 0;

    return m_cache_storage.usage(*partition);
}

void ServiceWorkerRegistry::cache_objects_were_released(Web::HTML::EnvironmentId const& client, ReadonlySpan<Web::ServiceWorker::CacheId> caches)
{
    m_cache_storage.client_released_cache_objects(client, caches);
}

// https://w3c.github.io/ServiceWorker/#cachestorage-interface
void ServiceWorkerRegistry::cache_storage_operation(ServiceWorkerClientEnvironment const& client, u64 request_id, Web::ServiceWorker::CacheStorageRequest const& request)
{
    auto reply = [&](Web::ServiceWorker::CacheStorageResult const& result) {
        client.connection.visit_open_connection([&](auto& connection) { connection.async_cache_storage_operation_finished(request_id, result); });
    };

    // https://w3c.github.io/ServiceWorker/#relevant-name-to-cache-map
    // The relevant name to cache map for a CacheStorage object is the name to cache map associated with the result of
    // running obtain a local storage bottle map with the object's relevant settings object and "caches".
    // AD-HOC: The caches are keyed by the partition of the client, as its registrations are.
    // NB: The client's process runs the other steps of the method, and settles its promise with the result.
    // AD-HOC: A client for which obtaining a storage key fails is denied access with a "SecurityError" DOMException.
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);
    if (!partition.has_value()) {
        reply(Web::ServiceWorker::CacheStorageError::SecurityError);
        return;
    }
    reply(m_cache_storage.perform(*partition, client.settings.id(), request));
}

bool ServiceWorkerRegistry::is_active_service_worker_of_hosted_client(ServiceWorkerClientConnection const& requester, Web::HTML::EnvironmentId const& client_id, ServiceWorkerId worker_id) const
{
    auto client = m_controlled_clients.find_if([&](ControlledClient const& client) { return client.id == client_id; });
    if (client == m_controlled_clients.end() || client->active_service_worker != worker_id)
        return false;
    bool requester_hosts_client = false;
    for_each_hosted_client([&](HostedClient const& hosted_client) {
        requester_hosts_client = hosted_client.settings.id() == client_id && hosted_client.connection.identity() == requester.identity();
        return requester_hosts_client ? IterationDecision::Break : IterationDecision::Continue;
    });
    return requester_hosts_client;
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void ServiceWorkerRegistry::client_did_fetch_subresource(ServiceWorkerClientConnection const& requester, Web::HTML::EnvironmentId const& client_id, ServiceWorkerId worker_id)
{
    // 10.1. If client's active service worker is non-null, set registration to client's active service worker's
    //       containing service worker registration.
    auto worker = m_service_workers.get(worker_id);
    if (!is_active_service_worker_of_hosted_client(requester, client_id, worker_id) || !worker.has_value())
        return;
    auto* registration = registration_by_id((*worker)->registration_id);
    if (!registration || is_unregistered(*registration))
        return;

    // 12. Let shouldSoftUpdate be true if any of the following are true, and false otherwise:
    //     - request is a non-subresource request.
    //     - request is a subresource request and registration is stale.
    // NB: The client's process handles the fetch of a subresource request without this process. It says now and then
    //     that it fetches subresource requests that the worker handles, which is when the registration is checked.
    if (is_stale(*registration))
        schedule_soft_update(*registration);
}

// https://w3c.github.io/ServiceWorker/#clients-claim
void ServiceWorkerRegistry::service_worker_did_request_claim(Web::HTML::WorkerAgentId agent_id, ServiceWorkerRequestId request_id)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker)
        return;
    auto worker_id = worker->id;
    auto* registration = registration_by_id(worker->registration_id);

    // 1. If the service worker is not an active worker, return a promise rejected with an "InvalidStateError"
    //    DOMException.
    // NB: The worker's process checks this before it asks, and the worker may have stopped being one since.
    if (!registration || registration->active_worker != worker_id) {
        worker->process->async_service_worker_claim_finished(request_id, false);
        return;
    }

    // 3. Run the following substeps in parallel:
    //    1. For each service worker client client where the result of running obtain a storage key given client equals
    //       the service worker's containing service worker registration's storage key:
    // AD-HOC: Only the clients in the partition of the worker's registration are clients of the worker.
    struct CreationURL {
        Web::HTML::EnvironmentId client;
        Optional<URL::URL> url;
        Optional<Web::HTML::EnvironmentId> creator;
    };
    Vector<CreationURL> creation_urls;
    for_each_hosted_client([&](HostedClient const& client) {
        creation_urls.append({ client.settings.id(), client.settings.creation_url(), client.outside_settings_id });
        return IterationDecision::Continue;
    });
    auto creation_url_to_match = [&](HostedClient const& client) {
        auto url = client.settings.creation_url();
        auto creator = client.outside_settings_id;
        while (url.has_value() && url->scheme() == "blob"sv && creator.has_value()) {
            auto creation_url_of_creator = creation_urls.find_if([&](auto const& candidate) { return candidate.client == *creator; });
            if (creation_url_of_creator == creation_urls.end())
                break;
            url = creation_url_of_creator->url;
            creator = creation_url_of_creator->creator;
        }
        return url;
    };

    Vector<Web::HTML::EnvironmentId> clients_to_claim;
    for_each_hosted_client([&](HostedClient const& client) {
        if (partition_of(client.settings, client.has_cross_site_ancestor) != worker->partition)
            return IterationDecision::Continue;

        // 1. If client's execution ready flag is unset or client's discarded flag is set, continue.
        // NB: A client that is discarded is not hosted.
        if (!client.settings.execution_ready_flag())
            return IterationDecision::Continue;

        // 2. If client is not a secure context, continue.
        // FIXME: Check whether the client is a secure context, rather than whether its origin is potentially
        //        trustworthy.
        if (Web::SecureContexts::is_origin_potentially_trustworthy(client.settings.origin()) != Web::SecureContexts::Trustworthiness::PotentiallyTrustworthy)
            return IterationDecision::Continue;

        // 3. Let storage key be the result of running obtain a storage key given client.
        // 4. Let registration be the result of running Match Service Worker Registration given storage key and client's
        //    creation URL.
        // AD-HOC: A worker whose creation URL is a blob URL is matched by the creation URL of the client that created
        //         it, matching other engines. Such a worker takes the active service worker of that client.
        auto creation_url = creation_url_to_match(client);
        if (!creation_url.has_value())
            return IterationDecision::Continue;
        auto* matched_registration = match_service_worker_registration(worker->partition, *creation_url);

        // 5. If registration is not the service worker's containing service worker registration, continue.
        // NOTE: registration will be null if the service worker's containing service worker registration is
        //       unregistered.
        if (matched_registration != registration)
            return IterationDecision::Continue;

        // 6. If client's active service worker is not the service worker, then:
        auto controlled_client = m_controlled_clients.find_if([&](ControlledClient const& controlled_client) { return controlled_client.id == client.settings.id(); });
        if (controlled_client == m_controlled_clients.end() || controlled_client->active_service_worker != worker_id)
            clients_to_claim.append(client.settings.id());
        return IterationDecision::Continue;
    });

    auto descriptor = *descriptor_of(worker_id);
    for (auto const& client : clients_to_claim) {
        // 1. Invoke Handle Service Worker Client Unload with client as the argument.
        handle_service_worker_client_unload(client);

        // 2. Set client's active service worker to service worker.
        m_controlled_clients.append(ControlledClient {
            .id = client,
            .active_service_worker = worker_id,
        });

        // 3. Invoke Notify Controller Change algorithm with client as the argument.
        notify_controller_change(client, descriptor);
    }

    //    2. Queue a task on promise's relevant settings object's responsible event loop using the DOM manipulation task
    //       source to resolve promise with undefined.
    // NB: The worker's process queues the task.
    if (auto worker_record = m_service_workers.get(worker_id); worker_record.has_value() && (*worker_record)->process)
        (*worker_record)->process->async_service_worker_claim_finished(request_id, true);
}

void ServiceWorkerRegistry::service_worker_did_request_clients(Web::HTML::WorkerAgentId agent_id, ServiceWorkerRequestId request_id, String const& client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType type)
{
    request_clients(agent_id, request_id, client_id, is_get, include_uncontrolled, type, false);
}

void ServiceWorkerRegistry::request_clients(Web::HTML::WorkerAgentId agent_id, ServiceWorkerRequestId request_id, String const& client_id, bool is_get, bool include_uncontrolled, Web::Bindings::ClientType type, bool is_client_navigation)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker)
        return;
    using Web::Bindings::ClientType;

    // https://w3c.github.io/ServiceWorker/#clients-get
    // 2.1.2. Wait for either client's execution ready flag to be set or for client's discarded flag to be set.
    // NB: The request runs again once the flag of the client that it names is set, and matches no client once the
    //     client is discarded. A reserved client that uses a registration of the worker's partition is such a client
    //     before a window's environment settings object takes it over.
    if (is_get) {
        auto names_a_client_that_is_not_execution_ready = any_of(m_controlled_clients, [&](ControlledClient const& client) {
            if (client.id.to_string() != client_id || !ReservedClientLifetime::is_reserved(client.id))
                return false;
            auto controller = m_service_workers.get(client.active_service_worker);
            return controller.has_value() && (*controller)->partition == worker->partition;
        });
        for_each_hosted_client([&](HostedClient const& client) {
            if (client.settings.id().to_string() != client_id)
                return IterationDecision::Continue;
            if (!client.settings.execution_ready_flag() && partition_of(client.settings, client.has_cross_site_ancestor) == worker->partition)
                names_a_client_that_is_not_execution_ready = true;
            return IterationDecision::Break;
        });
        if (names_a_client_that_is_not_execution_ready) {
            m_clients_gets_waiting_for_execution_ready.append({ .agent_id = agent_id, .request_id = request_id, .client_id = client_id, .is_client_navigation = is_client_navigation });
            return;
        }
    }

    ClientsRequest request {
        .id = ++m_next_clients_request_id,
        .worker_id = worker->id,
        .request_id = request_id,
        .is_get = is_get,
        .is_client_navigation = is_client_navigation,
        .clients = {},
        .timeout = {},
    };

    // 2.2. For each service worker client client where the result of running obtain a storage key given client equals
    //      the associated service worker's containing service worker registration's storage key:
    // AD-HOC: Only the clients in the partition of the worker's registration are clients of the worker.
    //     3. If options["includeUncontrolled"] is false, and if client's active service worker is not the associated
    //        service worker, continue.
    // NB: get() matches a client of the id, controlled or not.
    auto matches = [&](Web::HTML::EnvironmentId const& id, ClientType client_type) {
        if (is_get)
            return id.to_string() == client_id;
        if (!include_uncontrolled && !any_of(m_controlled_clients, [&](ControlledClient const& client) { return client.id == id && client.active_service_worker == worker->id; }))
            return false;
        // 2.5.1. If options["type"] is "window" or "all", and client is not an environment settings object or is a
        //        window client, then:
        // 2.5.2. Else if options["type"] is "worker" or "all" and client is a dedicated worker client, or
        //        options["type"] is "sharedworker" or "all" and client is a shared worker client, then:
        return first_is_one_of(type, client_type, ClientType::All);
    };

    // NB: The process that hosts a client describes what only it knows of the client.
    auto ask = [&](ServiceWorkerClientConnection const& connection, Vector<Web::HTML::EnvironmentId> clients, auto send) {
        auto query_id = ++m_next_clients_query_id;
        send(query_id, clients);
        m_clients_queries.append({ .id = query_id, .request_id = request.id, .process = connection.identity(), .clients = move(clients) });
    };
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (&client.session() != &m_session)
            return IterationDecision::Continue;
        client.for_each_page([&](WebContentPage& page) {
            Vector<Web::HTML::EnvironmentId> ids;
            page.for_each_hosted_environment([&](CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor) {
                if (partition_of(settings, has_cross_site_ancestor) != worker->partition || !matches(settings.id(), ClientType::Window))
                    return IterationDecision::Continue;
                auto navigable = page.navigable_of_hosted_environment(settings.id());
                request.clients.append({
                    .id = settings.id(),
                    .type = ClientType::Window,
                    .creation_order = settings.creation_order(),
                    .last_focus_order = navigable.has_value() ? navigable->last_focus_order() : 0,
                    .snapshot = {},
                });
                ids.append(settings.id());
                return IterationDecision::Continue;
            });
            if (ids.is_empty())
                return IterationDecision::Continue;
            ask(ServiceWorkerClientConnection { client }, move(ids), [&](u64 query_id, auto const& clients) {
                client.async_request_service_worker_client_snapshots(page.id(), query_id, clients);
            });
            return IterationDecision::Continue;
        });
        return IterationDecision::Continue;
    });
    WorkerAgentManager::the().for_each_agent_environment([&](WebWorkerClient& client, CanonicalWorkerEnvironmentSettingsObject const& settings, BrowsingSession const* session, Web::HTML::AgentType agent_type) {
        if (agent_type == Web::HTML::AgentType::ServiceWorker || session != &m_session)
            return;
        auto client_type = agent_type == Web::HTML::AgentType::SharedWorker ? ClientType::Sharedworker : ClientType::Worker;
        if (partition_of(settings, settings.has_cross_site_ancestor()) != worker->partition || !matches(settings.id(), client_type))
            return;
        request.clients.append({
            .id = settings.id(),
            .type = client_type,
            .creation_order = settings.creation_order(),
            .last_focus_order = 0,
            .snapshot = {},
        });
        ask(ServiceWorkerClientConnection { client }, Vector { settings.id() }, [&](u64 query_id, auto const& clients) {
            client.async_request_service_worker_client_snapshots(query_id, clients);
        });
    });

    // NB: A process whose event loop is stuck does not keep the worker waiting.
    auto clients_request_id = request.id;
    request.timeout = Core::Timer::create_single_shot(AK::Duration::from_seconds(5), [weak_this = make_weak_ptr(), clients_request_id] {
        if (auto* registry = weak_this.ptr())
            registry->finish_clients_request(clients_request_id);
    });
    request.timeout->start();
    m_clients_requests.append(move(request));
    finish_clients_request_if_described(clients_request_id);
}

void ServiceWorkerRegistry::client_did_provide_service_worker_client_snapshots(u64 query_id, ServiceWorkerClientConnection const& provider, Vector<ServiceWorkerClientSnapshot> snapshots)
{
    auto query_index = m_clients_queries.find_first_index_if([&](auto const& query) { return query.id == query_id && query.process == provider.identity(); });
    if (!query_index.has_value())
        return;
    auto query = m_clients_queries.take(*query_index);
    auto request = m_clients_requests.find_if([&](auto const& request) { return request.id == query.request_id; });
    if (request == m_clients_requests.end())
        return;

    for (auto& snapshot : snapshots) {
        if (!query.clients.contains_slow(snapshot.id))
            continue;
        for (auto& client : request->clients) {
            if (client.id == snapshot.id)
                client.snapshot = move(snapshot);
        }
    }
    finish_clients_request_if_described(query.request_id);
}

void ServiceWorkerRegistry::finish_clients_request_if_described(u64 clients_request_id)
{
    auto waits_for_a_process = any_of(m_clients_queries, [&](auto const& query) { return query.request_id == clients_request_id; });
    if (!waits_for_a_process)
        finish_clients_request(clients_request_id);
}

void ServiceWorkerRegistry::finish_clients_request(u64 clients_request_id)
{
    auto index = m_clients_requests.find_first_index_if([&](auto const& request) { return request.id == clients_request_id; });
    if (!index.has_value())
        return;
    auto request = m_clients_requests.take(*index);
    m_clients_queries.remove_all_matching([&](auto const& query) { return query.request_id == clients_request_id; });
    if (request.timeout) {
        request.timeout->stop();
        Core::deferred_invoke([timer = move(request.timeout)] { });
    }

    // NB: A client that its process did not describe is not one that the request matches.
    request.clients.remove_all_matching([](auto const& client) { return !client.snapshot.has_value(); });

    // 2.6.4. Sort clientObjects such that:
    //        - WindowClient objects whose browsing context has been focused are placed first, sorted in the most
    //          recently focused order.
    //        - WindowClient objects whose browsing context has never been focused are placed next, sorted in their
    //          service worker client's creation order.
    //        - Client objects whose associated service worker client is a worker client are placed next, sorted in
    //          their service worker client's creation order.
    auto group_of = [](auto const& client) {
        if (client.type != Web::Bindings::ClientType::Window)
            return 2;
        return client.last_focus_order > 0 ? 0 : 1;
    };
    quick_sort(request.clients, [&](auto const& a, auto const& b) {
        if (group_of(a) != group_of(b))
            return group_of(a) < group_of(b);
        if (group_of(a) == 0 && a.last_focus_order != b.last_focus_order)
            return a.last_focus_order > b.last_focus_order;
        return a.creation_order < b.creation_order;
    });

    Vector<ServiceWorkerClientSnapshot> clients;
    for (auto& client : request.clients) {
        // NB: The id and the type are those of this process's own record, not those that the client's process reported.
        client.snapshot->id = client.id;
        client.snapshot->type = client.type;
        clients.append(client.snapshot.release_value());
    }

    auto worker = m_service_workers.get(request.worker_id);
    if (!worker.has_value() || !(*worker)->process)
        return;
    if (request.is_client_navigation) {
        Optional<ServiceWorkerClientSnapshot> window_client;
        if (!clients.is_empty())
            window_client = move(clients.first());
        (*worker)->process->async_service_worker_client_navigated(request.request_id, {}, window_client);
        return;
    }
    (*worker)->process->async_service_worker_clients_matched(request.request_id, clients);
}

// https://w3c.github.io/ServiceWorker/#client-navigate
void ServiceWorkerRegistry::service_worker_did_request_client_navigation(Web::HTML::WorkerAgentId agent_id, ServiceWorkerRequestId request_id, String const& client_id, URL::URL const& url)
{
    auto* worker = service_worker_of_agent(agent_id);
    if (!worker || !worker->process)
        return;

    // 4. If this's associated service worker client's active service worker is not this's relevant global object's
    //    service worker, return a promise rejected with a TypeError.
    // AD-HOC: Only a client in the partition of the worker's registration can be one the worker has a WindowClient
    //         object for.
    auto is_controlled_by_worker = any_of(m_controlled_clients, [&](ControlledClient const& client) {
        return !ReservedClientLifetime::is_reserved(client.id) && client.id.to_string() == client_id && client.active_service_worker == worker->id;
    });
    Optional<ClientNavigation> navigation;
    if (is_controlled_by_worker) {
        WebContentClient::for_each_client([&](WebContentClient& client) {
            if (&client.session() != &m_session)
                return IterationDecision::Continue;
            client.for_each_page([&](WebContentPage& page) {
                page.for_each_hosted_environment([&](CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor) {
                    if (settings.id().to_string() != client_id || partition_of(settings, has_cross_site_ancestor) != worker->partition)
                        return IterationDecision::Continue;
                    auto navigable = page.navigable_of_hosted_environment(settings.id());
                    if (!navigable.has_value())
                        return IterationDecision::Break;
                    navigation = ClientNavigation {
                        .id = ++m_next_client_navigation_id,
                        .worker_id = worker->id,
                        .request_id = request_id,
                        .navigable = navigable->make_weak_ptr(),
                        .client_process = ServiceWorkerClientConnection { client }.identity(),
                        .worker_origin = worker->script_url.origin(),
                        .started_navigation_id = {},
                    };
                    client.async_navigate_service_worker_client(page.id(), navigation->id, settings.id(), url);
                    return IterationDecision::Break;
                });
                return navigation.has_value() ? IterationDecision::Break : IterationDecision::Continue;
            });
            return navigation.has_value() ? IterationDecision::Break : IterationDecision::Continue;
        });
    }
    if (!navigation.has_value()) {
        worker->process->async_service_worker_client_navigated(request_id, ServiceWorkerJobError::TypeError, {});
        return;
    }
    m_client_navigations.append(navigation.release_value());
}

void ServiceWorkerRegistry::client_did_navigate_service_worker_client(u64 navigation_id, ServiceWorkerClientConnection const& provider, Optional<ServiceWorkerJobError> error, Optional<ServiceWorkerClientSnapshot> client, Optional<Utf16String> started_navigation_id)
{
    auto navigation = m_client_navigations.find_if([&](auto const& navigation) { return navigation.id == navigation_id; });
    if (navigation == m_client_navigations.end() || navigation->client_process != provider.identity())
        return;

    // A navigation that started settles once a new document is the navigable's active document.
    if (!error.has_value() && !client.has_value()) {
        navigation->started_navigation_id = move(started_navigation_id);
        return;
    }
    if (error.has_value()) {
        finish_client_navigation(navigation_id, error, {});
        return;
    }

    // A navigation to a fragment is done, and leaves the navigable's active document as it is. This process describes
    // that document's window client, rather than take the description of the process that hosts it.
    auto finished_navigation = m_client_navigations.take(navigation.index());
    resolve_client_navigation(finished_navigation);
}

void ServiceWorkerRegistry::navigable_did_activate_document(CanonicalNavigable const& navigable, Optional<Utf16String const&> navigation_id)
{
    for (auto* registry : live_registries()) {
        Vector<ClientNavigation> navigations;
        registry->m_client_navigations.remove_all_matching([&](ClientNavigation& navigation) {
            if (navigation.navigable && navigation.navigable.ptr() != &navigable)
                return false;

            // The document is that of another navigation if the client's process has yet to report that this one
            // started.
            if (navigation.navigable && !navigation.started_navigation_id.has_value())
                return false;
            navigations.append(move(navigation));
            return true;
        });
        for (auto const& navigation : navigations) {
            // AD-HOC: A navigation that another one superseded is rejected with a TypeError, as in other engines.
            auto was_superseded = navigation.started_navigation_id.has_value()
                && (!navigation_id.has_value() || *navigation.started_navigation_id != *navigation_id);
            auto worker = registry->m_service_workers.get(navigation.worker_id);
            if (was_superseded && worker.has_value() && (*worker)->process) {
                (*worker)->process->async_service_worker_client_navigated(navigation.request_id, ServiceWorkerJobError::TypeError, {});
                continue;
            }
            registry->resolve_client_navigation(navigation);
        }
    }
}

// https://w3c.github.io/ServiceWorker/#client-navigate
void ServiceWorkerRegistry::resolve_client_navigation(ClientNavigation const& navigation)
{
    auto worker = m_service_workers.get(navigation.worker_id);
    if (!worker.has_value() || !(*worker)->process || !(*worker)->agent_id.has_value())
        return;

    if (!navigation.navigable) {
        (*worker)->process->async_service_worker_client_navigated(navigation.request_id, ServiceWorkerJobError::TypeError, {});
        return;
    }
    auto const& document = navigation.navigable->active_document();

    // 7.9.1. If browsingContext's Window object's environment settings object's creation URL's origin is not the same
    //        as the service worker's origin, resolve promise with null and abort these steps.
    if (!document.creation_url().origin().is_same_origin(navigation.worker_origin)) {
        (*worker)->process->async_service_worker_client_navigated(navigation.request_id, {}, {});
        return;
    }

    // 7.9.2. Let windowClient be the result of running Create Window Client with this's service worker client,
    //        frameType, visibilityState, focusState, and ancestorOriginsList.
    // 7.9.3. Resolve promise with windowClient.
    // NB: The window client is found as Clients.get() finds the client of an id.
    auto window_id = document.relevant_global_object().relevant_settings_object().id();
    request_clients(*(*worker)->agent_id, navigation.request_id, window_id.to_string(), true, true, Web::Bindings::ClientType::Window, true);
}

void ServiceWorkerRegistry::finish_client_navigation(u64 navigation_id, Optional<ServiceWorkerJobError> error, Optional<ServiceWorkerClientSnapshot> const& client)
{
    auto index = m_client_navigations.find_first_index_if([&](auto const& navigation) { return navigation.id == navigation_id; });
    if (!index.has_value())
        return;
    auto navigation = m_client_navigations.take(*index);
    auto worker = m_service_workers.get(navigation.worker_id);
    if (!worker.has_value() || !(*worker)->process)
        return;
    (*worker)->process->async_service_worker_client_navigated(navigation.request_id, error, client);
}

// https://w3c.github.io/ServiceWorker/#terminate-service-worker
void ServiceWorkerRegistry::terminate_service_worker(ServiceWorkerRecord& worker)
{
    // 1. Run the following steps in parallel with serviceWorker's main loop:
    // NB: The worker's process runs the steps as it closes.
    if (worker.agent_id.has_value())
        WorkerAgentManager::the().close_service_worker_agent(*worker.agent_id);
    service_worker_stopped(worker);
}

void ServiceWorkerRegistry::service_worker_process_did_exit(Web::HTML::WorkerAgentId agent_id)
{
    if (auto* worker = service_worker_of_agent(agent_id))
        service_worker_stopped(*worker);
}

void ServiceWorkerRegistry::service_worker_stopped(ServiceWorkerRecord& worker)
{
    m_clients_gets_waiting_for_execution_ready.remove_all_matching([&](WaitingClientsGet const& waiting_get) { return waiting_get.agent_id == worker.agent_id; });
    worker.agent_id = {};
    worker.process = nullptr;
    worker.unanswered_heartbeat = {};
    worker.messages_waiting_for_run.clear();

    // A process that runs the worker again numbers its requests from the start, so a reply to a request of the process
    // that stopped must not reach it.
    m_clients_requests.remove_all_matching([&](ClientsRequest& request) {
        if (request.worker_id != worker.id)
            return false;
        m_clients_queries.remove_all_matching([&](auto const& query) { return query.request_id == request.id; });
        if (request.timeout)
            request.timeout->stop();
        return true;
    });
    m_client_navigations.remove_all_matching([&](ClientNavigation const& navigation) { return navigation.worker_id == worker.id; });

    // https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
    // 17.4. If task is discarded, set handleFetchFailed to true.
    // NB: service_worker_stopped_before_navigation_fetch_event_settled() runs for each fetch event that the Hub
    //     sent the worker.
    if (auto channel = move(worker.fetch_channel_of_hub))
        channel->close();

    Vector<NavigationFetchEventId> preloads_of_worker;
    for (auto const& [navigation_fetch_event_id, preload] : m_navigation_preloads) {
        if (preload.service_worker == worker.id)
            preloads_of_worker.append(navigation_fetch_event_id);
    }
    for (auto navigation_fetch_event_id : preloads_of_worker)
        cancel_navigation_preload(navigation_fetch_event_id);

    // https://w3c.github.io/ServiceWorker/#terminate-service-worker
    // 1.3. Remove all the items from serviceWorker's set of extended events.
    auto had_pending_events = exchange(worker.has_pending_events, false);
    auto registration_id = worker.registration_id;

    for (auto* timer : { &worker.deadline_timer, &worker.heartbeat_timer }) {
        if (!*timer)
            continue;
        (*timer)->stop();
        Core::deferred_invoke([timer = move(*timer)] { });
    }

    switch (worker.awaited_step) {
    case AwaitedStep::None:
        break;
    case AwaitedStep::Start:
        fail_update(worker, ServiceWorkerJobError::TypeError);
        break;
    case AwaitedStep::Restart:
        worker.awaited_step = AwaitedStep::None;

        // NB: A worker that fails to run for its activate event is activated all the same.
        if (exchange(worker.activate_event_waits_for_run, false))
            finish_activate(worker);
        break;
    case AwaitedStep::InstallEvent:
        finish_install(worker, true);
        break;
    case AwaitedStep::ActivateEvent:
        finish_activate(worker);
        break;
    }

    // NB: The steps above can remove the worker.
    if (had_pending_events)
        pending_events_of_service_worker_ended(registration_id);
}

void ServiceWorkerRegistry::forget_service_worker_if_unused(ServiceWorkerId worker_id)
{
    auto worker = m_service_workers.get(worker_id);
    if (!worker.has_value() || (*worker)->process || (*worker)->awaited_step != AwaitedStep::None)
        return;
    auto* registration = registration_by_id((*worker)->registration_id);
    if (registration && first_is_one_of(Optional<ServiceWorkerId> { worker_id }, registration->installing_worker, registration->waiting_worker, registration->active_worker))
        return;

    // A redundant worker stays the active service worker of the clients it controls, until they unload.
    if (any_of(m_controlled_clients, [&](ControlledClient const& client) { return client.active_service_worker == worker_id; }))
        return;
    set_charged_size_of_scripts(**worker, 0);
    m_service_workers.remove(worker_id);
}

// https://w3c.github.io/ServiceWorker/#unregister-algorithm
void ServiceWorkerRegistry::unregister(RegistrationKey const& job_queue_key, Job& job)
{
    // 1. Let registration be the result of running Get Registration given job's storage key and job's scope url.
    auto* registration = get_registration(job.partition, job.scope_url);

    // 2. If registration is null, then:
    if (!registration) {
        // 1. Invoke Resolve Job Promise with job and false.
        resolve_job_promise(job, false);

        // 2. Invoke Finish Job with job and abort these steps.
        finish_job(job_queue_key, job);
        return;
    }

    // 3. Remove registration map[(registration's storage key, job's scope url)].
    forget_stored_registration(*registration, KeepWorkersRunnable::Yes);
    m_unregistered_registrations.append(m_registration_map.take(registration->key).release_value());
    auto& unregistered_registration = *m_unregistered_registrations.last();

    // 4. Invoke Resolve Job Promise with job and true.
    resolve_job_promise(job, true);

    // 5. Invoke Try Clear Registration with registration.
    // NOTE: If Try Clear Registration does not trigger Clear Registration here, Clear Registration is tried again when
    //       the last client using the registration is unloaded or the extend lifetime promises for the registration's
    //       service workers settle.
    try_clear_registration(unregistered_registration);

    // 6. Invoke Finish Job with job.
    finish_job(job_queue_key, job);
}

// https://w3c.github.io/ServiceWorker/#try-clear-registration-algorithm
void ServiceWorkerRegistry::try_clear_registration(Registration& registration)
{
    // 1. Invoke Clear Registration with registration if no service worker client is using registration and all of the
    //    following conditions are true:
    //    - registration's installing worker is null or the result of running Service Worker Has No Pending Events with
    //      registration's installing worker is true.
    //    - registration's waiting worker is null or the result of running Service Worker Has No Pending Events with
    //      registration's waiting worker is true.
    //    - registration's active worker is null or the result of running Service Worker Has No Pending Events with
    //      registration's active worker is true.
    if (any_service_worker_client_is_using(registration)
        || !service_worker_has_no_pending_events(registration.installing_worker)
        || !service_worker_has_no_pending_events(registration.waiting_worker)
        || !service_worker_has_no_pending_events(registration.active_worker))
        return;
    clear_registration(registration);
    m_unregistered_registrations.remove_first_matching([&](auto const& unregistered_registration) {
        return unregistered_registration.ptr() == &registration;
    });
}

// https://w3c.github.io/ServiceWorker/#clear-registration-algorithm
void ServiceWorkerRegistry::clear_registration(Registration& registration)
{
    // NB: A job that waits for one of the registration's workers finishes once the registration is cleared. Terminating
    //     the worker does not finish the step it awaited.
    Optional<JobInProgress> interrupted_job;

    // 1. Run the following steps atomically.
    // AD-HOC: Step 3 runs for every worker of the registration before steps 1 and 2 run for any of them, so that a
    //         worker has left the registration when its state changes to "redundant".
    //         https://github.com/w3c/ServiceWorker/issues/1273
    Vector<ServiceWorkerId, 3> cleared_workers;
    auto clear_slot = [&](ServiceWorkerRegistrationSlot slot, Optional<ServiceWorkerId> worker_id) {
        // 3. Run the Update Registration State algorithm passing registration, "installing" and null as the arguments.
        update_registration_state(registration, slot, {});
        cleared_workers.append(*worker_id);
    };

    // 2. If registration's installing worker is not null, then:
    if (registration.installing_worker.has_value())
        clear_slot(ServiceWorkerRegistrationSlot::Installing, registration.installing_worker);

    // 3. If registration's waiting worker is not null, then:
    // NB: Its steps are those of step 2, for the waiting worker.
    if (registration.waiting_worker.has_value())
        clear_slot(ServiceWorkerRegistrationSlot::Waiting, registration.waiting_worker);

    // 4. If registration's active worker is not null, then:
    // NB: Its steps are those of step 2, for the active worker.
    if (registration.active_worker.has_value())
        clear_slot(ServiceWorkerRegistrationSlot::Active, registration.active_worker);

    for (auto worker_id : cleared_workers) {
        auto& worker = **m_service_workers.get(worker_id);
        if (worker.job_in_progress.has_value())
            interrupted_job = worker.job_in_progress.release_value();
        worker.awaited_step = AwaitedStep::None;

        // 1. Terminate registration's installing worker.
        terminate_service_worker(worker);

        // 2. Run the Update Worker State algorithm passing registration's installing worker and "redundant" as the
        //    arguments.
        update_worker_state(worker, ServiceWorkerState::Redundant);
        forget_service_worker_if_unused(worker.id);
    }

    if (interrupted_job.has_value()) {
        auto job_queue = m_scope_to_job_queue_map.get(interrupted_job->job_queue_key);
        finish_job(interrupted_job->job_queue_key, *job_queue->first());
    }
}

// https://w3c.github.io/ServiceWorker/#update-registration-state-algorithm
void ServiceWorkerRegistry::update_registration_state(Registration& registration, ServiceWorkerRegistrationSlot target, Optional<ServiceWorkerId> source)
{
    // 1. Let registrationObjects be an array containing all the ServiceWorkerRegistration objects associated with
    //    registration.
    // AD-HOC: The processes that host environments in the registration's partition find their own objects of the
    //         registration, and queue the tasks of the steps below.

    switch (target) {
    // 2. If target is "installing", then:
    case ServiceWorkerRegistrationSlot::Installing:
        // 1. Set registration's installing worker to source.
        registration.installing_worker = source;

        // 2. For each registrationObject in registrationObjects:
        //    1. Queue a task to set the installing attribute of registrationObject to null if registration's installing
        //       worker is null, or the result of getting the service worker object that represents registration's
        //       installing worker in registrationObject's relevant settings object.
        break;

    // 3. Else if target is "waiting", then:
    case ServiceWorkerRegistrationSlot::Waiting:
        // 1. Set registration's waiting worker to source.
        registration.waiting_worker = source;

        // 2. For each registrationObject in registrationObjects:
        //    1. Queue a task to set the waiting attribute of registrationObject to null if registration's waiting
        //       worker is null, or the result of getting the service worker object that represents registration's
        //       waiting worker in registrationObject's relevant settings object.
        break;

    // 4. Else if target is "active", then:
    case ServiceWorkerRegistrationSlot::Active:
        // 1. Set registration's active worker to source.
        registration.active_worker = source;

        // 2. For each registrationObject in registrationObjects:
        //    1. Queue a task to set the active attribute of registrationObject to null if registration's active worker
        //       is null, or the result of getting the service worker object that represents registration's active
        //       worker in registrationObject's relevant settings object.
        break;
    }

    auto descriptor = descriptor_of(source);
    for_each_process_in_partition(registration.key.partition, [&](ServiceWorkerClientConnection const& connection) {
        connection.visit_open_connection([&](auto& client) {
            client.async_service_worker_registration_state_changed(registration.id, target, descriptor);
        });
    });

    schedule_storing(registration);
}

// https://w3c.github.io/ServiceWorker/#update-state-algorithm
void ServiceWorkerRegistry::update_worker_state(ServiceWorkerRecord& worker, ServiceWorkerState state)
{
    // 1. Assert: state is not "parsed".
    // NOTE: "parsed" is the initial state. A service worker is never updated to this state.
    VERIFY(state != ServiceWorkerState::Parsed);

    // 2. Set worker's state to state.
    worker.state = state;

    // 3. Let settingsObjects be all environment settings objects whose origin is worker's script url's origin.
    // 4. For each settingsObject of settingsObjects, queue a task on settingsObject's responsible event loop in the DOM
    //    manipulation task source to run the following steps:
    // AD-HOC: Only the environments in the partition of the worker's registration can have objects of the worker, so
    //         only the processes that host those are told. They queue the task's steps.
    auto descriptor = ServiceWorkerDescriptor { .id = worker.id, .script_url = worker.script_url, .state = state };
    for_each_process_in_partition(worker.partition, [&](ServiceWorkerClientConnection const& connection) {
        connection.visit_open_connection([&](auto& client) { client.async_service_worker_state_changed(descriptor); });
    });

    if (auto* registration = registration_by_id(worker.registration_id))
        schedule_storing(*registration);
}

void ServiceWorkerRegistry::for_each_process_in_partition(Partition const& partition, Function<void(ServiceWorkerClientConnection const&)> const& callback) const
{
    WebContentClient::for_each_client([&](WebContentClient& client) {
        if (&client.session() != &m_session)
            return IterationDecision::Continue;
        bool hosts_an_environment_in_partition = false;
        client.for_each_page([&](WebContentPage& page) {
            page.for_each_hosted_environment([&](CanonicalEnvironmentSettingsObject const& settings, bool has_cross_site_ancestor) {
                hosts_an_environment_in_partition = partition_of(settings, has_cross_site_ancestor) == partition;
                return hosts_an_environment_in_partition ? IterationDecision::Break : IterationDecision::Continue;
            });
            return hosts_an_environment_in_partition ? IterationDecision::Break : IterationDecision::Continue;
        });
        if (hosts_an_environment_in_partition)
            callback(ServiceWorkerClientConnection { client });
        return IterationDecision::Continue;
    });

    WorkerAgentManager::the().for_each_agent_environment([&](WebWorkerClient& client, CanonicalWorkerEnvironmentSettingsObject const& settings, BrowsingSession const* session, Web::HTML::AgentType) {
        if (session == &m_session && partition_of(settings, settings.has_cross_site_ancestor()) == partition)
            callback(ServiceWorkerClientConnection { client });
    });
}

void ServiceWorkerRegistry::set_update_via_cache_mode(Registration& registration, Web::ServiceWorker::ServiceWorkerUpdateViaCache update_via_cache)
{
    if (registration.update_via_cache == update_via_cache)
        return;
    registration.update_via_cache = update_via_cache;

    for_each_process_in_partition(registration.key.partition, [&](ServiceWorkerClientConnection const& connection) {
        connection.visit_open_connection([&](auto& client) {
            client.async_service_worker_registration_update_via_cache_changed(registration.id, update_via_cache);
        });
    });

    schedule_storing(registration);
}

// https://w3c.github.io/ServiceWorker/#set-registration-algorithm
ServiceWorkerRegistry::Registration& ServiceWorkerRegistry::set_registration(Job const& job)
{
    // 1. Run the following steps atomically.
    // 2. Let scopeString be serialized scope with the exclude fragment flag set.
    auto key = registration_key(job.partition, job.scope_url);

    // 3. Let registration be a new service worker registration whose storage key is set to storage key, scope url is
    //    set to scope, and update via cache mode is set to updateViaCache.
    auto registration = make<Registration>(Registration {
        .id = ++m_next_registration_id,
        .key = key,
        .scope_url = job.scope_url,
        .update_via_cache = job.update_via_cache,
        .installing_worker = {},
        .waiting_worker = {},
        .active_worker = {},
        .navigation_preload_enabled = false,
        .navigation_preload_header_value = "true"sv,
        .last_update_check_time = {},
        .last_write = UnixDateTime::now(),
        .is_stored = false,
    });
    auto& result = *registration;

    // 4. Set registration map[(storage key, scopeString)] to registration.
    m_registration_map.set(move(key), move(registration));

    // 5. Return registration.
    return result;
}

// https://w3c.github.io/ServiceWorker/#get-registration-algorithm
ServiceWorkerRegistry::Registration* ServiceWorkerRegistry::get_registration(Partition const& partition, URL::URL const& scope_url)
{
    // 1. Run the following steps atomically.
    // 2. Let scopeString be the empty string.
    // 3. If scope is not null, set scopeString to serialized scope with the exclude fragment flag set.
    // 4. For each (entry storage key, entry scope) → registration of registration map:
    //    1. If storage key equals entry storage key and scopeString matches entry scope, then return registration.
    // 5. Return null.
    auto registration = m_registration_map.get(registration_key(partition, scope_url));
    return registration.value_or(nullptr);
}

// https://w3c.github.io/ServiceWorker/#scope-match-algorithm
ServiceWorkerRegistry::Registration* ServiceWorkerRegistry::match_service_worker_registration(Partition const& partition, URL::URL const& client_url)
{
    // 1. Run the following steps atomically.
    // 2. Let clientURLString be serialized clientURL.
    auto client_url_string = client_url.serialize();

    // 3. Let matchingScopeString be the empty string.
    Optional<String> matching_scope_string;

    // 4. Let scopeStringSet be an empty list.
    // 5. For each (entry storage key, entry scope) of registration map's keys:
    //    1. If storage key equals entry storage key, then append entry scope to the end of scopeStringSet.
    // 6. Set matchingScopeString to the longest value in scopeStringSet which the value of clientURLString starts with,
    //    if it exists.
    for (auto const& [key, registration] : m_registration_map) {
        if (key.partition != partition || !client_url_string.starts_with_bytes(key.serialized_scope_url))
            continue;
        if (!matching_scope_string.has_value() || key.serialized_scope_url.bytes().size() > matching_scope_string->bytes().size())
            matching_scope_string = key.serialized_scope_url;
    }

    // 7. Let matchingScope be null.
    // 8. If matchingScopeString is not the empty string, then:
    //    1. Set matchingScope to the result of parsing matchingScopeString.
    //    2. Assert: matchingScope's origin and clientURL's origin are same origin.
    // 9. Return the result of running Get Registration given storage key and matchingScope.
    if (!matching_scope_string.has_value())
        return nullptr;
    auto registration = m_registration_map.get(RegistrationKey { partition, matching_scope_string.release_value() });
    VERIFY(registration.has_value());
    VERIFY((*registration)->scope_url.origin().is_same_origin(client_url.origin()));
    return *registration;
}

ServiceWorkerRegistry::Registration* ServiceWorkerRegistry::registration_by_id(ServiceWorkerRegistrationId registration_id)
{
    for (auto& [key, registration] : m_registration_map) {
        if (registration->id == registration_id)
            return registration.ptr();
    }
    for (auto& registration : m_unregistered_registrations) {
        if (registration->id == registration_id)
            return registration.ptr();
    }
    return nullptr;
}

// https://w3c.github.io/ServiceWorker/#dfn-service-worker-registration-unregistered
bool ServiceWorkerRegistry::is_unregistered(Registration const& registration) const
{
    // A service worker registration is said to be unregistered if registration map[this service worker registration's
    // (storage key, serialized scope url)] is not this service worker registration.
    auto registered = m_registration_map.get(registration.key);
    return !registered.has_value() || *registered != &registration;
}

void ServiceWorkerRegistry::remove_registration(Registration& registration)
{
    forget_stored_registration(registration, KeepWorkersRunnable::No);
    m_registration_map.remove(registration.key);
}

// https://w3c.github.io/ServiceWorker/#get-newest-worker-algorithm
Optional<ServiceWorkerId> ServiceWorkerRegistry::get_newest_worker(Registration const& registration) const
{
    // 1. Run the following steps atomically.
    // 2. Let newestWorker be null.
    // 3. If registration's installing worker is not null, set newestWorker to registration's installing worker.
    if (registration.installing_worker.has_value())
        return registration.installing_worker;

    // 4. Else if registration's waiting worker is not null, set newestWorker to registration's waiting worker.
    if (registration.waiting_worker.has_value())
        return registration.waiting_worker;

    // 5. Else if registration's active worker is not null, set newestWorker to registration's active worker.
    // 6. Return newestWorker.
    return registration.active_worker;
}

Optional<ServiceWorkerDescriptor> ServiceWorkerRegistry::descriptor_of(Optional<ServiceWorkerId> worker_id) const
{
    if (!worker_id.has_value())
        return {};
    auto const& worker = *m_service_workers.get(*worker_id).value();
    return ServiceWorkerDescriptor {
        .id = worker.id,
        .script_url = worker.script_url,
        .state = worker.state,
    };
}

ServiceWorkerRegistrationSnapshot ServiceWorkerRegistry::snapshot_of(Registration const& registration) const
{
    return ServiceWorkerRegistrationSnapshot {
        .id = registration.id,
        .scope_url = registration.scope_url,
        .update_via_cache = registration.update_via_cache,
        .installing_worker = descriptor_of(registration.installing_worker),
        .waiting_worker = descriptor_of(registration.waiting_worker),
        .active_worker = descriptor_of(registration.active_worker),
    };
}

// https://w3c.github.io/ServiceWorker/#navigator-service-worker-getRegistration
void ServiceWorkerRegistry::get_registration(ServiceWorkerClientEnvironment const& client, ServiceWorkerRequestId request_id, URL::URL client_url)
{
    // NB: The client's process runs the other steps, and settles its promise with what step 8.1 finds here.
    // 2. Let storage key be the result of running obtain a storage key given client.
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);

    // 8. Run the following substeps in parallel:
    // 1. Let registration be the result of running Match Service Worker Registration given storage key and clientURL.
    Vector<ServiceWorkerRegistrationSnapshot> registrations;
    if (partition.has_value()) {
        if (auto* registration = match_service_worker_registration(*partition, client_url))
            registrations.append(snapshot_of(*registration));
    }

    // 2. Queue a task on promise's relevant settings object's responsible event loop, using the DOM manipulation task
    //    source, to run the following steps:
    client.connection.service_worker_registration_lookup_finished(request_id, registrations);
}

// https://w3c.github.io/ServiceWorker/#navigator-service-worker-getRegistrations
void ServiceWorkerRegistry::get_registrations(ServiceWorkerClientEnvironment const& client, ServiceWorkerRequestId request_id)
{
    // NB: The client's process runs the other steps, and settles its promise with what step 4 finds here.
    // 2. Let client storage key be the result of running obtain a storage key given client.
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);

    // 4. Run the following steps in parallel:
    // 1. Let registrations be a new list.
    Vector<Registration const*> registrations;

    // 2. For each (storage key, scope) → registration of registration map:
    //    1. If storage key equals client storage key, then append registration to registrations.
    if (partition.has_value()) {
        for (auto const& [key, registration] : m_registration_map) {
            if (key.partition == *partition)
                registrations.append(registration.ptr());
        }
    }

    // NB: The registration map is ordered by when each registration was set.
    quick_sort(registrations, [](auto const* a, auto const* b) { return a->id < b->id; });

    Vector<ServiceWorkerRegistrationSnapshot> snapshots;
    snapshots.ensure_capacity(registrations.size());
    for (auto const* registration : registrations)
        snapshots.unchecked_append(snapshot_of(*registration));

    // 3. Queue a task on promise's relevant settings object's responsible event loop, using the DOM manipulation task
    //    source, to run the following steps:
    client.connection.service_worker_registration_lookup_finished(request_id, snapshots);
}

// https://w3c.github.io/ServiceWorker/#navigator-service-worker-ready
void ServiceWorkerRegistry::get_ready_registration(ServiceWorkerClientEnvironment const& client, ServiceWorkerRequestId request_id, URL::URL creation_url)
{
    // NB: The client's process runs the other steps, and resolves its ready promise with what step 3.3 finds here.
    // 3. If readyPromise is pending, run the following substeps in parallel:
    // 1. Let client by this's service worker client.
    // 2. Let storage key be the result of running obtain a storage key given client.
    auto partition = partition_of(client.settings, client.has_cross_site_ancestor);
    if (!partition.has_value())
        return;

    // 3. Let registration be the result of running Match Service Worker Registration given storage key and client's
    //    creation URL.
    auto* registration = match_service_worker_registration(*partition, creation_url);

    // 4. If registration is not null, and registration's active worker is not null, queue a task on readyPromise's
    //    relevant settings object's responsible event loop, using the DOM manipulation task source, to resolve
    //    readyPromise with the result of getting the service worker registration object that represents registration
    //    in readyPromise's relevant settings object.
    if (registration && registration->active_worker.has_value()) {
        client.connection.visit_open_connection([&](auto& connection) {
            connection.async_service_worker_ready(request_id, snapshot_of(*registration));
        });
        return;
    }

    // NOTE: The returned ready promise will never reject. If it does not resolve in this algorithm, it will eventually
    //       resolve when a matching service worker registration is registered and its active worker is set. (See the
    //       relevant Activate algorithm step.)
    m_ready_requests.append(ReadyRequest {
        .connection = client.connection,
        .environment_id = client.settings.id(),
        .request_id = request_id,
        .partition = partition.release_value(),
        .creation_url = move(creation_url),
    });
}

static auto is_partition_of_test(URL::Origin const& top_level_origin)
{
    return [top_level_origin, top_level_site = URL::Site::serialize_for_partitioning(top_level_origin)](auto const& partition) {
        return partition.top_level_site == top_level_site || partition.storage_key.origin.is_same_origin(top_level_origin);
    };
}

void ServiceWorkerRegistry::clear_registrations_for_testing(URL::Origin const& top_level_origin)
{
    auto is_of_test = is_partition_of_test(top_level_origin);

    // A job that waits behind the one that runs would make a registration after the test's are cleared.
    for (auto& [key, job_queue] : m_scope_to_job_queue_map) {
        if (is_of_test(key.partition) && job_queue.size() > 1)
            job_queue.shrink(1);
    }

    clear_registrations_matching([&](Registration const& registration) { return is_of_test(registration.key.partition); });
    m_cache_storage.remove_caches_of_partitions_matching([&](Partition const& partition) { return is_of_test(partition); });
}

void ServiceWorkerRegistry::clear_registrations_matching(Function<bool(Registration const&)> const& matches)
{
    Vector<RegistrationKey> registration_keys;
    for (auto& [key, registration] : m_registration_map) {
        if (matches(*registration))
            registration_keys.append(key);
    }
    for (auto const& key : registration_keys) {
        auto registration = m_registration_map.take(key);
        if (!registration.has_value())
            continue;
        forget_stored_registration(**registration, KeepWorkersRunnable::No);
        clear_registration(**registration);
    }

    Vector<NonnullOwnPtr<Registration>> unregistered_registrations;
    for (size_t i = 0; i < m_unregistered_registrations.size();) {
        if (matches(*m_unregistered_registrations[i]))
            unregistered_registrations.append(m_unregistered_registrations.take(i));
        else
            ++i;
    }
    for (auto& registration : unregistered_registrations)
        clear_registration(*registration);
}

// FIXME: Clear the registrations of an origin whose response has the `Clear-Site-Data` header with "storage".
void ServiceWorkerRegistry::clear_site_data_since(UnixDateTime since)
{
    // A registration that changed is written, with the time of the change, once what changed it is done.
    store_changed_registrations();
    clear_registrations_matching([&](Registration const& registration) { return registration.last_write >= since; });
    m_cache_storage.remove_caches_written_since(since);
}

void ServiceWorkerRegistry::schedule_storing(Registration& registration)
{
    if (!m_registrations_to_store.contains_slow(registration.id))
        m_registrations_to_store.append(registration.id);
    if (m_storing_is_scheduled)
        return;
    m_storing_is_scheduled = true;
    Core::deferred_invoke([weak_this = make_weak_ptr()] {
        if (auto* registry = weak_this.ptr())
            registry->store_changed_registrations();
    });
}

void ServiceWorkerRegistry::store_changed_registrations()
{
    m_storing_is_scheduled = false;
    for (auto registration_id : exchange(m_registrations_to_store, {})) {
        auto* registration = registration_by_id(registration_id);
        if (!registration || is_unregistered(*registration))
            continue;
        store_registration(*registration);
    }
}

// https://w3c.github.io/ServiceWorker/#user-agent-shutdown
void ServiceWorkerRegistry::store_registration(Registration& registration)
{
    registration.last_write = UnixDateTime::now();
    auto* store = m_session.service_worker_store.ptr();
    if (!store)
        return;

    // A user agent must maintain the state of its stored service worker registrations across restarts with the
    // following rules:
    // - An installing worker does not persist but is discarded. If the installing worker was the only service worker
    //   for the service worker registration, the service worker registration is discarded.
    // - A waiting worker promotes to an active worker.
    // NB: The store holds the registration with its waiting worker and its active worker for this, and the registry
    //     promotes the waiting worker when it loads the registration.
    Vector<ServiceWorkerRecord*> workers_whose_script_resources_are_new;
    auto stored_worker = [&](Optional<ServiceWorkerId> worker_id, bool is_active) -> Optional<ServiceWorkerStore::Worker> {
        if (!worker_id.has_value())
            return {};
        auto& worker = **m_service_workers.get(*worker_id);

        // NB: A worker in another state is about to leave its slot, which stores the registration again.
        auto is_in_a_state_of_its_slot = is_active
            ? first_is_one_of(worker.state, ServiceWorkerState::Activating, ServiceWorkerState::Activated)
            : worker.state == ServiceWorkerState::Installed;
        if (!is_in_a_state_of_its_slot)
            return {};
        if (!worker.script_resources_are_stored)
            workers_whose_script_resources_are_new.append(&worker);
        return ServiceWorkerStore::Worker {
            .id = worker.id,
            .script_url = worker.script_url,
            .type = worker.type,
            .state = worker.state,
            .set_of_event_types_to_handle = worker.set_of_event_types_to_handle,
            .top_level_origin = worker.top_level_origin,
        };
    };
    ServiceWorkerStore::Registration stored_registration {
        .id = registration.id,
        .storage_key_origin = registration.key.partition.storage_key.origin,
        .top_level_site = registration.key.partition.top_level_site,
        .has_cross_site_ancestor = registration.key.partition.has_cross_site_ancestor,
        .scope_url = registration.scope_url,
        .update_via_cache = registration.update_via_cache,
        .navigation_preload_enabled = registration.navigation_preload_enabled,
        .navigation_preload_header_value = registration.navigation_preload_header_value,
        .last_update_check_time = registration.last_update_check_time,
        .last_write = registration.last_write,
        .waiting_worker = stored_worker(registration.waiting_worker, false),
        .active_worker = stored_worker(registration.active_worker, true),
    };
    if (!stored_registration.waiting_worker.has_value() && !stored_registration.active_worker.has_value())
        return;

    Vector<ServiceWorkerStore::NewScriptResources> new_script_resources;
    for (auto const* worker : workers_whose_script_resources_are_new)
        new_script_resources.append({ .worker_id = worker->id, .script_resources = worker->script_resources.span() });
    if (auto result = store->put_registration(stored_registration, new_script_resources); result.is_error()) {
        warnln("Unable to store the service worker registration for the scope {}, which goes when the browser exits: {}", registration.scope_url, result.error());
        return;
    }
    registration.is_stored = true;

    // NB: The store holds the script resource maps from here on.
    for (auto* worker : workers_whose_script_resources_are_new) {
        worker->script_resources_are_stored = true;
        worker->script_resources.clear();
    }
}

void ServiceWorkerRegistry::forget_stored_registration(Registration& registration, KeepWorkersRunnable keep_workers_runnable)
{
    if (!registration.is_stored)
        return;
    auto* store = m_session.service_worker_store.ptr();
    VERIFY(store);

    // A worker of a registration that is unregistered runs for as long as the registration is not cleared, with a
    // script resource map that the store is about to delete.
    Vector<ServiceWorkerId, 2> workers_whose_scripts_were_not_read;
    if (keep_workers_runnable == KeepWorkersRunnable::Yes) {
        for (auto worker_id : { registration.waiting_worker, registration.active_worker }) {
            if (!worker_id.has_value())
                continue;
            auto& worker = **m_service_workers.get(*worker_id);
            if (!worker.script_resources_are_stored)
                continue;
            if (auto script_resources = script_resource_map_of(worker); script_resources.has_value())
                worker.script_resources = script_resources.release_value();
            else
                workers_whose_scripts_were_not_read.append(*worker_id);
            worker.script_resources_are_stored = false;
        }
    }

    if (auto result = store->delete_registration(registration.id); result.is_error()) {
        warnln("Unable to delete the stored service worker registration for the scope {}: {}", registration.scope_url, result.error());
    } else {
        for (auto worker_id : workers_whose_scripts_were_not_read)
            set_charged_size_of_scripts(**m_service_workers.get(worker_id), 0);
    }
    registration.is_stored = false;
}

Optional<Vector<ServiceWorkerScriptResource>> ServiceWorkerRegistry::script_resource_map_of(ServiceWorkerRecord const& worker) const
{
    if (!worker.script_resources_are_stored)
        return worker.script_resources;
    auto* store = m_session.service_worker_store.ptr();
    VERIFY(store);
    auto script_resources = store->load_script_resources(worker.id);
    if (script_resources.is_error()) {
        warnln("Unable to load the stored scripts of the service worker {}: {}", worker.script_url, script_resources.error());
        return {};
    }
    return script_resources.release_value();
}

void ServiceWorkerRegistry::load_stored_caches()
{
    if (auto* store = m_session.service_worker_cache_store.ptr())
        m_cache_storage.load_stored_caches(*store);
}

void ServiceWorkerRegistry::load_stored_registrations()
{
    load_stored_registrations([](Partition const&) { return true; });
}

void ServiceWorkerRegistry::load_stored_registrations(Function<bool(Partition const&)> const& is_wanted)
{
    auto* store = m_session.service_worker_store.ptr();
    if (!store)
        return;
    auto stored = store->load_registrations();
    if (stored.is_error()) {
        warnln("Unable to load the stored service worker registrations: {}", stored.error());
        return;
    }

    m_next_registration_id = max(m_next_registration_id, stored.value().greatest_registration_id);
    m_next_service_worker_id = max(m_next_service_worker_id, stored.value().greatest_service_worker_id);

    Vector<ServiceWorkerRegistrationId> loaded_registrations;
    for (auto& stored_registration : stored.value().registrations) {
        Partition partition {
            .storage_key = { .origin = stored_registration.storage_key_origin },
            .top_level_site = stored_registration.top_level_site,
            .has_cross_site_ancestor = stored_registration.has_cross_site_ancestor,
        };
        auto key = registration_key(partition, stored_registration.scope_url);
        if (!is_wanted(partition) || m_registration_map.contains(key) || registration_by_id(stored_registration.id))
            continue;

        auto load_worker = [&](Optional<ServiceWorkerStore::Worker>& stored_worker) -> Optional<ServiceWorkerId> {
            if (!stored_worker.has_value())
                return {};
            auto worker_id = stored_worker->id;
            m_service_workers.set(worker_id, make<ServiceWorkerRecord>(ServiceWorkerRecord {
                                                 .id = worker_id,
                                                 .registration_id = stored_registration.id,
                                                 .partition = partition,
                                                 .script_url = move(stored_worker->script_url),
                                                 .type = stored_worker->type,
                                                 .state = stored_worker->state,
                                                 .set_of_event_types_to_handle = move(stored_worker->set_of_event_types_to_handle),
                                                 .skip_waiting_flag = false,
                                                 .has_pending_events = false,
                                                 .agent_id = {},
                                                 .process = {},
                                                 .awaited_step = AwaitedStep::None,
                                                 .job_in_progress = {},
                                                 .deadline_timer = {},
                                                 .top_level_origin = move(stored_worker->top_level_origin),
                                                 .script_resources = {},
                                                 .script_resources_are_stored = true,
                                                 .charged_size_of_scripts = 0,
                                                 .refused_a_script = false,
                                                 .set_of_used_scripts = {},
                                                 .force_bypass_cache_for_import_scripts = false,
                                                 .messages_waiting_for_run = {},
                                                 .activate_event_waits_for_run = false,
                                                 .heartbeat_timer = {},
                                                 .unanswered_heartbeat = {},
                                                 .fetch_channel_of_hub = {},
                                             }));

            // Stored scripts are charged whether or not the quotas have room for them. Scripts whose size cannot be read
            // are charged all that their partition may be.
            auto charged_size = store->size_of_script_resources(worker_id);
            if (charged_size.is_error())
                warnln("Unable to read the size of the stored scripts of a service worker of the scope {}: {}", stored_registration.scope_url, charged_size.error());
            auto conservative_size = ServiceWorkerCacheStorage::QUOTA_OF_PARTITION;
            set_charged_size_of_scripts(**m_service_workers.get(worker_id), charged_size.is_error() ? conservative_size : charged_size.value());
            return worker_id;
        };
        auto waiting_worker = load_worker(stored_registration.waiting_worker);
        auto active_worker = load_worker(stored_registration.active_worker);
        m_registration_map.set(key, make<Registration>(Registration {
                                        .id = stored_registration.id,
                                        .key = key,
                                        .scope_url = move(stored_registration.scope_url),
                                        .update_via_cache = stored_registration.update_via_cache,
                                        .installing_worker = {},
                                        .waiting_worker = waiting_worker,
                                        .active_worker = active_worker,
                                        .navigation_preload_enabled = stored_registration.navigation_preload_enabled,
                                        .navigation_preload_header_value = move(stored_registration.navigation_preload_header_value),
                                        .last_update_check_time = stored_registration.last_update_check_time,
                                        .last_write = stored_registration.last_write,
                                        .is_stored = true,
                                    }));
        loaded_registrations.append(stored_registration.id);
    }

    // The workers run in processes, which a browser that is starting launches once its event loop runs.
    Core::deferred_invoke([weak_this = make_weak_ptr(), loaded_registrations = move(loaded_registrations)] {
        if (auto* registry = weak_this.ptr())
            registry->continue_activation_of_loaded_registrations(loaded_registrations);
    });
}

// https://w3c.github.io/ServiceWorker/#on-user-agent-shutdown-algorithm
void ServiceWorkerRegistry::continue_activation_of_loaded_registrations(Vector<ServiceWorkerRegistrationId> const& loaded_registrations)
{
    // 1. For each registration of registration map's values:
    // NB: The steps run when the registrations are loaded, for the browser that exited.
    for (auto registration_id : loaded_registrations) {
        auto* registration = registration_by_id(registration_id);
        if (!registration || is_unregistered(*registration))
            continue;

        // 1. If registration's installing worker is not null, then:
        //    1. If registration's waiting worker is null and registration's active worker is null, invoke Clear
        //       Registration with registration and continue to the next iteration of the loop.
        //    2. Else, set registration's installing worker to null.
        // NB: An installing worker is not stored, and neither is a registration that has no other worker.

        // AD-HOC: An active worker that was "activating" when the browser exited gets its activate event again.
        if (registration->active_worker.has_value()) {
            auto& active_worker = **m_service_workers.get(*registration->active_worker);
            if (active_worker.state == ServiceWorkerState::Activating && active_worker.awaited_step == AwaitedStep::None && !active_worker.activate_event_waits_for_run) {
                dispatch_activate_event(active_worker);
                continue;
            }
        }

        // 2. If registration's waiting worker is not null, then in parallel:
        //    1. Invoke Activate with registration.
        if (registration->waiting_worker.has_value())
            activate(*registration);
    }
}

void ServiceWorkerRegistry::discard_service_worker(ServiceWorkerId worker_id)
{
    auto worker = m_service_workers.get(worker_id);
    if (!worker.has_value())
        return;
    for (auto* timer : { &(*worker)->deadline_timer, &(*worker)->heartbeat_timer }) {
        if (!*timer)
            continue;
        (*timer)->stop();
        Core::deferred_invoke([timer = move(*timer)] { });
    }
    if ((*worker)->agent_id.has_value())
        WorkerAgentManager::the().close_service_worker_agent(*(*worker)->agent_id);
    set_charged_size_of_scripts(**worker, 0);
    m_service_workers.remove(worker_id);
}

void ServiceWorkerRegistry::reload_stored_registrations_for_testing(URL::Origin const& top_level_origin)
{
    auto is_of_test = is_partition_of_test(top_level_origin);
    store_changed_registrations();

    auto discard = [&](Registration const& registration) {
        for (auto worker_id : { registration.installing_worker, registration.waiting_worker, registration.active_worker }) {
            if (worker_id.has_value())
                discard_service_worker(*worker_id);
        }
    };
    Vector<RegistrationKey> registration_keys;
    for (auto& [key, registration] : m_registration_map) {
        if (is_of_test(key.partition))
            registration_keys.append(key);
    }
    for (auto const& key : registration_keys) {
        if (auto registration = m_registration_map.take(key); registration.has_value())
            discard(**registration);
    }
    m_unregistered_registrations.remove_all_matching([&](auto const& registration) {
        if (!is_of_test(registration->key.partition))
            return false;
        discard(*registration);
        return true;
    });

    // A worker whose job is in progress is not yet a worker of its registration.
    Vector<ServiceWorkerId> workers_of_jobs_in_progress;
    for (auto const& [worker_id, worker] : m_service_workers) {
        if (worker->job_in_progress.has_value() && is_of_test(worker->job_in_progress->job_queue_key.partition))
            workers_of_jobs_in_progress.append(worker_id);
    }
    for (auto worker_id : workers_of_jobs_in_progress)
        discard_service_worker(worker_id);

    for (auto& ongoing_update : m_ongoing_updates) {
        if (is_of_test(ongoing_update.job_queue_key.partition))
            ongoing_update.script_fetch->cancel();
    }
    m_ongoing_updates.remove_all_matching([&](auto const& ongoing_update) { return is_of_test(ongoing_update.job_queue_key.partition); });
    m_scope_to_job_queue_map.remove_all_matching([&](auto const& key, auto const&) { return is_of_test(key.partition); });
    m_ready_requests.remove_all_matching([&](auto const& ready_request) { return is_of_test(ready_request.partition); });

    load_stored_registrations([&](Partition const& partition) { return is_of_test(partition); });
    m_cache_storage.reload_stored_caches_for_testing([&](Partition const& partition) { return is_of_test(partition); });
}

}
