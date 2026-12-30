/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibDatabase/Forward.h>
#include <LibURL/URL.h>
#include <LibWebView/Export.h>
#include <LibWebView/FaviconStore.h>
#include <LibWebView/HistoryVisitTransition.h>
#include <LibWebView/OmniboxEngagement.h>

namespace WebView {

struct WEBVIEW_API HistoryEntry {
    String url;
    Optional<String> title;
    Optional<ByteBuffer> favicon_png;
    i64 visit_count { 0 };
    i64 direct_visit_count { 0 };
    UnixDateTime last_visited_time;
    UnixDateTime last_qualifying_visit_time;
    UnixDateTime last_direct_visit_time;
    double decayed_visit_score { 0 };
    double decayed_direct_score { 0 };
    UnixDateTime score_updated_at;
    Optional<String> favicon_root_site {};
};

// The pages that a list of history entries holds: those last visited in the range, both ends included, with or without
// their favicons. With match_each_word, a page matches when its URL or title contains each word of the query, of which
// only the first max_history_query_words count.
static constexpr size_t max_history_query_words = 16;
struct HistoryListRange {
    UnixDateTime visited_since { UnixDateTime::earliest() };
    UnixDateTime visited_until { UnixDateTime::latest() };
    bool with_favicons { true };
    bool match_each_word { false };
};

enum class RemoveHistoryEntryEngagements {
    No,
    Yes,
};

class WEBVIEW_API HistoryStore {
    AK_MAKE_NONCOPYABLE(HistoryStore);
    AK_MAKE_NONMOVABLE(HistoryStore);

public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);

    static ErrorOr<NonnullOwnPtr<HistoryStore>> create(Database::Database&);
    static NonnullOwnPtr<HistoryStore> create(Optional<FaviconStore&> favicon_store = {});
    static NonnullOwnPtr<HistoryStore> create_disabled();

    ~HistoryStore();

    struct RecordedVisit {
        Optional<HistoryEntry> entry;
        bool title_changed { false };
    };

    RecordedVisit record_visit(URL::URL const&, Optional<String> title = {}, UnixDateTime visited_at = UnixDateTime::now(), HistoryVisitTransition = HistoryVisitTransition::Link);
    // Returns the normalized URL if an existing entry changed.
    Optional<String> update_title(URL::URL const&, String const& title);
    void update_favicon(URL::URL const&, String const& favicon_hash, bool is_root_favicon = false);

    Optional<HistoryEntry> entry_for_url(URL::URL const&);
    Optional<ByteBuffer> root_favicon_for_url(URL::URL const&);
    // The favicon of the page of the URL's origin that the user visited last, which most pages of the origin share.
    Optional<ByteBuffer> favicon_for_origin(URL::URL const&);
    Vector<HistoryEntry> autocomplete_entries(StringView query, size_t limit = 8);
    Vector<HistoryEntry> list_entries(StringView query = {}, size_t offset = 0, size_t limit = 50, HistoryListRange const& = {});
    ErrorOr<Vector<HistoryEntry>> try_list_entries(StringView query, size_t offset, size_t limit, HistoryListRange const&);
    ErrorOr<Vector<HistoryEntry>> most_visited_pages(size_t limit, bool one_per_domain, bool with_favicons);
    Vector<String> referenced_favicon_hashes();

    void record_omnibox_engagement(OmniboxEngagement const&, UnixDateTime used_at = UnixDateTime::now());
    Vector<StoredOmniboxEngagement> omnibox_engagements(StringView input, size_t limit = 50);

    static bool engagement_matches_url(OmniboxEngagement const&, URL::URL const&);
    static bool engagement_matches_site(OmniboxEngagement const&, URL::URL const&);

    enum class Removal {
        Missing,
        Removed,
        Failed,
    };
    Removal remove_entry_for_url(URL::URL const&, RemoveHistoryEntryEngagements = RemoveHistoryEntryEngagements::Yes);
    // Returns the URLs of the entries that it removed.
    ErrorOr<Vector<String>> remove_entries_for_same_site(URL::URL const&);
    bool remove_entries_accessed_since(UnixDateTime since);

private:
    struct Statements {
        Database::StatementID upsert_entry { 0 };
        Database::StatementID update_title { 0 };
        Database::StatementID update_favicon { 0 };
        Database::StatementID get_entry { 0 };
        Database::StatementID get_root_favicon { 0 };
        Database::StatementID get_favicon_for_urls_in_range { 0 };
        Database::StatementID search_entries { 0 };
        Database::StatementID list_entries { 0 };
        Database::StatementID most_visited_candidates { 0 };
        Database::StatementID most_visited_pages { 0 };
        Database::StatementID referenced_favicon_hashes { 0 };
        Database::StatementID delete_entry { 0 };
        Database::StatementID delete_entries_accessed_since { 0 };
        Database::StatementID all_urls { 0 };
        Database::StatementID upsert_omnibox_engagement { 0 };
        Database::StatementID search_omnibox_engagements { 0 };
        Database::StatementID omnibox_url_destination_keys { 0 };
        Database::StatementID delete_omnibox_engagements_for_url { 0 };
        Database::StatementID delete_omnibox_engagements_used_since { 0 };
    };

    struct MostVisitedPages;

    class StorageImpl {
    public:
        AK_ALLOC_WITH_KMALLOC;

        virtual ~StorageImpl() = default;

        virtual StringView name() = 0;

        virtual RecordedVisit record_visit(String const& url, Optional<String> const& title, UnixDateTime visited_at, HistoryVisitTransition) = 0;
        virtual bool update_title(String const& url, String const& title) = 0;
        virtual void update_favicon(String const& url, String const& favicon_hash, Optional<String> root_site) = 0;

        virtual Optional<HistoryEntry> entry_for_url(String const& url) = 0;
        virtual Optional<ByteBuffer> root_favicon_for_site(String const& site) = 0;
        virtual Optional<ByteBuffer> favicon_for_urls_starting_with(String const& prefix) = 0;
        virtual Vector<HistoryEntry> autocomplete_entries(StringView title_query, ReadonlySpan<String> url_prefix_queries, ReadonlySpan<String> url_contains_queries, size_t limit) = 0;
        virtual ErrorOr<Vector<HistoryEntry>> list_entries(StringView title_query, StringView url_query, size_t offset, size_t limit, HistoryListRange const&, ReadonlySpan<String> words) = 0;
        virtual ErrorOr<void> find_most_visited_pages(MostVisitedPages&) = 0;
        virtual Vector<String> referenced_favicon_hashes() = 0;

        virtual void record_omnibox_engagement(OmniboxEngagement const&, UnixDateTime used_at) = 0;
        virtual Vector<StoredOmniboxEngagement> omnibox_engagements(StringView normalized_url_input, StringView normalized_search_input, size_t limit) = 0;

        virtual Removal remove_entry_for_url(String const& url, RemoveHistoryEntryEngagements) = 0;
        virtual ErrorOr<Vector<String>> remove_entries_for_same_site(StringView site_key) = 0;
        virtual bool remove_entries_accessed_since(UnixDateTime since) = 0;
    };

    class TransientStorage : public StorageImpl {
    public:
        explicit TransientStorage(Optional<FaviconStore&> favicon_store = {})
            : m_favicon_store(favicon_store)
        {
        }

        virtual ~TransientStorage() override = default;

        virtual StringView name() override { return "transient"sv; }

        virtual RecordedVisit record_visit(String const& url, Optional<String> const& title, UnixDateTime visited_at, HistoryVisitTransition) override;
        virtual bool update_title(String const& url, String const& title) override;

        virtual void update_favicon(String const& url, String const& favicon_hash, Optional<String> root_site) override;

        virtual Optional<HistoryEntry> entry_for_url(String const& url) override;
        virtual Optional<ByteBuffer> root_favicon_for_site(String const& site) override;
        virtual Optional<ByteBuffer> favicon_for_urls_starting_with(String const& prefix) override;
        virtual Vector<HistoryEntry> autocomplete_entries(StringView title_query, ReadonlySpan<String> url_prefix_queries, ReadonlySpan<String> url_contains_queries, size_t limit) override;
        virtual ErrorOr<Vector<HistoryEntry>> list_entries(StringView title_query, StringView url_query, size_t offset, size_t limit, HistoryListRange const&, ReadonlySpan<String> words) override;
        virtual ErrorOr<void> find_most_visited_pages(MostVisitedPages&) override;
        virtual Vector<String> referenced_favicon_hashes() override { return {}; }

        virtual void record_omnibox_engagement(OmniboxEngagement const&, UnixDateTime used_at) override;
        virtual Vector<StoredOmniboxEngagement> omnibox_engagements(StringView normalized_url_input, StringView normalized_search_input, size_t limit) override;

        virtual Removal remove_entry_for_url(String const& url, RemoveHistoryEntryEngagements) override;
        virtual ErrorOr<Vector<String>> remove_entries_for_same_site(StringView site_key) override;
        virtual bool remove_entries_accessed_since(UnixDateTime since) override;

    private:
        Optional<FaviconStore&> m_favicon_store;
        HashMap<String, HistoryEntry> m_entries;
        Vector<StoredOmniboxEngagement> m_omnibox_engagements;
    };

    class PersistedStorage : public StorageImpl {
    public:
        PersistedStorage(Database::Database&, Statements&&);
        virtual ~PersistedStorage() override;

        virtual StringView name() override { return "SQL"sv; }

        virtual RecordedVisit record_visit(String const& url, Optional<String> const& title, UnixDateTime visited_at, HistoryVisitTransition) override;
        virtual bool update_title(String const& url, String const& title) override;
        virtual void update_favicon(String const& url, String const& favicon_hash, Optional<String> root_site) override;

        virtual Optional<HistoryEntry> entry_for_url(String const& url) override;
        virtual Optional<ByteBuffer> root_favicon_for_site(String const& site) override;
        virtual Optional<ByteBuffer> favicon_for_urls_starting_with(String const& prefix) override;
        virtual Vector<HistoryEntry> autocomplete_entries(StringView title_query, ReadonlySpan<String> url_prefix_queries, ReadonlySpan<String> url_contains_queries, size_t limit) override;
        virtual ErrorOr<Vector<HistoryEntry>> list_entries(StringView title_query, StringView url_query, size_t offset, size_t limit, HistoryListRange const&, ReadonlySpan<String> words) override;
        virtual ErrorOr<void> find_most_visited_pages(MostVisitedPages&) override;
        virtual Vector<String> referenced_favicon_hashes() override;

        virtual void record_omnibox_engagement(OmniboxEngagement const&, UnixDateTime used_at) override;
        virtual Vector<StoredOmniboxEngagement> omnibox_engagements(StringView normalized_url_input, StringView normalized_search_input, size_t limit) override;

        virtual Removal remove_entry_for_url(String const& url, RemoveHistoryEntryEngagements) override;
        virtual ErrorOr<Vector<String>> remove_entries_for_same_site(StringView site_key) override;
        virtual bool remove_entries_accessed_since(UnixDateTime since) override;

    private:
        ErrorOr<Optional<HistoryEntry>> read_entry(String const& url, bool with_favicon);

        NonnullRefPtr<Database::Database> m_database;
        Statements m_statements;
    };

    explicit HistoryStore(NonnullOwnPtr<StorageImpl>&&, bool is_disabled = false);

    NonnullOwnPtr<StorageImpl> m_storage;
    bool m_is_disabled { false };
};

}
