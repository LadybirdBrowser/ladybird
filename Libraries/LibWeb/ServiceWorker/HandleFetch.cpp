/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Root.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/WindowOrWorkerGlobalScope.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/ServiceWorker/HandleFetch.h>

namespace Web::ServiceWorker {

namespace {

struct PendingMatch {
    GC::Root<GC::Function<void(Optional<ServiceWorkerControllerMatch>)>> on_match;
};

}

static HashMap<ServiceWorkerRequestId, PendingMatch>& pending_matches()
{
    // NB: The steps in here are cells of the agent whose fetch waits for a match.
    static thread_local NeverDestroyed<HashMap<ServiceWorkerRequestId, PendingMatch>> matches;
    return *matches;
}

// NB: A request ID only has to be unique among the requests of its agent, whose connection the answer comes back on.
static thread_local ServiceWorkerRequestId s_next_match_request_id { 0 };

void forget_pending_matches_of_this_agent()
{
    pending_matches().clear();
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
static void handle_fetch_with_registration(Page&, NonnullRefPtr<Fetch::Infrastructure::Request> const&, ServiceWorkerId, HandleFetchCallback on_complete)
{
    // FIXME: 11. Let activeWorker be registration's active worker.
    // FIXME: 12. Let shouldSoftUpdate be true if any of the following are true, and false otherwise:
    //            - request is a non-subresource request.
    //            - request is a subresource request and registration is stale.
    // FIXME: 13. If activeWorker's list of router rules is not empty:
    // FIXME: 14. Let responseForAutoPreload be null.
    // FIXME: 15. If request is a navigation request, request's method is `GET`, registration's active worker's set of
    //            event types to handle contains fetch, and registration's active worker's all fetch listeners are empty
    //            flag is not set then:
    // FIXME: 16. Else, resolve preloadResponse with undefined.
    // FIXME: 17. Let fetchResult be the result of Create Fetch Event and Dispatch with request, registration,
    //            useHighResPerformanceTimers, timingInfo, workerRealm, reservedClient, preloadResponse, and
    //            responseForAutoPreload.
    // FIXME: 18. If timingInfo's worker final router source is not an empty string:
    // FIXME: 19. Return fetchResult.
    on_complete->function()(nullptr);
}

// https://w3c.github.io/ServiceWorker/#on-fetch-request-algorithm
void handle_fetch(Page& page, NonnullRefPtr<Fetch::Infrastructure::Request> request, HandleFetchCallback on_complete)
{
    using Destination = Fetch::Infrastructure::Request::Destination;

    // AD-HOC: Service workers exist only where their interfaces are exposed, so no registration can match elsewhere.
    if (!HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interfaces()) {
        on_complete->function()(nullptr);
        return;
    }

    // 1. Let registration be null.
    // 2. Let client be request's client.
    // 3. Let reservedClient be request's reserved client.
    auto reserved_client = request->reserved_client_snapshot();

    // FIXME: 4. Let preloadResponse be a new promise.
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
            return;
        }

        // 5. Let storage key be the result of running obtain a storage key given reservedClient.
        // 6. Set registration to the result of running Match Service Worker Registration given storage key and
        //    request's url.
        // NB: The Hub holds the registrations, and obtains the storage key from its own record of the worker
        //     whose environment settings object the reserved client is.
        // AD-HOC: This is the request's current URL, so that a registration can match the URL a redirect leads to.
        auto request_id = ++s_next_match_request_id;
        auto is_report = request->destination() == Destination::Report;
        auto on_match = GC::create_function(page.heap(), GC::captures(GC::Ref { page }, request, on_complete, reserved_client->id, is_report), [](auto& page, auto& request, auto& on_complete, auto& reserved_client_id, auto& is_report, Optional<ServiceWorkerControllerMatch> match) {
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
            handle_fetch_with_registration(*page, request, match->active_worker.id, on_complete);
        });
        pending_matches().set(request_id, PendingMatch { GC::make_root(on_match) });
        if (page.client().page_did_request_service_worker_match(request_id, reserved_client->id, request->current_url()) == HubWillReply::No) {
            pending_matches().remove(request_id);
            on_complete->function()(nullptr);
        }
        return;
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
    handle_fetch_with_registration(page, request, *client->active_service_worker, on_complete);
}

void service_worker_match_finished(ServiceWorkerRequestId request_id, Optional<ServiceWorkerControllerMatch> match)
{
    auto pending_match = pending_matches().take(request_id);
    if (!pending_match.has_value())
        return;
    pending_match->on_match->function()(move(match));
}

}
