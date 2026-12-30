/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ConditionVariable.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/OwnPtr.h>
#include <AK/RefCounted.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibCore/Forward.h>
#include <LibDatabase/Forward.h>
#include <LibThreading/Thread.h>
#include <LibWebView/Autocomplete.h>
#include <LibWebView/Export.h>
#include <LibWebView/ExtensionPlaces.h>
#include <LibWebView/HistoryStore.h>

namespace WebView {

// Serializes local omnibox queries on one background thread. The worker owns a separate SQLite
// connection, so neither retrieval nor ranking touches the UI thread's prepared statements.
class WEBVIEW_API AutocompleteService {
    AK_MAKE_NONCOPYABLE(AutocompleteService);
    AK_MAKE_NONMOVABLE(AutocompleteService);

public:
    AK_ALLOC_WITH_KMALLOC;

    using ClientID = u64;
    using OnQueryComplete = Function<void(AutocompleteQueryID, Vector<AutocompleteSuggestion>)>;

    AutocompleteService(Core::EventLoop&, Optional<ByteString> history_database_directory);
    ~AutocompleteService();

    ClientID register_client(OnQueryComplete);
    void unregister_client(ClientID);

    void query(ClientID, AutocompleteQueryID, String, size_t max_suggestions, Vector<AutocompleteSuggestion> additional_suggestions = {});
    void cancel(ClientID);
    void record_engagement(OmniboxEngagement);
    HistoryStore::Removal remove_history_entry(HistoryStore&, URL::URL const&, RemoveHistoryEntryEngagements);
    ErrorOr<Vector<String>> forget_history_site(HistoryStore&, URL::URL const&);
    bool clear_history_since(HistoryStore&, UnixDateTime);

    // Finds the pages of the history that extensions search for, see ExtensionPlaces.h, and calls on_complete with them
    // on the main thread, or with no value when this service has no connection to the history database.
    using OnHistorySearchComplete = Function<void(Optional<ErrorOr<Vector<HistoryEntry>>>)>;
    void search_history(ExtensionHistorySearch, OnHistorySearchComplete on_complete);

private:
    struct Client final : public RefCounted<Client> {
        explicit Client(OnQueryComplete callback)
            : on_query_complete(move(callback))
        {
        }

        OnQueryComplete on_query_complete;
        Optional<AutocompleteQueryID> active_query_id;
    };

    struct Query {
        ClientID client_id { 0 };
        AutocompleteQueryID query_id { 0 };
        String input;
        size_t max_suggestions { 0 };
        Vector<AutocompleteSuggestion> additional_suggestions;
    };

    intptr_t worker_main(Optional<ByteString> history_database_directory);
    void write_pending_engagements(HistoryStore&);
    void deliver(Query const&, Vector<AutocompleteSuggestion>);
    bool query_is_current(Query const&);

    Core::EventLoop& m_main_event_loop;
    HashMap<ClientID, NonnullRefPtr<Client>> m_clients;
    ClientID m_next_client_id { 0 };

    // Serialize history removal with taking and writing the batch, without blocking the UI on a history search.
    // Also protects the in-memory fallback. Take this before m_worker_mutex when both are needed.
    Mutex m_engagement_write_mutex;
    OwnPtr<HistoryStore> m_transient_engagements;

    Mutex m_worker_mutex;
    ConditionVariable m_worker_condition { m_worker_mutex };
    HashMap<ClientID, Query> m_active_queries;
    Vector<Query> m_pending_queries;
    Vector<OmniboxEngagement> m_pending_engagements;
    struct HistorySearch {
        ExtensionHistorySearch search;
        OnHistorySearchComplete on_complete;
        bool was_interrupted { false };
    };
    Vector<HistorySearch> m_pending_history_searches;
    bool m_running_interruptible_history_search { false };
    bool m_history_search_was_interrupted { false };
    Optional<ClientID> m_running_query_client_id;
    Database::Database* m_interruptible_database { nullptr };
    bool m_stopping { false };
    NonnullRefPtr<Threading::Thread> m_worker;
};

}
