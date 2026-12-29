/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebView/ServiceWorkerStoredFiles.h>
#include <LibWebView/ServiceWorkerStoredValues.h>

namespace WebView {

ErrorOr<NonnullOwnPtr<ServiceWorkerStoredFiles>> ServiceWorkerStoredFiles::create(ByteString directory)
{
    TRY(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes, 0700));
    return adopt_own(*new ServiceWorkerStoredFiles { move(directory) });
}

NonnullOwnPtr<ServiceWorkerStoredFiles> ServiceWorkerStoredFiles::create_in_memory()
{
    return adopt_own(*new ServiceWorkerStoredFiles { {} });
}

ServiceWorkerStoredFiles::ServiceWorkerStoredFiles(Optional<ByteString> directory)
    : m_directory(move(directory))
{
}

ByteString ServiceWorkerStoredFiles::path_of(FileId id) const
{
    return ByteString::formatted("{}/{}", *m_directory, id);
}

ErrorOr<void> ServiceWorkerStoredFiles::write(FileId id, ReadonlyBytes bytes)
{
    if (!m_directory.has_value()) {
        TRY(m_bytes_in_memory.try_set(id, TRY(ByteBuffer::copy(bytes))));
        return {};
    }

    // The file gets its name once it holds all of its bytes.
    auto path = path_of(id);
    auto temporary_path = ByteString::formatted("{}.partial", path);
    auto written = [&]() -> ErrorOr<void> {
        auto file = TRY(Core::File::open(temporary_path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate, 0600));
        TRY(file->write_until_depleted(bytes));
        file->close();
        return FileSystem::move_file(path, temporary_path);
    }();
    if (written.is_error())
        (void)FileSystem::remove(temporary_path, FileSystem::RecursionMode::Disallowed);
    return written;
}

ErrorOr<ByteBuffer> ServiceWorkerStoredFiles::read(FileId id) const
{
    if (!m_directory.has_value()) {
        auto bytes = m_bytes_in_memory.get(id);
        if (!bytes.has_value())
            return Error::from_string_literal("The stored bytes are gone");
        return ByteBuffer::copy(bytes->bytes());
    }

    auto file = TRY(Core::File::open(path_of(id), Core::File::OpenMode::Read));
    return file->read_until_eof();
}

void ServiceWorkerStoredFiles::remove(FileId id)
{
    (void)try_remove(id);
}

ErrorOr<void> ServiceWorkerStoredFiles::try_remove(FileId id)
{
    if (!m_directory.has_value()) {
        m_bytes_in_memory.remove(id);
        return {};
    }
    return FileSystem::remove(path_of(id), FileSystem::RecursionMode::Disallowed);
}

void ServiceWorkerStoredFiles::remove_files_after_commit(Database::Database& database, PendingFileRemovals const& pending, Vector<i64> files)
{
    pending.remove_files_after_commit(database, move(files), [&](i64 id) { return try_remove(static_cast<FileId>(id)); });
}

ErrorOr<void> ServiceWorkerStoredFiles::remove_pending_files(Database::Database& database, PendingFileRemovals const& pending, UnixDateTime since, Function<bool(URL::Origin const&)> const& matches)
{
    auto matches_key = [&](String const& key) {
        if (!matches)
            return true;
        auto origin = ServiceWorkerStoredValues::storage_key_origin_from_stored(key);
        return origin.has_value() && matches(*origin);
    };
    return pending.remove_files(database, since, move(matches_key), [&](i64 id) { return try_remove(static_cast<FileId>(id)); });
}

ServiceWorkerStoredFiles::FileId ServiceWorkerStoredFiles::remove_all_but(HashTable<FileId> const& named)
{
    FileId greatest_id = 0;
    if (!m_directory.has_value()) {
        m_bytes_in_memory.remove_all_matching([&](auto id, auto const&) {
            greatest_id = max(greatest_id, id);
            return !named.contains(id);
        });
        return greatest_id;
    }

    Core::DirIterator iterator { *m_directory, Core::DirIterator::SkipParentAndBaseDir };
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        auto id = name.to_number<FileId>();
        if (id.has_value())
            greatest_id = max(greatest_id, *id);
        if (id.has_value() && named.contains(*id))
            continue;
        (void)FileSystem::remove(ByteString::formatted("{}/{}", *m_directory, name), FileSystem::RecursionMode::Disallowed);
    }
    return greatest_id;
}

}
