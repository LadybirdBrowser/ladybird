/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/NumericLimits.h>
#include <AK/OwnPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <LibCore/Forward.h>
#include <LibCore/Handle.h>
#include <LibDatabase/Forward.h>
#include <LibRequests/CacheSizes.h>
#include <LibWebCommon/FileSystem/FileSystemRequest.h>
#include <LibWebCommon/HTML/Scripting/EnvironmentId.h>
#include <LibWebView/Forward.h>
#include <LibWebView/PendingFileRemovals.h>

namespace WebView {

// The bucket file systems of a browsing session, https://fs.spec.whatwg.org/#bucket-file-system, one per storage key.
//
// A database keeps the entries, and the binary data of each file entry is a file of its own, named after the row of
// the entry. The names that a page gives its entries are never names in the underlying file system.
//
// A content process asks for everything but the bytes of a file, which it reads and writes through a file descriptor
// that the store opens for it. The store keeps the locks, as file entries are shared by every process of a session.
class WEBVIEW_API FileSystemStore {
    AK_MAKE_NONCOPYABLE(FileSystemStore);
    AK_MAKE_NONMOVABLE(FileSystemStore);

public:
    AK_ALLOC_WITH_KMALLOC;

    // A store that keeps its entries in the directory, which it creates if need be.
    static ErrorOr<NonnullOwnPtr<FileSystemStore>> create(ByteString directory);
    // A store whose entries are gone once it is destroyed.
    static ErrorOr<NonnullOwnPtr<FileSystemStore>> create_temporary();
    ~FileSystemStore();

    // Identifies the connection that a request came over, so that the locks it took are released once it is gone.
    using Owner = FlatPtr;

    // NB: The environment is the one that asks, whose locks are released when it asks for that.
    Web::FileSystem::Response handle_request(String const& storage_key, Owner, Web::HTML::EnvironmentId const&, Web::FileSystem::Request const&);
    void release_handles_owned_by(Owner);

    // The bytes that the storage key is charged for its entries: those of the binary data of its file entries, and a
    // cost for each entry and the bytes of its name, as the entries themselves take room.
    u64 usage(String const& storage_key);
    bool clear_storage_key(String const& storage_key);
    Vector<String> storage_keys_in_range(String const& first, String const& end) const;

    // Removes the file systems of the storage keys that have a file that was written since the time.
    bool remove_storage_keys_modified_since(UnixDateTime since);
    Requests::CacheSizes estimate_storage_size_modified_since(UnixDateTime since);

private:
    using EntryID = i64;
    static constexpr EntryID ROOT = 0;

    struct Statements {
        PendingFileRemovals pending_file_removals;
        Database::StatementID find_child { 0 };
        Database::StatementID insert_child { 0 };
        Database::StatementID first_child { 0 };
        Database::StatementID next_child { 0 };
        Database::StatementID children { 0 };
        Database::StatementID children_of_root { 0 };
        Database::StatementID remove_entry { 0 };
        Database::StatementID move_entry { 0 };
        Database::StatementID files_of_storage_key { 0 };
        Database::StatementID remove_storage_key { 0 };
        Database::StatementID entries_of_all_storage_keys { 0 };
        Database::StatementID storage_keys_in_range { 0 };
        Database::StatementID all_files { 0 };
        Database::StatementID cost_of_entries { 0 };
    };

    struct Entry {
        EntryID id { 0 };
        Web::FileSystem::EntryKind kind { Web::FileSystem::EntryKind::File };
    };

    // https://fs.spec.whatwg.org/#file-entry-lock
    struct Lock {
        Web::FileSystem::LockMode mode { Web::FileSystem::LockMode::Exclusive };
        size_t count { 0 };
    };

    struct OpenHandle {
        Owner owner { 0 };
        Web::HTML::EnvironmentId environment;
        String storage_key;
        EntryID entry { 0 };
        // The size that the owner may make the file that it holds, which the quota of the storage key is charged for.
        u64 granted_capacity { 0 };
        // The swap file of a FileSystemWritableFileStream, which takes the place of the file when the stream closes.
        Optional<ByteString> swap_path;
        // The read end of the pipe whose write end the owner holds, and what watches for the owner closing it.
        Core::Handle lock_pipe;
        RefPtr<Core::Notifier> lock_notifier;
    };

    FileSystemStore(ByteString directory, NonnullRefPtr<Database::Database>, Statements, bool is_temporary);

    static ErrorOr<NonnullOwnPtr<FileSystemStore>> create(ByteString directory, NonnullRefPtr<Database::Database>, bool is_temporary);

    Optional<Entry> find_child(String const& storage_key, EntryID parent, String const& name);
    Optional<EntryID> locate_directory(String const& storage_key, ReadonlySpan<String> path);
    Optional<EntryID> locate_file(String const& storage_key, ReadonlySpan<String> path);
    // Appends the entry and everything in it.
    void collect_subtree(String const& storage_key, Entry const&, Vector<Entry>&);

    Web::FileSystem::Response get_child(String const& storage_key, Web::FileSystem::Request const&);
    Web::FileSystem::Response remove_child(String const& storage_key, Web::FileSystem::Request const&);
    Web::FileSystem::Response next_child(String const& storage_key, Web::FileSystem::Request const&);
    Web::FileSystem::Response open_file(String const& storage_key, Owner, Web::HTML::EnvironmentId const&, Web::FileSystem::Request const&);
    void release_handles_of_environment(Owner, Web::HTML::EnvironmentId const&);
    // Removes the files that no entry has, and the file entries that have no file, which a process that did not get
    // to finish what it was doing leaves behind.
    void remove_orphans();
    ErrorOr<void> remove_entry_in_transaction(String const&, Entry const&, Vector<EntryID>& files_to_remove);
    void remove_files_after_commit(Vector<EntryID>);
    bool remove_entries_of_storage_key(String const&, UnixDateTime last_write);
    bool remove_pending_files(UnixDateTime since, Function<bool(String const&)> const& matches = {});
    Web::FileSystem::Response close(Owner, Web::FileSystem::Request const&);
    Web::FileSystem::Response remove_entry(String const& storage_key, Web::FileSystem::Request const&);
    Web::FileSystem::Response move_entry(String const& storage_key, Web::FileSystem::Request const&);

    // The entry at the path, which is not the root.
    Optional<Entry> locate_entry(String const& storage_key, ReadonlySpan<String> path);
    // Removes the entries, which are subtrees, unless the lock of a file entry in them is taken, or `recursive` is not
    // set and one of them has children.
    Web::FileSystem::Error remove_subtrees(String const& storage_key, ReadonlySpan<Entry>, bool recursive);

    // Whether the swap file of the handle took the place of its file, which it only does if `commit` is set.
    bool release(u64 handle_id, bool commit);

    struct StorageKeySizes {
        u64 size { 0 };
        EntryID oldest_file_id { NumericLimits<EntryID>::max() };
        EntryID newest_file_id { ROOT };
        EntryID newest_file_in_range { ROOT };
        Optional<UnixDateTime> last_modified;
    };
    ErrorOr<void> account_for_file(StorageKeySizes&, EntryID);
    void remember_files_in_range(String const& storage_key, StorageKeySizes const&);
    ErrorOr<void> remember_files_before_change(String const& storage_key);
    ErrorOr<HashMap<String, StorageKeySizes>> sizes_of_storage_keys();
    Web::FileSystem::Response request_capacity(Owner, Web::FileSystem::Request const&);

    // The file that the owner of the handle holds, which is the swap file if there is one.
    ByteString held_file_path(OpenHandle const&) const;
    // What the quota of the storage key is charged with: the bytes that its file entries hold, and what its open files
    // may grow by without asking.
    u64 charged(String const& storage_key);
    // The usage with each of the file entries counted as no smaller than the capacity that is granted for it.
    u64 usage(String const& storage_key, HashMap<EntryID, u64> const& granted_capacities);

    ByteString file_path(EntryID) const;

    ByteString m_directory;
    NonnullRefPtr<Database::Database> m_database;
    Statements m_statements;
    bool m_is_temporary { false };

    // The file whose lock this process holds while it has a store that is kept, which no two processes have at once.
    OwnPtr<Core::File> m_lock_file;

    struct FailedClear {
        EntryID newest_file_id;
        UnixDateTime last_modified;
    };
    HashMap<String, FailedClear> m_failed_clears;
    Optional<UnixDateTime> m_incomplete_clear_since;

    HashMap<EntryID, Lock> m_locks;
    HashMap<u64, OpenHandle> m_handles;
    u64 m_next_handle_id { 1 };
};

}
