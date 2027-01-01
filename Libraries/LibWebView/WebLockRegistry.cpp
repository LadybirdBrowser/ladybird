/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWebView/BrowsingSession.h>
#include <LibWebView/CanonicalEnvironmentSettingsObject.h>
#include <LibWebView/WebLockRegistry.h>

namespace WebView {

using namespace Web::WebLocks;

WebLockClient::~WebLockClient()
{
    end_web_locks();
}

void WebLockClient::end_web_locks()
{
    if (!exchange(m_web_locks_have_ended, true))
        WebLockRegistry::the().terminate_remaining_locks_and_requests(*this);
}

WebLockRegistry& WebLockRegistry::the()
{
    static auto& registry = *new WebLockRegistry;
    return registry;
}

// https://w3c.github.io/web-locks/#obtain-a-lock-manager
static Optional<WebLockManagerKey> key_of_lock_manager(BrowsingSession const* session, CanonicalEnvironmentSettingsObject const* environment)
{
    if (!session || !environment)
        return {};

    auto storage_key = obtain_a_storage_key(*environment);
    if (!storage_key.has_value())
        return {};
    return WebLockManagerKey { session->id(), storage_key.release_value() };
}

void WebLockRegistry::handle_command(WebLockClient& client, BrowsingSession const* session, CanonicalEnvironmentSettingsObject const* environment, LockCommand const& command)
{
    if (client.m_web_locks_have_ended)
        return;

    command.operation.visit(
        [&](RequestLock const& request) {
            auto key = key_of_lock_manager(session, environment);
            if (!key.has_value())
                return client.send_web_lock_notice({ request.id, LockEvent::Refused });
            request_a_lock(*key, request, { .client = &client, .client_id = command.environment_id, .id = request.id, .mode = request.mode });
        },
        [&](ReleaseLock const& release) {
            auto web_locks = client.m_web_locks_by_environment_id.find(command.environment_id.to_string());
            if (web_locks == client.m_web_locks_by_environment_id.end())
                return;
            auto location = web_locks->value.take(release.id);
            // NB: An agent that releases a lock that was stolen has yet to hear of that.
            if (!location.has_value())
                return;
            // NB: The agent hears of this before a request of its own is granted for it.
            client.send_web_lock_notice({ release.id, LockEvent::Released });
            abort_requests_and_release_locks({ location.release_value() });
        },
        [&](QueryLocks const& query) {
            auto key = key_of_lock_manager(session, environment);
            if (!key.has_value())
                return client.send_web_lock_notice({ query.id, LockEvent::Refused });
            auto manager = m_lock_managers.get(*key);
            client.send_web_lock_notice({ query.id, manager.has_value() ? snapshot_the_lock_state(*manager) : LockManagerSnapshot {} });
        },
        [&](TerminateRemainingLocksAndRequests const&) {
            Vector<WebLockLocation> locations;
            if (auto web_locks = client.m_web_locks_by_environment_id.take(command.environment_id.to_string()); web_locks.has_value()) {
                for (auto& [_, location] : *web_locks)
                    locations.append(move(location));
            }
            abort_requests_and_release_locks(locations);
        });
}

// https://w3c.github.io/web-locks/#termination-of-locks
void WebLockRegistry::terminate_remaining_locks_and_requests(WebLockClient& client)
{
    Vector<WebLockLocation> locations;
    for (auto& [_, web_locks] : client.m_web_locks_by_environment_id) {
        for (auto& [_, location] : web_locks)
            locations.append(move(location));
    }
    client.m_web_locks_by_environment_id.clear();
    abort_requests_and_release_locks(locations);
}

// Steps 3.1 to 3.6 of https://w3c.github.io/web-locks/#request-a-lock
void WebLockRegistry::request_a_lock(WebLockManagerKey const& manager, RequestLock const& options, Entry request)
{
    // NB: An agent gives every request an ID of its own. Nothing would let go of the first of two with the same ID.
    auto& web_locks_of_environment = request.client->m_web_locks_by_environment_id.ensure(request.client_id.to_string());
    if (web_locks_of_environment.contains(request.id))
        return;

    // 1. Let queueMap be manager’s lock request queue map.
    // 2. Let queue be the result of getting the lock request queue from queueMap for name.
    auto& resource = m_lock_managers.ensure(manager).ensure(options.name);
    auto& queue = resource.lock_request_queue;

    // 3. Let held be manager’s held lock set.
    auto& held = resource.held_locks;

    auto entry_number = ++m_last_entry_number;

    // 4. If steal is true, then run these steps:
    if (options.steal) {
        // 1. For each lock of held:
        //    1. If lock’s name is name, then run these steps:
        //       1. Remove lock from held.
        //       2. Reject lock’s released promise with an "AbortError" DOMException.
        //          NB: The agent of the lock does this once it hears of it.
        for (auto const& [_, lock] : held) {
            lock.client->m_web_locks_by_environment_id.find(lock.client_id.to_string())->value.remove(lock.id);
            lock.client->send_web_lock_notice({ lock.id, LockEvent::Stolen });
        }
        held.clear();

        // 2. Prepend request in queue.
        // NB: As nothing is held any more, the first request of the queue is granted at once.
        web_locks_of_environment.set(request.id, { manager, options.name, entry_number });
        resource.grant(entry_number, move(request));
    }
    // 5. Otherwise, run these steps:
    else {
        // 1. If ifAvailable is true and request is not grantable, then enqueue the following steps on callback’s
        //    relevant settings object’s responsible event loop:
        //    NB: The agent of the request does this once it hears of it.
        if (options.if_available && (!queue.is_empty() || !resource.held_locks_allow(request.mode)))
            return request.client->send_web_lock_notice({ request.id, LockEvent::NotAvailable });

        // 2. Enqueue request in queue.
        web_locks_of_environment.set(request.id, { manager, options.name, entry_number });
        queue.set(entry_number, move(request));
    }

    // 6. Process the lock request queue queue.
    resource.process_the_lock_request_queue();
}

// Steps 8 and 9 of https://w3c.github.io/web-locks/#grantable
bool WebLockRegistry::Resource::held_locks_allow(LockMode mode) const
{
    // 8. If mode is "exclusive", then return true if no lock in held has name equal to name, and false otherwise.
    if (mode == LockMode::Exclusive)
        return held_locks.is_empty();

    // 9. Otherwise, mode is "shared"; return true if no lock in held has mode "exclusive" and has name equal to name,
    //    and false otherwise.
    // NB: An exclusive lock is the only one that is held, so the first lock tells the mode of all.
    return held_locks.is_empty() || held_locks.begin()->value.mode == LockMode::Shared;
}

// Steps 2.3 to 2.14 of https://w3c.github.io/web-locks/#process-the-lock-request-queue
void WebLockRegistry::Resource::grant(EntryNumber entry_number, Entry request)
{
    // 3. to 12. and 14.
    // NB: The agent of the request does these steps once it hears of the grant. Its lock keeps the ID of the request.
    request.client->send_web_lock_notice({ request.id, LockEvent::Granted });

    // 13. Append lock to manager’s held lock set.
    held_locks.set(entry_number, move(request));
}

// https://w3c.github.io/web-locks/#process-the-lock-request-queue
void WebLockRegistry::Resource::process_the_lock_request_queue()
{
    // 1. Assert: these steps are running on the lock task queue.

    // 2. For each request of queue:
    //    1. If request is not grantable, then return.
    // NOTE: Only the first item in a queue is grantable. Therefore, if something is not grantable then all the following
    //       items are automatically not grantable.
    while (!lock_request_queue.is_empty() && held_locks_allow(lock_request_queue.begin()->value.mode)) {
        // 2. Remove request from queue.
        auto entry_number = lock_request_queue.begin()->key;
        auto request = lock_request_queue.take_first();

        // 3. to 14.
        grant(entry_number, move(request));
    }
}

// Steps 2 to 5 of https://w3c.github.io/web-locks/#snapshot-the-lock-state
LockManagerSnapshot WebLockRegistry::snapshot_the_lock_state(LockManager const& manager)
{
    LockManagerSnapshot snapshot;
    for (auto const& [name, resource] : manager) {
        // 3. For each queue of manager’s lock request queue map’s values:
        //    1. For each request of queue:
        //       1. Append «[ "name" → request’s name, "mode" → request’s mode, "clientId" → request’s clientId ]» to
        //          pending.
        for (auto const& [_, request] : resource.lock_request_queue)
            snapshot.pending.append({ name, request.mode, request.client_id });

        // 5. For each lock of manager’s held lock set:
        //    1. Append «[ "name" → lock’s name, "mode" → lock’s mode, "clientId" → lock’s clientId ]» to held.
        for (auto const& [_, lock] : resource.held_locks)
            snapshot.held.append({ name, lock.mode, lock.client_id });
    }
    return snapshot;
}

// https://w3c.github.io/web-locks/#abort-the-request
// https://w3c.github.io/web-locks/#release-the-lock
void WebLockRegistry::abort_requests_and_release_locks(Vector<WebLockLocation> const& locations)
{
    // NB: All of them go before any queue is processed, so that none of them is granted.
    for (auto const& location : locations) {
        auto& resource = m_lock_managers.find(location.lock_manager)->value.find(location.name)->value;
        if (!resource.lock_request_queue.remove(location.entry_number))
            resource.held_locks.remove(location.entry_number);
    }

    for (auto const& location : locations) {
        auto manager = m_lock_managers.find(location.lock_manager);
        if (manager == m_lock_managers.end())
            continue;
        auto resource = manager->value.find(location.name);
        if (resource == manager->value.end())
            continue;

        resource->value.process_the_lock_request_queue();
        if (resource->value.is_empty())
            manager->value.remove(resource);
        if (manager->value.is_empty())
            m_lock_managers.remove(manager);
    }
}

}
