/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Noncopyable.h>
#include <AK/Platform.h>
#include <AK/StdLibExtras.h>
#include <AK/Types.h>
#include <LibCore/Export.h>

namespace Core {

class CORE_API Handle {
    AK_MAKE_NONCOPYABLE(Handle);

public:
#if defined(AK_OS_WINDOWS)
    using NativeType = void*;

    enum class IO : u8 {
        Synchronous,
        Overlapped,
    };
#else
    using NativeType = int;
#endif

    Handle() = default;

#if defined(AK_OS_WINDOWS)
    static Handle adopt(NativeType, IO = IO::Synchronous);
#else
    static Handle adopt(NativeType);
#endif

    Handle(Handle&& other)
        : m_native(exchange(other.m_native, invalid_native))
#if defined(AK_OS_WINDOWS)
        , m_io(exchange(other.m_io, IO::Synchronous))
#endif
    {
    }

    Handle& operator=(Handle&& other)
    {
        if (this != &other) {
            close();
            m_native = exchange(other.m_native, invalid_native);
#if defined(AK_OS_WINDOWS)
            m_io = exchange(other.m_io, IO::Synchronous);
#endif
        }
        return *this;
    }

    ~Handle() { close(); }

    bool is_valid() const { return m_native != invalid_native; }
    NativeType native() const { return m_native; }

#if defined(AK_OS_WINDOWS)
    IO io() const { return m_io; }
    bool is_overlapped() const { return m_io == IO::Overlapped; }
#else
    int fd() const { return m_native; }
#endif

    [[nodiscard]] NativeType release();
    ErrorOr<Handle> duplicate() const;
    void close();

private:
#if defined(AK_OS_WINDOWS)
    static constexpr NativeType invalid_native = nullptr;
#else
    static constexpr NativeType invalid_native = -1;
#endif

    NativeType m_native { invalid_native };
#if defined(AK_OS_WINDOWS)
    IO m_io { IO::Synchronous };
#endif
};

class CORE_API SocketHandle {
    AK_MAKE_NONCOPYABLE(SocketHandle);

public:
#if defined(AK_OS_WINDOWS)
    using NativeType = uintptr_t;
#else
    using NativeType = int;
#endif

    SocketHandle() = default;
    static SocketHandle adopt(NativeType);

    SocketHandle(SocketHandle&& other)
        : m_native(exchange(other.m_native, invalid_native))
    {
    }

    SocketHandle& operator=(SocketHandle&& other)
    {
        if (this != &other) {
            close();
            m_native = exchange(other.m_native, invalid_native);
        }
        return *this;
    }

    ~SocketHandle() { close(); }

    bool is_valid() const { return m_native != invalid_native; }
    NativeType native() const { return m_native; }

#if !defined(AK_OS_WINDOWS)
    int fd() const { return m_native; }
#endif

    [[nodiscard]] NativeType release();
    ErrorOr<SocketHandle> duplicate() const;
    void close();

private:
#if defined(AK_OS_WINDOWS)
    static constexpr NativeType invalid_native = ~static_cast<NativeType>(0);
#else
    static constexpr NativeType invalid_native = -1;
#endif

    NativeType m_native { invalid_native };
};

}
