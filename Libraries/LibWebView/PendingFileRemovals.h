/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibDatabase/Forward.h>

namespace WebView {

// A store can only unlink a file once it has committed the deletion of its row.
// Save the file ID in the same transaction so a failed unlink can be retried.
class PendingFileRemovals {
public:
    enum class Store : u8 {
        FileSystem = 1,
        CacheStorage = 2,
        ServiceWorkerScripts = 3,
    };

    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);
    static ErrorOr<PendingFileRemovals> prepare(Database::Database&, Store, StringView live_file_ids);
    ErrorOr<void> add(Database::Database&, i64 id, String const& storage_key, UnixDateTime last_write, Vector<i64>* files_to_remove = nullptr) const;
    void remove_files_after_commit(Database::Database&, Vector<i64> files, Function<ErrorOr<void>(i64)> const& remove) const;
    ErrorOr<void> remove_files(Database::Database&, UnixDateTime since, Function<bool(String const&)> const& matches, Function<ErrorOr<void>(i64)> const& remove) const;

private:
    ErrorOr<void> forget(Database::Database&, ReadonlySpan<i64> removed) const;

    u8 m_store { 0 };
    Database::StatementID m_add { 0 };
    Database::StatementID m_select { 0 };
    Database::StatementID m_forget { 0 };
};

}
