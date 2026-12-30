/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <LibCore/DirIterator.h>
#include <LibCore/Directory.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibCore/Notifier.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/System.h>
#include <LibDatabase/Database.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebView/FileSystemStore.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/Windows.h>
#else
#    include <unistd.h>
#endif

namespace WebView {

using Web::FileSystem::EntryKind;
using Web::FileSystem::Error;
using Web::FileSystem::LockMode;
using Web::FileSystem::Operation;
using Web::FileSystem::Request;
using Web::FileSystem::Response;

// The bytes that the file entries of a storage key may hold.
static constexpr u64 QUOTA = 1 * GiB;

// What an entry is charged to the quota, next to the bytes of its name, as an entry takes room whatever it holds.
static constexpr u64 COST_OF_ENTRY = 128;

static constexpr u32 FILE_SYSTEM_SCHEMA_BASELINE_VERSION = 1;

static Response failure(Error error)
{
    return Response::failure(error);
}

ErrorOr<NonnullOwnPtr<FileSystemStore>> FileSystemStore::create(ByteString directory)
{
    TRY(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes, 0700));

    // NB: The locks of the entries are kept by the one process that has the store, so no other process has it too.
    auto lock_file = TRY(Core::File::open(ByteString::formatted("{}/Lock", directory), Core::File::OpenMode::ReadWrite, 0600));
    if (!TRY(lock_file->try_lock_until_closed()))
        return AK::Error::from_string_literal("The file system store is kept by another process");

    auto database = TRY(Database::Database::create(directory, "Index"sv));
    auto store = TRY(create(move(directory), move(database), false));
    store->m_lock_file = move(lock_file);
    return store;
}

#if defined(AK_OS_WINDOWS)
static bool is_own_directory(ByteString const& path, mode_t = 0)
{
    return FileSystem::is_directory(path) && !FileSystem::is_link(path);
}

static ErrorOr<void> create_private_directory(ByteString const& path)
{
    TRY(Core::Directory::create(path, Core::Directory::CreateDirectories::Yes, 0700));
    if (!is_own_directory(path))
        return AK::Error::from_errno(EACCES);
    return {};
}

static bool process_is_gone(pid_t process_id)
{
    auto process = Core::Handle::adopt(OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, static_cast<DWORD>(process_id)));
    if (!process.is_valid())
        return GetLastError() == ERROR_INVALID_PARAMETER;
    return WaitForSingleObject(process.native(), 0) == WAIT_OBJECT_0;
}
#else
// Whether the path is a directory, and not a link to one, that is this user's own and that grants none of the access.
static bool is_own_directory(ByteString const& path, mode_t access_not_granted = 0)
{
    auto status = Core::System::lstat(path);
    return !status.is_error() && S_ISDIR(status.value().st_mode) && status.value().st_uid == geteuid() && (status.value().st_mode & access_not_granted) == 0;
}

// Creates the directory for this user alone. Anyone may create what is in the directory for temporary files, so a
// directory that is there already is only made do with if it is this user's own and no one else's to change.
static ErrorOr<void> create_private_directory(ByteString const& path)
{
    if (auto result = Core::System::mkdir(path, 0700); !result.is_error() || result.error().code() != EEXIST)
        return result;
    if (!is_own_directory(path, 0077))
        return AK::Error::from_errno(EACCES);
    return {};
}

static bool process_is_gone(pid_t process_id)
{
    auto result = Core::System::kill(process_id, 0);
    return result.is_error() && result.error().code() == ESRCH;
}
#endif

// Removes what is in the directory whose name is `prefix` and then the ID of a process that is gone, which is what such
// a process did not get to remove itself.
static void remove_leftovers_of_dead_processes(ByteString const& directory, StringView prefix)
{
    Core::DirIterator iterator { directory, Core::DirIterator::SkipParentAndBaseDir };
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        if (!name.starts_with(prefix))
            continue;
        auto process_id = name.substring_view(prefix.length()).to_number<pid_t>();
        if (!process_id.has_value() || *process_id == Core::System::getpid())
            continue;
        if (!process_is_gone(*process_id))
            continue;
        // NB: Anyone may create what is in the directory for temporary files, and what is not a directory of this
        //     user's own may lead elsewhere.
        auto path = LexicalPath::join(directory, name).string();
        if (is_own_directory(path))
            (void)FileSystem::remove(path, FileSystem::RecursionMode::Allowed);
    }
}

ErrorOr<NonnullOwnPtr<FileSystemStore>> FileSystemStore::create_temporary()
{
    static constexpr auto PREFIX = "ladybird-file-system-"sv;
    auto const& parent_directory = Core::StandardPaths::tempfile_directory();
    remove_leftovers_of_dead_processes(parent_directory, PREFIX);

    // NB: A process may have more than one temporary store.
    static size_t s_count = 0;
    auto process_directory = ByteString::formatted("{}/{}{}", parent_directory, PREFIX, Core::System::getpid());
    TRY(create_private_directory(process_directory));
    auto directory = ByteString::formatted("{}/{}", process_directory, s_count++);
    if (FileSystem::exists(directory))
        TRY(FileSystem::remove(directory, FileSystem::RecursionMode::Allowed));
    TRY(Core::Directory::create(directory, Core::Directory::CreateDirectories::Yes, 0700));
    auto database = TRY(Database::Database::create_memory_backed());
    return create(move(directory), move(database), true);
}

ErrorOr<NonnullOwnPtr<FileSystemStore>> FileSystemStore::create(ByteString directory, NonnullRefPtr<Database::Database> database, bool is_temporary)
{
    auto migrations = to_array<Database::Migration>({
        {
            .version = FILE_SYSTEM_SCHEMA_BASELINE_VERSION,
            .sql = R"#(
                CREATE TABLE IF NOT EXISTS FileSystemEntries (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    storage_key TEXT NOT NULL,
                    parent INTEGER NOT NULL,
                    name TEXT NOT NULL,
                    kind INTEGER NOT NULL,
                    UNIQUE(storage_key, parent, name)
                );
            )#"sv,
        },
    });
    if (TRY(database->migrate("FileSystem"sv, migrations)) != Database::MigrationOutcome::Success
        || TRY(PendingFileRemovals::migrate_schema(*database)) != Database::MigrationOutcome::Success)
        return AK::Error::from_string_literal("The file system index was created by a newer version");

    Statements statements {};
    statements.pending_file_removals = TRY(PendingFileRemovals::prepare(*database, PendingFileRemovals::Store::FileSystem, "SELECT id FROM FileSystemEntries"sv));
    statements.find_child = TRY(database->prepare_statement("SELECT id, kind FROM FileSystemEntries WHERE storage_key = ? AND parent = ? AND name = ?;"sv));
    statements.insert_child = TRY(database->prepare_statement("INSERT INTO FileSystemEntries (storage_key, parent, name, kind) VALUES (?, ?, ?, ?) RETURNING id;"sv));
    statements.first_child = TRY(database->prepare_statement("SELECT name, kind FROM FileSystemEntries WHERE storage_key = ? AND parent = ? ORDER BY name LIMIT 1;"sv));
    statements.next_child = TRY(database->prepare_statement("SELECT name, kind FROM FileSystemEntries WHERE storage_key = ? AND parent = ? AND name > ? ORDER BY name LIMIT 1;"sv));
    statements.children_of_root = TRY(database->prepare_statement("SELECT id, kind FROM FileSystemEntries WHERE storage_key = ? AND parent = 0;"sv));
    statements.children = TRY(database->prepare_statement("SELECT id, kind FROM FileSystemEntries WHERE storage_key = ? AND parent = ?;"sv));
    statements.remove_entry = TRY(database->prepare_statement("DELETE FROM FileSystemEntries WHERE id = ?;"sv));
    statements.move_entry = TRY(database->prepare_statement("UPDATE FileSystemEntries SET parent = ?, name = ? WHERE id = ?;"sv));
    statements.files_of_storage_key = TRY(database->prepare_statement("SELECT id FROM FileSystemEntries WHERE storage_key = ? AND kind = 0;"sv));
    statements.storage_keys_in_range = TRY(database->prepare_statement("SELECT DISTINCT storage_key FROM FileSystemEntries WHERE storage_key >= ? AND storage_key < ?;"sv));
    statements.entries_of_all_storage_keys = TRY(database->prepare_statement("SELECT storage_key, id, kind FROM FileSystemEntries;"sv));
    statements.all_files = TRY(database->prepare_statement("SELECT id FROM FileSystemEntries WHERE kind = 0;"sv));
    statements.cost_of_entries = TRY(database->prepare_statement("SELECT COUNT(*), COALESCE(SUM(LENGTH(CAST(name AS BLOB))), 0) FROM FileSystemEntries WHERE storage_key = ?;"sv));
    statements.remove_storage_key = TRY(database->prepare_statement("DELETE FROM FileSystemEntries WHERE storage_key = ?;"sv));

    // NB: Each process that keeps the store has swap files of its own, as it may not be the only one. A swap file of a
    //     process that is gone belongs to a stream that was never closed, whose writes are discarded.
    auto swap_directory = LexicalPath::join(directory, "swap"sv).string();
    TRY(Core::Directory::create(swap_directory, Core::Directory::CreateDirectories::Yes, 0700));
    remove_leftovers_of_dead_processes(swap_directory, ""sv);
    auto own_swap_directory = ByteString::formatted("{}/{}", swap_directory, Core::System::getpid());
    if (FileSystem::exists(own_swap_directory))
        TRY(FileSystem::remove(own_swap_directory, FileSystem::RecursionMode::Allowed));
    TRY(Core::Directory::create(own_swap_directory, Core::Directory::CreateDirectories::Yes, 0700));
    TRY(Core::Directory::create(LexicalPath::join(directory, "files"sv).string(), Core::Directory::CreateDirectories::Yes, 0700));

    auto store = adopt_own(*new FileSystemStore { move(directory), move(database), statements, is_temporary });
    store->remove_orphans();
    store->remove_pending_files(UnixDateTime::earliest());
    return store;
}

void FileSystemStore::remove_orphans()
{
    HashTable<EntryID> files_of_entries;
    m_database->execute_statement(
        m_statements.all_files,
        [&](auto statement_id) -> ErrorOr<void> {
            files_of_entries.set(m_database->result_column<i64>(statement_id, 0));
            return {};
        });

    // NB: A file that was written of late may be one whose entry another process is about to create.
    auto now = UnixDateTime::now();
    Core::DirIterator iterator { ByteString::formatted("{}/files", m_directory), Core::DirIterator::SkipParentAndBaseDir };
    while (iterator.has_next()) {
        auto name = iterator.next_path();
        auto id = name.to_number<EntryID>();
        if (id.has_value() && files_of_entries.remove(*id))
            continue;
        auto path = ByteString::formatted("{}/files/{}", m_directory, name);
        auto stat = Core::File::stat(path);
        if (stat.is_error() || now.seconds_since_epoch() - stat.value().st_mtime < 60)
            continue;
        (void)FileSystem::remove(path, FileSystem::RecursionMode::Disallowed);
    }

    // NB: What is left are the file entries that have no file, unless not all of the files were seen.
    if (iterator.has_error())
        return;
    // NB: A database that cannot be written keeps the entries until a later start.
    for (auto id : files_of_entries) {
        if (auto result = m_database->try_execute_statement(m_statements.remove_entry, {}, id); result.is_error()) {
            warnln("Unable to remove the file system entries that have no file: {}", result.error());
            return;
        }
    }
}

FileSystemStore::FileSystemStore(ByteString directory, NonnullRefPtr<Database::Database> database, Statements statements, bool is_temporary)
    : m_directory(move(directory))
    , m_database(move(database))
    , m_statements(statements)
    , m_is_temporary(is_temporary)
{
}

FileSystemStore::~FileSystemStore()
{
    for (auto handle_id : m_handles.keys())
        release(handle_id, false);
    (void)FileSystem::remove(ByteString::formatted("{}/swap/{}", m_directory, Core::System::getpid()), FileSystem::RecursionMode::Allowed);
    if (m_is_temporary) {
        (void)FileSystem::remove(m_directory, FileSystem::RecursionMode::Allowed);
        // NB: This fails while the process has another temporary store.
        (void)FileSystem::remove_directory(LexicalPath::dirname(m_directory));
    }
}

ByteString FileSystemStore::file_path(EntryID id) const
{
    return ByteString::formatted("{}/files/{}", m_directory, id);
}

Optional<FileSystemStore::Entry> FileSystemStore::find_child(String const& storage_key, EntryID parent, String const& name)
{
    Optional<Entry> entry;
    m_database->execute_statement(
        m_statements.find_child,
        [&](auto statement_id) -> ErrorOr<void> {
            entry = Entry {
                .id = m_database->result_column<i64>(statement_id, 0),
                .kind = m_database->result_column<i64>(statement_id, 1) == 0 ? EntryKind::File : EntryKind::Directory,
            };
            return {};
        },
        storage_key, parent, name);
    return entry;
}

// https://fs.spec.whatwg.org/#locating-an-entry
Optional<FileSystemStore::EntryID> FileSystemStore::locate_directory(String const& storage_key, ReadonlySpan<String> path)
{
    // NB: The first item of the path of a locator in a bucket file system is the empty string, the name of the root.
    if (path.is_empty() || !path[0].is_empty())
        return {};

    auto directory = ROOT;
    for (auto const& name : path.slice(1)) {
        auto child = find_child(storage_key, directory, name);
        if (!child.has_value() || child->kind != EntryKind::Directory)
            return {};
        directory = child->id;
    }
    return directory;
}

Optional<FileSystemStore::EntryID> FileSystemStore::locate_file(String const& storage_key, ReadonlySpan<String> path)
{
    if (path.size() < 2)
        return {};
    auto parent = locate_directory(storage_key, path.slice(0, path.size() - 1));
    if (!parent.has_value())
        return {};
    auto file = find_child(storage_key, *parent, path.last());
    if (!file.has_value() || file->kind != EntryKind::File)
        return {};
    return file->id;
}

void FileSystemStore::collect_subtree(String const& storage_key, Entry const& entry, Vector<Entry>& entries)
{
    // NB: Entries nest as deep as a page makes them, so this does not recurse.
    auto first = entries.size();
    entries.append(entry);
    for (auto index = first; index < entries.size(); ++index) {
        if (entries[index].kind != EntryKind::Directory)
            continue;
        m_database->execute_statement(
            m_statements.children,
            [&](auto statement_id) -> ErrorOr<void> {
                entries.append({
                    .id = m_database->result_column<i64>(statement_id, 0),
                    .kind = m_database->result_column<i64>(statement_id, 1) == 0 ? EntryKind::File : EntryKind::Directory,
                });
                return {};
            },
            storage_key,
            entries[index].id);
    }
}

Response FileSystemStore::handle_request(String const& storage_key, Owner owner, Web::HTML::EnvironmentId const& environment, Request const& request)
{
    switch (request.operation) {
    case Operation::GetChild:
        return get_child(storage_key, request);
    case Operation::RemoveChild:
        return remove_child(storage_key, request);
    case Operation::NextChild:
        return next_child(storage_key, request);
    case Operation::OpenForReading:
    case Operation::OpenForSyncAccess:
    case Operation::OpenForWriting:
        return open_file(storage_key, owner, environment, request);
    case Operation::Close:
        return close(owner, request);
    case Operation::RequestCapacity:
        return request_capacity(owner, request);
    case Operation::RemoveEntry:
        return remove_entry(storage_key, request);
    case Operation::MoveEntry:
        return move_entry(storage_key, request);
    case Operation::ReleaseEnvironment:
        release_handles_of_environment(owner, environment);
        return {};
    }
    VERIFY_NOT_REACHED();
}

// https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle
// https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getdirectoryhandle
Response FileSystemStore::get_child(String const& storage_key, Request const& request)
{
    // If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
    auto directory = locate_directory(storage_key, request.path);
    if (!directory.has_value() || request.name.is_empty())
        return failure(Error::NotFound);
    if (request.name.bytes().size() > Web::FileSystem::MAXIMUM_NAME_LENGTH)
        return failure(Error::Failed);

    // For each child of entry's children:
    //     If child's name equals name:
    if (auto child = find_child(storage_key, *directory, request.name); child.has_value()) {
        // NB: A child that is a directory entry where a file entry is asked for, or the other way around, is what
        //     the methods reject with a "TypeMismatchError" DOMException for.
        if (child->kind != request.kind)
            return failure(Error::TypeMismatch);
        return {};
    }

    // If options["create"] is false:
    //     Reject result with a "NotFoundError" DOMException and abort these steps.
    if (!request.flag)
        return failure(Error::NotFound);

    // NB: Entries are charged to the quota, so that a storage key does not have any number of them.
    if (charged(storage_key) + COST_OF_ENTRY + request.name.bytes().size() > QUOTA)
        return failure(Error::QuotaExceeded);

    // Set child's name to name.
    // Append child to entry's children.
    // If creating child in the underlying file system throws an exception, reject result with that exception and abort
    // these steps.
    // NB: The entry only comes to be once its file has, so that no file entry is without a file. A file that is left
    //     without an entry is removed the next time the store is created.
    auto creation = m_database->transaction([&]() -> ErrorOr<void> {
        Optional<EntryID> id;
        TRY(m_database->try_execute_statement(
            m_statements.insert_child,
            [&](auto statement_id) -> ErrorOr<void> {
                id = m_database->result_column<i64>(statement_id, 0);
                return {};
            },
            storage_key, *directory, request.name, static_cast<i64>(request.kind == EntryKind::File ? 0 : 1)));
        if (!id.has_value())
            return AK::Error::from_string_literal("The entry was not created");
        if (request.kind == EntryKind::File)
            (void)TRY(Core::File::open(file_path(*id), Core::File::OpenMode::Write | Core::File::OpenMode::Truncate, 0600));
        return {};
    });
    if (creation.is_error())
        return failure(Error::Failed);
    return {};
}

// https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry
Response FileSystemStore::remove_child(String const& storage_key, Request const& request)
{
    // If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
    auto directory = locate_directory(storage_key, request.path);
    if (!directory.has_value())
        return failure(Error::NotFound);

    // Reject result with a "NotFoundError" DOMException.
    auto child = find_child(storage_key, *directory, request.name);
    if (!child.has_value())
        return failure(Error::NotFound);

    return failure(remove_subtrees(storage_key, { &*child, 1 }, request.flag));
}

ErrorOr<void> FileSystemStore::remove_entry_in_transaction(String const& storage_key, Entry const& entry, Vector<EntryID>& files_to_remove)
{
    if (entry.kind == EntryKind::File) {
        // A page may delete or replace a file after a failed clear and a clock rollback.
        // Keep the file in range for the retry even after its entry is gone.
        auto time = UnixDateTime::now();
        if (auto failed = m_failed_clears.get(storage_key); failed.has_value() && entry.id <= failed->newest_file_id)
            time = max(time, failed->last_modified);
        TRY(m_statements.pending_file_removals.add(*m_database, entry.id, storage_key, time, &files_to_remove));
    }
    return m_database->try_execute_statement(m_statements.remove_entry, {}, entry.id);
}

void FileSystemStore::remove_files_after_commit(Vector<EntryID> files)
{
    m_statements.pending_file_removals.remove_files_after_commit(*m_database, move(files), [&](auto id) {
        return FileSystem::remove(file_path(id), FileSystem::RecursionMode::Disallowed);
    });
}

Error FileSystemStore::remove_subtrees(String const& storage_key, ReadonlySpan<Entry> subtrees, bool recursive)
{
    Vector<Entry> entries;
    auto has_children = false;
    for (auto const& subtree : subtrees) {
        auto size = entries.size();
        collect_subtree(storage_key, subtree, entries);
        has_children |= entries.size() > size + 1;
    }

    // AD-HOC: An entry is not removed while something holds the lock of a file entry in it, which would go on to
    //         write a file that is gone.
    for (auto const& entry : entries) {
        if (m_locks.contains(entry.id))
            return Error::NoModificationAllowed;
    }

    // If child is a directory entry:
    //     If child's children is not empty and options["recursive"] is false:
    //         Reject result with an "InvalidModificationError" DOMException and abort these steps.
    if (has_children && !recursive)
        return Error::InvalidModification;

    // Remove child from entry's children.
    // NB: All of the entries are removed or none, so that none is left without the directory that it is in.
    Vector<EntryID> files_to_remove;
    auto removal = m_database->transaction([&]() -> ErrorOr<void> {
        TRY(remember_files_before_change(storage_key));
        for (auto const& entry : entries)
            TRY(remove_entry_in_transaction(storage_key, entry, files_to_remove));
        return {};
    });
    if (removal.is_error())
        return Error::Failed;
    remove_files_after_commit(move(files_to_remove));
    return Error::None;
}

Optional<FileSystemStore::Entry> FileSystemStore::locate_entry(String const& storage_key, ReadonlySpan<String> path)
{
    if (path.size() < 2)
        return {};
    auto parent = locate_directory(storage_key, path.slice(0, path.size() - 1));
    if (!parent.has_value())
        return {};
    return find_child(storage_key, *parent, path.last());
}

// The remove() method of FileSystemHandle, which the standard does not have yet.
Response FileSystemStore::remove_entry(String const& storage_key, Request const& request)
{
    // NB: The root of a bucket file system always exists, so removing it leaves it empty.
    if (request.path.size() == 1 && request.path[0].is_empty() && request.kind == EntryKind::Directory) {
        Vector<Entry> children;
        m_database->execute_statement(
            m_statements.children_of_root,
            [&](auto statement_id) -> ErrorOr<void> {
                children.append({
                    .id = m_database->result_column<i64>(statement_id, 0),
                    .kind = m_database->result_column<i64>(statement_id, 1) == 0 ? EntryKind::File : EntryKind::Directory,
                });
                return {};
            },
            storage_key);
        return failure(remove_subtrees(storage_key, children, true));
    }

    auto entry = locate_entry(storage_key, request.path);
    if (!entry.has_value() || entry->kind != request.kind)
        return failure(Error::NotFound);
    return failure(remove_subtrees(storage_key, { &*entry, 1 }, request.flag));
}

// The move() method of FileSystemHandle, which the standard does not have yet.
Response FileSystemStore::move_entry(String const& storage_key, Request const& request)
{
    auto entry = locate_entry(storage_key, request.path);
    if (!entry.has_value() || entry->kind != request.kind)
        return failure(Error::NotFound);
    auto destination = locate_directory(storage_key, request.destination_path);
    if (!destination.has_value())
        return failure(Error::NotFound);
    if (request.name.is_empty() || request.name.bytes().size() > Web::FileSystem::MAXIMUM_NAME_LENGTH)
        return failure(Error::Failed);

    // NB: An entry does not move while something holds the lock of a file entry in it, whose locator would no longer
    //     locate what it writes.
    Vector<Entry> entries;
    collect_subtree(storage_key, *entry, entries);
    for (auto const& moved : entries) {
        if (m_locks.contains(moved.id))
            return failure(Error::NoModificationAllowed);
        // NB: A directory does not become its own descendant.
        if (moved.kind == EntryKind::Directory && moved.id == *destination)
            return failure(Error::InvalidModification);
    }

    Optional<Entry> replaced;
    if (auto existing = find_child(storage_key, *destination, request.name); existing.has_value()) {
        // NB: An entry that moves to where it is stays where it is.
        if (existing->id == entry->id)
            return {};
        // NB: A file takes the place of a file. Nothing takes the place of a directory, and a directory that of
        //     nothing.
        if (existing->kind != EntryKind::File || entry->kind != EntryKind::File)
            return failure(Error::InvalidModification);
        if (m_locks.contains(existing->id))
            return failure(Error::NoModificationAllowed);
        replaced = existing;
    }

    // NB: A name is charged to the quota, so an entry does not get a longer one that there is no room for.
    auto old_name_size = request.path.last().bytes().size();
    auto name_size = request.name.bytes().size();
    if (!replaced.has_value() && name_size > old_name_size && charged(storage_key) + (name_size - old_name_size) > QUOTA)
        return failure(Error::QuotaExceeded);

    // NB: The file that is replaced is gone and the entry has moved, or neither.
    Vector<EntryID> files_to_remove;
    auto result = m_database->transaction([&]() -> ErrorOr<void> {
        if (replaced.has_value()) {
            TRY(remember_files_before_change(storage_key));
            TRY(remove_entry_in_transaction(storage_key, *replaced, files_to_remove));
        }
        TRY(m_database->try_execute_statement(m_statements.move_entry, {}, *destination, request.name, entry->id));
        return {};
    });
    if (result.is_error())
        return failure(Error::Failed);
    remove_files_after_commit(move(files_to_remove));
    return {};
}

// https://fs.spec.whatwg.org/#filesystemdirectoryhandle-get-the-next-iteration-result
Response FileSystemStore::next_child(String const& storage_key, Request const& request)
{
    // If directory is null, reject result with a "NotFoundError" DOMException and abort these steps.
    auto directory = locate_directory(storage_key, request.path);
    if (!directory.has_value())
        return failure(Error::NotFound);

    // Let child be a file system entry in directory's children, such that child's name is not contained in iterator's
    // past results, or null if no such entry exists.
    // NB: The children are in the order of their names, so the past results are the names up to the last one.
    Response response;
    auto on_result = [&](auto statement_id) -> ErrorOr<void> {
        response.child_name = m_database->result_column<String>(statement_id, 0);
        response.child_kind = m_database->result_column<i64>(statement_id, 1) == 0 ? EntryKind::File : EntryKind::Directory;
        return {};
    };
    if (request.after.has_value())
        m_database->execute_statement(m_statements.next_child, move(on_result), storage_key, *directory, *request.after);
    else
        m_database->execute_statement(m_statements.first_child, move(on_result), storage_key, *directory);
    return response;
}

static u64 size_of(ByteString const& path)
{
    auto size = FileSystem::size_from_stat(path);
    return size.is_error() ? 0 : size.value();
}

ByteString FileSystemStore::held_file_path(OpenHandle const& handle) const
{
    return handle.swap_path.has_value() ? *handle.swap_path : file_path(handle.entry);
}

u64 FileSystemStore::charged(String const& storage_key)
{
    // NB: A file is looked at once, as whoever holds it may make it as large as was granted in the meantime.
    u64 charged = 0;
    HashMap<EntryID, u64> granted_capacities;
    for (auto const& [handle_id, handle] : m_handles) {
        if (handle.storage_key != storage_key)
            continue;
        // NB: The bytes of a file entry are part of the usage. Those of a swap file are not.
        if (handle.swap_path.has_value())
            charged += max(handle.granted_capacity, size_of(*handle.swap_path));
        else
            granted_capacities.set(handle.entry, max(handle.granted_capacity, granted_capacities.get(handle.entry).value_or(0)));
    }
    return charged + usage(storage_key, granted_capacities);
}

// The capacity that is granted to a file that is to grow to `required_capacity`, which is more than that, so that a
// file that grows by many small writes asks rarely.
static u64 next_capacity(u64 required_capacity)
{
    static constexpr u64 MINIMUM_CAPACITY = 1 * MiB;
    static constexpr u64 MAXIMUM_DOUBLING_CAPACITY = 128 * MiB;
    if (required_capacity <= MINIMUM_CAPACITY)
        return MINIMUM_CAPACITY;
    if (required_capacity <= MAXIMUM_DOUBLING_CAPACITY) {
        u64 capacity = MINIMUM_CAPACITY;
        while (capacity < required_capacity)
            capacity *= 2;
        return capacity;
    }
    if (required_capacity > NumericLimits<u64>::max() - MAXIMUM_DOUBLING_CAPACITY)
        return required_capacity;
    return (required_capacity + MAXIMUM_DOUBLING_CAPACITY - 1) / MAXIMUM_DOUBLING_CAPACITY * MAXIMUM_DOUBLING_CAPACITY;
}

Response FileSystemStore::request_capacity(Owner owner, Request const& request)
{
    auto handle = m_handles.find(request.handle);
    if (handle == m_handles.end() || handle->value.owner != owner)
        return failure(Error::Failed);
    auto& granted_capacity = handle->value.granted_capacity;
    auto const& storage_key = handle->value.storage_key;

    Response response;
    response.capacity = granted_capacity;
    if (request.capacity <= granted_capacity)
        return response;

    // NB: The file entries of a storage key only come to hold more than the quota if something wrote past the
    //     capacity that it was granted. Nothing of the storage key grows until it holds less again.
    if (usage(storage_key) > QUOTA) {
        response.error = Error::QuotaExceeded;
        return response;
    }

    auto charged = this->charged(storage_key);
    auto available = QUOTA - min(QUOTA, charged);
    auto reserved = max(granted_capacity, size_of(held_file_path(handle->value)));
    // NB: Those that hold the same file share what is charged for it, which is the most that any of them was granted.
    if (!handle->value.swap_path.has_value()) {
        for (auto const& [other_id, other] : m_handles) {
            if (other.entry == handle->value.entry && !other.swap_path.has_value())
                reserved = max(reserved, other.granted_capacity);
        }
    }
    auto fits = [&](u64 capacity) {
        return capacity <= reserved || capacity - reserved <= available;
    };

    if (auto capacity = next_capacity(request.capacity); fits(capacity)) {
        granted_capacity = capacity;
    } else if (fits(request.capacity)) {
        granted_capacity = request.capacity;
    } else {
        response.error = Error::QuotaExceeded;
        return response;
    }
    response.capacity = granted_capacity;
    return response;
}

Response FileSystemStore::open_file(String const& storage_key, Owner owner, Web::HTML::EnvironmentId const& environment, Request const& request)
{
    // If entry is null, reject result with a "NotFoundError" DOMException and abort these steps.
    auto entry = locate_file(storage_key, request.path);
    if (!entry.has_value())
        return failure(Error::NotFound);
    auto path = file_path(*entry);

    Response response;

    if (request.operation == Operation::OpenForReading) {
        auto file = Core::File::open(path, Core::File::OpenMode::Read);
        if (file.is_error())
            return failure(Error::Failed);
        response.file = IPC::File::adopt_file(file.release_value());
        return response;
    }

    auto is_writable_stream = request.operation == Operation::OpenForWriting;
    auto mode = request.lock_mode;
    auto mode_is_of_operation = is_writable_stream ? (mode == LockMode::Exclusive || mode == LockMode::Siloed) : mode != LockMode::Siloed;
    if (!mode_is_of_operation)
        return failure(Error::Failed);

    // NB: The file entries of a storage key only come to hold more than the quota if something wrote past the
    //     capacity that it was granted. Nothing of the storage key is written until it holds less again, which
    //     removing entries makes it.
    if (mode != LockMode::ReadOnly && usage(storage_key) > QUOTA)
        return failure(Error::QuotaExceeded);

    // https://fs.spec.whatwg.org/#file-entry-lock-take
    // If type is "exclusive" and lock is not "open", or lock is "taken-exclusive", return failure.
    // NB: The modes that share a lock only share it with their own.
    if (auto lock = m_locks.get(*entry); lock.has_value() && (mode == LockMode::Exclusive || lock->mode != mode))
        return failure(Error::NoModificationAllowed);

    auto handle_id = m_next_handle_id++;
    OpenHandle handle;
    handle.owner = owner;
    handle.environment = environment;
    handle.storage_key = storage_key;
    handle.entry = *entry;

    ErrorOr<NonnullOwnPtr<Core::File>> file = AK::Error::from_errno(EINVAL);
    if (!is_writable_stream) {
        if (mode != LockMode::ReadOnly && remember_files_before_change(storage_key).is_error())
            return failure(Error::Failed);
        file = Core::File::open(path, mode == LockMode::ReadOnly ? Core::File::OpenMode::Read : Core::File::OpenMode::ReadWrite | Core::File::OpenMode::DontCreate);
    } else {
        // NB: The [[buffer]] of a FileSystemWritableFileStream is a swap file, which takes the place of the file
        //     when the stream is closed. It starts empty, and the owner copies the file into it if it is to start as
        //     that, as it does everything else that the storage quota is charged for.
        handle.swap_path = ByteString::formatted("{}/swap/{}/{}", m_directory, Core::System::getpid(), handle_id);
        file = Core::File::open(*handle.swap_path, Core::File::OpenMode::ReadWrite | Core::File::OpenMode::Truncate, 0600);
    }
    if (file.is_error())
        return failure(Error::Failed);
    auto lock_pipe = Core::System::pipe2(O_CLOEXEC);
    if (lock_pipe.is_error()) {
        file.value()->close();
        if (handle.swap_path.has_value())
            (void)FileSystem::remove(*handle.swap_path, FileSystem::RecursionMode::Disallowed);
        return failure(Error::Failed);
    }

    // NB: The owner holds the write end of the pipe, and nothing is ever written to it, so the read end becomes
    //     readable once the owner has closed every copy of the write end, or is gone.
    handle.lock_pipe = move(lock_pipe.value()[0]);
    handle.lock_notifier = Core::Notifier::construct(Core::Notifier::Kind::Pipe, handle.lock_pipe, Core::Notifier::Type::Read);
    handle.lock_notifier->on_activation = [this, handle_id] {
        // NB: What a stream wrote is only kept if the stream was closed.
        release(handle_id, false);
    };
    response.lock = IPC::File::adopt_handle(move(lock_pipe.value()[1]));

    // NB: The file may be written up to the size that it has without asking, as the quota is charged for that.
    handle.granted_capacity = size_of(held_file_path(handle));
    response.capacity = handle.granted_capacity;

    auto& taken_lock = m_locks.ensure(*entry);
    taken_lock.mode = mode;
    ++taken_lock.count;
    m_handles.set(handle_id, move(handle));

    response.file = IPC::File::adopt_file(file.release_value());
    response.handle = handle_id;
    return response;
}

Response FileSystemStore::close(Owner owner, Request const& request)
{
    auto handle = m_handles.get(request.handle);
    if (!handle.has_value() || handle->owner != owner)
        return failure(Error::Failed);

    auto error = Error::None;
    if (request.flag && handle->swap_path.has_value()) {
        // Set stream's [[file]]'s binary data to stream's [[buffer]].
        // NB: This holds for a stream that kept to the capacity that it was granted, so it only fails one that did not.
        auto usage_of_other_entries = usage(handle->storage_key);
        usage_of_other_entries -= min(usage_of_other_entries, size_of(file_path(handle->entry)));
        if (size_of(*handle->swap_path) > QUOTA - min(QUOTA, usage_of_other_entries))
            error = Error::QuotaExceeded;
    }
    auto commit = request.flag && error == Error::None;
    if (!release(request.handle, commit) && commit)
        error = Error::Failed;
    return failure(error);
}

// https://fs.spec.whatwg.org/#file-entry-lock-release
bool FileSystemStore::release(u64 handle_id, bool commit)
{
    auto handle = m_handles.take(handle_id);
    if (!handle.has_value())
        return false;

    auto did_commit = false;
    if (handle->swap_path.has_value()) {
        // NB: The file was modified when the swap file took its place, whenever the swap file was written last.
        did_commit = commit
            && !remember_files_before_change(handle->storage_key).is_error()
            && !FileSystem::set_modification_time(*handle->swap_path, UnixDateTime::now()).is_error()
            && !FileSystem::move_file(file_path(handle->entry), *handle->swap_path).is_error();
        if (!did_commit)
            (void)FileSystem::remove(*handle->swap_path, FileSystem::RecursionMode::Disallowed);
    }

    if (handle->lock_notifier) {
        handle->lock_notifier->set_enabled(false);
        // NB: An already queued activation may outlive the store.
        handle->lock_notifier->on_activation = nullptr;
        // NB: This may run in the notifier's own callback, so the notifier is destroyed later.
        Core::deferred_invoke([notifier = move(handle->lock_notifier)] { });
    }
    handle->lock_pipe.close();

    auto lock = m_locks.find(handle->entry);
    VERIFY(lock != m_locks.end());
    if (--lock->value.count == 0)
        m_locks.remove(lock);
    return did_commit;
}

void FileSystemStore::release_handles_of_environment(Owner owner, Web::HTML::EnvironmentId const& environment)
{
    Vector<u64> handle_ids;
    for (auto const& [handle_id, handle] : m_handles) {
        if (handle.owner == owner && handle.environment == environment)
            handle_ids.append(handle_id);
    }
    // NB: What a stream wrote is only kept if the stream was closed.
    for (auto handle_id : handle_ids)
        release(handle_id, false);
}

void FileSystemStore::release_handles_owned_by(Owner owner)
{
    Vector<u64> handle_ids;
    for (auto const& [handle_id, handle] : m_handles) {
        if (handle.owner == owner)
            handle_ids.append(handle_id);
    }
    // NB: What a stream wrote is only kept if the stream was closed.
    for (auto handle_id : handle_ids)
        release(handle_id, false);
}

u64 FileSystemStore::usage(String const& storage_key)
{
    return usage(storage_key, {});
}

u64 FileSystemStore::usage(String const& storage_key, HashMap<EntryID, u64> const& granted_capacities)
{
    u64 usage = 0;
    m_database->execute_statement(
        m_statements.files_of_storage_key,
        [&](auto statement_id) -> ErrorOr<void> {
            auto id = m_database->result_column<i64>(statement_id, 0);
            usage += max(size_of(file_path(id)), granted_capacities.get(id).value_or(0));
            return {};
        },
        storage_key);

    m_database->execute_statement(
        m_statements.cost_of_entries,
        [&](auto statement_id) -> ErrorOr<void> {
            usage += static_cast<u64>(m_database->result_column<i64>(statement_id, 0)) * COST_OF_ENTRY;
            usage += static_cast<u64>(m_database->result_column<i64>(statement_id, 1));
            return {};
        },
        storage_key);
    return usage;
}

bool FileSystemStore::clear_storage_key(String const& storage_key)
{
    if (!remove_entries_of_storage_key(storage_key, UnixDateTime::latest()))
        return false;
    return remove_pending_files(UnixDateTime::earliest(), [&](String const& key) { return key == storage_key; });
}

bool FileSystemStore::remove_entries_of_storage_key(String const& storage_key, UnixDateTime last_write)
{
    Vector<u64> handle_ids;
    for (auto const& [handle_id, handle] : m_handles) {
        if (handle.storage_key == storage_key)
            handle_ids.append(handle_id);
    }
    for (auto handle_id : handle_ids)
        release(handle_id, false);

    auto removal = m_database->transaction([&]() -> ErrorOr<void> {
        TRY(m_database->try_execute_statement(
            m_statements.files_of_storage_key,
            [&](auto statement_id) -> ErrorOr<void> {
                auto id = m_database->result_column<i64>(statement_id, 0);
                return m_statements.pending_file_removals.add(*m_database, id, storage_key, last_write);
            },
            storage_key));
        return m_database->try_execute_statement(m_statements.remove_storage_key, {}, storage_key);
    });
    if (removal.is_error()) {
        // NB: A database that cannot be written, as a read-only file, keeps the entries and files until a later clear.
        warnln("Unable to clear the file system of {}: {}", storage_key, removal.error());
        return false;
    }
    m_failed_clears.remove(storage_key);
    return true;
}

bool FileSystemStore::remove_pending_files(UnixDateTime since, Function<bool(String const&)> const& matches)
{
    auto result = m_statements.pending_file_removals.remove_files(*m_database, since, matches, [&](auto id) {
        return FileSystem::remove(file_path(id), FileSystem::RecursionMode::Disallowed);
    });
    if (result.is_error()) {
        warnln("Unable to remove a file of a cleared file system: {}", result.error());
        return false;
    }
    return true;
}

ErrorOr<void> FileSystemStore::account_for_file(StorageKeySizes& sizes, EntryID id)
{
    sizes.oldest_file_id = min(sizes.oldest_file_id, id);
    sizes.newest_file_id = max(sizes.newest_file_id, id);
    auto path = file_path(id);
    auto stat = Core::File::stat(path);
    if (stat.is_error()) {
        // A missing file holds no data, but if we cannot read its modification time
        // we do not know whether to clear this storage key.
        if (stat.error().is_errno() && stat.error().code() == ENOENT)
            return {};
        return stat.release_error();
    }
    sizes.size += static_cast<u64>(stat.value().st_size);
    auto modified = UnixDateTime::from_seconds_since_epoch(stat.value().st_mtime);
    if (m_incomplete_clear_since.has_value() && modified >= *m_incomplete_clear_since)
        sizes.newest_file_in_range = max(sizes.newest_file_in_range, id);
    if (!sizes.last_modified.has_value() || *sizes.last_modified < modified)
        sizes.last_modified = modified;
    return {};
}

void FileSystemStore::remember_files_in_range(String const& storage_key, StorageKeySizes const& sizes)
{
    if (sizes.newest_file_in_range == ROOT)
        return;

    // File IDs and modification times advance independently. A later file can have
    // the same timestamp as an earlier one, or an older timestamp after a clock rollback.
    auto failed = m_failed_clears.get(storage_key);
    if (failed.has_value() && sizes.oldest_file_id <= failed->newest_file_id) {
        failed->newest_file_id = max(failed->newest_file_id, sizes.newest_file_in_range);
        failed->last_modified = max(failed->last_modified, *sizes.last_modified);
    } else {
        m_failed_clears.set(storage_key, { sizes.newest_file_in_range, *sizes.last_modified });
    }
}

// If a clear couldn't even list the files, there may be no recorded time for this key.
// Recover it before a page can replace a file or write it with an earlier timestamp.
// Only consult this origin, so a failure in one file system does not affect the others.
ErrorOr<void> FileSystemStore::remember_files_before_change(String const& storage_key)
{
    if (!m_incomplete_clear_since.has_value())
        return {};

    StorageKeySizes sizes;
    TRY(m_database->try_execute_statement(
        m_statements.files_of_storage_key,
        [&](auto statement_id) -> ErrorOr<void> {
            return account_for_file(sizes, m_database->result_column<i64>(statement_id, 0));
        },
        storage_key));
    remember_files_in_range(storage_key, sizes);
    return {};
}

ErrorOr<HashMap<String, FileSystemStore::StorageKeySizes>> FileSystemStore::sizes_of_storage_keys()
{
    HashMap<String, StorageKeySizes> sizes;
    TRY(m_database->try_execute_statement(
        m_statements.entries_of_all_storage_keys,
        [&](auto statement_id) -> ErrorOr<void> {
            auto& sizes_of_storage_key = sizes.ensure(m_database->result_column<String>(statement_id, 0));
            if (m_database->result_column<i64>(statement_id, 2) != 0)
                return {};
            return account_for_file(sizes_of_storage_key, m_database->result_column<i64>(statement_id, 1));
        }));
    // A write after a clock rollback can move a file out of range between a failed clear and its retry.
    // File IDs increase on insertion. Keep the key selected only while it still has a file from that clear.
    m_failed_clears.remove_all_matching([&](auto const& storage_key, auto const& failed) {
        auto current = sizes.get(storage_key);
        if (!current.has_value() || current->oldest_file_id > failed.newest_file_id)
            return true;
        if (!current->last_modified.has_value() || *current->last_modified < failed.last_modified)
            current->last_modified = failed.last_modified;
        return false;
    });
    return sizes;
}

bool FileSystemStore::remove_storage_keys_modified_since(UnixDateTime since)
{
    auto by_key = sizes_of_storage_keys();
    if (by_key.is_error()) {
        warnln("Unable to list stored file systems: {}", by_key.error());
        if (since != UnixDateTime::earliest())
            m_incomplete_clear_since = min(m_incomplete_clear_since.value_or(since), since);
        return false;
    }

    bool success = true;
    // NB: A storage key whose file system has no files in it holds nothing that tells when it was last written.
    for (auto const& [storage_key, sizes] : by_key.value()) {
        if (sizes.last_modified.has_value() && *sizes.last_modified < since) {
            // The new selection can be narrower than the clear that failed to list the files.
            remember_files_in_range(storage_key, sizes);
            continue;
        }
        if (!remove_entries_of_storage_key(storage_key, sizes.last_modified.value_or(UnixDateTime::latest()))) {
            if (sizes.last_modified.has_value())
                m_failed_clears.set(storage_key, { sizes.newest_file_id, *sizes.last_modified });
            success = false;
        }
    }
    m_incomplete_clear_since.clear();
    if (!remove_pending_files(since))
        success = false;
    return success;
}

Requests::CacheSizes FileSystemStore::estimate_storage_size_modified_since(UnixDateTime since)
{
    Requests::CacheSizes result;
    auto by_key = sizes_of_storage_keys();
    if (by_key.is_error())
        return result;
    for (auto const& [storage_key, sizes] : by_key.value()) {
        result.total += sizes.size;
        if (!sizes.last_modified.has_value() || *sizes.last_modified >= since)
            result.since_requested_time += sizes.size;
    }
    return result;
}

Vector<String> FileSystemStore::storage_keys_in_range(String const& first, String const& end) const
{
    Vector<String> storage_keys;
    auto result = m_database->try_execute_statement(
        m_statements.storage_keys_in_range,
        [&](auto statement_id) -> ErrorOr<void> {
            storage_keys.append(m_database->result_column<String>(statement_id, 0));
            return {};
        },
        first, end);
    if (result.is_error())
        warnln("Unable to list the storage keys of file system entries: {}", result.error());
    return storage_keys;
}

}
