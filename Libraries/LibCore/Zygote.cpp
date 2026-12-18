/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Format.h>
#include <AK/Random.h>
#include <AK/kmalloc.h>
#include <LibCore/EventLoopImplementationUnix.h>
#include <LibCore/InheritedHandles.h>
#include <LibCore/System.h>
#include <LibCore/Zygote.h>

#include <dirent.h>
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

namespace Core {

static constexpr auto zygote_socket_name = "zygote"sv;
static constexpr size_t max_descriptors = 16;
static constexpr size_t max_request_size = 1 * KiB;

// A request is one packet: this header, and then for each handle whether it is a socket, as one byte, and its name with
// a NUL after it. The descriptors come with the packet: the standard output and the standard error if the process gets
// ones of its own, and then the handles in the order of their names.
struct RequestHeader {
    enum Flags : u8 {
        DieWithParent = 1 << 0,
        NewProcessGroup = 1 << 1,
        HasStandardOutput = 1 << 2,
        HasStandardError = 1 << 3,
    };
    u8 flags { 0 };
    u8 handle_count { 0 };
};

// The answer is the process ID of the new process, or an errno code as a negative number.
using Reply = i32;

// The file that the options start a process from, if they give it as a descriptor.
// NB: Not the number of the descriptor, which another file can have later.
static Optional<Zygote::ExecutableFile> executable_file_of(ProcessSpawnOptions const& options)
{
    if (!options.executable_fd.has_value())
        return {};
    struct stat status {};
    if (fstat(*options.executable_fd, &status) < 0)
        return Zygote::ExecutableFile {};
    return Zygote::ExecutableFile { .device = static_cast<u64>(status.st_dev), .inode = static_cast<u64>(status.st_ino), .is_known = true };
}

ErrorOr<NonnullOwnPtr<Zygote>> Zygote::start(ProcessSpawnOptions const& options)
{
    VERIFY(!options.search_for_executable_in_path);
    VERIFY(options.file_actions.is_empty());
    VERIFY(!options.sandbox);
    VERIFY(options.standard_input.kind() != StandardStream::Kind::Handle);

    // NB: A process that the zygote makes has to become a child of this process when the one that forked it exits, so
    //     that this process gets to know how the new process ended.
    if (prctl(PR_SET_CHILD_SUBREAPER, 1) < 0)
        return Error::from_syscall("prctl(PR_SET_CHILD_SUBREAPER)"sv, errno);

    auto sockets = TRY(System::socketpair(AF_LOCAL, SOCK_SEQPACKET | SOCK_CLOEXEC, 0));

    Vector<ByteString> arguments { options.arguments };
    auto zygote_options = options;
    zygote_options.arguments = arguments;
    zygote_options.standard_output = StandardStream::inherited();
    zygote_options.standard_error = StandardStream::inherited();
    zygote_options.inherited_handles.clear();
    zygote_options.inherited_handles.append({ zygote_socket_name, sockets[1] });

    // NB: The zygote exits when its socket closes, so there is no need to hold on to the process.
    (void)TRY(Process::spawn(zygote_options));

    return adopt_own(*new Zygote(move(sockets[0]), options.executable, executable_file_of(options), move(arguments), options.environment, options.standard_input.kind()));
}

Zygote::Zygote(SocketHandle socket, ByteString executable, Optional<ExecutableFile> executable_file, Vector<ByteString> arguments, Optional<Vector<ByteString>> environment, StandardStream::Kind standard_input)
    : m_socket(move(socket))
    , m_executable(move(executable))
    , m_executable_file(executable_file)
    , m_arguments(move(arguments))
    , m_environment(move(environment))
    , m_standard_input(standard_input)
{
}

Zygote::~Zygote() = default;

bool Zygote::makes_the_process_of(ProcessSpawnOptions const& options) const
{
    return !options.search_for_executable_in_path
        && options.file_actions.is_empty()
        && !options.sandbox
        && options.standard_input.kind() == m_standard_input
        && options.standard_output.kind() != StandardStream::Kind::NullDevice
        && options.standard_error.kind() != StandardStream::Kind::NullDevice
        && options.inherited_handles.size() + 2 <= max_descriptors
        && options.executable == m_executable
        && executable_file_of(options) == m_executable_file
        && options.arguments == m_arguments.span()
        && options.environment == m_environment
        // NB: The names are those that a spawn would refuse, which then reports them.
        && !inherited_handles_environment_entry(options.inherited_handles).is_error();
}

ErrorOr<Process> Zygote::fork_process(ProcessSpawnOptions const& options)
{
    VERIFY(makes_the_process_of(options));

    RequestHeader header;
    Vector<int, max_descriptors> descriptors;
    if (options.die_with_parent)
        header.flags |= RequestHeader::DieWithParent;
    if (options.new_process_group)
        header.flags |= RequestHeader::NewProcessGroup;
    if (options.standard_output.kind() == StandardStream::Kind::Handle) {
        header.flags |= RequestHeader::HasStandardOutput;
        descriptors.unchecked_append(options.standard_output.given_handle().fd());
    }
    if (options.standard_error.kind() == StandardStream::Kind::Handle) {
        header.flags |= RequestHeader::HasStandardError;
        descriptors.unchecked_append(options.standard_error.given_handle().fd());
    }
    header.handle_count = options.inherited_handles.size();

    ByteBuffer request;
    request.append({ &header, sizeof(header) });
    for (auto const& inherited_handle : options.inherited_handles) {
        inherited_handle.handle().visit(
            [&](NonnullRawPtr<Handle const> handle) {
                request.append(0);
                descriptors.unchecked_append(handle->fd());
            },
            [&](NonnullRawPtr<SocketHandle const> socket) {
                request.append(1);
                descriptors.unchecked_append(socket->fd());
            });
        request.append(inherited_handle.name().bytes());
        request.append('\0');
    }
    if (request.size() > max_request_size)
        return Error::from_string_literal("The names of the handles of a forked process are too long");

    iovec iov { request.data(), request.size() };
    alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int) * max_descriptors)] {};
    msghdr message {};
    message.msg_iov = &iov;
    message.msg_iovlen = 1;
    if (!descriptors.is_empty()) {
        message.msg_control = control;
        message.msg_controllen = CMSG_SPACE(sizeof(int) * descriptors.size());
        auto* control_header = CMSG_FIRSTHDR(&message);
        control_header->cmsg_level = SOL_SOCKET;
        control_header->cmsg_type = SCM_RIGHTS;
        control_header->cmsg_len = CMSG_LEN(sizeof(int) * descriptors.size());
        memcpy(CMSG_DATA(control_header), descriptors.data(), sizeof(int) * descriptors.size());
    }
    TRY(System::sendmsg(m_socket.fd(), &message, MSG_NOSIGNAL));

    Reply reply = 0;
    // NB: A signal must not end the wait: the caller would start the process by itself, while the zygote makes it too.
    auto received = TEMP_FAILURE_RETRY(::recv(m_socket.fd(), &reply, sizeof(reply), 0));
    if (received < 0)
        return Error::from_syscall("recv"sv, errno);
    if (received != sizeof(reply))
        return Error::from_string_literal("The zygote is gone");
    if (reply < 0)
        return Error::from_errno(-reply);
    return Process { reply };
}

namespace {

struct ReceivedHandle {
    ByteString name;
    bool is_socket { false };
    int fd { -1 };
};

struct ReceivedRequest {
    u8 flags { 0 };
    int standard_output { -1 };
    int standard_error { -1 };
    Vector<ReceivedHandle> handles;
};

}

// NB: The request comes from the process that started this one, which is trusted, so a malformed one is a bug.
static ReceivedRequest parse_request(ReadonlyBytes bytes, msghdr& message)
{
    Vector<int, max_descriptors> descriptors;
    for (auto* control_header = CMSG_FIRSTHDR(&message); control_header; control_header = CMSG_NXTHDR(&message, control_header)) {
        if (control_header->cmsg_level != SOL_SOCKET || control_header->cmsg_type != SCM_RIGHTS)
            continue;
        auto count = (control_header->cmsg_len - CMSG_LEN(0)) / sizeof(int);
        descriptors.resize(count);
        memcpy(descriptors.data(), CMSG_DATA(control_header), sizeof(int) * count);
    }
    VERIFY(!(message.msg_flags & (MSG_TRUNC | MSG_CTRUNC)));
    // NB: A zygote that has a standard stream closed gets a descriptor there, which a redirection would then overwrite.
    for (auto& descriptor : descriptors) {
        if (descriptor > STDERR_FILENO)
            continue;
        auto moved = fcntl(descriptor, F_DUPFD_CLOEXEC, STDERR_FILENO + 1);
        VERIFY(moved >= 0);
        (void)::close(descriptor);
        descriptor = moved;
    }

    VERIFY(bytes.size() >= sizeof(RequestHeader));
    RequestHeader header;
    memcpy(&header, bytes.data(), sizeof(header));

    ReceivedRequest request;
    request.flags = header.flags;
    size_t next_descriptor = 0;
    auto take_descriptor = [&] {
        VERIFY(next_descriptor < descriptors.size());
        return descriptors[next_descriptor++];
    };
    if (header.flags & RequestHeader::HasStandardOutput)
        request.standard_output = take_descriptor();
    if (header.flags & RequestHeader::HasStandardError)
        request.standard_error = take_descriptor();

    size_t offset = sizeof(header);
    for (size_t i = 0; i < header.handle_count; ++i) {
        VERIFY(offset < bytes.size());
        auto is_socket = bytes[offset++] != 0;
        auto name = StringView { bytes.slice(offset) };
        auto name_length = name.find('\0').release_value();
        request.handles.append({ name.substring_view(0, name_length), is_socket, take_descriptor() });
        offset += name_length + 1;
    }
    VERIFY(next_descriptor == descriptors.size());
    return request;
}

static void close_descriptors(ReceivedRequest const& request)
{
    if (request.standard_output >= 0)
        (void)::close(request.standard_output);
    if (request.standard_error >= 0)
        (void)::close(request.standard_error);
    for (auto const& handle : request.handles)
        (void)::close(handle.fd);
}

static size_t thread_count()
{
    auto* directory = opendir("/proc/self/task");
    if (!directory)
        return 1;
    size_t count = 0;
    while (auto const* entry = readdir(directory)) {
        if (entry->d_name[0] != '.')
            ++count;
    }
    closedir(directory);
    return count;
}

// Runs in the new process, which still has what the zygote had open.
static void become_the_new_process(ReceivedRequest const& request, int may_start_fd, pid_t parent)
{
    // The zygote says so once the process that forked this one is gone, which is when the kernel has handed this one
    // over to its new parent, and once it has told the Browser of this one. A death signal that was asked for earlier
    // would be sent at the hand-over.
    // NB: A zygote that is gone says nothing. The Browser then knows of no new process, and starts one by itself with
    //     the same handles, so this one must not go on.
    char byte = 0;
    if (TEMP_FAILURE_RETRY(::read(may_start_fd, &byte, 1)) != 1)
        _exit(127);
    (void)::close(may_start_fd);

    if (request.flags & RequestHeader::DieWithParent)
        VERIFY(prctl(PR_SET_PDEATHSIG, SIGKILL) == 0);
    // NB: The parent may be gone already, and then no signal says so.
    if (getppid() != parent)
        _exit(127);

    if (request.flags & RequestHeader::NewProcessGroup)
        VERIFY(setpgid(0, 0) == 0);

    if (request.standard_output >= 0) {
        VERIFY(dup2(request.standard_output, STDOUT_FILENO) == STDOUT_FILENO);
        (void)::close(request.standard_output);
    }
    if (request.standard_error >= 0) {
        VERIFY(dup2(request.standard_error, STDERR_FILENO) == STDERR_FILENO);
        (void)::close(request.standard_error);
    }

    EventLoopManagerUnix::did_fork();

    for (auto const& handle : request.handles) {
        if (handle.is_socket)
            add_inherited_socket(handle.name, SocketHandle::adopt(handle.fd));
        else
            add_inherited_handle(handle.name, Handle::adopt(handle.fd));
    }
}

// glibc keeps the guard in the thread control block on x86-64, and in a variable on these.
#if (ARCH(AARCH64) || ARCH(RISCV64)) && defined(__GLIBC__)
#    define GUARD_IS_A_GLIBC_VARIABLE 1
#else
#    define GUARD_IS_A_GLIBC_VARIABLE 0
#endif
#if GUARD_IS_A_GLIBC_VARIABLE
extern "C" uintptr_t __stack_chk_guard;
#endif

// The value that guards the return addresses on the stack is chosen when a program starts. A copy of the zygote has
// the value of the zygote, and so has every other copy, so one of them would know the value of all. This gives the
// new process a value of its own.
// NB: A function that is running now took the old value when it was called, and would find another one when it
//     returns. So this, and every function that it is reached through, has to be NO_STACK_PROTECTOR.
NO_STACK_PROTECTOR static void choose_a_new_stack_guard()
{
    uintptr_t guard = 0;
    fill_with_random({ &guard, sizeof(guard) });
    // The lowest byte stays zero, as the C library has it, so that a string that runs into the guard ends there.
    guard &= ~static_cast<uintptr_t>(0xff);

#if ARCH(X86_64)
    asm volatile("movq %0, %%fs:0x28" : : "r"(guard));
#elif GUARD_IS_A_GLIBC_VARIABLE
    // The guard is in a page that the loader made read-only. No other thread exists that could see it writable.
    auto page_size = static_cast<uintptr_t>(sysconf(_SC_PAGESIZE));
    auto* page = reinterpret_cast<void*>(reinterpret_cast<uintptr_t>(&__stack_chk_guard) & ~(page_size - 1));
    VERIFY(mprotect(page, page_size, PROT_READ | PROT_WRITE) == 0);
    __stack_chk_guard = guard;
    VERIFY(mprotect(page, page_size, PROT_READ) == 0);
#else
    // NB: Elsewhere the copies keep the guard of the zygote.
    (void)guard;
#endif
}

NO_STACK_PROTECTOR Zygote::StartedFrom Zygote::serve_if_started_as_zygote(Function<void()> work_worth_doing_only_to_share)
{
    auto inherited_socket = take_inherited_socket(zygote_socket_name);
    if (inherited_socket.is_error())
        return StartedFrom::Executable;
    auto socket = inherited_socket.release_value();
    auto parent = getppid();

    if (work_worth_doing_only_to_share)
        work_worth_doing_only_to_share();

    // NB: Only the thread that forks is in the new process. Whatever another thread was doing stays half done there,
    //     with its locks held, and whatever it was to do never happens.
    if (auto threads = thread_count(); threads != 1) {
        warnln("The zygote has {} threads, but it must not start any before it forks", threads);
        VERIFY_NOT_REACHED();
    }

    auto buffer = MUST(ByteBuffer::create_uninitialized(max_request_size));
    for (;;) {
        alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int) * max_descriptors)];
        iovec iov { buffer.data(), buffer.size() };
        msghdr message {};
        message.msg_iov = &iov;
        message.msg_iovlen = 1;
        message.msg_control = control;
        message.msg_controllen = sizeof(control);

        auto size = TEMP_FAILURE_RETRY(::recvmsg(socket.fd(), &message, MSG_CMSG_CLOEXEC));
        // The process that started the zygote is gone, or has no more use for it.
        if (size <= 0)
            _exit(0);

        auto request = parse_request(buffer.span().trim(size), message);
        auto reply = [&](Reply value) {
            return TEMP_FAILURE_RETRY(::send(socket.fd(), &value, sizeof(value), MSG_NOSIGNAL)) == sizeof(value);
        };

        // The first fork is of a process that only forks the new process and exits, so that the new process loses its
        // parent. One pipe tells the zygote which process the new one is. Over the pair of sockets, the zygote tells the
        // new process to start, once it has its new parent and the Browser knows of it.
        int new_process_id_pipe[2];
        int may_start_sockets[2];
        if (::pipe2(new_process_id_pipe, O_CLOEXEC) < 0) {
            (void)reply(-errno);
            close_descriptors(request);
            continue;
        }
        if (::socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, may_start_sockets) < 0) {
            (void)reply(-errno);
            (void)::close(new_process_id_pipe[0]);
            (void)::close(new_process_id_pipe[1]);
            close_descriptors(request);
            continue;
        }

        auto forker = fork();
        if (forker == 0) {
            (void)::close(new_process_id_pipe[0]);
            (void)::close(may_start_sockets[1]);
            auto new_process = fork();
            if (new_process != 0) {
                Reply value = new_process > 0 ? new_process : -errno;
                (void)TEMP_FAILURE_RETRY(::write(new_process_id_pipe[1], &value, sizeof(value)));
                _exit(0);
            }
            (void)::close(new_process_id_pipe[1]);
            socket.close();
            become_the_new_process(request, may_start_sockets[0], parent);
            choose_a_new_stack_guard();
            ak_kmalloc_did_fork();
            return StartedFrom::Zygote;
        }

        auto fork_error = errno;
        (void)::close(new_process_id_pipe[1]);
        (void)::close(may_start_sockets[0]);
        close_descriptors(request);

        Reply value = -fork_error;
        if (forker > 0) {
            if (TEMP_FAILURE_RETRY(::read(new_process_id_pipe[0], &value, sizeof(value))) != sizeof(value))
                value = -ECHILD;
            // NB: Once the forker has been waited for, the new process has its new parent, which may then be told of it.
            (void)TEMP_FAILURE_RETRY(waitpid(forker, nullptr, 0));
        }
        (void)::close(new_process_id_pipe[0]);
        // NB: The new process starts only if the Browser was told of it. Otherwise the Browser starts one by itself
        //     with the same handles, and this one finds its socket closed and exits.
        if (reply(value) && value > 0) {
            char byte = 0;
            (void)TEMP_FAILURE_RETRY(::send(may_start_sockets[1], &byte, 1, MSG_NOSIGNAL));
        }
        (void)::close(may_start_sockets[1]);
    }
}

}
