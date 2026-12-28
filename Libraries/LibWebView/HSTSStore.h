/*
 * Copyright (c) 2026, Luke Wilde <luke@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibCore/Timer.h>
#include <LibDatabase/Forward.h>
#include <LibHTTP/HSTS/ParsedHSTSPolicy.h>
#include <LibWebView/Forward.h>

namespace WebView {

class WEBVIEW_API HSTSStore {
public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);

    static ErrorOr<NonnullOwnPtr<HSTSStore>> create(Database::Database&);
    static NonnullOwnPtr<HSTSStore> create();

    ~HSTSStore();

    // https://www.rfc-editor.org/rfc/rfc6797#section-8.1
    void store_policy(String const& domain, HTTP::HSTS::ParsedHSTSPolicy const& policy);

    // https://www.rfc-editor.org/rfc/rfc6797#section-8.2
    bool is_known_hsts_host(StringView domain);

    ErrorOr<void> remove_policies_observed_since(UnixDateTime since);

private:
    struct StoredPolicy {
        UnixDateTime expiry;
        bool include_sub_domains { false };
        UnixDateTime last_observed_time;
    };

    struct Statements {
        Database::StatementID insert_policy { 0 };
        Database::StatementID delete_policy { 0 };
        Database::StatementID delete_expired { 0 };
        Database::StatementID delete_observed_since { 0 };
        Database::StatementID select_all_policies { 0 };
    };

    struct WEBVIEW_API PersistedStorage;
    class WEBVIEW_API TransientStorage {
    public:
        using Policies = HashMap<String, StoredPolicy>;

        void set_policies(Policies);
        void set_policy(String const& domain, StoredPolicy const& policy);
        Optional<StoredPolicy const&> get_policy(StringView domain) const;
        void update_last_observed_time(StringView domain);

        UnixDateTime purge_expired_policies();
        ErrorOr<void> remove_policies_observed_since(UnixDateTime since, PersistedStorage*);

        auto take_dirty_policies() { return move(m_dirty_policies); }
        void restore_dirty_policy(String const& domain, StoredPolicy const& policy);

    private:
        Policies m_policies;
        // Ordered, so that a policy is saved under its canonical name before the one that it replaces expires.
        OrderedHashMap<String, StoredPolicy> m_dirty_policies;
    };

    struct WEBVIEW_API PersistedStorage {
        ErrorOr<void> insert_policy(String const& domain, StoredPolicy const& policy);
        TransientStorage::Policies select_all_policies();

        NonnullRefPtr<Database::Database> database;
        Statements statements;
        RefPtr<Core::Timer> synchronization_timer {};
    };

    explicit HSTSStore(Optional<PersistedStorage>);

    AK_MAKE_NONCOPYABLE(HSTSStore);
    AK_MAKE_NONMOVABLE(HSTSStore);

    Optional<PersistedStorage> m_persisted_storage;
    TransientStorage m_transient_storage;
};

}
