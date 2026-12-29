/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibDatabase/Database.h>
#include <LibWebView/PendingFileRemovals.h>

namespace WebView {

ErrorOr<Database::MigrationOutcome> PendingFileRemovals::migrate_schema(Database::Database& database, Database::MigrationMode mode)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = 1,
            .sql = R"#(
                CREATE TABLE PendingFileRemovals (
                    store INTEGER NOT NULL,
                    file_id INTEGER NOT NULL,
                    storage_key TEXT NOT NULL,
                    last_write INTEGER NOT NULL,
                    PRIMARY KEY (store, file_id)
                );
            )#"sv,
        },
    });
    return database.migrate("PendingFileRemovals"sv, migrations, mode);
}

ErrorOr<PendingFileRemovals> PendingFileRemovals::prepare(Database::Database& database, Store store, StringView live_file_ids)
{
    PendingFileRemovals removals;
    removals.m_store = to_underlying(store);
    removals.m_add = TRY(database.prepare_statement("INSERT OR REPLACE INTO PendingFileRemovals (store, file_id, storage_key, last_write) VALUES (?, ?, ?, ?);"sv));
    // A build that knows nothing of these pending removals may have reused an ID.
    removals.m_select = TRY(database.prepare_statement(TRY(String::formatted("SELECT file_id, storage_key, file_id IN ({}) FROM PendingFileRemovals WHERE store = ? AND last_write >= ?;", live_file_ids))));
    removals.m_forget = TRY(database.prepare_statement("DELETE FROM PendingFileRemovals WHERE store = ? AND file_id = ?;"sv));
    return removals;
}

ErrorOr<void> PendingFileRemovals::add(Database::Database& database, i64 id, String const& storage_key, UnixDateTime last_write, Vector<i64>* files_to_remove) const
{
    TRY(database.try_execute_statement(m_add, {}, m_store, id, storage_key, last_write));
    if (files_to_remove)
        files_to_remove->append(id);
    return {};
}

static bool removal_failed(ErrorOr<void> const& result)
{
    return result.is_error() && !(result.error().is_errno() && result.error().code() == ENOENT);
}

// Only try the files whose rows this operation just removed. It has already committed,
// so leave any failures for a site data clear or the next startup.
void PendingFileRemovals::remove_files_after_commit(Database::Database& database, Vector<i64> files, Function<ErrorOr<void>(i64)> const& remove) const
{
    files.remove_all_matching([&](auto id) { return removal_failed(remove(id)); });
    if (auto result = forget(database, files); result.is_error())
        warnln("Unable to forget removed files: {}", result.error());
}

ErrorOr<void> PendingFileRemovals::remove_files(Database::Database& database, UnixDateTime since, Function<bool(String const&)> const& matches, Function<ErrorOr<void>(i64)> const& remove) const
{
    Vector<i64> removed;
    ErrorOr<void> result;
    TRY(database.try_execute_statement(
        m_select,
        [&](auto statement_id) -> ErrorOr<void> {
            auto id = database.result_column<i64>(statement_id, 0);
            if (!database.result_column<bool>(statement_id, 2)) {
                if (matches && !matches(database.result_column<String>(statement_id, 1)))
                    return {};
                auto removal = remove(id);
                if (removal_failed(removal)) {
                    if (!result.is_error())
                        result = removal.release_error();
                    return {};
                }
            }
            removed.append(id);
            return {};
        },
        m_store, since));

    TRY(forget(database, removed));
    return result;
}

ErrorOr<void> PendingFileRemovals::forget(Database::Database& database, ReadonlySpan<i64> removed) const
{
    if (removed.is_empty())
        return {};
    if (removed.size() == 1)
        return database.try_execute_statement(m_forget, {}, m_store, removed[0]);
    return database.transaction([&]() -> ErrorOr<void> {
        for (auto id : removed)
            TRY(database.try_execute_statement(m_forget, {}, m_store, id));
        return {};
    });
}

}
