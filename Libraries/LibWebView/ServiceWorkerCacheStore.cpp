/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Endian.h>
#include <LibURL/Parser.h>
#include <LibWebView/ServiceWorkerCacheStore.h>
#include <LibWebView/ServiceWorkerStoredValues.h>

namespace WebView {

using namespace Web::ServiceWorker;
using namespace ServiceWorkerStoredValues;

static constexpr auto ITEM_COLUMNS = "id, cache_id, request_method, request_url_list, request_redirect_chain, request_origin, request_header_list, request_destination, request_mode, request_credentials_mode, request_cache_mode, request_redirect_mode, request_referrer, request_referrer_policy, request_integrity_metadata, request_keepalive, request_reload_navigation, request_history_navigation, response_type, response_status, response_status_message, response_header_list, response_url_list, response_cors_exposed_header_name_list, response_range_requested, response_request_includes_credentials, response_timing_allow_passed, response_redirect_taint, response_padding"sv;

ErrorOr<NonnullOwnPtr<ServiceWorkerCacheStore>> ServiceWorkerCacheStore::create(Database::Database& database, Optional<ByteString> directory)
{
    auto body_files = directory.has_value()
        ? TRY(ServiceWorkerStoredFiles::create(ByteString::formatted("{}/Caches", *directory)))
        : ServiceWorkerStoredFiles::create_in_memory();

    // An older build can remove the items of an unnamed cache and reuse its ID for a named cache.
    if (auto result = database.execute_raw("DELETE FROM ServiceWorkerUnnamedCaches WHERE id IN (SELECT id FROM ServiceWorkerCaches);"); result.is_error())
        warnln("Unable to remove the obsolete ownership records of unnamed caches: {}", result.error());

    Statements statements {};
    statements.pending_file_removals = TRY(PendingFileRemovals::prepare(database, PendingFileRemovals::Store::CacheStorage, "SELECT id FROM ServiceWorkerCacheItems WHERE response_body_size IS NOT NULL"sv));

    statements.select_caches = TRY(database.prepare_statement("SELECT id, storage_key, top_level_site, has_cross_site_ancestor, name, last_write FROM ServiceWorkerCaches ORDER BY id;"sv));
    statements.select_greatest_cache_id = TRY(database.prepare_statement("SELECT MAX(COALESCE((SELECT MAX(id) FROM ServiceWorkerCaches), 0), COALESCE((SELECT MAX(cache_id) FROM ServiceWorkerCacheItems), 0));"sv));
    statements.select_greatest_item_id = TRY(database.prepare_statement("SELECT COALESCE(MAX(id), 0) FROM ServiceWorkerCacheItems;"sv));
    statements.select_items = TRY(database.prepare_statement(TRY(String::formatted("SELECT {}, response_body_size IS NOT NULL, charged_size FROM ServiceWorkerCacheItems WHERE cache_id = ? ORDER BY id;", ITEM_COLUMNS))));
    statements.select_charged_size_of_cache = TRY(database.prepare_statement("SELECT COALESCE(SUM(charged_size), 0) FROM ServiceWorkerCacheItems WHERE cache_id = ?;"sv));
    statements.select_body_size = TRY(database.prepare_statement("SELECT response_body_size FROM ServiceWorkerCacheItems WHERE id = ? AND response_body_size IS NOT NULL;"sv));
    statements.select_items_with_bodies = TRY(database.prepare_statement("SELECT id FROM ServiceWorkerCacheItems WHERE response_body_size IS NOT NULL;"sv));
    statements.select_item_with_body = TRY(database.prepare_statement("SELECT id FROM ServiceWorkerCacheItems WHERE id = ? AND cache_id = ? AND response_body_size IS NOT NULL;"sv));
    statements.select_items_with_bodies_of_cache = TRY(database.prepare_statement("SELECT id FROM ServiceWorkerCacheItems WHERE cache_id = ? AND response_body_size IS NOT NULL;"sv));
    // Older builds left no storage key when deleting a cache name. Their abandoned lists
    // can still be cleaned up at startup, but cannot be attributed to a particular site.
    statements.select_cache_metadata = TRY(database.prepare_statement(R"#(
        SELECT id, storage_key, last_write FROM ServiceWorkerCaches WHERE ?
        UNION ALL
        SELECT id, storage_key, last_write FROM ServiceWorkerUnnamedCaches
            WHERE id NOT IN (SELECT id FROM ServiceWorkerCaches)
        UNION ALL
        SELECT DISTINCT cache_id, '', 0 FROM ServiceWorkerCacheItems
            WHERE cache_id NOT IN (SELECT id FROM ServiceWorkerCaches)
              AND cache_id NOT IN (SELECT id FROM ServiceWorkerUnnamedCaches);
    )#"sv));
    statements.save_unnamed_cache = TRY(database.prepare_statement("INSERT OR REPLACE INTO ServiceWorkerUnnamedCaches (id, storage_key, last_write) SELECT id, storage_key, last_write FROM ServiceWorkerCaches WHERE id = ?;"sv));
    statements.put_cache = TRY(database.prepare_statement("INSERT OR REPLACE INTO ServiceWorkerCaches (id, storage_key, top_level_site, has_cross_site_ancestor, name, last_write) VALUES (?, ?, ?, ?, ?, ?);"sv));
    statements.set_last_write = TRY(database.prepare_statement("UPDATE ServiceWorkerCaches SET last_write = ? WHERE id = ?;"sv));
    statements.set_unnamed_last_write = TRY(database.prepare_statement("UPDATE ServiceWorkerUnnamedCaches SET last_write = ? WHERE id = ?;"sv));
    statements.put_item = TRY(database.prepare_statement(TRY(String::formatted("INSERT INTO ServiceWorkerCacheItems ({}, response_body_size, charged_size) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);", ITEM_COLUMNS))));
    statements.delete_item = TRY(database.prepare_statement("DELETE FROM ServiceWorkerCacheItems WHERE id = ? AND cache_id = ?;"sv));
    statements.delete_cache = TRY(database.prepare_statement("DELETE FROM ServiceWorkerCaches WHERE id = ?;"sv));
    statements.delete_items_of_cache = TRY(database.prepare_statement("DELETE FROM ServiceWorkerCacheItems WHERE cache_id = ?;"sv));
    statements.delete_unnamed_cache = TRY(database.prepare_statement("DELETE FROM ServiceWorkerUnnamedCaches WHERE id = ?;"sv));
    statements.estimate_size_written_since = TRY(database.prepare_statement(R"#(
        SELECT
            (SELECT COALESCE(SUM(OCTET_LENGTH(storage_key) + OCTET_LENGTH(top_level_site) + OCTET_LENGTH(name)), 0) FROM ServiceWorkerCaches WHERE last_write >= ?)
          + (SELECT COALESCE(SUM(OCTET_LENGTH(request_url_list) + OCTET_LENGTH(request_redirect_chain) + OCTET_LENGTH(request_header_list) + OCTET_LENGTH(response_header_list) + OCTET_LENGTH(response_url_list) + COALESCE(response_body_size, 0)), 0) FROM ServiceWorkerCacheItems WHERE cache_id IN (SELECT id FROM ServiceWorkerCaches WHERE last_write >= ?));
    )#"sv));

    auto store = adopt_own(*new ServiceWorkerCacheStore { database, statements, move(body_files) });
    TRY(store->remove_body_files_that_no_item_names());
    if (auto result = store->remove_pending_files(UnixDateTime::earliest()); result.is_error())
        warnln("Unable to remove the bodies of cleared caches: {}", result.error());
    return store;
}

ServiceWorkerCacheStore::ServiceWorkerCacheStore(NonnullRefPtr<Database::Database> database, Statements statements, NonnullOwnPtr<ServiceWorkerStoredFiles> body_files)
    : m_database(move(database))
    , m_statements(statements)
    , m_body_files(move(body_files))
{
}

ErrorOr<void> ServiceWorkerCacheStore::remove_body_files_that_no_item_names()
{
    HashTable<ServiceWorkerStoredFiles::FileId> named_files;
    TRY(m_database->try_execute_statement(m_statements.select_items_with_bodies, [&](auto statement_id) -> ErrorOr<void> {
        named_files.set(static_cast<u64>(m_database->result_column<i64>(statement_id, 0)));
        return {};
    }));
    (void)m_body_files->remove_all_but(named_files);

    return m_database->try_execute_statement(m_statements.select_greatest_item_id, [&](auto statement_id) -> ErrorOr<void> {
        m_greatest_item_id = static_cast<u64>(m_database->result_column<i64>(statement_id, 0));
        return {};
    });
}

#define __STORED_VALUE_CASE(Type, value, stored) \
    case Type::value:                            \
        return stored;

#define __VALUE_FROM_STORED_CASE(Type, value, stored) \
    case stored:                                      \
        return Type::value;

#define DEFINE_STORED_ENUMERATION(Type, name, ENUMERATE_VALUES) \
    static i64 stored_##name(Type value)                        \
    {                                                           \
        switch (value) {                                        \
            ENUMERATE_VALUES(__STORED_VALUE_CASE, Type)         \
        }                                                       \
        VERIFY_NOT_REACHED();                                   \
    }                                                           \
                                                                \
    static Optional<Type> name##_from_stored(i64 stored)        \
    {                                                           \
        switch (stored) {                                       \
            ENUMERATE_VALUES(__VALUE_FROM_STORED_CASE, Type)    \
        default:                                                \
            return {};                                          \
        }                                                       \
    }

#define ENUMERATE_STORED_REQUEST_DESTINATIONS(V, Type) \
    V(Type, Audio, 1)                                  \
    V(Type, AudioWorklet, 2)                           \
    V(Type, Document, 3)                               \
    V(Type, Embed, 4)                                  \
    V(Type, Font, 5)                                   \
    V(Type, Frame, 6)                                  \
    V(Type, IFrame, 7)                                 \
    V(Type, Image, 8)                                  \
    V(Type, JSON, 9)                                   \
    V(Type, Manifest, 10)                              \
    V(Type, Object, 11)                                \
    V(Type, PaintWorklet, 12)                          \
    V(Type, Report, 13)                                \
    V(Type, Script, 14)                                \
    V(Type, ServiceWorker, 15)                         \
    V(Type, SharedWorker, 16)                          \
    V(Type, Style, 17)                                 \
    V(Type, Text, 18)                                  \
    V(Type, Track, 19)                                 \
    V(Type, Video, 20)                                 \
    V(Type, WebIdentity, 21)                           \
    V(Type, Worker, 22)                                \
    V(Type, XSLT, 23)

#define ENUMERATE_STORED_REQUEST_MODES(V, Type) \
    V(Type, SameOrigin, 0)                      \
    V(Type, CORS, 1)                            \
    V(Type, NoCORS, 2)                          \
    V(Type, Navigate, 3)                        \
    V(Type, WebSocket, 4)

#define ENUMERATE_STORED_REQUEST_CREDENTIALS_MODES(V, Type) \
    V(Type, Omit, 0)                                        \
    V(Type, SameOrigin, 1)                                  \
    V(Type, Include, 2)

#define ENUMERATE_STORED_REQUEST_CACHE_MODES(V, Type) \
    V(Type, Default, 0)                               \
    V(Type, NoStore, 1)                               \
    V(Type, Reload, 2)                                \
    V(Type, NoCache, 3)                               \
    V(Type, ForceCache, 4)                            \
    V(Type, OnlyIfCached, 5)

#define ENUMERATE_STORED_REQUEST_REDIRECT_MODES(V, Type) \
    V(Type, Follow, 0)                                   \
    V(Type, Error, 1)                                    \
    V(Type, Manual, 2)

#define ENUMERATE_STORED_REFERRER_POLICIES(V, Type) \
    V(Type, EmptyString, 0)                         \
    V(Type, NoReferrer, 1)                          \
    V(Type, NoReferrerWhenDowngrade, 2)             \
    V(Type, SameOrigin, 3)                          \
    V(Type, Origin, 4)                              \
    V(Type, StrictOrigin, 5)                        \
    V(Type, OriginWhenCrossOrigin, 6)               \
    V(Type, StrictOriginWhenCrossOrigin, 7)         \
    V(Type, UnsafeURL, 8)

#define ENUMERATE_STORED_RESPONSE_TYPES(V, Type) \
    V(Type, Basic, 0)                            \
    V(Type, CORS, 1)                             \
    V(Type, Default, 2)                          \
    V(Type, Error, 3)                            \
    V(Type, Opaque, 4)                           \
    V(Type, OpaqueRedirect, 5)

#define ENUMERATE_STORED_REDIRECT_TAINTS(V, Type) \
    V(Type, SameOrigin, 0)                        \
    V(Type, SameSite, 1)                          \
    V(Type, CrossSite, 2)

DEFINE_STORED_ENUMERATION(Web::Fetch::Infrastructure::Request::Destination, request_destination, ENUMERATE_STORED_REQUEST_DESTINATIONS)
DEFINE_STORED_ENUMERATION(Web::Fetch::Infrastructure::Request::Mode, request_mode, ENUMERATE_STORED_REQUEST_MODES)
DEFINE_STORED_ENUMERATION(Web::Fetch::Infrastructure::Request::CredentialsMode, request_credentials_mode, ENUMERATE_STORED_REQUEST_CREDENTIALS_MODES)
DEFINE_STORED_ENUMERATION(HTTP::CacheMode, request_cache_mode, ENUMERATE_STORED_REQUEST_CACHE_MODES)
DEFINE_STORED_ENUMERATION(Web::Fetch::Infrastructure::Request::RedirectMode, request_redirect_mode, ENUMERATE_STORED_REQUEST_REDIRECT_MODES)
DEFINE_STORED_ENUMERATION(Web::ReferrerPolicy::ReferrerPolicy, referrer_policy, ENUMERATE_STORED_REFERRER_POLICIES)
DEFINE_STORED_ENUMERATION(Web::Fetch::Infrastructure::Response::Type, response_type, ENUMERATE_STORED_RESPONSE_TYPES)
DEFINE_STORED_ENUMERATION(Web::Fetch::Infrastructure::RedirectTaint, redirect_taint, ENUMERATE_STORED_REDIRECT_TAINTS)

#undef DEFINE_STORED_ENUMERATION
#undef __STORED_VALUE_CASE
#undef __VALUE_FROM_STORED_CASE

static constexpr i64 STORED_NO_REQUEST_DESTINATION = 0;
static constexpr i64 STORED_NO_RESPONSE_PADDING = -1;

// A cache's name can have unpaired surrogates, so it is stored as its code units.
static ByteBuffer stored_cache_name(Utf16String const& name)
{
    ByteBuffer bytes;
    bytes.ensure_capacity(name.length_in_code_units() * sizeof(u16));
    for (size_t i = 0; i < name.length_in_code_units(); ++i) {
        LittleEndian<u16> code_unit = static_cast<u16>(name.code_unit_at(i));
        bytes.append(&code_unit, sizeof(code_unit));
    }
    return bytes;
}

static Optional<Utf16String> cache_name_from_stored(ReadonlyBytes bytes)
{
    if (bytes.size() % sizeof(u16) != 0)
        return {};
    Vector<char16_t> code_units;
    code_units.ensure_capacity(bytes.size() / sizeof(u16));
    for (size_t offset = 0; offset < bytes.size(); offset += sizeof(u16)) {
        LittleEndian<u16> code_unit;
        __builtin_memcpy(&code_unit, bytes.offset(offset), sizeof(code_unit));
        code_units.unchecked_append(static_cast<char16_t>(static_cast<u16>(code_unit)));
    }
    if (code_units.is_empty())
        return Utf16String {};
    return Utf16String::from_utf16(Utf16View { code_units.data(), code_units.size() });
}

static String stored_request_origin(Optional<URL::Origin> const& origin)
{
    if (origin.has_value() && origin->is_opaque())
        return "null"_string;
    return stored_origin(origin);
}

static String stored_request_referrer(Web::Fetch::Infrastructure::RequestReferrerType const& referrer)
{
    return referrer.visit(
        [](Web::Fetch::Infrastructure::RequestReferrer referrer) {
            switch (referrer) {
            case Web::Fetch::Infrastructure::RequestReferrer::NoReferrer:
                return String {};
            case Web::Fetch::Infrastructure::RequestReferrer::Client:
                return "about:client"_string;
            }
            VERIFY_NOT_REACHED();
        },
        [](URL::URL const& url) { return url.serialize(); });
}

static Optional<Web::Fetch::Infrastructure::RequestReferrerType> request_referrer_from_stored(StringView stored)
{
    if (stored.is_empty())
        return Web::Fetch::Infrastructure::RequestReferrer::NoReferrer;
    if (stored == "about:client"sv)
        return Web::Fetch::Infrastructure::RequestReferrer::Client;
    auto url = URL::Parser::basic_parse(stored);
    if (!url.has_value())
        return {};
    return url.release_value();
}

// Reads the columns of a row one after another, in the order of ITEM_COLUMNS.
struct RowReader {
    Database::Database& database;
    Database::StatementID statement_id { 0 };
    int column { 0 };

    template<typename T>
    T next() { return database.result_column<T>(statement_id, column++); }
    void skip() { ++column; }
};

ErrorOr<ServiceWorkerCacheStore::StoredCaches> ServiceWorkerCacheStore::load_caches()
{
    StoredCaches stored;
    i64 greatest_cache_id = 0;
    i64 greatest_item_id = 0;

    TRY(m_database->read_transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(m_statements.select_caches, [&](auto statement_id) -> ErrorOr<void> {
            auto id = m_database->result_column<i64>(statement_id, 0);
            auto storage_key_origin = storage_key_origin_from_stored(m_database->result_column<String>(statement_id, 1));
            auto top_level_site = m_database->result_column<Utf16String>(statement_id, 2);
            auto stored_name = m_database->result_column<ByteBuffer>(statement_id, 4);
            auto name = cache_name_from_stored(stored_name);
            if (id <= 0 || !storage_key_origin.has_value() || !name.has_value()) {
                warnln("Leaving out a stored cache of the Cache API that cannot be read, with the id {}", id);
                return {};
            }
            stored.caches.append({
                .id = static_cast<CacheId>(id),
                .storage_key_origin = storage_key_origin.release_value(),
                .top_level_site = top_level_site.is_empty() ? Optional<Utf16String> {} : Optional<Utf16String> { move(top_level_site) },
                .has_cross_site_ancestor = m_database->result_column<bool>(statement_id, 3),
                .name = name.release_value(),
                .last_write = m_database->result_column<UnixDateTime>(statement_id, 5),
            });
            return {};
        }));
        TRY(m_database->try_execute_statement(m_statements.select_greatest_cache_id, [&](auto statement_id) -> ErrorOr<void> {
            greatest_cache_id = m_database->result_column<i64>(statement_id, 0);
            return {};
        }));
        TRY(m_database->try_execute_statement(m_statements.select_greatest_item_id, [&](auto statement_id) -> ErrorOr<void> {
            greatest_item_id = m_database->result_column<i64>(statement_id, 0);
            return {};
        }));
        return {};
    }));

    stored.greatest_cache_id = static_cast<CacheId>(max<i64>(greatest_cache_id, 0));
    // An item that was deleted since this store was created may have had the greatest id, which no item is given again.
    stored.greatest_item_id = max(static_cast<ItemId>(max<i64>(greatest_item_id, 0)), m_greatest_item_id);
    return stored;
}

ErrorOr<Vector<ServiceWorkerCacheStore::Item>> ServiceWorkerCacheStore::load_items(CacheId cache_id)
{
    Vector<Item> items;
    TRY(m_database->try_execute_statement(
        m_statements.select_items,
        [&](auto statement_id) -> ErrorOr<void> {
            RowReader row { *m_database, statement_id };

            auto id = row.next<i64>();
            // The cache's id is the one that was asked for.
            row.skip();

            auto request_method = row.next<ByteString>();
            auto request_url_list = url_list_from_stored(row.next<String>());
            auto request_redirect_chain = url_list_from_stored(row.next<String>());
            auto stored_origin_of_request = row.next<String>();
            auto stored_request_header_list = row.next<ByteBuffer>();
            auto request_header_list = header_list_from_stored(stored_request_header_list);
            auto stored_destination = row.next<i64>();
            auto request_destination = request_destination_from_stored(stored_destination);
            auto request_mode = request_mode_from_stored(row.next<i64>());
            auto request_credentials_mode = request_credentials_mode_from_stored(row.next<i64>());
            auto request_cache_mode = request_cache_mode_from_stored(row.next<i64>());
            auto request_redirect_mode = request_redirect_mode_from_stored(row.next<i64>());
            auto request_referrer = request_referrer_from_stored(row.next<String>());
            auto request_referrer_policy = referrer_policy_from_stored(row.next<i64>());
            auto request_integrity_metadata = row.next<String>();
            auto request_keepalive = row.next<bool>();
            auto request_reload_navigation = row.next<bool>();
            auto request_history_navigation = row.next<bool>();

            auto response_type = response_type_from_stored(row.next<i64>());
            auto response_status = row.next<i64>();
            auto response_status_message = row.next<ByteString>();
            auto stored_response_header_list = row.next<ByteBuffer>();
            auto response_header_list = header_list_from_stored(stored_response_header_list);
            auto response_url_list = url_list_from_stored(row.next<String>());
            auto stored_cors_exposed_header_name_list = row.next<ByteBuffer>();
            auto response_cors_exposed_header_name_list = byte_string_list_from_stored(stored_cors_exposed_header_name_list);
            auto response_range_requested = row.next<bool>();
            auto response_request_includes_credentials = row.next<bool>();
            auto response_timing_allow_passed = row.next<bool>();
            auto response_redirect_taint = redirect_taint_from_stored(row.next<i64>());
            auto response_padding = row.next<i64>();
            auto has_body = row.next<bool>();
            auto charged_size = row.next<i64>();

            Optional<URL::Origin> request_origin;
            bool request_origin_can_be_read = true;
            if (stored_origin_of_request == "null"sv) {
                request_origin = URL::Origin::create_opaque();
            } else if (!stored_origin_of_request.is_empty()) {
                request_origin = origin_from_stored(stored_origin_of_request);
                request_origin_can_be_read = request_origin.has_value();
            }

            bool can_be_read = id > 0
                && request_url_list.has_value() && !request_url_list->is_empty()
                && request_redirect_chain.has_value()
                && request_origin_can_be_read
                && !request_header_list.is_error()
                && (stored_destination == STORED_NO_REQUEST_DESTINATION || request_destination.has_value())
                && request_mode.has_value()
                && request_credentials_mode.has_value()
                && request_cache_mode.has_value()
                && request_redirect_mode.has_value()
                && request_referrer.has_value()
                && request_referrer_policy.has_value()
                && response_type.has_value()
                && response_status >= 0 && response_status <= NumericLimits<u16>::max()
                && !response_header_list.is_error()
                && response_url_list.has_value()
                && !response_cors_exposed_header_name_list.is_error()
                && response_redirect_taint.has_value();
            if (!can_be_read) {
                warnln("Leaving out a stored item of a cache of the Cache API that cannot be read, with the id {}", id);
                return {};
            }

            items.append({
                .id = static_cast<ItemId>(id),
                .request = {
                    .method = move(request_method),
                    .url_list = request_url_list.release_value(),
                    .redirect_chain = request_redirect_chain.release_value(),
                    .origin = move(request_origin),
                    .header_list = request_header_list.release_value(),
                    .body = {},
                    .destination = request_destination,
                    .mode = *request_mode,
                    .credentials_mode = *request_credentials_mode,
                    .cache_mode = *request_cache_mode,
                    .redirect_mode = *request_redirect_mode,
                    .referrer = request_referrer.release_value(),
                    .referrer_policy = *request_referrer_policy,
                    .integrity_metadata = move(request_integrity_metadata),
                    .keepalive = request_keepalive,
                    .reload_navigation = request_reload_navigation,
                    .history_navigation = request_history_navigation,
                    .client_id = {},
                    .resulting_client_id = {},
                    .replaces_client_id = {},
                    .navigation_is_preloaded = false,
                },
                .response = {
                    .type = *response_type,
                    .status = static_cast<u16>(response_status),
                    .status_message = move(response_status_message),
                    .header_list = response_header_list.release_value(),
                    .url_list = response_url_list.release_value(),
                    .cors_exposed_header_name_list = response_cors_exposed_header_name_list.release_value(),
                    .range_requested = response_range_requested,
                    .request_includes_credentials = response_request_includes_credentials,
                    .timing_allow_passed = response_timing_allow_passed,
                    .redirect_taint = *response_redirect_taint,
                    .padding = response_padding == STORED_NO_RESPONSE_PADDING ? Optional<u32> {} : Optional<u32> { static_cast<u32>(clamp<i64>(response_padding, 0, NumericLimits<u32>::max())) },
                },
                .has_body = has_body,
                .charged_size = static_cast<u64>(max<i64>(charged_size, 0)),
            });
            return {};
        },
        row_id(cache_id)));
    return items;
}

ErrorOr<u64> ServiceWorkerCacheStore::charged_size_of_cache(CacheId cache_id)
{
    u64 charged_size = 0;
    TRY(m_database->try_execute_statement(
        m_statements.select_charged_size_of_cache,
        [&](auto statement_id) -> ErrorOr<void> {
            charged_size = static_cast<u64>(max<i64>(m_database->result_column<i64>(statement_id, 0), 0));
            return {};
        },
        row_id(cache_id)));
    return charged_size;
}

Database::Database::OnResult ServiceWorkerCacheStore::queue_body_removals(CacheMetadata const& cache, Vector<i64>* files_to_remove)
{
    return [this, &cache, files_to_remove](auto statement_id) -> ErrorOr<void> {
        auto id = m_database->result_column<i64>(statement_id, 0);
        return m_statements.pending_file_removals.add(*m_database, id, cache.storage_key, cache.last_write, files_to_remove);
    };
}

ErrorOr<ByteBuffer> ServiceWorkerCacheStore::load_body(ItemId item_id)
{
    Optional<i64> body_size;
    TRY(m_database->try_execute_statement(
        m_statements.select_body_size,
        [&](auto statement_id) -> ErrorOr<void> {
            body_size = m_database->result_column<i64>(statement_id, 0);
            return {};
        },
        row_id(item_id)));
    if (!body_size.has_value())
        return Error::from_string_literal("The body of a stored response of the Cache API is missing");

    auto body = TRY(m_body_files->read(item_id));
    if (*body_size < 0 || body.size() != static_cast<u64>(*body_size))
        return Error::from_string_literal("The body of a stored response of the Cache API is cut short");
    return body;
}

ErrorOr<void> ServiceWorkerCacheStore::put_cache(Cache const& cache)
{
    auto name = stored_cache_name(cache.name);
    return m_database->try_execute_statement(
        m_statements.put_cache,
        {},
        row_id(cache.id),
        cache.storage_key_origin.serialize(),
        cache.top_level_site.value_or({}),
        cache.has_cross_site_ancestor,
        name.bytes(),
        cache.last_write);
}

ErrorOr<void> ServiceWorkerCacheStore::delete_cache(CacheId cache_id)
{
    return m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(m_statements.save_unnamed_cache, {}, row_id(cache_id)));
        return m_database->try_execute_statement(m_statements.delete_cache, {}, row_id(cache_id));
    });
}

ErrorOr<void> ServiceWorkerCacheStore::delete_items_in_transaction(CacheId cache_id, CacheMetadata const& cache, Vector<i64>* files_to_remove)
{
    TRY(m_database->try_execute_statement(m_statements.select_items_with_bodies_of_cache, queue_body_removals(cache, files_to_remove), row_id(cache_id)));
    TRY(m_database->try_execute_statement(m_statements.delete_items_of_cache, {}, row_id(cache_id)));
    return m_database->try_execute_statement(m_statements.delete_unnamed_cache, {}, row_id(cache_id));
}

ErrorOr<void> ServiceWorkerCacheStore::delete_items_of_cache(CacheId cache_id, CacheMetadata const& cache)
{
    Vector<i64> files_to_remove;
    TRY(m_database->transaction([&] { return delete_items_in_transaction(cache_id, cache, &files_to_remove); }));
    m_body_files->remove_files_after_commit(*m_database, m_statements.pending_file_removals, move(files_to_remove));
    return {};
}

ErrorOr<void> ServiceWorkerCacheStore::delete_caches_and_items(HashMap<CacheId, CacheMetadata> const& caches)
{
    return m_database->transaction([&]() -> ErrorOr<void> {
        for (auto const& [cache_id, cache] : caches) {
            TRY(delete_items_in_transaction(cache_id, cache));
            TRY(m_database->try_execute_statement(m_statements.delete_cache, {}, row_id(cache_id)));
        }
        return {};
    });
}

ErrorOr<void> ServiceWorkerCacheStore::remove_pending_files(UnixDateTime since, Function<bool(URL::Origin const&)> const& matches)
{
    return m_body_files->remove_pending_files(*m_database, m_statements.pending_file_removals, since, matches);
}

ErrorOr<HashMap<CacheId, ServiceWorkerCacheStore::CacheMetadata>> ServiceWorkerCacheStore::load_cache_metadata(IncludeNamedCaches include_named)
{
    HashMap<CacheId, CacheMetadata> caches;
    TRY(m_database->try_execute_statement(
        m_statements.select_cache_metadata,
        [&](auto statement_id) -> ErrorOr<void> {
            auto id = static_cast<CacheId>(m_database->result_column<i64>(statement_id, 0));
            caches.set(id, { m_database->result_column<String>(statement_id, 1), m_database->result_column<UnixDateTime>(statement_id, 2) });
            return {};
        },
        include_named == IncludeNamedCaches::Yes));
    return caches;
}

ErrorOr<void> ServiceWorkerCacheStore::delete_items_of_no_cache()
{
    auto unnamed = TRY(load_cache_metadata(IncludeNamedCaches::No));
    if (unnamed.is_empty())
        return {};

    Vector<i64> files_to_remove;
    TRY(m_database->transaction([&]() -> ErrorOr<void> {
        for (auto const& [id, cache] : unnamed)
            TRY(delete_items_in_transaction(id, cache, &files_to_remove));
        return {};
    }));
    m_body_files->remove_files_after_commit(*m_database, m_statements.pending_file_removals, move(files_to_remove));
    return {};
}

ErrorOr<void> ServiceWorkerCacheStore::change_items(CacheId cache_id, ReadonlySpan<ItemId> removed_items, ReadonlySpan<NewItem> new_items, CacheMetadata const& cache)
{
    Vector<ItemId> written_files;
    Vector<i64> files_to_remove;

    auto write_files_and_rows = [&]() -> ErrorOr<void> {
        for (auto const& item : new_items) {
            // The file of a body has the number of its item, so an item with the id of another would write over the
            // other's body before its row is refused.
            if (item.id <= m_greatest_item_id)
                return Error::from_string_literal("An item of the Cache API has an id that is not new");
            if (!item.body.has_value())
                continue;
            written_files.append(item.id);
            TRY(m_body_files->write(item.id, *item.body));
        }

        return m_database->transaction([&]() -> ErrorOr<void> {
            for (auto item_id : removed_items) {
                TRY(m_database->try_execute_statement(m_statements.select_item_with_body, queue_body_removals(cache, &files_to_remove), row_id(item_id), row_id(cache_id)));
                TRY(m_database->try_execute_statement(m_statements.delete_item, {}, row_id(item_id), row_id(cache_id)));
            }

            for (auto const& item : new_items) {
                auto const& request = item.request;
                auto const& response = item.response;
                auto request_header_list = TRY(stored_header_list(request.header_list));
                auto response_header_list = TRY(stored_header_list(response.header_list));
                auto response_cors_exposed_header_name_list = TRY(stored_byte_string_list(response.cors_exposed_header_name_list));
                TRY(m_database->try_execute_statement(
                    m_statements.put_item,
                    {},
                    row_id(item.id),
                    row_id(cache_id),
                    request.method,
                    stored_url_list(request.url_list),
                    stored_url_list(request.redirect_chain),
                    stored_request_origin(request.origin),
                    request_header_list.bytes(),
                    request.destination.has_value() ? stored_request_destination(*request.destination) : STORED_NO_REQUEST_DESTINATION,
                    stored_request_mode(request.mode),
                    stored_request_credentials_mode(request.credentials_mode),
                    stored_request_cache_mode(request.cache_mode),
                    stored_request_redirect_mode(request.redirect_mode),
                    stored_request_referrer(request.referrer),
                    stored_referrer_policy(request.referrer_policy),
                    request.integrity_metadata,
                    request.keepalive,
                    request.reload_navigation,
                    request.history_navigation,
                    stored_response_type(response.type),
                    static_cast<u32>(response.status),
                    response.status_message,
                    response_header_list.bytes(),
                    stored_url_list(response.url_list),
                    response_cors_exposed_header_name_list.bytes(),
                    response.range_requested,
                    response.request_includes_credentials,
                    response.timing_allow_passed,
                    stored_redirect_taint(response.redirect_taint),
                    response.padding.has_value() ? static_cast<i64>(*response.padding) : STORED_NO_RESPONSE_PADDING,
                    item.body.map([](auto const& body) { return static_cast<i64>(body.size()); }),
                    static_cast<i64>(item.charged_size)));
            }

            TRY(m_database->try_execute_statement(m_statements.set_last_write, {}, cache.last_write, row_id(cache_id)));
            TRY(m_database->try_execute_statement(m_statements.set_unnamed_last_write, {}, cache.last_write, row_id(cache_id)));
            return {};
        });
    };

    if (auto result = write_files_and_rows(); result.is_error()) {
        for (auto file : written_files)
            m_body_files->remove(file);
        return result;
    }

    for (auto const& item : new_items)
        m_greatest_item_id = max(m_greatest_item_id, item.id);
    m_body_files->remove_files_after_commit(*m_database, m_statements.pending_file_removals, move(files_to_remove));
    return {};
}

Requests::CacheSizes ServiceWorkerCacheStore::estimate_size_written_since(UnixDateTime since) const
{
    auto estimate = [&](i64 since_milliseconds) -> u64 {
        u64 size = 0;
        auto result = m_database->try_execute_statement(
            m_statements.estimate_size_written_since,
            [&](auto statement_id) -> ErrorOr<void> {
                size = static_cast<u64>(max<i64>(m_database->result_column<i64>(statement_id, 0), 0));
                return {};
            },
            since_milliseconds, since_milliseconds);
        if (result.is_error())
            warnln("Unable to estimate the size of the caches of the Cache API: {}", result.error());
        return size;
    };
    Requests::CacheSizes sizes;
    sizes.since_requested_time = estimate(since.milliseconds_since_epoch());
    sizes.total = estimate(0);
    return sizes;
}

}
