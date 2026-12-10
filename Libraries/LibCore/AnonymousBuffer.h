/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, the SerenityOS developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/AtomicRefCounted.h>
#include <AK/Error.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>

namespace Core {

// TODO: Hide the implementation from ABI
class CORE_API AnonymousBufferImpl final : public AtomicRefCounted<AnonymousBufferImpl> {
public:
    static ErrorOr<NonnullRefPtr<AnonymousBufferImpl>> create(size_t);
    static ErrorOr<NonnullRefPtr<AnonymousBufferImpl>> create(Handle, size_t);
    ~AnonymousBufferImpl();

    Handle const& handle() const { return m_handle; }
#if !defined(AK_OS_WINDOWS)
    int fd() const { return m_handle.fd(); }
#endif
    size_t size() const { return m_size; }
    void* data() { return m_data; }
    void const* data() const { return m_data; }

private:
    AnonymousBufferImpl(Handle, size_t, void*);

    Handle m_handle;
    size_t m_size { 0 };
    void* m_data { nullptr };
};

class CORE_API AnonymousBuffer {
public:
    static ErrorOr<AnonymousBuffer> create_with_size(size_t);
    static ErrorOr<AnonymousBuffer> create_from_handle(Handle, size_t);
#if !defined(AK_OS_WINDOWS)
    static ErrorOr<AnonymousBuffer> create_from_anon_fd(int fd, size_t);
#endif

    AnonymousBuffer() = default;

    bool is_valid() const { return m_impl; }
    bool has_other_holders() const { return m_impl && m_impl->ref_count() > 1; }

    ErrorOr<AnonymousBuffer> snapshot() const;
    ErrorOr<AnonymousBuffer> snapshot(size_t offset, size_t size) const;

    // The size of a received buffer is whatever the peer claimed in the message. If the backing store is
    // smaller than that, reading the mapping past its end faults, so check before trusting the size. This also seals
    // the backing store against shrinking where the peer could still shrink it.
    ErrorOr<void> validate_backing_size() const;

    // Worth calling only on bytes about to be read in full, which are the first byte_count bytes of the buffer.
    void populate_for_reading(size_t byte_count) const;

    Handle const& handle() const
    {
        VERIFY(m_impl);
        return m_impl->handle();
    }
#if !defined(AK_OS_WINDOWS)
    int fd() const { return m_impl ? m_impl->fd() : -1; }
#endif
    size_t size() const { return m_impl ? m_impl->size() : 0; }

    ReadonlyBytes bytes() const
    {
        if (!m_impl)
            return {};
        return ReadonlyBytes { m_impl->data(), m_impl->size() };
    }

    template<typename T>
    T* data()
    {
        static_assert(IsVoid<T> || IsTrivial<T>);
        if (!m_impl)
            return nullptr;
        return (T*)m_impl->data();
    }

    template<typename T>
    T const* data() const
    {
        static_assert(IsVoid<T> || IsTrivial<T>);
        if (!m_impl)
            return nullptr;
        return (T const*)m_impl->data();
    }

private:
    explicit AnonymousBuffer(NonnullRefPtr<AnonymousBufferImpl> impl)
        : m_impl(move(impl))
    {
    }

    RefPtr<AnonymousBufferImpl> m_impl;
};

}
