/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, stasoid <stasoid@yahoo.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/AnonymousBuffer.h>
#include <LibCore/System.h>

#include <AK/Windows.h>

namespace Core {

AnonymousBufferImpl::AnonymousBufferImpl(Handle handle, size_t size, void* data)
    : m_handle(move(handle))
    , m_size(size)
    , m_data(data)
{
}

AnonymousBufferImpl::~AnonymousBufferImpl()
{
    if (m_data)
        VERIFY(UnmapViewOfFile(m_data));
}

ErrorOr<NonnullRefPtr<AnonymousBufferImpl>> AnonymousBufferImpl::create(size_t size)
{
    // CreateFileMapping rejects a zero-size mapping backed by INVALID_HANDLE_VALUE, so allocate at least one byte and
    // track the logical size separately.
    auto map_size = max(size, 1uz);
    HANDLE map_handle = CreateFileMapping(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, map_size >> 32, map_size & 0xFFFFFFFF, NULL);
    if (!map_handle)
        return Error::from_windows_error();

    return create(Handle::adopt(map_handle), size);
}

ErrorOr<NonnullRefPtr<AnonymousBufferImpl>> AnonymousBufferImpl::create(Handle handle, size_t size)
{
    void* ptr = nullptr;
    if (size > 0) {
        ptr = MapViewOfFile(handle.native(), FILE_MAP_ALL_ACCESS, 0, 0, size);
        if (!ptr)
            return Error::from_windows_error();
    }

    return adopt_ref(*new AnonymousBufferImpl(move(handle), size, ptr));
}

ErrorOr<AnonymousBuffer> AnonymousBuffer::create_with_size(size_t size)
{
    auto impl = TRY(AnonymousBufferImpl::create(size));
    return AnonymousBuffer(move(impl));
}

ErrorOr<AnonymousBuffer> AnonymousBuffer::create_from_handle(Handle handle, size_t size)
{
    auto impl = TRY(AnonymousBufferImpl::create(move(handle), size));
    return AnonymousBuffer(move(impl));
}

ErrorOr<AnonymousBuffer> AnonymousBuffer::create_from_anon_fd(int fd, size_t size)
{
    return create_from_handle(Handle::adopt(to_handle(fd)), size);
}

ErrorOr<AnonymousBuffer> AnonymousBuffer::snapshot() const
{
    return snapshot(0, size());
}

ErrorOr<AnonymousBuffer> AnonymousBuffer::snapshot(size_t offset, size_t size) const
{
    if (!is_valid())
        return Error::from_string_literal("Cannot snapshot an invalid anonymous buffer");

    if (offset > this->size() || size > this->size() - offset)
        return Error::from_string_literal("Anonymous buffer snapshot range is out of bounds");

    auto copy = TRY(create_with_size(size));
    bytes().slice(offset, size).copy_to({ copy.data<u8>(), copy.size() });
    return copy;
}

ErrorOr<void> AnonymousBuffer::validate_backing_size() const
{
    if (!is_valid())
        return Error::from_string_literal("Cannot validate the backing store of an invalid anonymous buffer");

    // MapViewOfFile refuses a view that extends past the section, so the mapping AnonymousBufferImpl::create made
    // already proved the section covers the size.
    return {};
}

void AnonymousBuffer::populate_for_reading() const
{
    if (!is_valid() || size() == 0)
        return;
    WIN32_MEMORY_RANGE_ENTRY range { const_cast<void*>(m_impl->data()), size() };
    (void)PrefetchVirtualMemory(GetCurrentProcess(), 1, &range, 0);
}

}
