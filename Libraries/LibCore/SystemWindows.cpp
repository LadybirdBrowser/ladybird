/*
 * Copyright (c) 2021-2022, Andreas Kling <kling@serenityos.org>
 * Copyright (c) 2021-2022, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2021-2022, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2022, Matthias Zimmerman <matthias291999@gmail.com>
 * Copyright (c) 2023, Cameron Youell <cameronyouell@gmail.com>
 * Copyright (c) 2024-2025, stasoid <stasoid@yahoo.com>
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Checked.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <LibCore/MappedFile.h>
#include <LibCore/Process.h>
#include <LibCore/SocketAddress.h>
#include <LibCore/System.h>
#include <direct.h>

#include <AK/Windows.h>
#include <sddl.h>
#include <ws2tcpip.h>

namespace Core::System {

int windows_socketpair(SOCKET socks[2], int make_overlapped);

ErrorOr<void> set_socket_blocking(SocketHandle::NativeType socket, bool enabled)
{
    u_long value = enabled ? 0 : 1;
    if (::ioctlsocket(socket, FIONBIO, &value) == SOCKET_ERROR)
        return Error::from_windows_error();
    return {};
}

ErrorOr<ByteString> getcwd()
{
    auto* cwd = _getcwd(nullptr, 0);
    if (!cwd)
        return Error::from_syscall("getcwd"sv, errno);

    ByteString string_cwd(cwd);
    free(cwd);
    return string_cwd;
}

ErrorOr<void> chdir(StringView path)
{
    ByteString path_string = path;
    if (::_chdir(path_string.characters()) < 0)
        return Error::from_syscall("chdir"sv, errno);
    return {};
}

ErrorOr<void*> reserve_address_space(size_t size, [[maybe_unused]] MemoryTag tag)
{
    void* ptr = VirtualAlloc(nullptr, size, MEM_RESERVE, PAGE_NOACCESS);
    if (!ptr)
        return Error::from_windows_error();
    return ptr;
}

ErrorOr<void*> allocate_anonymous_memory(size_t size, [[maybe_unused]] MemoryTag tag)
{
    void* ptr = VirtualAlloc(nullptr, size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    if (!ptr)
        return Error::from_windows_error();
    return ptr;
}

ErrorOr<void> commit_memory(void* address, size_t size, [[maybe_unused]] MemoryTag tag)
{
    if (!VirtualAlloc(address, size, MEM_COMMIT, PAGE_READWRITE))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> protect_memory_readonly(void* address, size_t size)
{
    if (size == 0)
        return {};
    DWORD previous_protection;
    if (!VirtualProtect(address, size, PAGE_READONLY, &previous_protection))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> decommit_memory(void* address, size_t size, [[maybe_unused]] MemoryTag tag)
{
    if (size == 0)
        return {};
    if (!VirtualFree(address, size, MEM_DECOMMIT))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> release_address_space(void* address, size_t size)
{
    // VirtualFree with MEM_RELEASE requires size == 0 and frees the entire reservation.
    (void)size;
    if (!VirtualFree(address, 0, MEM_RELEASE))
        return Error::from_windows_error();
    return {};
}

int getpid()
{
    return GetCurrentProcessId();
}

ErrorOr<int> dup(int handle)
{
    if (handle < 0) {
        return Error::from_windows_error(ERROR_INVALID_HANDLE);
    }
    // NB: Winsock has a call of its own for copying a socket, which opens the process that the copy is for by its ID.
    //     A process in a sandbox may be kept from opening anything that way, itself included. A socket is a handle like
    //     any other, though, and Winsock takes up a handle to a socket that it has not seen before the first time it is
    //     used, as it does for the sockets that a process inherits or is handed.
    HANDLE new_handle = 0;
    if (!DuplicateHandle(GetCurrentProcess(), to_handle(handle), GetCurrentProcess(), &new_handle, 0, FALSE, DUPLICATE_SAME_ACCESS))
        return Error::from_windows_error();
    return to_fd(new_handle);
}

ErrorOr<void> bind(SocketHandle::NativeType sockfd, struct sockaddr const* name, socklen_t name_size)
{
    if (::bind(sockfd, name, name_size) == SOCKET_ERROR)
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> listen(SocketHandle::NativeType sockfd, int backlog)
{
    if (::listen(sockfd, backlog) == SOCKET_ERROR)
        return Error::from_windows_error();
    return {};
}

ErrorOr<SocketHandle> accept(SocketHandle::NativeType sockfd, struct sockaddr* addr, socklen_t* addr_size)
{
    auto socket = ::accept(sockfd, addr, addr_size);
    if (socket == INVALID_SOCKET)
        return Error::from_windows_error();
    return SocketHandle::adopt(socket);
}

ErrorOr<void> connect(SocketHandle::NativeType sockfd, struct sockaddr const* address, socklen_t address_length)
{
    if (::connect(sockfd, address, address_length) == SOCKET_ERROR)
        return Error::from_windows_error();
    return {};
}

ErrorOr<size_t> send(SocketHandle::NativeType sockfd, ReadonlyBytes data, int flags)
{
    auto sent = ::send(sockfd, reinterpret_cast<char const*>(data.data()), static_cast<int>(data.size()), flags);

    if (sent == SOCKET_ERROR) {
        auto error = WSAGetLastError();

        return error == WSAEWOULDBLOCK
            ? Error::from_errno(EWOULDBLOCK)
            : Error::from_windows_error(error);
    }

    return sent;
}

ErrorOr<size_t> sendto(SocketHandle::NativeType sockfd, ReadonlyBytes data, int flags, struct sockaddr const* destination, socklen_t destination_length)
{
    auto sent = ::sendto(sockfd, reinterpret_cast<char const*>(data.data()), static_cast<int>(data.size()), flags, destination, destination_length);
    if (sent == SOCKET_ERROR)
        return Error::from_windows_error();
    return sent;
}

ErrorOr<size_t> recv(SocketHandle::NativeType sockfd, Bytes buffer, int flags)
{
    auto received = ::recv(sockfd, reinterpret_cast<char*>(buffer.data()), static_cast<int>(buffer.size()), flags);

    if (received == SOCKET_ERROR) {
        auto error = WSAGetLastError();

        return error == WSAEWOULDBLOCK
            ? Error::from_errno(EWOULDBLOCK)
            : Error::from_windows_error(error);
    }

    return received;
}

ErrorOr<size_t> recvfrom(SocketHandle::NativeType sockfd, Bytes buffer, int flags, struct sockaddr* address, socklen_t* address_length)
{
    auto received = ::recvfrom(sockfd, reinterpret_cast<char*>(buffer.data()), static_cast<int>(buffer.size()), flags, address, address_length);
    if (received == SOCKET_ERROR)
        return Error::from_windows_error();
    return received;
}

ErrorOr<void> getsockname(SocketHandle::NativeType sockfd, struct sockaddr* name, socklen_t* name_size)
{
    if (::getsockname(sockfd, name, name_size) == SOCKET_ERROR)
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> setsockopt(SocketHandle::NativeType sockfd, int level, int option, void const* value, socklen_t value_size)
{
    if (::setsockopt(sockfd, level, option, static_cast<char const*>(value), value_size) == SOCKET_ERROR)
        return Error::from_windows_error();
    return {};
}

ErrorOr<Array<SocketHandle, 2>> socketpair(int domain, int type, int protocol)
{
    if (domain != AF_LOCAL || type != SOCK_STREAM || protocol != 0)
        return Error::from_string_literal("Unsupported argument value");

    SOCKET socks[2] = {};
    if (windows_socketpair(socks, true))
        return Error::from_windows_error();

    return Array<SocketHandle, 2> { SocketHandle::adopt(socks[0]), SocketHandle::adopt(socks[1]) };
}

// A security descriptor that admits only the user this process runs as, where the default would let every user on
// the machine open what it protects for reading.
class CurrentUserOnlySecurityAttributes {
    AK_MAKE_NONCOPYABLE(CurrentUserOnlySecurityAttributes);
    AK_MAKE_NONMOVABLE(CurrentUserOnlySecurityAttributes);

public:
    AK_ALLOC_WITH_KMALLOC;

    static ErrorOr<NonnullOwnPtr<CurrentUserOnlySecurityAttributes>> create()
    {
        HANDLE token = nullptr;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token))
            return Error::from_windows_error();
        ScopeGuard close_token = [&] { CloseHandle(token); };

        DWORD size = 0;
        GetTokenInformation(token, TokenUser, nullptr, 0, &size);
        auto user_buffer = TRY(ByteBuffer::create_zeroed(size));
        if (!GetTokenInformation(token, TokenUser, user_buffer.data(), size, &size))
            return Error::from_windows_error();

        LPSTR user_sid = nullptr;
        if (!ConvertSidToStringSidA(reinterpret_cast<TOKEN_USER*>(user_buffer.data())->User.Sid, &user_sid))
            return Error::from_windows_error();
        ScopeGuard free_sid = [&] { LocalFree(user_sid); };

        auto descriptor_string = ByteString::formatted("D:P(A;;GA;;;{})", user_sid);
        PSECURITY_DESCRIPTOR descriptor = nullptr;
        if (!ConvertStringSecurityDescriptorToSecurityDescriptorA(descriptor_string.characters(), SDDL_REVISION_1, &descriptor, nullptr))
            return Error::from_windows_error();
        return adopt_own(*new CurrentUserOnlySecurityAttributes(descriptor));
    }

    ~CurrentUserOnlySecurityAttributes()
    {
        LocalFree(m_attributes.lpSecurityDescriptor);
    }

    SECURITY_ATTRIBUTES* attributes() { return &m_attributes; }

private:
    explicit CurrentUserOnlySecurityAttributes(PSECURITY_DESCRIPTOR descriptor)
    {
        m_attributes.nLength = sizeof(m_attributes);
        m_attributes.lpSecurityDescriptor = descriptor;
        m_attributes.bInheritHandle = FALSE;
    }

    SECURITY_ATTRIBUTES m_attributes {};
};

static ErrorOr<void> wait_for_pipe_client(HANDLE server)
{
    OVERLAPPED overlapped {};
    overlapped.hEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!overlapped.hEvent)
        return Error::from_windows_error();
    ScopeGuard close_event = [&] { CloseHandle(overlapped.hEvent); };

    if (ConnectNamedPipe(server, &overlapped))
        return {};
    auto error = GetLastError();
    if (error == ERROR_PIPE_CONNECTED)
        return {};
    if (error != ERROR_IO_PENDING)
        return Error::from_windows_error(error);
    DWORD ignored = 0;
    if (!GetOverlappedResult(server, &overlapped, &ignored, TRUE))
        return Error::from_windows_error();
    return {};
}

// Two ends of one connection, as socketpair() gives on other systems. A named pipe, rather than a loopback socket,
// keeps what one end wrote readable after that end has closed, however the other end behaves meanwhile. Both ends
// are overlapped, so that a Notifier can watch them, and neither is inherited by a spawned process unless asked to.
ErrorOr<Array<Handle, 2>> duplex_pipe()
{
    auto security_attributes = TRY(CurrentUserOnlySecurityAttributes::create());
    auto name = ByteString::formatted("\\\\.\\pipe\\ladybird-{}-{:016x}", GetCurrentProcessId(), get_random<u64>());

    constexpr DWORD buffer_size = 1 * MiB;
    HANDLE server = CreateNamedPipeA(name.characters(), PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, buffer_size, buffer_size, 0, security_attributes->attributes());
    if (server == INVALID_HANDLE_VALUE)
        return Error::from_windows_error();
    ArmedScopeGuard close_server = [&] { CloseHandle(server); };

    HANDLE client = CreateFileA(name.characters(), GENERIC_READ | GENERIC_WRITE, 0, security_attributes->attributes(), OPEN_EXISTING, FILE_FLAG_OVERLAPPED, nullptr);
    if (client == INVALID_HANDLE_VALUE)
        return Error::from_windows_error();
    ArmedScopeGuard close_client = [&] { CloseHandle(client); };

    TRY(wait_for_pipe_client(server));

    // The name was ours alone to know, but a stranger that raced us to it must not get a channel for it.
    DWORD client_process_id = 0;
    if (!GetNamedPipeClientProcessId(server, &client_process_id))
        return Error::from_windows_error();
    if (client_process_id != GetCurrentProcessId())
        return Error::from_string_literal("Another process connected to our pipe");

    close_server.disarm();
    close_client.disarm();
    return Array<Handle, 2> { Handle::adopt(server, Handle::IO::Overlapped), Handle::adopt(client, Handle::IO::Overlapped) };
}

extern "C" NTSTATUS NTAPI NtCreateNamedPipeFile(PHANDLE, ULONG, POBJECT_ATTRIBUTES, PIO_STATUS_BLOCK, ULONG, ULONG, ULONG, ULONG, ULONG, ULONG, ULONG, ULONG, ULONG, PLARGE_INTEGER);

#ifndef FILE_PIPE_BYTE_STREAM_TYPE
#    define FILE_PIPE_BYTE_STREAM_TYPE 0x00000000
#endif
#ifndef FILE_PIPE_BYTE_STREAM_MODE
#    define FILE_PIPE_BYTE_STREAM_MODE 0x00000000
#endif
#ifndef FILE_PIPE_QUEUE_OPERATION
#    define FILE_PIPE_QUEUE_OPERATION 0x00000000
#endif

static ErrorOr<HANDLE> named_pipe_root()
{
    struct Root {
        HANDLE handle { nullptr };
        NTSTATUS status { STATUS_SUCCESS };
    };
    static Root const s_root = [] {
        static constexpr wchar_t root_name[] = L"\\Device\\NamedPipe\\";
        UNICODE_STRING name {
            .Length = sizeof(root_name) - sizeof(wchar_t),
            .MaximumLength = sizeof(root_name),
            .Buffer = const_cast<PWSTR>(root_name),
        };
        OBJECT_ATTRIBUTES attributes {};
        InitializeObjectAttributes(&attributes, &name, OBJ_CASE_INSENSITIVE, nullptr, nullptr);
        IO_STATUS_BLOCK io_status {};
        Root root;
        root.status = NtOpenFile(&root.handle, GENERIC_READ | SYNCHRONIZE, &attributes, &io_status, FILE_SHARE_READ | FILE_SHARE_WRITE, 0);
        return root;
    }();
    if (!NT_SUCCESS(s_root.status))
        return Error::from_windows_error(RtlNtStatusToDosError(s_root.status));
    return s_root.handle;
}

ErrorOr<Array<Handle, 2>> unnamed_pipe(PipeDirection direction, size_t buffer_size)
{
    auto* root = TRY(named_pipe_root());
    auto quota = static_cast<ULONG>(min(buffer_size, static_cast<size_t>(NumericLimits<ULONG>::max())));
    bool is_duplex = direction == PipeDirection::Duplex;

    UNICODE_STRING no_name {};
    OBJECT_ATTRIBUTES attributes {};
    InitializeObjectAttributes(&attributes, &no_name, OBJ_CASE_INSENSITIVE, root, nullptr);
    IO_STATUS_BLOCK io_status {};
    LARGE_INTEGER default_timeout { .QuadPart = -120 * 10'000'000LL };

    HANDLE server = nullptr;
    ULONG server_access = is_duplex ? GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE : GENERIC_WRITE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    ULONG server_share = is_duplex ? FILE_SHARE_READ | FILE_SHARE_WRITE : FILE_SHARE_READ;
    auto status = NtCreateNamedPipeFile(&server, server_access, &attributes, &io_status, server_share, FILE_CREATE, 0, FILE_PIPE_BYTE_STREAM_TYPE, FILE_PIPE_BYTE_STREAM_MODE, FILE_PIPE_QUEUE_OPERATION, 1, is_duplex ? quota : 0, quota, &default_timeout);
    if (!NT_SUCCESS(status))
        return Error::from_windows_error(RtlNtStatusToDosError(status));
    auto server_end = Handle::adopt(server, Handle::IO::Overlapped);

    InitializeObjectAttributes(&attributes, &no_name, OBJ_CASE_INSENSITIVE, server, nullptr);
    HANDLE client = nullptr;
    ULONG client_access = is_duplex ? GENERIC_READ | GENERIC_WRITE | SYNCHRONIZE : GENERIC_READ | FILE_WRITE_ATTRIBUTES | SYNCHRONIZE;
    status = NtOpenFile(&client, client_access, &attributes, &io_status, FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_NON_DIRECTORY_FILE);
    if (!NT_SUCCESS(status))
        return Error::from_windows_error(RtlNtStatusToDosError(status));

    return Array<Handle, 2> { Handle::adopt(client, Handle::IO::Overlapped), move(server_end) };
}

ErrorOr<void> sleep_ms(u32 milliseconds)
{
    Sleep(milliseconds);
    return {};
}

unsigned hardware_concurrency()
{
    SYSTEM_INFO si = {};
    GetSystemInfo(&si);
    // number of logical processors in the current group (max 64)
    return si.dwNumberOfProcessors;
}

u64 physical_memory_bytes()
{
    MEMORYSTATUSEX ms = {};
    ms.dwLength = sizeof ms;
    GlobalMemoryStatusEx(&ms);
    return ms.ullTotalPhys;
}

ErrorOr<ByteString> current_executable_path()
{
    return TRY(Process::get_name()).to_byte_string();
}

ErrorOr<void> set_close_on_exec(int handle, bool enabled)
{
    if (!SetHandleInformation(to_handle(handle), HANDLE_FLAG_INHERIT, enabled ? 0 : HANDLE_FLAG_INHERIT))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> set_close_on_exec(Handle const& handle, bool enabled)
{
    if (!SetHandleInformation(handle.native(), HANDLE_FLAG_INHERIT, enabled ? 0 : HANDLE_FLAG_INHERIT))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> set_close_on_exec(SocketHandle const& socket, bool enabled)
{
    if (!SetHandleInformation(reinterpret_cast<HANDLE>(socket.native()), HANDLE_FLAG_INHERIT, enabled ? 0 : HANDLE_FLAG_INHERIT))
        return Error::from_windows_error();
    return {};
}

ErrorOr<Array<Handle, 2>> pipe2(int flags, PipeReadEnd read_end)
{
    SECURITY_ATTRIBUTES sa = {};
    sa.nLength = sizeof(sa);
    sa.bInheritHandle = (flags & O_CLOEXEC) ? FALSE : TRUE;

    // Only a named pipe can have an overlapped end, which a Notifier needs to watch it. The name is unpredictable, and
    // the pipe has a single instance, so no other process can take either end of it.
    auto name = ByteString::formatted("\\\\.\\pipe\\ladybird-{}-{:016x}", GetCurrentProcessId(), get_random<u64>());

    DWORD read_end_flags = PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE;
    if (read_end == PipeReadEnd::ReadInternally)
        read_end_flags |= FILE_FLAG_OVERLAPPED;
    constexpr DWORD buffer_size = 64 * KiB;
    HANDLE read_handle = CreateNamedPipeA(name.characters(), read_end_flags, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS, 1, 0, buffer_size, 0, &sa);
    if (read_handle == INVALID_HANDLE_VALUE)
        return Error::from_windows_error();

    HANDLE write_handle = CreateFileA(name.characters(), GENERIC_WRITE, 0, &sa, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (write_handle == INVALID_HANDLE_VALUE) {
        auto error = GetLastError();
        CloseHandle(read_handle);
        return Error::from_windows_error(error);
    }

    auto read_end_io = read_end == PipeReadEnd::ReadInternally ? Handle::IO::Overlapped : Handle::IO::Synchronous;
    return Array<Handle, 2> { Handle::adopt(read_handle, read_end_io), Handle::adopt(write_handle) };
}

ErrorOr<Handle> open_socket_poller()
{
    // Any name under \Device\Afd opens a handle that polls can be issued through.
    static constexpr wchar_t device_name[] = L"\\Device\\Afd\\Ladybird";
    UNICODE_STRING name {
        .Length = sizeof(device_name) - sizeof(wchar_t),
        .MaximumLength = sizeof(device_name),
        .Buffer = const_cast<PWSTR>(device_name),
    };
    OBJECT_ATTRIBUTES attributes {};
    attributes.Length = sizeof(attributes);
    attributes.ObjectName = &name;
    IO_STATUS_BLOCK io_status {};
    HANDLE poller = nullptr;
    NTSTATUS status = g_system.NtCreateFile(&poller, SYNCHRONIZE, &attributes, &io_status, NULL, 0, FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_OPEN, 0, NULL, 0);
    if (!NT_SUCCESS(status))
        return Error::from_windows_error(RtlNtStatusToDosError(status));
    return Handle::adopt(poller, Handle::IO::Overlapped);
}

ErrorOr<bool> isatty(int handle)
{
    // GetFileType() cannot answer this: it reports FILE_TYPE_CHAR for every character device, including NUL.
    // Only real consoles have a console mode.
    DWORD mode = 0;
    return GetConsoleMode(to_handle(handle), &mode) != 0;
}

ErrorOr<TerminalSize> terminal_size(int fd)
{
    CONSOLE_SCREEN_BUFFER_INFO info {};
    if (!GetConsoleScreenBufferInfo(to_handle(fd), &info))
        return Error::from_windows_error();
    return TerminalSize {
        static_cast<size_t>(info.srWindow.Right - info.srWindow.Left + 1),
        static_cast<size_t>(info.srWindow.Bottom - info.srWindow.Top + 1),
    };
}

ErrorOr<void> enable_ansi_escape_sequence_processing(int fd)
{
    DWORD mode = 0;
    if (!GetConsoleMode(to_handle(fd), &mode))
        return Error::from_windows_error();
    if (!SetConsoleMode(to_handle(fd), mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING))
        return Error::from_windows_error();
    return {};
}

ErrorOr<SocketHandle> socket(int domain, int type, int protocol)
{
    auto socket = ::socket(domain, type, protocol);
    if (socket == INVALID_SOCKET)
        return Error::from_windows_error();
    return SocketHandle::adopt(socket);
}

ErrorOr<AddressInfoVector> getaddrinfo(char const* nodename, char const* servname, struct addrinfo const& hints)
{
    struct addrinfo* results = nullptr;

    int rc = ::getaddrinfo(nodename, servname, &hints, &results);
    if (rc != 0)
        return Error::from_windows_error(rc);

    Vector<struct addrinfo> addresses;

    for (auto* result = results; result != nullptr; result = result->ai_next)
        TRY(addresses.try_append(*result));

    return AddressInfoVector { move(addresses), results };
}

ErrorOr<size_t> transfer_file_through_socket(int source_fd, SocketHandle::NativeType target_socket, size_t source_offset, size_t source_length)
{
    // FIXME: We could use TransmitFile (https://learn.microsoft.com/en-us/windows/win32/api/mswsock/nf-mswsock-transmitfile)
    //        here. But in order to transmit a subset of the file, we have to use overlapped IO.

    if (!AK::is_within_range<off_t>(source_offset))
        return Error::from_errno(EOVERFLOW);

    auto mapped_file = TRY(MappedFile::map_from_fd_range_and_close(TRY(dup(source_fd)), {}, static_cast<off_t>(source_offset), source_length));
    return send(target_socket, mapped_file->bytes(), 0);
}

}
