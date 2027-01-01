/*
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Traits.h>
#include <AK/Utf16String.h>
#include <LibDatabase/Forward.h>
#include <LibRequests/CacheSizes.h>
#include <LibWebCommon/StorageAPI/StorageEndpoint.h>
#include <LibWebCommon/WebView/StorageSetResult.h>
#include <LibWebView/Forward.h>

namespace WebView {

using StorageEndpointType = Web::StorageAPI::StorageEndpointType;

struct StorageLocation {
    bool operator==(StorageLocation const&) const = default;

    StorageEndpointType storage_endpoint;
    String storage_key;
    Utf16String bottle_key;
};

struct StorageBottleLocation {
    bool operator==(StorageBottleLocation const&) const = default;

    StorageEndpointType storage_endpoint;
    String storage_key;
};

// One change the jar applied, reported to whoever mirrors the bottle it happened in. Set and Removed name the key and
// carry the value it had before (and, for Set, after). Cleared names only the bottle. Reset says the bottle's content
// changed in a way too costly to enumerate key by key, so a mirror has to reload it.
struct StorageChange {
    enum class Type : u8 {
        Set,
        Removed,
        Cleared,
        Reset,
    };

    Type type;
    StorageEndpointType storage_endpoint;
    String storage_key;
    Optional<Utf16String> key;
    Optional<Utf16String> old_value;
    Optional<Utf16String> new_value;
};

struct StorageItem {
    Utf16String key;
    Utf16String value;
};

class WEBVIEW_API StorageJar {
    AK_MAKE_NONCOPYABLE(StorageJar);
    AK_MAKE_NONMOVABLE(StorageJar);

public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);

    static ErrorOr<NonnullOwnPtr<StorageJar>> create(Database::Database&);
    static NonnullOwnPtr<StorageJar> create();

    ~StorageJar();

    // Called after every change this jar applies, whoever asked for it, after the StorageAreaRegistry has heard of
    // it. The registry is told directly, so nothing here can be unhooked by mistake.
    Function<void(StorageChange const&)> on_change;

    Optional<Utf16String> get_item(StorageEndpointType storage_endpoint, String const& storage_key, Utf16String const& bottle_key);
    // NB: An error is never taken for an empty bottle, as a mirror that took it for one would lose what is kept.
    ErrorOr<Vector<StorageItem>> get_all_items(StorageEndpointType storage_endpoint, String const& storage_key);
    StorageSetResult set_item(StorageEndpointType storage_endpoint, String const& storage_key, Utf16String const& bottle_key, Utf16String const& bottle_value);
    // Returns false if the item could not be removed from the database, which then keeps it.
    bool remove_item(StorageEndpointType storage_endpoint, String const& storage_key, Utf16String const& key);
    bool remove_items_accessed_since(UnixDateTime);
    // Returns false if the items could not be removed from the database, which then keeps them.
    bool clear_storage_key(StorageEndpointType storage_endpoint, String const& storage_key);
    // Clear whole bottles and notify their mirrors only after the deletion has succeeded.
    ErrorOr<void> clear_matching(StorageEndpointType, Function<bool(String const& storage_key)> const&);
    // The storage keys from the first up to the end, but not the end, that have local storage items kept on disk.
    Vector<String> storage_keys_in_range(String const& first, String const& end) const;
    // Reads don't reach the jar once a process mirrors a bottle, so a mirror marks the bottle accessed when it loads it.
    void mark_accessed(StorageEndpointType storage_endpoint, String const& storage_key);
    u64 usage(String const& storage_key);
    ErrorOr<u64> bottle_usage(StorageEndpointType storage_endpoint, String const& storage_key);
    Requests::CacheSizes estimate_storage_size_accessed_since(UnixDateTime since) const;

    void clone_from(StorageJar const&);

private:
    struct Statements {
        Database::StatementID get_item { 0 };
        Database::StatementID set_item { 0 };
        Database::StatementID delete_item { 0 };
        Database::StatementID delete_items_accessed_since { 0 };
        Database::StatementID bottles_accessed_since { 0 };
        Database::StatementID mark_accessed { 0 };
        Database::StatementID clear { 0 };
        Database::StatementID get_keys { 0 };
        Database::StatementID get_items { 0 };
        Database::StatementID calculate_size { 0 };
        Database::StatementID calculate_bottle_size { 0 };
        Database::StatementID data_version { 0 };
        Database::StatementID estimate_storage_size_accessed_since { 0 };
        Database::StatementID storage_keys_in_range { 0 };
        Database::StatementID storage_keys_for_endpoint { 0 };
    };

    class TransientStorage {
    public:
        Optional<Utf16String> get_item(StorageLocation const& key);
        Vector<StorageItem> get_items(StorageEndpointType storage_endpoint, String const& storage_key);
        StorageSetResult set_item(StorageLocation const& key, Utf16String const& value);
        void delete_item(StorageLocation const& key);
        // Returns the bottles that lost at least one item.
        Vector<StorageBottleLocation> delete_items_accessed_since(UnixDateTime);
        void clear(StorageEndpointType storage_endpoint, String const& storage_key);
        Vector<String> clear_matching(StorageEndpointType, Function<bool(String const&)> const&);
        Vector<Utf16String> get_keys(StorageEndpointType storage_endpoint, String const& storage_key);
        void mark_accessed(StorageEndpointType storage_endpoint, String const& storage_key);
        u64 usage(String const& storage_key);
        u64 bottle_usage(StorageEndpointType storage_endpoint, String const& storage_key);
        Requests::CacheSizes estimate_storage_size_accessed_since(UnixDateTime since) const;

    private:
        struct Entry {
            Utf16String value;
            UnixDateTime last_access_time;
            // Bytes this entry contributes toward its storage key's quota: Its bottle key plus its value.
            u64 quota_size { 0 };
        };

        struct Bottle {
            // In the order in which their keys were added.
            OrderedHashMap<Utf16String, Entry> items;
            // The sum of the quota sizes of the items, so a set need not add them up again.
            u64 usage { 0 };
        };

        HashMap<StorageBottleLocation, Bottle> m_bottles;
    };

    // NB: A database that cannot be written, as a read-only or full one, makes the operations fail rather than stop
    //     the process. Reads give what is there.
    struct PersistedStorage {
        ErrorOr<Optional<Utf16String>> get_item(StorageLocation const& key);
        ErrorOr<Vector<StorageItem>> get_items(StorageEndpointType storage_endpoint, String const& storage_key);
        StorageSetResult set_item(StorageLocation const& key, Utf16String const& value);
        ErrorOr<void> delete_item(StorageLocation const& key, Utf16String const& value);
        // Returns the bottles that lost at least one item.
        ErrorOr<Vector<StorageBottleLocation>> delete_items_accessed_since(UnixDateTime);
        ErrorOr<void> clear(StorageEndpointType storage_endpoint, String const& storage_key);
        ErrorOr<Vector<String>> clear_matching(StorageEndpointType, Function<bool(String const&)> const&);
        ErrorOr<Vector<Utf16String>> get_keys(StorageEndpointType storage_endpoint, String const& storage_key);
        ErrorOr<void> mark_accessed(StorageEndpointType storage_endpoint, String const& storage_key);
        ErrorOr<u64> usage(String const& storage_key);
        ErrorOr<u64> bottle_usage(StorageEndpointType storage_endpoint, String const& storage_key);
        ErrorOr<Requests::CacheSizes> estimate_storage_size_accessed_since(UnixDateTime since) const;
        Vector<String> storage_keys_in_range(String const& first, String const& end) const;

        // Warns of the first failure only, so that a page that keeps writing does not flood the log.
        void warn_of_failure(StringView operation, Error const&) const;

        NonnullRefPtr<Database::Database> database;
        Statements statements;
        // The sums of the quota sizes of the items of bottles, so a set need not add them up again. They hold for one
        // data version of the database, which changes when another browser process on the same profile writes to it.
        HashMap<StorageBottleLocation, u64> bottle_usages {};
        i64 bottle_usages_data_version { 0 };
        mutable bool has_warned_of_failure { false };
    };

    explicit StorageJar(Optional<PersistedStorage>);

    void notify(StorageChange const&);

    Optional<PersistedStorage> m_persisted_storage;
    TransientStorage m_transient_storage;
};

}

template<>
struct AK::Traits<WebView::StorageBottleLocation> : public AK::DefaultTraits<WebView::StorageBottleLocation> {
    static unsigned hash(WebView::StorageBottleLocation const& key)
    {
        return pair_int_hash(to_underlying(key.storage_endpoint), key.storage_key.hash());
    }
};
