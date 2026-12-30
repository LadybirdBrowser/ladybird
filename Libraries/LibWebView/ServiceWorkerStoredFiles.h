/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/HashMap.h>
#include <AK/HashTable.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibURL/Forward.h>
#include <LibWebView/Export.h>
#include <LibWebView/PendingFileRemovals.h>

namespace WebView {

// The bytes that the rows of a store name by number, each in a file of its own. A store writes the files of the rows it
// adds before it commits those rows, and removes the files of the rows it removes once it has committed that. A file
// that no row names is left over from a change that was not committed.
class WEBVIEW_API ServiceWorkerStoredFiles {
    AK_MAKE_NONCOPYABLE(ServiceWorkerStoredFiles);
    AK_MAKE_NONMOVABLE(ServiceWorkerStoredFiles);

public:
    AK_ALLOC_WITH_KMALLOC;

    using FileId = u64;

    static ErrorOr<NonnullOwnPtr<ServiceWorkerStoredFiles>> create(ByteString directory);
    static NonnullOwnPtr<ServiceWorkerStoredFiles> create_in_memory();

    ErrorOr<void> write(FileId, ReadonlyBytes);
    ErrorOr<ByteBuffer> read(FileId) const;
    void remove(FileId);
    void remove_files_after_commit(Database::Database&, PendingFileRemovals const&, Vector<i64>);
    ErrorOr<void> remove_pending_files(Database::Database&, PendingFileRemovals const&, UnixDateTime since, Function<bool(URL::Origin const&)> const& matches = {});

    // Returns the greatest number that any file had.
    FileId remove_all_but(HashTable<FileId> const& named);

private:
    explicit ServiceWorkerStoredFiles(Optional<ByteString> directory);

    ByteString path_of(FileId) const;
    ErrorOr<void> try_remove(FileId);

    Optional<ByteString> m_directory;
    HashMap<FileId, ByteBuffer> m_bytes_in_memory;
};

}
