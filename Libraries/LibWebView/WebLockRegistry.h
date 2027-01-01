/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/String.h>
#include <AK/Traits.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebCommon/StorageAPI/StorageKey.h>
#include <LibWebCommon/WebLocks/WebLockMessages.h>
#include <LibWebView/Export.h>
#include <LibWebView/Forward.h>

namespace WebView {

struct WebLockManagerKey {
    u64 session_id { 0 };
    Web::StorageAPI::StorageKey storage_key;

    bool operator==(WebLockManagerKey const&) const = default;
};

// A page or a worker, which requests locks for the environments that it hosts.
class WEBVIEW_API WebLockClient {
public:
    virtual ~WebLockClient();

    virtual void send_web_lock_notice(Web::WebLocks::LockNotice) = 0;

    // Lets go of the locks and the requests of the client for good. Its script may still run, but gets no more locks.
    void end_web_locks();

private:
    friend class WebLockRegistry;

    // Where the registry has a lock request, or the lock that it turned into.
    struct WebLockLocation {
        WebLockManagerKey lock_manager;
        Utf16String name;
        u64 entry_number { 0 };
    };
    using WebLockLocations = OrderedHashMap<Web::WebLocks::LockRequestId, WebLockLocation>;

    // NB: A page can have very many locks, and the browser process has other pages to serve. So the registry never searches
    //     for what a client, an environment or a request let go of, but finds it from here.
    HashMap<String, WebLockLocations> m_web_locks_by_environment_id;
    bool m_web_locks_have_ended { false };
};

}

namespace AK {

template<>
struct Traits<WebView::WebLockManagerKey> : public DefaultTraits<WebView::WebLockManagerKey> {
    static unsigned hash(WebView::WebLockManagerKey const& key)
    {
        return pair_int_hash(u64_hash(key.session_id), Traits<Web::StorageAPI::StorageKey>::hash(key.storage_key));
    }
};

}

namespace WebView {

// The lock managers, which the agents of all processes share. Hub finds the lock manager of an environment from its own
// record of that environment; agents can't choose a lock manager.
class WEBVIEW_API WebLockRegistry {
public:
    AK_ALLOC_WITH_KMALLOC;

    static WebLockRegistry& the();

    // The environment is the one that the command names, or null if the client doesn't host that one.
    void handle_command(WebLockClient&, BrowsingSession const*, CanonicalEnvironmentSettingsObject const*, Web::WebLocks::LockCommand const&);

    void terminate_remaining_locks_and_requests(WebLockClient&);

private:
    WebLockRegistry() = default;

    using EntryNumber = u64;
    using WebLockLocation = WebLockClient::WebLockLocation;

    // A lock request, or the lock that it turned into: https://w3c.github.io/web-locks/#lock-request and
    // https://w3c.github.io/web-locks/#lock.
    struct Entry {
        WebLockClient* client { nullptr };
        Web::HTML::EnvironmentId client_id;
        Web::WebLocks::LockRequestId id { 0 };
        Web::WebLocks::LockMode mode { Web::WebLocks::LockMode::Exclusive };
    };
    using Entries = OrderedHashMap<EntryNumber, Entry>;

    // What a lock manager has for a name.
    struct Resource {
        // https://w3c.github.io/web-locks/#lock-request-queue
        Entries lock_request_queue;
        // The locks of the held lock set, https://w3c.github.io/web-locks/#held-lock-set, that have the name.
        Entries held_locks;

        bool is_empty() const { return lock_request_queue.is_empty() && held_locks.is_empty(); }
        bool held_locks_allow(Web::WebLocks::LockMode) const;
        void grant(EntryNumber, Entry);
        void process_the_lock_request_queue();
    };

    // https://w3c.github.io/web-locks/#lock-manager
    // NB: This keeps the order of query()'s lists the same from run to run.
    using LockManager = OrderedHashMap<Utf16String, Resource>;

    void request_a_lock(WebLockManagerKey const&, Web::WebLocks::RequestLock const&, Entry);
    static Web::WebLocks::LockManagerSnapshot snapshot_the_lock_state(LockManager const&);
    void abort_requests_and_release_locks(Vector<WebLockLocation> const&);

    // NB: Lock managers and resources that become empty leave their maps.
    HashMap<WebLockManagerKey, LockManager> m_lock_managers;
    EntryNumber m_last_entry_number { 0 };
};

}
