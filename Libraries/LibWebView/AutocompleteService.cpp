/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Debug.h>
#include <AK/Mutex.h>
#include <AK/OwnPtr.h>
#include <AK/ScopeGuard.h>
#include <LibCore/EventLoop.h>
#include <LibDatabase/Database.h>
#include <LibWebView/AutocompleteRanker.h>
#include <LibWebView/AutocompleteService.h>
#include <LibWebView/HistoryStore.h>

namespace WebView {

AutocompleteService::AutocompleteService(Core::EventLoop& main_event_loop, Optional<ByteString> history_database_directory)
    : m_main_event_loop(main_event_loop)
    , m_worker(Threading::Thread::construct("Omnibox"sv, [this, history_database_directory = move(history_database_directory)]() mutable {
        return worker_main(move(history_database_directory));
    }))
{
    m_worker->start();
}

AutocompleteService::~AutocompleteService()
{
    {
        MutexLocker locker(m_worker_mutex);
        m_stopping = true;
        m_pending_queries.clear();
        m_pending_history_searches.clear();
        if (m_interruptible_database)
            m_interruptible_database->interrupt();
        m_worker_condition.signal();
    }

    [[maybe_unused]] auto result = m_worker->join();
}

AutocompleteService::ClientID AutocompleteService::register_client(OnQueryComplete on_query_complete)
{
    ++m_next_client_id;
    VERIFY(m_next_client_id != 0);
    m_clients.set(m_next_client_id, adopt_ref(*new Client { move(on_query_complete) }));
    return m_next_client_id;
}

void AutocompleteService::unregister_client(ClientID client_id)
{
    cancel(client_id);
    m_clients.remove(client_id);
}

void AutocompleteService::query(ClientID client_id, AutocompleteQueryID query_id, String input, size_t max_suggestions, Vector<AutocompleteSuggestion> additional_suggestions)
{
    auto client = m_clients.find(client_id);
    if (client == m_clients.end())
        return;
    client->value->active_query_id = query_id;

    Query query { client_id, query_id, move(input), max_suggestions, move(additional_suggestions) };
    MutexLocker locker(m_worker_mutex);
    m_active_queries.set(client_id, query);
    m_pending_queries.remove_all_matching([&](auto const& query) {
        return query.client_id == client_id;
    });
    m_pending_queries.append(move(query));
    if ((m_running_query_client_id == client_id || m_running_interruptible_history_search) && m_interruptible_database) {
        m_history_search_was_interrupted = m_running_interruptible_history_search;
        m_interruptible_database->interrupt();
    }
    m_worker_condition.signal();
}

void AutocompleteService::cancel(ClientID client_id)
{
    if (auto client = m_clients.find(client_id); client != m_clients.end())
        client->value->active_query_id = {};

    MutexLocker locker(m_worker_mutex);
    m_active_queries.remove(client_id);
    m_pending_queries.remove_all_matching([&](auto const& query) {
        return query.client_id == client_id;
    });
    if (m_running_query_client_id == client_id && m_interruptible_database)
        m_interruptible_database->interrupt();
}

void AutocompleteService::record_engagement(OmniboxEngagement engagement)
{
    MutexLocker locker(m_worker_mutex);
    m_pending_engagements.append(move(engagement));
    m_worker_condition.signal();
}

void AutocompleteService::search_history(ExtensionHistorySearch search, OnHistorySearchComplete on_complete)
{
    MutexLocker locker(m_worker_mutex);
    m_pending_history_searches.append({ move(search), move(on_complete) });
    m_worker_condition.signal();
}

bool AutocompleteService::query_is_current(Query const& query)
{
    MutexLocker locker(m_worker_mutex);
    if (m_stopping)
        return false;
    auto active_query = m_active_queries.find(query.client_id);
    return active_query != m_active_queries.end()
        && active_query->value.query_id == query.query_id;
}

intptr_t AutocompleteService::worker_main(Optional<ByteString> history_database_directory)
{
    RefPtr<Database::Database> database;
    OwnPtr<HistoryStore> history_store;

    if (history_database_directory.has_value()) {
        auto database_or_error = Database::Database::create(*history_database_directory, "History"sv);
        if (database_or_error.is_error()) {
            warnln("Unable to open the omnibox history database: {}", database_or_error.error());
        } else {
            database = database_or_error.release_value();
            auto history_store_or_error = HistoryStore::create(*database);
            if (history_store_or_error.is_error())
                warnln("Unable to prepare the omnibox history database: {}", history_store_or_error.error());
            else
                history_store = history_store_or_error.release_value();
        }
    }
    // NB: The store of the UI holds the history when this thread has none of its own, so extensions search there.
    bool const reads_history_database = history_store != nullptr;
    if (!history_store)
        history_store = HistoryStore::create();

    while (true) {
        Optional<Query> query;
        Vector<OmniboxEngagement> engagements;
        Optional<HistorySearch> history_search;
        {
            MutexLocker locker(m_worker_mutex);
            m_worker_condition.wait_while([&] {
                return !m_stopping && m_pending_queries.is_empty() && m_pending_engagements.is_empty() && m_pending_history_searches.is_empty();
            });
            if (m_stopping && m_pending_engagements.is_empty())
                return 0;
            // NB: The query of the user goes first, and extensions search one at a time between queries.
            if (!m_stopping && !m_pending_queries.is_empty())
                query = m_pending_queries.take_first();
            else if (!m_stopping && !m_pending_history_searches.is_empty())
                history_search = m_pending_history_searches.take_first();
            engagements = move(m_pending_engagements);
        }

        for (auto const& engagement : engagements)
            history_store->record_omnibox_engagement(engagement, engagement.used_at);
        if (history_search.has_value() && !reads_history_database) {
            m_main_event_loop.deferred_invoke([on_complete = move(history_search->on_complete)]() mutable {
                on_complete({});
            });
            continue;
        }
        if (history_search.has_value()) {
            // NB: A query of the user interrupts a search of extensions, which runs again after it. A search that was
            //     interrupted once runs to its end, so that typing cannot hold it back for ever.
            {
                MutexLocker locker(m_worker_mutex);
                if (!history_search->was_interrupted) {
                    m_running_interruptible_history_search = true;
                    m_interruptible_database = database.ptr();
                }
            }
            auto const& search = history_search->search;
            auto entries = history_store->list_entries(search.text, 0, search.max_results, { .visited_since = UnixDateTime::from_milliseconds_since_epoch(search.visited_since_in_milliseconds), .visited_until = UnixDateTime::from_milliseconds_since_epoch(search.visited_until_in_milliseconds), .with_favicons = false, .match_each_word = true });
            MutexLocker locker(m_worker_mutex);
            m_running_interruptible_history_search = false;
            m_interruptible_database = nullptr;
            if (exchange(m_history_search_was_interrupted, false)) {
                history_search->was_interrupted = true;
                m_pending_history_searches.prepend(history_search.release_value());
                continue;
            }
            m_main_event_loop.deferred_invoke([on_complete = move(history_search->on_complete), entries = move(entries)]() mutable {
                on_complete(move(entries));
            });
            continue;
        }
        if (!query.has_value())
            continue;

        {
            MutexLocker locker(m_worker_mutex);
            m_running_query_client_id = query->client_id;
            m_interruptible_database = database.ptr();
        }
        ScopeGuard clear_running_query = [&] {
            MutexLocker locker(m_worker_mutex);
            m_running_query_client_id = {};
            m_interruptible_database = nullptr;
        };

        if (!query_is_current(*query))
            continue;

        auto preliminary_limit = autocomplete_preliminary_limit(query->max_suggestions);
        auto history_entries = history_store->autocomplete_entries(query->input, preliminary_limit);
        if (!query_is_current(*query))
            continue;
        auto suggestions = rank_history_suggestions(query->input, move(history_entries), preliminary_limit);
        if (!query_is_current(*query))
            continue;
        suggestions.extend(query->additional_suggestions);
        auto engagements_for_query = history_store->omnibox_engagements(query->input, 200);
        if (!query_is_current(*query))
            continue;
        suggestions.extend(rank_engagement_suggestions(query->input, move(engagements_for_query), preliminary_limit));
        if (!query_is_current(*query))
            continue;
        deliver(*query, move(suggestions));
    }
}

void AutocompleteService::deliver(Query const& query, Vector<AutocompleteSuggestion> suggestions)
{
    m_main_event_loop.deferred_invoke([this, client_id = query.client_id, query_id = query.query_id, suggestions = move(suggestions)]() mutable {
        auto client = m_clients.find(client_id);
        if (client == m_clients.end() || client->value->active_query_id != query_id)
            return;
        auto protected_client = client->value;
        protected_client->on_query_complete(query_id, move(suggestions));
    });
}

}
