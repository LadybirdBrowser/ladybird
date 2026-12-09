/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/Span.h>
#include <LibCore/File.h>
#include <LibCore/Forward.h>
#include <LibIPC/File.h>
#include <LibWebCommon/Export.h>

namespace Web::FileAPI {

// Tells the Hub of the grants that this process no longer refers to, over the main thread's connection to the Hub.
class WEBCOMMON_API FileGrantReleaser final : public AtomicRefCounted<FileGrantReleaser> {
public:
    // Made on the main thread, whose event loop the releases then run on.
    static NonnullRefPtr<FileGrantReleaser> create(Function<void(u64 id)> release);
    ~FileGrantReleaser();

    void release(u64 id);

private:
    FileGrantReleaser(NonnullRefPtr<Core::WeakEventLoopReference>, Function<void(u64 id)> release);

    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop;
    Function<void(u64 id)> m_release;
};

// A file that the user chose, which the Hub keeps open for this process. The process reads it through the Hub, which
// refuses once the file has changed, and the Hub closes it once nothing here refers to it.
class WEBCOMMON_API FileGrant final : public AtomicRefCounted<FileGrant> {
public:
    static NonnullRefPtr<FileGrant> create(u64 id, Core::File::SizeAndModificationTime snapshot, NonnullRefPtr<FileGrantReleaser>);
    ~FileGrant();

    u64 id() const { return m_id; }
    u64 size() const { return m_snapshot.size; }

    // The file as the Hub found it when it was chosen, which a read checks the file against once it ends.
    Core::File::SizeAndModificationTime const& snapshot() const { return m_snapshot; }

    // Fills the bytes that allocate() gives with those of the file from the offset on, reading the duplicate of the file
    // that the Hub hands over for the grant.
    ErrorOr<void> read(u64 offset, u64 length, Function<Optional<IPC::File>(u64 id)> const& open_file, Function<ErrorOr<Bytes>(u64 length)> const& allocate) const;

private:
    FileGrant(u64 id, Core::File::SizeAndModificationTime snapshot, NonnullRefPtr<FileGrantReleaser>);

    u64 m_id { 0 };
    Core::File::SizeAndModificationTime m_snapshot;
    NonnullRefPtr<FileGrantReleaser> m_releaser;
};

}
