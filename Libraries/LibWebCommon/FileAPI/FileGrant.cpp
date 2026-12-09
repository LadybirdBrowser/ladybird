/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibWebCommon/FileAPI/FileGrant.h>

namespace Web::FileAPI {

NonnullRefPtr<FileGrantReleaser> FileGrantReleaser::create(Function<void(u64)> release)
{
    return adopt_ref(*new FileGrantReleaser(Core::EventLoop::current_weak(), move(release)));
}

FileGrantReleaser::FileGrantReleaser(NonnullRefPtr<Core::WeakEventLoopReference> event_loop, Function<void(u64)> release)
    : m_event_loop(move(event_loop))
    , m_release(move(release))
{
}

FileGrantReleaser::~FileGrantReleaser()
{
    // The last reference may go on any thread, but what the release holds, such as a connection, belongs to the main
    // thread, so it goes there too.
    m_event_loop->deferred_invoke([release = move(m_release)] { });
}

void FileGrantReleaser::release(u64 id)
{
    m_event_loop->deferred_invoke([releaser = NonnullRefPtr { *this }, id] { releaser->m_release(id); });
}

NonnullRefPtr<FileGrant> FileGrant::create(u64 id, Core::File::SizeAndModificationTime snapshot, NonnullRefPtr<FileGrantReleaser> releaser)
{
    return adopt_ref(*new FileGrant(id, snapshot, move(releaser)));
}

FileGrant::FileGrant(u64 id, Core::File::SizeAndModificationTime snapshot, NonnullRefPtr<FileGrantReleaser> releaser)
    : m_id(id)
    , m_snapshot(snapshot)
    , m_releaser(move(releaser))
{
}

FileGrant::~FileGrant()
{
    m_releaser->release(m_id);
}

ErrorOr<void> FileGrant::read(u64 offset, u64 length, Function<Optional<IPC::File>(u64)> const& open_file, Function<ErrorOr<Bytes>(u64)> const& allocate) const
{
    if (offset > m_snapshot.size || length > m_snapshot.size - offset)
        return Error::from_errno(EINVAL);
    if (length == 0)
        return {};

    auto file = open_file(m_id);
    if (!file.has_value())
        return Error::from_string_literal("The granted file has changed since it was chosen");

    // The file shares its position with the Hub's, so it is only read at an offset.
    auto opened_file = TRY(Core::File::adopt_handle(file->take_handle(), Core::File::OpenMode::Read));

    // The bytes are allocated only once the Hub has handed the file over, so that a file which changed since it was
    // chosen takes no memory.
    auto bytes = TRY(allocate(length));
    VERIFY(bytes.size() == length);
    TRY(opened_file->read_until_filled_at(bytes, offset));

    // The Hub checks the file as it hands it over, but the file can change from then until the read ends.
    if (TRY(Core::File::size_and_modification_time(opened_file->handle())) != m_snapshot)
        return Error::from_string_literal("The granted file has changed since it was chosen");
    return {};
}

}
