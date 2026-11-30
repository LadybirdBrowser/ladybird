/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibIPC/File.h>
#include <LibIPC/Forward.h>
#include <LibWebCommon/Export.h>

namespace Web::FileSystem {

// https://fs.spec.whatwg.org/#enumdef-filesystemhandlekind
// The bytes that the name of an entry has at most.
inline constexpr size_t MAXIMUM_NAME_LENGTH = 255;

enum class EntryKind : u8 {
    File,
    Directory,
};

enum class Error : u8 {
    None,
    NotFound,
    TypeMismatch,
    InvalidModification,
    NoModificationAllowed,
    QuotaExceeded,
    // The underlying file system failed, or there is no store to ask.
    Failed,
};

enum class Operation : u8 {
    // Finds the child of the directory at `path` that is called `name`, of the kind, and creates it if `flag` is set.
    GetChild,
    // Removes the child of the directory at `path` that is called `name`, with all that is in it if `flag` is set.
    RemoveChild,
    // Finds the first child of the directory at `path` whose name sorts after `after`.
    NextChild,
    // Opens the file at `path` for reading. Takes no lock.
    OpenForReading,
    // Takes the lock of the file at `path` in `lock_mode` and opens it, for reading only if the mode is ReadOnly.
    OpenForSyncAccess,
    // Takes the lock of the file at `path` in `lock_mode` and opens a swap file, which is empty.
    OpenForWriting,
    // Releases the lock that `handle` stands for, when that is to be known to have happened. A swap file takes the
    // place of its file if `flag` is set.
    Close,
    // Asks for the file that `handle` stands for to be allowed to grow to `capacity` bytes.
    RequestCapacity,
    // Removes the entry at `path`, of the kind, with all that is in it if `flag` is set. The root is not removed, but
    // everything in it is.
    RemoveEntry,
    // Makes the entry at `path`, of the kind, the child of the directory at `destination_path` that is called `name`,
    // in place of a file that is called that already.
    MoveEntry,
    // Releases the locks that the environment that asks holds, which it does when it is done for.
    ReleaseEnvironment,
};

// How the lock of a file entry is taken, https://fs.spec.whatwg.org/#file-entry-lock-take. A lock that is taken is
// only taken again in the mode that it is taken in, and never if that is Exclusive.
enum class LockMode : u8 {
    Exclusive,
    // The modes of a FileSystemSyncAccessHandle that share the lock.
    ReadOnly,
    ReadWriteUnsafe,
    // The mode of a FileSystemWritableFileStream that shares the lock.
    Siloed,
};

// What a process that hosts an environment asks of the bucket file system of the environment's storage key, which
// the process that keeps the files answers.
struct Request {
    Operation operation { Operation::GetChild };
    // https://fs.spec.whatwg.org/#locator-path
    Vector<String> path;
    String name;
    Optional<String> after;
    EntryKind kind { EntryKind::File };
    bool flag { false };
    u64 handle { 0 };
    u64 capacity { 0 };
    Vector<String> destination_path;
    LockMode lock_mode { LockMode::Exclusive };
};

struct Response {
    static Response failure(Error error)
    {
        Response response;
        response.error = error;
        return response;
    }

    Error error { Error::None };
    // The open file of OpenForReading and OpenForSyncAccess, and the open swap file of OpenForWriting.
    Optional<IPC::File> file;
    // What Close takes to release the lock that OpenForSyncAccess or OpenForWriting took.
    u64 handle { 0 };
    // The write end of a pipe that stands for the lock. The lock is released once every copy of it is closed, so a
    // lock does not outlive a process, or an object, that never came to send Close.
    Optional<IPC::File> lock;
    // The size that the open file of OpenForSyncAccess, OpenForWriting or RequestCapacity may grow to. The storage
    // quota is charged for it, so whoever holds the file asks with RequestCapacity before making it larger.
    u64 capacity { 0 };
    // The child that NextChild found, if there is one.
    Optional<String> child_name;
    EntryKind child_kind { EntryKind::File };
};

}

namespace IPC {

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::FileSystem::Request const&);

template<>
WEBCOMMON_API ErrorOr<Web::FileSystem::Request> decode(Decoder&);

template<>
WEBCOMMON_API ErrorOr<void> encode(Encoder&, Web::FileSystem::Response const&);

template<>
WEBCOMMON_API ErrorOr<Web::FileSystem::Response> decode(Decoder&);

}
