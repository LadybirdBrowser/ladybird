/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibFetch/Fetch/Fetching/EngineFetching.h>
#include <LibFetch/Fetch/Infrastructure/FetchParams.h>
#include <LibFetch/ServiceWorker/FetchEventChannel.h>
#include <LibFetch/ServiceWorker/ResponseBodyReader.h>
#include <LibGC/Root.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Fetch/Fetching/Fetching.h>
#include <LibWeb/Fetch/Infrastructure/FetchAlgorithms.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/HTTP/Bodies.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/HandleFetch.h>

namespace Web::ServiceWorker {

namespace {

struct PendingMatch {
    GC::Root<GC::Function<void(Optional<ServiceWorkerControllerMatch>)>> on_match;
};

struct PendingFetchEvent {
    GC::Root<GC::Function<void(RefPtr<Fetch::Infrastructure::Response>)>> on_complete;
    HTML::EnvironmentId client;
    ServiceWorkerId service_worker { 0 };
    NonnullRefPtr<Fetch::Infrastructure::FetchParams const> fetch_params;
    Optional<FetchEventRequest> request_waiting_for_channel;
    bool request_body_is_being_read { false };
    Optional<FetchEventId> fetch_id;
    bool was_sent_again { false };
};

struct ChannelEntry {
    HTML::EnvironmentId client;
    ServiceWorkerId service_worker { 0 };
    RefPtr<FetchEventChannel> channel;
    Optional<ServiceWorkerRequestId> channel_request;
};

struct Cancellation : public RefCounted<Cancellation> {
    GC_HOLDS_NO_CELL_EDGES;

    Optional<u64> fetch_event_id;
    bool cancelled { false };
};

struct HandleFetchState {
    HashMap<ServiceWorkerRequestId, PendingMatch> pending_matches;
    HashMap<u64, PendingFetchEvent> pending_fetch_events;
    HashMap<u64, WeakPtr<Fetch::Engine::FetchBodyDeliveryGate::Transport>> response_body_readers;
    Vector<ChannelEntry> channels;
    HashTable<ServiceWorkerId> service_workers_to_skip_fetch_events_of;
    HashMap<ServiceWorkerId, MonotonicTime> last_subresource_fetch_reports;
    ServiceWorkerRequestId next_request_id { 0 };
    u64 next_fetch_event_id { 0 };
};

}

static HandleFetchState& handle_fetch_state()
{
    static thread_local NeverDestroyed<HandleFetchState> state;
    return *state;
}

void forget_handle_fetch_state_of_this_agent()
{
    auto& state = handle_fetch_state();
    state.pending_matches.clear();
    state.pending_fetch_events.clear();
    state.service_workers_to_skip_fetch_events_of.clear();
    state.last_subresource_fetch_reports.clear();

    auto channels = move(state.channels);
    for (auto& entry : channels) {
        if (entry.channel) {
            entry.channel->on_close = nullptr;
            entry.channel->close();
        }
    }
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
static RefPtr<Fetch::Infrastructure::Response> response_from(u64 fetch_event_id, FetchEventResult&& result, NonnullRefPtr<Fetch::Infrastructure::FetchParams const> const& fetch_params)
{
    return result.visit(
        // 21.4. Return null.
        [](FetchEventFallback) -> RefPtr<Fetch::Infrastructure::Response> { return nullptr; },
        // 21.1.2. Return networkError.
        // 22.2. Return networkError.
        [](FetchEventNetworkError) -> RefPtr<Fetch::Infrastructure::Response> {
            return Fetch::Infrastructure::Response::network_error("The service worker did not respond to the fetch event with a response"_string);
        },
        // 24. Return response.
        [&](FetchEventResponseWithBody& response_with_body) -> RefPtr<Fetch::Infrastructure::Response> {
            auto const& descriptor = response_with_body.response;

            if (descriptor.type == Fetch::Infrastructure::Response::Type::Error)
                return Fetch::Infrastructure::Response::network_error("The service worker responded with a network error"_string);
            auto internal_response = internal_response_from(descriptor);

            // https://w3c.github.io/ServiceWorker/#fetch-event-respondwith
            // 10.2.5.7. Set potentialResponse's body to a new body whose stream is newStream.
            // NB: The service worker's process reads the response's body and delivers its bytes here.
            // AD-HOC: A body that main fetch sets to null, as for a `HEAD` request, is not read. The service worker's
            //         process then cancels it, so that the worker does not go on producing a body that nothing reads.
            if (response_with_body.body.has_value() && !Fetch::Fetching::main_fetch_sets_the_body_to_null(*fetch_params->request(), descriptor.status)) {
                auto reader = ResponseBodyReader::create(*response_with_body.body, fetch_params);
                if (reader.is_error()) {
                    dbgln("Unable to take up the channel of a service worker's response body: {}", reader.error());
                    return Fetch::Infrastructure::Response::network_error("The body of the service worker's response could not be read"_string);
                }
                internal_response->set_body(Fetch::Infrastructure::ResponseBody { reader.value()->channel(), {} });
                reader.value()->set_response(internal_response);

                // 10.2.5.3. Let cancelAlgorithm be an action that cancels reader.
                // AD-HOC: A body that the fetch discards or stops reading is cancelled in the service worker's
                //         process, so that the worker does not go on producing a body that nothing reads.
                fetch_params->set_body_transport(*reader.value());
                auto& response_body_readers = handle_fetch_state().response_body_readers;
                response_body_readers.remove_all_matching([](auto const&, auto const& reader) { return !reader; });
                response_body_readers.set(fetch_event_id, reader.value()->make_weak_ptr());
            }
            return response_of_type(descriptor.type, move(internal_response));
        });
}

static void complete_fetch_event(u64 fetch_event_id, RefPtr<Fetch::Infrastructure::Response> response)
{
    auto pending = handle_fetch_state().pending_fetch_events.take(fetch_event_id);
    if (pending.has_value())
        pending->on_complete->function()(move(response));
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
static void finish_fetch_events_waiting_for_channel(HTML::EnvironmentId const& client, ServiceWorkerId service_worker)
{
    struct WaitingFetchEvent {
        u64 id { 0 };
        bool was_sent_before { false };
    };
    Vector<WaitingFetchEvent> fetch_events;
    for (auto const& [fetch_event_id, pending] : handle_fetch_state().pending_fetch_events) {
        if (pending.client == client && pending.service_worker == service_worker && pending.request_waiting_for_channel.has_value())
            fetch_events.append({ fetch_event_id, pending.was_sent_again });
    }
    for (auto const& fetch_event : fetch_events) {
        // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
        //     handleFetchFailed to true.
        // 21. If respondWithEntered is false, then:
        //     4. Return null.
        // AD-HOC: An event that was sent before gets a network error, as the service worker can have entered
        //         respondWith() for it before it stopped, which this process cannot tell.
        if (fetch_event.was_sent_before)
            complete_fetch_event(fetch_event.id, Fetch::Infrastructure::Response::network_error("The service worker could not handle the fetch event"_string));
        else
            complete_fetch_event(fetch_event.id, nullptr);
    }
}

static void send_fetch_event(FetchEventChannel& channel, u64 fetch_event_id);

// https://fetch.spec.whatwg.org/#concept-http-fetch
// 3.2. If requestForServiceWorker's body is non-null, then:
//      [...]
//      4. Set requestForServiceWorker's body's stream to the result of requestForServiceWorker's body's stream piped
//         through transformStream.
// AD-HOC: A request's body crosses to the service worker's process as bytes, so a body without a source has its stream
//         read to its end here before the event is sent.
// FIXME: Pipe the stream to the service worker's process instead. Until then, the event of a request whose stream is
//        not closed is not sent, and a service worker that cancels the request's body does not cancel the stream.
static void read_request_body_stream_for_fetch_event(u64 fetch_event_id, Fetch::Infrastructure::FetchParams const& fetch_params, Fetch::Infrastructure::Request const& request)
{
    auto const* body = request.body().get_pointer<Fetch::Infrastructure::FetchBody>();
    if (!body || body->source().has_value())
        return;
    auto controller = Fetch::Fetching::fetch_controller_of(fetch_params);
    auto const& request_body_reader = controller->algorithms()->request_body_reader();
    if (!request_body_reader.has_value())
        return;
    handle_fetch_state().pending_fetch_events.get(fetch_event_id)->request_body_is_being_read = true;

    auto process_body_chunk = GC::create_function(GC::Heap::the(), GC::captures(fetch_event_id), [](auto& fetch_event_id, ByteBuffer bytes) {
        auto pending = handle_fetch_state().pending_fetch_events.get(fetch_event_id);
        if (!pending.has_value() || !pending->request_waiting_for_channel.has_value())
            return;
        auto& body = pending->request_waiting_for_channel->body;
        if (!body.has_value())
            body = ByteBuffer {};
        body->append(bytes);
    });
    auto process_end_of_body = GC::create_function(GC::Heap::the(), GC::captures(fetch_event_id), [](auto& fetch_event_id) {
        auto& state = handle_fetch_state();
        auto pending = state.pending_fetch_events.get(fetch_event_id);
        if (!pending.has_value())
            return;
        pending->request_body_is_being_read = false;
        auto entry = state.channels.find_if([&](ChannelEntry const& entry) {
            return entry.client == pending->client && entry.service_worker == pending->service_worker;
        });
        if (entry != state.channels.end() && entry->channel)
            send_fetch_event(*entry->channel, fetch_event_id);
    });
    auto process_body_error = GC::create_function(GC::Heap::the(), GC::captures(fetch_event_id), [](auto& fetch_event_id, Streams::StreamError) {
        complete_fetch_event(fetch_event_id, Fetch::Infrastructure::Response::network_error("The body of the request could not be read for the service worker"_string));
    });

    auto const& task_destination = controller->task_destination();
    HTML::TemporaryExecutionContext const execution_context { task_destination.get<GC::Ref<HTML::EnvironmentSettingsObject>>(), HTML::TemporaryExecutionContext::CallbacksEnabled::Yes };
    request_body_reader->body->incrementally_read_loop(request_body_reader->reader, task_destination, process_body_chunk, process_end_of_body, process_body_error);
}

static void send_fetch_event(FetchEventChannel& channel, u64 fetch_event_id)
{
    auto pending = handle_fetch_state().pending_fetch_events.get(fetch_event_id);
    if (!pending.has_value() || !pending->request_waiting_for_channel.has_value() || pending->request_body_is_being_read)
        return;

    // NB: A channel whose transport closed has yet to run its close steps. They ask the Hub for a new channel, which
    //     the event is then sent on.
    if (!channel.is_open()) {
        NonnullRefPtr protect = channel;
        channel.close();
        return;
    }

    // https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
    // 22.2. Return networkError.
    // AD-HOC: An event that is unsettled when the service worker stops is sent again once the service worker runs
    //         again, as in other engines. It is sent again once only.
    Function<void(FetchEventRequest)> on_closed_before_settled;
    if (!pending->was_sent_again) {
        on_closed_before_settled = [fetch_event_id](FetchEventRequest request) {
            auto pending = handle_fetch_state().pending_fetch_events.get(fetch_event_id);
            if (!pending.has_value())
                return;
            pending->was_sent_again = true;
            pending->fetch_id = {};
            pending->request_waiting_for_channel = move(request);
        };
    }
    pending->fetch_id = channel.dispatch_fetch_event(
        pending->request_waiting_for_channel.release_value(),
        [fetch_event_id, fetch_params = pending->fetch_params](FetchEventResult result) {
            complete_fetch_event(fetch_event_id, response_from(fetch_event_id, move(result), fetch_params));
        },
        move(on_closed_before_settled));
}

static void request_channel(Page& page, HTML::EnvironmentId const& client, ServiceWorkerId service_worker)
{
    auto& state = handle_fetch_state();
    auto channel_request = ++state.next_request_id;
    state.channels.append(ChannelEntry {
        .client = client,
        .service_worker = service_worker,
        .channel = {},
        .channel_request = channel_request,
    });
    if (page.client().page_did_request_service_worker_fetch_channel(channel_request, client, service_worker) == HubWillReply::No)
        service_worker_fetch_channel_ready(channel_request, false, {});
}

static void close_channels_of_departed_clients()
{
    Vector<NonnullRefPtr<FetchEventChannel>> channels_to_close;
    for (auto const& entry : handle_fetch_state().channels) {
        if (entry.channel && !entry.channel->has_pending_fetch_events() && !HTML::environment_settings_object_with_id(entry.client))
            channels_to_close.append(*entry.channel);
    }
    for (auto& channel : channels_to_close)
        channel->close();
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
// 17.4.20. If fetchController state is "terminated" or "aborted", then:
// NB: The worker's process is told, and signals abort on abortController.
static void cancel_fetch_event(u64 fetch_event_id, Optional<HTML::IPCSerializationRecord> const& serialized_abort_reason)
{
    // 1. Let deserializedError be the result of deserialize a serialized abort reason given fetchController's
    //    serialized abort reason and workerRealm.
    // NB: The worker's process deserializes the reason in workerRealm.
    auto& state = handle_fetch_state();
    if (auto reader = state.response_body_readers.take(fetch_event_id); reader.has_value()) {
        if (auto transport = reader->strong_ref())
            transport->stop();
        return;
    }
    auto pending = state.pending_fetch_events.take(fetch_event_id);
    if (!pending.has_value() || !pending->fetch_id.has_value())
        return;
    auto entry = state.channels.find_if([&](ChannelEntry const& entry) {
        return entry.client == pending->client && entry.service_worker == pending->service_worker;
    });
    if (entry != state.channels.end() && entry->channel)
        entry->channel->cancel_fetch(*pending->fetch_id, serialized_abort_reason.map([](auto const& record) { return MUST(ByteBuffer::copy(record.data.span())); }));
}

// https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
static Optional<u64> create_fetch_event_and_dispatch(Page& page, Fetch::Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<Fetch::Infrastructure::Request> const& request, HTML::EnvironmentId const& client, ServiceWorkerId active_worker, HandleFetchCallback on_complete)
{
    auto& state = handle_fetch_state();

    // 1. Let response be null.
    // 2. Let eventCanceled be false.
    // 3. Let client be request's client.
    // 4. Let activeWorker be registration's active worker.
    // 5. Let eventHandled be null.
    // 6. Let handleFetchFailed be false.
    // 7. Let respondWithEntered be false.
    // 8. Let networkError be a network error.
    // FIXME: 9. If raceResponse is not null:
    // 10. Let shouldSoftUpdate be true if any of the following are true, and false otherwise:
    //     - request is a non-subresource request.
    //     - request is a subresource request and registration is stale.
    // NB: The Hub holds the registration, and runs Soft Update with it as Handle Fetch tells it to.

    // 11. If the result of running the Should Skip Event algorithm with "fetch" and activeWorker is true, then:
    // NB: The Hub holds activeWorker's set of event types to handle, and says so when it is asked for a channel
    //     to a service worker whose set does not contain "fetch".
    if (state.service_workers_to_skip_fetch_events_of.contains(active_worker)) {
        // 1. If shouldSoftUpdate is true, then in parallel run the Soft Update algorithm with registration.
        // 2. Return null.
        on_complete->function()(nullptr);
        return {};
    }

    // FIXME: 12. If activeWorker's all fetch listeners are empty flag is set:
    // FIXME: 13. If useHighResPerformanceTimers is true, then set useHighResPerformanceTimers to activeWorker's global
    //            object's cross-origin isolated capability.
    // FIXME: 14. Let timingInfo's start time be the coarsened shared current time given useHighResPerformanceTimers.

    // 15. If activeWorker's state is "activating", wait for activeWorker's state to become "activated".
    // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
    //     handleFetchFailed to true.
    // 17. Else:
    //     1. Set workerRealm to the relevant realm of the activeWorker's global object.
    //     2. Set eventHandled to a new promise in workerRealm.
    //     3. If raceResponse is not null, set activeWorker's global object's race response map[request] to
    //        raceResponse.
    //     4. Queue a task task to run the following substeps:
    // 18. Wait for task to have executed or for handleFetchFailed to be true.
    // NB: The Hub runs the worker, and the worker's process waits for it to be activated and runs the task. That
    //     process runs the steps that follow too, and says what they return.
    // 19. If shouldSoftUpdate is true, then in parallel run the Soft Update algorithm with registration.
    // FIXME: 20. If activeWorker's global object's race response map[request] exists, remove activeWorker's global
    //            object's race response map[request].
    close_channels_of_departed_clients();

    auto fetch_event_id = ++state.next_fetch_event_id;
    state.pending_fetch_events.set(fetch_event_id, PendingFetchEvent {
                                                       .on_complete = GC::make_root(on_complete),
                                                       .client = client,
                                                       .service_worker = active_worker,
                                                       .fetch_params = fetch_params,
                                                       .request_waiting_for_channel = describe_request(*request),
                                                       .fetch_id = {},
                                                   });

    read_request_body_stream_for_fetch_event(fetch_event_id, fetch_params, *request);

    auto entry = state.channels.find_if([&](ChannelEntry const& entry) {
        return entry.client == client && entry.service_worker == active_worker;
    });
    if (entry != state.channels.end()) {
        // NB: The events that wait for the channel are sent once the Hub has set it up.
        if (entry->channel)
            send_fetch_event(*entry->channel, fetch_event_id);
        return fetch_event_id;
    }

    request_channel(page, client, active_worker);
    return fetch_event_id;
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
static Optional<u64> handle_fetch_with_registration(Page& page, Fetch::Infrastructure::FetchParams const& fetch_params, NonnullRefPtr<Fetch::Infrastructure::Request> const& request, HTML::EnvironmentId const& client, ServiceWorkerId active_worker, HandleFetchCallback on_complete)
{
    // 11. Let activeWorker be registration's active worker.
    // 12. Let shouldSoftUpdate be true if any of the following are true, and false otherwise:
    //     - request is a non-subresource request.
    //     - request is a subresource request and registration is stale.
    // NB: The Hub holds the registration, and runs Soft Update with it. It does so for a non-subresource
    //     request as it matches the registration, and is told of subresource requests at an interval.
    if (request->is_subresource_request()) {
        static constexpr auto report_interval = AK::Duration::from_seconds(60 * 60);
        auto& state = handle_fetch_state();
        auto now = MonotonicTime::now_coarse();
        auto last_report = state.last_subresource_fetch_reports.get(active_worker);
        if (!last_report.has_value() || now - *last_report >= report_interval) {
            state.last_subresource_fetch_reports.set(active_worker, now);
            page.client().page_did_fetch_subresource_with_service_worker(client, active_worker);
        }
    }

    // FIXME: 13. If activeWorker's list of router rules is not empty:
    // 14. Let responseForAutoPreload be null.
    // 15. If request is a navigation request, request's method is `GET`, registration's active worker's set of event
    //     types to handle contains fetch, and registration's active worker's all fetch listeners are empty flag is not
    //     set then:
    // NB: The Hub fetches navigation requests.
    // 16. Else, resolve preloadResponse with undefined.
    // NB: The worker's process creates the fetch event's preloadResponse.

    // 17. Let fetchResult be the result of Create Fetch Event and Dispatch with request, registration,
    //     useHighResPerformanceTimers, timingInfo, workerRealm, reservedClient, preloadResponse, and
    //     responseForAutoPreload.
    // FIXME: 18. If timingInfo's worker final router source is not an empty string:
    // 19. Return fetchResult.
    return create_fetch_event_and_dispatch(page, fetch_params, request, client, active_worker, on_complete);
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
HandleFetchCancelSteps handle_fetch(Page& page, NonnullRefPtr<Fetch::Infrastructure::FetchParams const> fetch_params, NonnullRefPtr<Fetch::Infrastructure::Request> request, HandleFetchCallback on_complete)
{
    using Destination = Fetch::Infrastructure::Request::Destination;

    // 1. Let registration be null.
    // 2. Let client be request's client.
    // 3. Let reservedClient be request's reserved client.
    auto reserved_client = request->reserved_client_snapshot();

    // 4. Let preloadResponse be a new promise.
    // NB: The worker's process creates it.
    // 5. Let workerRealm be null.
    // FIXME: 6. Let timingInfo be a new service worker timing info.

    // 7. Assert: request's destination is not "serviceworker".
    // 8. If request's destination is either "embed" or "object", then:
    //    1. Return null.
    // NB: The fetch engine offers no such request.
    VERIFY(request->destination() != Destination::ServiceWorker && request->destination() != Destination::Embed && request->destination() != Destination::Object);

    // 9. Else if request is a non-subresource request, then:
    if (request->is_non_subresource_request()) {
        // 1. If reservedClient is not null and is an environment settings object, then:
        //    1. If reservedClient is not a secure context, return null.
        // 2. Else:
        //    1. If request's url is not a potentially trustworthy URL, return null.
        // 3. If request is a navigation request and the navigation triggering it was initiated with a shift+reload or
        //    equivalent, return null.
        // 4. Assert reservedClient is not null.
        // NB: The fetch engine offers no request that these steps return null for.
        VERIFY(reserved_client);

        // NB: The Hub fetches navigation requests. The reserved client of any other non-subresource request that
        //     is fetched here is the environment settings object of a worker, for the worker's script.
        if (!reserved_client->kind.has<Fetch::Infrastructure::SettingsObjectContext>()) {
            on_complete->function()(nullptr);
            return {};
        }

        // 5. Let storage key be the result of running obtain a storage key given reservedClient.
        // 6. Set registration to the result of running Match Service Worker Registration given storage key and
        //    request's url.
        // NB: The Hub holds the registrations, and obtains the storage key from its own record of the worker
        //     whose environment settings object the reserved client is.
        // AD-HOC: This is the request's current URL, so that a registration can match the URL a redirect leads to.
        auto& state = handle_fetch_state();
        auto request_id = ++state.next_request_id;
        auto is_report = request->destination() == Destination::Report;

        // NB: Once the registration is known, stopping the fetch cancels its fetch event.
        auto cancellation = adopt_ref(*new Cancellation);
        auto on_match = GC::create_function(page.heap(), GC::captures(GC::Ref { page }, fetch_params, request, on_complete, reserved_client->id, is_report, cancellation), [](auto& page, auto& fetch_params, auto& request, auto& on_complete, auto& reserved_client_id, auto& is_report, auto& cancellation, Optional<ServiceWorkerControllerMatch> match) {
            if (cancellation->cancelled)
                return;

            // 7. If registration is null or registration's active worker is null, return null.
            // AD-HOC: A reserved client that used a registration stops using it here, as a redirect can lead out of
            //         the registration's scope. The Hub recorded the same.
            if (!match.has_value()) {
                if (auto settings_object = HTML::environment_settings_object_with_id(reserved_client_id); settings_object && !is_report)
                    settings_object->active_service_worker = {};
                on_complete->function()(nullptr);
                return;
            }

            // 8. If request's destination is not "report", set reservedClient's active service worker to registration's
            //    active worker.
            // NB: The Hub recorded the same.
            if (!is_report) {
                if (auto settings_object = HTML::environment_settings_object_with_id(reserved_client_id))
                    settings_object->active_service_worker = match->active_worker;
            }

            // NOTE: From this point, the service worker client starts to use its active service worker's containing
            //       service worker registration.
            cancellation->fetch_event_id = handle_fetch_with_registration(*page, *fetch_params, request, reserved_client_id, match->active_worker.id, on_complete);
        });
        state.pending_matches.set(request_id, PendingMatch { GC::make_root(on_match) });
        if (page.client().page_did_request_service_worker_match(request_id, reserved_client->id, request->current_url()) == HubWillReply::No) {
            state.pending_matches.remove(request_id);
            on_complete->function()(nullptr);
            return {};
        }
        return GC::create_function(page.heap(), GC::captures(cancellation, request_id), [](auto& cancellation, auto& request_id, Optional<HTML::IPCSerializationRecord> const& serialized_abort_reason) {
            cancellation->cancelled = true;
            handle_fetch_state().pending_matches.remove(request_id);
            if (cancellation->fetch_event_id.has_value())
                cancel_fetch_event(*cancellation->fetch_event_id, serialized_abort_reason);
        });
    }

    // 10. Else if request is a subresource request, then:
    // 1. If client's active service worker is non-null, set registration to client's active service worker's
    //    containing service worker registration.
    // 2. Else, return null.
    // NB: The fetch engine offers a subresource request only if its client's active service worker was non-null when
    //     the request's fetch started.
    VERIFY(request->is_subresource_request());
    auto const& client = request->client_snapshot();
    VERIFY(client && client->active_service_worker.has_value());
    auto fetch_event_id = handle_fetch_with_registration(page, *fetch_params, request, client->id, *client->active_service_worker, on_complete);
    if (!fetch_event_id.has_value())
        return {};
    return GC::create_function(page.heap(), GC::captures(*fetch_event_id), [](auto& fetch_event_id, Optional<HTML::IPCSerializationRecord> const& serialized_abort_reason) {
        cancel_fetch_event(fetch_event_id, serialized_abort_reason);
    });
}

void service_worker_match_finished(ServiceWorkerRequestId request_id, Optional<ServiceWorkerControllerMatch> match)
{
    auto pending_match = handle_fetch_state().pending_matches.take(request_id);
    if (!pending_match.has_value())
        return;
    pending_match->on_match->function()(move(match));
}

void service_worker_fetch_channel_ready(ServiceWorkerRequestId request_id, bool should_skip_fetch_events, Optional<IPC::TransportHandle> handle)
{
    auto& state = handle_fetch_state();
    auto entry = state.channels.find_if([&](ChannelEntry const& entry) { return entry.channel_request == request_id; });
    if (entry == state.channels.end())
        return;
    auto client = entry->client;
    auto service_worker = entry->service_worker;

    // https://w3c.github.io/ServiceWorker/#create-fetch-event-and-dispatch
    // 11. If the result of running the Should Skip Event algorithm with "fetch" and activeWorker is true, then:
    //     2. Return null.
    if (should_skip_fetch_events) {
        state.channels.remove(entry.index());
        state.service_workers_to_skip_fetch_events_of.set(service_worker);
        Vector<u64> fetch_event_ids;
        for (auto const& [fetch_event_id, pending] : state.pending_fetch_events) {
            if (pending.client == client && pending.service_worker == service_worker && pending.request_waiting_for_channel.has_value())
                fetch_event_ids.append(fetch_event_id);
        }
        for (auto fetch_event_id : fetch_event_ids)
            complete_fetch_event(fetch_event_id, nullptr);
        return;
    }

    // 16. If the result of running the Run Service Worker algorithm with activeWorker is failure, then set
    //     handleFetchFailed to true.
    // NB: The Hub gives no channel for a worker that could not run.
    RefPtr<FetchEventChannel> channel;
    if (handle.has_value()) {
        if (auto channel_or_error = FetchEventChannel::create(*handle); !channel_or_error.is_error())
            channel = channel_or_error.release_value();
    }
    if (!channel) {
        state.channels.remove(entry.index());
        finish_fetch_events_waiting_for_channel(client, service_worker);
        return;
    }

    // NB: A channel that closes takes the worker's process with it or was closed by it, so the next fetch event asks
    //     the Hub for a new one.
    channel->on_close = [client, service_worker] {
        auto& state = handle_fetch_state();
        state.channels.remove_all_matching([&](ChannelEntry const& entry) {
            return entry.client == client && entry.service_worker == service_worker && entry.channel;
        });

        auto has_fetch_events_to_send_again = any_of(state.pending_fetch_events, [&](auto const& entry) {
            return entry.value.client == client && entry.value.service_worker == service_worker && entry.value.request_waiting_for_channel.has_value();
        });
        if (!has_fetch_events_to_send_again)
            return;
        auto settings = HTML::environment_settings_object_with_id(client);
        if (!settings) {
            finish_fetch_events_waiting_for_channel(client, service_worker);
            return;
        }
        request_channel(settings->page(), client, service_worker);
    };
    entry->channel = channel;
    entry->channel_request = {};

    Vector<u64> fetch_event_ids;
    for (auto const& [fetch_event_id, pending] : state.pending_fetch_events) {
        if (pending.client == client && pending.service_worker == service_worker && pending.request_waiting_for_channel.has_value())
            fetch_event_ids.append(fetch_event_id);
    }
    quick_sort(fetch_event_ids);
    for (auto fetch_event_id : fetch_event_ids)
        send_fetch_event(*channel, fetch_event_id);
}

}
