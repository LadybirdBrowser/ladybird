/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/RefPtr.h>
#include <AK/Time.h>
#include <LibDatabase/Forward.h>
#include <LibWebView/DownloadRequestContext.h>
#include <LibWebView/Export.h>

namespace WebView {

namespace FFI {

struct DownloadRecord;

}

class WEBVIEW_API DownloadStore {
    AK_MAKE_NONCOPYABLE(DownloadStore);
    AK_MAKE_NONMOVABLE(DownloadStore);

public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);

    static ErrorOr<NonnullOwnPtr<DownloadStore>> create(Database::Database&);

    static NonnullOwnPtr<DownloadStore> create_disabled();

    ~DownloadStore();

    bool save_download(FFI::DownloadRecord const&, DownloadRequestContext::Saved const&, UnixDateTime updated_at = UnixDateTime::now());
    bool remove_download(i64 id);
    // The callback must not use the store.
    void for_each_resumable_download(Function<void(FFI::DownloadRecord const&, DownloadRequestContext::Saved const&)> const&);

    i64 maximum_download_id();

private:
    struct Statements {
        Database::StatementID upsert_download { 0 };
        Database::StatementID upsert_request_context { 0 };
        Database::StatementID delete_download { 0 };
        Database::StatementID delete_request_context { 0 };
        Database::StatementID list_downloads { 0 };
        Database::StatementID maximum_download_id { 0 };
    };

    DownloadStore() = default;
    DownloadStore(Database::Database&, Statements&&);

    RefPtr<Database::Database> m_database;
    Statements m_statements;
};

}
