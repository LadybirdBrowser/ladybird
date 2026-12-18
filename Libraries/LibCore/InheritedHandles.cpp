/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/CharacterTypes.h>
#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <AK/StringBuilder.h>
#include <LibCore/Environment.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/System.h>

namespace Core {

enum class InheritedHandleKind : u8 {
    Handle,
#if defined(AK_OS_WINDOWS)
    OverlappedHandle,
#endif
    Socket,
};

struct InheritedHandleEntry {
    InheritedHandleKind kind;
    u64 value;
};

static StringView name_of_kind(InheritedHandleKind kind)
{
    switch (kind) {
    case InheritedHandleKind::Handle:
        return "handle"sv;
#if defined(AK_OS_WINDOWS)
    case InheritedHandleKind::OverlappedHandle:
        return "overlapped"sv;
#endif
    case InheritedHandleKind::Socket:
        return "socket"sv;
    }
    VERIFY_NOT_REACHED();
}

static Optional<InheritedHandleKind> kind_from_name(StringView name)
{
    if (name == "handle"sv)
        return InheritedHandleKind::Handle;
#if defined(AK_OS_WINDOWS)
    if (name == "overlapped"sv)
        return InheritedHandleKind::OverlappedHandle;
#endif
    if (name == "socket"sv)
        return InheritedHandleKind::Socket;
    return {};
}

static bool is_valid_name(StringView name)
{
    if (name.is_empty())
        return false;
    for (auto character : name) {
        if (!is_ascii_alphanumeric(character) && character != '-' && character != '_')
            return false;
    }
    return true;
}

static InheritedHandleEntry entry_for(InheritedHandle const& inherited_handle)
{
    return inherited_handle.handle().visit(
        [](NonnullRawPtr<Handle const> handle) {
#if defined(AK_OS_WINDOWS)
            auto kind = handle->is_overlapped() ? InheritedHandleKind::OverlappedHandle : InheritedHandleKind::Handle;
            return InheritedHandleEntry { kind, static_cast<u64>(reinterpret_cast<uintptr_t>(handle->native())) };
#else
            return InheritedHandleEntry { InheritedHandleKind::Handle, static_cast<u64>(handle->native()) };
#endif
        },
        [](NonnullRawPtr<SocketHandle const> socket) {
            return InheritedHandleEntry { InheritedHandleKind::Socket, static_cast<u64>(socket->native()) };
        });
}

ErrorOr<ByteString> inherited_handles_environment_entry(ReadonlySpan<InheritedHandle> inherited_handles)
{
    StringBuilder builder;
    builder.append(inherited_handles_environment_variable);
    builder.append('=');
    for (size_t index = 0; index < inherited_handles.size(); ++index) {
        auto name = inherited_handles[index].name();
        if (!is_valid_name(name))
            return Error::from_string_literal("A handle for a child process has a name that is not made of letters, digits, '-' and '_'");
        for (size_t earlier_index = 0; earlier_index < index; ++earlier_index) {
            if (inherited_handles[earlier_index].name() == name)
                return Error::from_string_literal("Two handles for a child process have the same name");
        }

        auto entry = entry_for(inherited_handles[index]);
        if (index > 0)
            builder.append(';');
        builder.appendff("{}:{}:{}", name, name_of_kind(entry.kind), entry.value);
    }
    return builder.to_byte_string();
}

bool is_inherited_handles_environment_entry(StringView entry)
{
    auto separator = entry.find('=');
    if (!separator.has_value())
        return false;
    auto name = entry.substring_view(0, *separator);
#if defined(AK_OS_WINDOWS)
    return name.equals_ignoring_ascii_case(inherited_handles_environment_variable);
#else
    return name == inherited_handles_environment_variable;
#endif
}

static HashMap<ByteString, InheritedHandleEntry>& inherited_handle_table()
{
    static NeverDestroyed<HashMap<ByteString, InheritedHandleEntry>> s_table;
    return *s_table;
}

static ErrorOr<void> read_inherited_handles_from_environment()
{
    auto table_in_environment = Environment::get(inherited_handles_environment_variable);
    if (!table_in_environment.has_value())
        return {};
    auto table = table_in_environment->to_byte_string();
    TRY(Environment::unset(inherited_handles_environment_variable));

    for (auto entry : table.split_view(';')) {
        auto fields = entry.split_view(':', SplitBehavior::KeepEmpty);
        if (fields.size() != 3)
            return Error::from_string_literal("The table of inherited handles is malformed");
        auto kind = kind_from_name(fields[1]);
        auto value = fields[2].to_number<u64>();
        if (!is_valid_name(fields[0]) || !kind.has_value() || !value.has_value())
            return Error::from_string_literal("The table of inherited handles is malformed");
        inherited_handle_table().set(fields[0].to_byte_string(), { *kind, *value });
    }
    return {};
}

enum class WantedKind : u8 {
    Handle,
    Socket,
};

static ErrorOr<InheritedHandleEntry> take_entry(StringView name, WantedKind wanted_kind)
{
    TRY(read_inherited_handles_from_environment());
    ByteString key { name };
    auto entry = inherited_handle_table().get(key);
    if (!entry.has_value())
        return Error::from_string_literal("No handle was inherited under that name");
    auto is_socket = entry->kind == InheritedHandleKind::Socket;
    if (is_socket != (wanted_kind == WantedKind::Socket))
        return Error::from_string_literal("The handle inherited under that name is of another kind");
    InheritedHandleEntry taken_entry = *entry;
    inherited_handle_table().remove(key);
    return taken_entry;
}

ErrorOr<Handle> take_inherited_handle(StringView name)
{
    auto entry = TRY(take_entry(name, WantedKind::Handle));
#if defined(AK_OS_WINDOWS)
    auto io = entry.kind == InheritedHandleKind::OverlappedHandle ? Handle::IO::Overlapped : Handle::IO::Synchronous;
    return Handle::adopt(reinterpret_cast<void*>(static_cast<uintptr_t>(entry.value)), io);
#else
    auto handle = Handle::adopt(static_cast<int>(entry.value));
    TRY(System::set_close_on_exec(handle, true));
    return handle;
#endif
}

ErrorOr<SocketHandle> take_inherited_socket(StringView name)
{
    auto entry = TRY(take_entry(name, WantedKind::Socket));
#if defined(AK_OS_WINDOWS)
    return SocketHandle::adopt(static_cast<SocketHandle::NativeType>(entry.value));
#else
    auto socket = SocketHandle::adopt(static_cast<int>(entry.value));
    if (!System::is_socket(socket.fd()))
        return Error::from_string_literal("The handle inherited as a socket is not a socket");
    TRY(System::set_close_on_exec(socket, true));
    return socket;
#endif
}

#if !defined(AK_OS_WINDOWS)
void add_inherited_handle(StringView name, Handle handle)
{
    VERIFY(is_valid_name(name));
    VERIFY(!inherited_handle_table().contains(name));
    inherited_handle_table().set(ByteString { name }, { InheritedHandleKind::Handle, static_cast<u64>(handle.release()) });
}

void add_inherited_socket(StringView name, SocketHandle socket)
{
    VERIFY(is_valid_name(name));
    VERIFY(!inherited_handle_table().contains(name));
    inherited_handle_table().set(ByteString { name }, { InheritedHandleKind::Socket, static_cast<u64>(socket.release()) });
}
#endif

}
