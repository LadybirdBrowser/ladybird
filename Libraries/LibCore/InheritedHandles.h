/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/NonnullRawPtr.h>
#include <AK/Span.h>
#include <AK/StringView.h>
#include <AK/Variant.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>

namespace Core {

class InheritedHandle {
public:
    InheritedHandle(StringView name, Handle const& handle)
        : m_name(name)
        , m_handle(handle)
    {
    }

    InheritedHandle(StringView name, SocketHandle const& socket)
        : m_name(name)
        , m_handle(socket)
    {
    }

    InheritedHandle(StringView, Handle&&) = delete;
    InheritedHandle(StringView, SocketHandle&&) = delete;

    StringView name() const { return m_name; }
    Variant<NonnullRawPtr<Handle const>, NonnullRawPtr<SocketHandle const>> const& handle() const { return m_handle; }

private:
    StringView m_name;
    Variant<NonnullRawPtr<Handle const>, NonnullRawPtr<SocketHandle const>> m_handle;
};

constexpr StringView inherited_handles_environment_variable = "INHERITED_HANDLES"sv;

CORE_API ErrorOr<ByteString> inherited_handles_environment_entry(ReadonlySpan<InheritedHandle>);
CORE_API bool is_inherited_handles_environment_entry(StringView);

CORE_API ErrorOr<Handle> take_inherited_handle(StringView name);
CORE_API ErrorOr<SocketHandle> take_inherited_socket(StringView name);

#if !defined(AK_OS_WINDOWS)
// Gives this process a handle under a name, as the process that started it would have. A process that is made as a copy
// of another gets its handles this way, because it has the environment of the other.
CORE_API void add_inherited_handle(StringView name, Handle);
CORE_API void add_inherited_socket(StringView name, SocketHandle);
#endif

}
