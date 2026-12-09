/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2022, Kenneth Myhra <kennethmyhra@serenityos.org>
 * Copyright (c) 2021-2024, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2022, Matthias Zimmerman <matthias291999@gmail.com>
 * Copyright (c) 2026, Gregory Bertilson <gregory@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Atomic.h>
#include <AK/ByteString.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/StdLibExtras.h>
#include <AK/Vector.h>
#include <LibCore/System.h>
#include <limits.h>
#include <stdarg.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/time.h>
#include <sys/types.h>
#include <termios.h>
#include <unistd.h>

#if defined(AK_OS_LINUX) && !defined(MFD_CLOEXEC)
#    include <linux/memfd.h>
#    include <sys/syscall.h>

static int memfd_create(char const* name, unsigned int flags)
{
    return syscall(SYS_memfd_create, name, flags);
}
#endif

#if defined(AK_OS_LINUX)
#    include <sys/sendfile.h>
#endif

#if defined(AK_OS_MACOS) || defined(AK_OS_IOS)
#    include <mach-o/dyld.h>
#    include <mach/vm_statistics.h>
#    include <sys/mman.h>
#else
extern char** environ;
#endif

#if defined(AK_OS_MACOS)
#    include <LibCore/MachPort.h>
#    include <mach/mach.h>
#    include <mach/mach_vm.h>
#endif

#if defined(AK_OS_BSD_GENERIC) && !defined(AK_OS_SOLARIS)
#    include <sys/sysctl.h>
#endif

#if defined(AK_OS_GNU_HURD)
extern "C" {
#    include <hurd.h>
}
#    include <LibCore/File.h>
#endif

#if defined(AK_OS_HAIKU)
#    include <image.h>
#endif

namespace Core::System {

#if !defined(AK_OS_MACOS) && !defined(AK_OS_IOS) && !defined(AK_OS_HAIKU)
ErrorOr<int> accept4(int sockfd, sockaddr* address, socklen_t* address_length, int flags)
{
    auto fd = ::accept4(sockfd, address, address_length, flags);
    if (fd < 0)
        return Error::from_syscall("accept4"sv, errno);
    return fd;
}
#endif

ErrorOr<void> sigaction(int signal, struct sigaction const* action, struct sigaction* old_action)
{
    if (::sigaction(signal, action, old_action) < 0)
        return Error::from_syscall("sigaction"sv, errno);
    return {};
}

#if defined(AK_OS_SOLARIS)
ErrorOr<SIG_TYP> signal(int signal, SIG_TYP handler)
#elif defined(AK_OS_BSD_GENERIC)
ErrorOr<sig_t> signal(int signal, sig_t handler)
#else
ErrorOr<sighandler_t> signal(int signal, sighandler_t handler)
#endif
{
    auto old_handler = ::signal(signal, handler);
    if (old_handler == SIG_ERR)
        return Error::from_syscall("signal"sv, errno);
    return old_handler;
}

ErrorOr<struct stat> fstat(int fd)
{
    struct stat st = {};
    if (::fstat(fd, &st) < 0)
        return Error::from_syscall("fstat"sv, errno);
    return st;
}

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
ErrorOr<struct statfs> statfs(StringView path)
{
    if (!path.characters_without_null_termination())
        return Error::from_syscall("statfs"sv, EFAULT);

    struct statfs file_system = {};
    ByteString path_string = path;
    if (::statfs(path_string.characters(), &file_system) < 0)
        return Error::from_syscall("statfs"sv, errno);
    return file_system;
}

ErrorOr<struct statfs> fstatfs(int fd)
{
    struct statfs file_system = {};
    if (::fstatfs(fd, &file_system) < 0)
        return Error::from_syscall("fstatfs"sv, errno);
    return file_system;
}
#endif

ErrorOr<struct stat> fstatat(int fd, StringView path, int flags)
{
    if (!path.characters_without_null_termination())
        return Error::from_syscall("fstatat"sv, EFAULT);

    struct stat st = {};
    ByteString path_string = path;

    if (::fstatat(fd, path_string.characters(), &st, flags) < 0)
        return Error::from_syscall("fstat"sv, errno);
    return st;
}

ErrorOr<int> fcntl(int fd, int command, ...)
{
    va_list ap;
    va_start(ap, command);
    uintptr_t extra_arg = va_arg(ap, uintptr_t);
    int rc = ::fcntl(fd, command, extra_arg);
    va_end(ap);
    if (rc < 0)
        return Error::from_syscall("fcntl"sv, errno);
    return rc;
}

ErrorOr<void*> mmap(void* address, size_t size, int protection, int flags, int fd, off_t offset, [[maybe_unused]] size_t alignment, [[maybe_unused]] StringView name)
{
    // NOTE: Regular POSIX mmap() doesn't support custom alignment requests.
    VERIFY(!alignment);
    auto* ptr = ::mmap(address, size, protection, flags, fd, offset);
    if (ptr == MAP_FAILED)
        return Error::from_syscall("mmap"sv, errno);
    return ptr;
}

ErrorOr<void> munmap(void* address, size_t size)
{
    if (::munmap(address, size) < 0)
        return Error::from_syscall("munmap"sv, errno);
    return {};
}

static int mmap_anonymous_fd([[maybe_unused]] MemoryTag tag)
{
#ifdef AK_OS_MACOS
    if (tag == MemoryTag::GarbageCollector)
        return VM_MAKE_TAG(VM_MEMORY_APPLICATION_SPECIFIC_2);
#endif
    return -1;
}

ErrorOr<void*> reserve_address_space(size_t size, MemoryTag tag)
{
#ifdef AK_OS_MACOS
    // On macOS, reserving address space that may later become accessible costs time in proportion to its size, while
    // a reservation that can never become accessible costs nothing. Committing memory maps over the reservation, which
    // replaces its protections, so the reservation itself never needs to become accessible.
    int flags = VM_FLAGS_ANYWHERE;
    if (auto tag_flags = mmap_anonymous_fd(tag); tag_flags != -1)
        flags |= tag_flags;
    mach_vm_address_t address = 0;
    if (auto result = mach_vm_map(mach_task_self(), &address, size, 0, flags, MEMORY_OBJECT_NULL, 0, false, VM_PROT_NONE, VM_PROT_NONE, VM_INHERIT_DEFAULT); result != KERN_SUCCESS)
        return mach_error_to_error(result);
    return reinterpret_cast<void*>(address);
#else
    int flags = MAP_PRIVATE | MAP_ANONYMOUS;
#    ifdef MAP_NORESERVE
    flags |= MAP_NORESERVE;
#    endif
    auto* ptr = ::mmap(nullptr, size, PROT_NONE, flags, mmap_anonymous_fd(tag), 0);
    if (ptr == MAP_FAILED)
        return Error::from_syscall("mmap"sv, errno);
    return ptr;
#endif
}

ErrorOr<void*> allocate_anonymous_memory(size_t size, MemoryTag tag)
{
    auto* ptr = ::mmap(nullptr, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, mmap_anonymous_fd(tag), 0);
    if (ptr == MAP_FAILED)
        return Error::from_syscall("mmap"sv, errno);
    return ptr;
}

ErrorOr<void> commit_memory(void* address, size_t size, MemoryTag tag)
{
    auto* ptr = ::mmap(address, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED, mmap_anonymous_fd(tag), 0);
    if (ptr == MAP_FAILED)
        return Error::from_syscall("mmap"sv, errno);
    return {};
}

ErrorOr<void> decommit_memory(void* address, size_t size, MemoryTag tag)
{
    if (size == 0)
        return {};

    int flags = MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED;
#ifdef MAP_NORESERVE
    flags |= MAP_NORESERVE;
#endif
    auto* ptr = ::mmap(address, size, PROT_NONE, flags, mmap_anonymous_fd(tag), 0);
    if (ptr == MAP_FAILED)
        return Error::from_syscall("mmap"sv, errno);
    VERIFY(ptr == address);
    return {};
}

ErrorOr<void> release_address_space(void* address, size_t size)
{
    if (::munmap(address, size) < 0)
        return Error::from_syscall("munmap"sv, errno);
    return {};
}

ErrorOr<int> anon_create([[maybe_unused]] size_t size, [[maybe_unused]] int options, [[maybe_unused]] AllowSealing allow_sealing)
{
    int fd = -1;
#if defined(AK_OS_LINUX) || defined(AK_OS_FREEBSD)
    auto linux_options = ((options & O_CLOEXEC) > 0) ? MFD_CLOEXEC : 0;
#    ifdef MFD_ALLOW_SEALING
    if (allow_sealing == AllowSealing::Yes)
        linux_options |= MFD_ALLOW_SEALING;
#    endif
    fd = memfd_create("", linux_options);
#elif defined(SHM_ANON)
    fd = shm_open(SHM_ANON, O_RDWR | O_CREAT | options, 0600);
#elif defined(AK_OS_BSD_GENERIC) || defined(AK_OS_HAIKU)
    // Create the shared memory object under an unpredictable, single-use name, and unlink it immediately — so only the
    // returned fd keeps it alive. Use O_EXCL to ensure that if the name already exists, the open fails.
    static Atomic<u32> shared_memory_id = 0;
    auto name = ByteString::formatted("/shm-{:016x}-{:08x}", get_random<u64>(), shared_memory_id++);
    // Passing O_CLOEXEC to shm_open in the oflag argument isn't POSIX-compliant and is known to be rejected
    // in macOS 26.4+. So we filter it out here, and instead set FD_CLOEXEC via fcntl after opening.
    fd = shm_open(name.characters(), O_RDWR | O_CREAT | O_EXCL | (options & ~O_CLOEXEC), 0600);

    if (fd >= 0) {
        if (shm_unlink(name.characters()) == -1) {
            auto saved_errno = errno;
            TRY(close(fd));
            return Error::from_errno(saved_errno);
        }

        if (options & O_CLOEXEC) {
            if (::fcntl(fd, F_SETFD, FD_CLOEXEC) == -1) {
                auto saved_errno = errno;
                TRY(close(fd));
                return Error::from_errno(saved_errno);
            }
        }
    }
#endif
    if (fd < 0)
        return Error::from_errno(errno);

    int truncate_result;
    do {
        truncate_result = ::ftruncate(fd, size);
    } while (truncate_result < 0 && errno == EINTR);
    if (truncate_result < 0) {
        auto saved_errno = errno;
        TRY(close(fd));
        return Error::from_errno(saved_errno);
    }

    // FIXME: Sealing is enforced only on Linux, via the memfd F_SEAL_* seals below. macOS needs no seal, because it
    //        allows only one successful ftruncate() per POSIX shared memory object. On other platforms, the flag is
    //        accepted, but the fd stays resizable. SAB backing relies on this seal to stop a transferred fd from being
    //        shrunk under a peer.
#if defined(AK_OS_LINUX)
    // Seal a fixed-size shared fd against resizing: A peer process holding the transferred fd must not be able to
    // ftruncate it smaller, and SIGBUS siblings that touch the now-missing pages. Writes stay allowed on purpose (no
    // F_SEAL_WRITE); the shared memory must remain writable. F_SEAL_SEAL is deliberately NOT set: it would block any
    // later F_ADD_SEALS, and AllowSealing::Yes promises callers that the fd stays sealable. Leaving it off costs
    // nothing, because a seal can never be removed once applied.
    if (allow_sealing == AllowSealing::Yes) {
        if (::fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW) < 0) {
            auto saved_errno = errno;
            TRY(close(fd));
            return Error::from_errno(saved_errno);
        }
    }
#endif

    return fd;
}

ErrorOr<int> open(StringView path, int options, mode_t mode)
{
    return openat(AT_FDCWD, path, options, mode);
}

ErrorOr<int> openat(int fd, StringView path, int options, mode_t mode)
{
    if (!path.characters_without_null_termination())
        return Error::from_syscall("open"sv, EFAULT);

    // NOTE: We have to ensure that the path is null-terminated.
    ByteString path_string = path;
    int rc = ::openat(fd, path_string.characters(), options, mode);
    if (rc < 0)
        return Error::from_syscall("open"sv, errno);
    return rc;
}

ErrorOr<void> close(int fd)
{
    if (::close(fd) < 0)
        return Error::from_syscall("close"sv, errno);
    return {};
}

ErrorOr<void> ftruncate(int fd, off_t length)
{
    if (::ftruncate(fd, length) < 0)
        return Error::from_syscall("ftruncate"sv, errno);
    return {};
}

ErrorOr<struct stat> stat(StringView path)
{
    if (!path.characters_without_null_termination())
        return Error::from_syscall("stat"sv, EFAULT);

    struct stat st = {};

    ByteString path_string = path;
    if (::stat(path_string.characters(), &st) < 0)
        return Error::from_syscall("stat"sv, errno);
    return st;
}

ErrorOr<struct stat> lstat(StringView path)
{
    if (!path.characters_without_null_termination())
        return Error::from_syscall("lstat"sv, EFAULT);

    struct stat st = {};

    ByteString path_string = path;
    if (::lstat(path_string.characters(), &st) < 0)
        return Error::from_syscall("lstat"sv, errno);
    return st;
}

ErrorOr<size_t> read(int fd, Bytes buffer)
{
    ssize_t rc;
    do {
        rc = ::read(fd, buffer.data(), buffer.size());
    } while (rc < 0 && errno == EINTR);
    if (rc < 0)
        return Error::from_syscall("read"sv, errno);
    return rc;
}

ErrorOr<size_t> pread(int fd, Bytes buffer, off_t offset)
{
    ssize_t rc;
    do {
        rc = ::pread(fd, buffer.data(), buffer.size(), offset);
    } while (rc < 0 && errno == EINTR);
    if (rc < 0)
        return Error::from_syscall("pread"sv, errno);
    return rc;
}

ErrorOr<size_t> write(int fd, ReadonlyBytes buffer)
{
    ssize_t rc;
    do {
        rc = ::write(fd, buffer.data(), buffer.size());
    } while (rc < 0 && errno == EINTR);
    if (rc < 0)
        return Error::from_syscall("write"sv, errno);
    return rc;
}

ErrorOr<void> kill(pid_t pid, int signal)
{
    if (::kill(pid, signal) < 0)
        return Error::from_syscall("kill"sv, errno);
    return {};
}

ErrorOr<int> dup(int source_fd)
{
    // A plain dup() clears close-on-exec, so a process that another thread spawns in the meantime would inherit the
    // duplicate. Descriptors that a child should have are passed with explicit file actions instead.
    int fd = ::fcntl(source_fd, F_DUPFD_CLOEXEC, 0);
    if (fd < 0)
        return Error::from_syscall("dup"sv, errno);
    return fd;
}

ErrorOr<int> dup2(int source_fd, int destination_fd)
{
    int fd = ::dup2(source_fd, destination_fd);
    if (fd < 0)
        return Error::from_syscall("dup2"sv, errno);
    return fd;
}

ErrorOr<ByteString> getcwd()
{
    auto* cwd = ::getcwd(nullptr, 0);
    if (!cwd)
        return Error::from_syscall("getcwd"sv, errno);

    ByteString string_cwd(cwd);
    free(cwd);
    return string_cwd;
}

ErrorOr<void> ioctl(int fd, unsigned request, ...)
{
    va_list ap;
    va_start(ap, request);
    void* arg = va_arg(ap, void*);
    va_end(ap);
    if (::ioctl(fd, request, arg) < 0)
        return Error::from_syscall("ioctl"sv, errno);
    return {};
}

ErrorOr<struct termios> tcgetattr(int fd)
{
    struct termios ios = {};
    if (::tcgetattr(fd, &ios) < 0)
        return Error::from_syscall("tcgetattr"sv, errno);
    return ios;
}

ErrorOr<void> tcsetattr(int fd, int optional_actions, struct termios const& ios)
{
    if (::tcsetattr(fd, optional_actions, &ios) < 0)
        return Error::from_syscall("tcsetattr"sv, errno);
    return {};
}

ErrorOr<void> chmod(StringView pathname, mode_t mode)
{
    if (!pathname.characters_without_null_termination())
        return Error::from_syscall("chmod"sv, EFAULT);

    ByteString path = pathname;
    if (::chmod(path.characters(), mode) < 0)
        return Error::from_syscall("chmod"sv, errno);
    return {};
}

ErrorOr<void> fchmod(int fd, mode_t mode)
{
    if (::fchmod(fd, mode) < 0)
        return Error::from_syscall("fchmod"sv, errno);
    return {};
}

ErrorOr<void> fchown(int fd, uid_t uid, gid_t gid)
{
    if (::fchown(fd, uid, gid) < 0)
        return Error::from_syscall("fchown"sv, errno);
    return {};
}

ErrorOr<void> chown(StringView pathname, uid_t uid, gid_t gid)
{
    if (!pathname.characters_without_null_termination())
        return Error::from_syscall("chown"sv, EFAULT);

    ByteString path = pathname;
    if (::lchown(path.characters(), uid, gid) < 0)
        return Error::from_syscall("lchown"sv, errno);
    return {};
}

static ALWAYS_INLINE ErrorOr<pid_t> posix_spawn_wrapper(StringView path, posix_spawn_file_actions_t const* file_actions, posix_spawnattr_t const* attr, char* const arguments[], char* const envp[], StringView function_name, decltype(::posix_spawn) spawn_function)
{
    pid_t child_pid;
    if ((errno = spawn_function(&child_pid, path.to_byte_string().characters(), file_actions, attr, arguments, envp)))
        return Error::from_syscall(function_name, errno);
    return child_pid;
}

ErrorOr<pid_t> posix_spawn(StringView path, posix_spawn_file_actions_t const* file_actions, posix_spawnattr_t const* attr, char* const arguments[], char* const envp[])
{
    return posix_spawn_wrapper(path, file_actions, attr, arguments, envp, "posix_spawn"sv, ::posix_spawn);
}

ErrorOr<pid_t> posix_spawnp(StringView path, posix_spawn_file_actions_t* const file_actions, posix_spawnattr_t* const attr, char* const arguments[], char* const envp[])
{
    return posix_spawn_wrapper(path, file_actions, attr, arguments, envp, "posix_spawnp"sv, ::posix_spawnp);
}

ErrorOr<off_t> lseek(int fd, off_t offset, int whence)
{
    off_t rc = ::lseek(fd, offset, whence);
    if (rc < 0)
        return Error::from_syscall("lseek"sv, errno);
    return rc;
}

ErrorOr<WaitPidResult> waitpid(pid_t waitee, int options)
{
    int wstatus;
    pid_t pid = ::waitpid(waitee, &wstatus, options);
    if (pid < 0)
        return Error::from_syscall("waitpid"sv, errno);
    return WaitPidResult { pid, wstatus };
}

ErrorOr<bool> isatty(int fd)
{
    int rc = ::isatty(fd);
    if (rc < 0)
        return Error::from_syscall("isatty"sv, errno);
    return rc == 1;
}

ErrorOr<bool> isatty(Handle const& handle)
{
    return isatty(handle.fd());
}

ErrorOr<TerminalSize> terminal_size(Handle const& handle)
{
    struct winsize ws {};
    if (::ioctl(handle.fd(), TIOCGWINSZ, &ws) < 0)
        return Error::from_syscall("ioctl"sv, errno);
    return TerminalSize { ws.ws_col, ws.ws_row };
}

ErrorOr<void> enable_ansi_escape_sequence_processing(Handle const&)
{
    // POSIX terminals interpret escape sequences natively.
    return {};
}

ErrorOr<void> link(StringView old_path, StringView new_path)
{
    ByteString old_path_string = old_path;
    ByteString new_path_string = new_path;
    if (::link(old_path_string.characters(), new_path_string.characters()) < 0)
        return Error::from_syscall("link"sv, errno);
    return {};
}

ErrorOr<void> symlink(StringView target, StringView link_path)
{
    ByteString target_string = target;
    ByteString link_path_string = link_path;
    if (::symlink(target_string.characters(), link_path_string.characters()) < 0)
        return Error::from_syscall("symlink"sv, errno);
    return {};
}

ErrorOr<void> mkdir(StringView path, mode_t mode)
{
    ByteString path_string = path;
    if (::mkdir(path_string.characters(), mode) < 0)
        return Error::from_syscall("mkdir"sv, errno);
    return {};
}

ErrorOr<void> chdir(StringView path)
{
    ByteString path_string = path;
    if (::chdir(path_string.characters()) < 0)
        return Error::from_syscall("chdir"sv, errno);
    return {};
}

ErrorOr<void> rmdir(StringView path)
{
    ByteString path_string = path;
    if (::rmdir(path_string.characters()) < 0)
        return Error::from_syscall("rmdir"sv, errno);
    return {};
}

ErrorOr<int> mkstemp(Span<char> pattern)
{
    int fd = ::mkstemp(pattern.data());
    if (fd < 0)
        return Error::from_syscall("mkstemp"sv, errno);
    return fd;
}

ErrorOr<void> rename(StringView old_path, StringView new_path)
{
    ByteString old_path_string = old_path;
    ByteString new_path_string = new_path;
    if (::rename(old_path_string.characters(), new_path_string.characters()) < 0)
        return Error::from_syscall("rename"sv, errno);
    return {};
}

ErrorOr<void> renameat(int old_directory_fd, StringView old_path, int new_directory_fd, StringView new_path)
{
    ByteString old_path_string = old_path;
    ByteString new_path_string = new_path;
    if (::renameat(old_directory_fd, old_path_string.characters(), new_directory_fd, new_path_string.characters()) < 0)
        return Error::from_syscall("renameat"sv, errno);
    return {};
}

ErrorOr<void> unlink(StringView path)
{
    ByteString path_string = path;
    if (::unlink(path_string.characters()) < 0)
        return Error::from_syscall("unlink"sv, errno);
    return {};
}

ErrorOr<void> utimensat(int fd, StringView path, struct timespec const times[2], int flag)
{
    ByteString path_string = path;
    if (::utimensat(fd, path_string.characters(), times, flag) < 0)
        return Error::from_syscall("utimensat"sv, errno);
    return {};
}

ErrorOr<SocketHandle> socket(int domain, int type, int protocol)
{
    auto fd = ::socket(domain, type, protocol);
    if (fd < 0)
        return Error::from_syscall("socket"sv, errno);
    return SocketHandle::adopt(fd);
}

ErrorOr<void> set_socket_blocking(int socket, bool enabled)
{
    int value = enabled ? 0 : 1;
    return ioctl(socket, FIONBIO, &value);
}

ErrorOr<void> bind(int sockfd, struct sockaddr const* address, socklen_t address_length)
{
    if (::bind(sockfd, address, address_length) < 0)
        return Error::from_syscall("bind"sv, errno);
    return {};
}

ErrorOr<void> listen(int sockfd, int backlog)
{
    if (::listen(sockfd, backlog) < 0)
        return Error::from_syscall("listen"sv, errno);
    return {};
}

ErrorOr<SocketHandle> accept(int sockfd, struct sockaddr* address, socklen_t* address_length)
{
    auto fd = ::accept(sockfd, address, address_length);
    if (fd < 0)
        return Error::from_syscall("accept"sv, errno);
    return SocketHandle::adopt(fd);
}

ErrorOr<void> connect(int sockfd, struct sockaddr const* address, socklen_t address_length)
{
    if (::connect(sockfd, address, address_length) < 0)
        return Error::from_syscall("connect"sv, errno);
    return {};
}

ErrorOr<size_t> send(int sockfd, ReadonlyBytes data, int flags)
{
    auto sent = ::send(sockfd, data.data(), data.size(), flags);
    if (sent < 0)
        return Error::from_syscall("send"sv, errno);
    return sent;
}

ErrorOr<size_t> sendmsg(int sockfd, const struct msghdr* message, int flags)
{
    auto sent = ::sendmsg(sockfd, message, flags);
    if (sent < 0)
        return Error::from_syscall("sendmsg"sv, errno);
    return sent;
}

ErrorOr<size_t> sendto(int sockfd, ReadonlyBytes data, int flags, struct sockaddr const* destination, socklen_t destination_length)
{
    auto sent = ::sendto(sockfd, data.data(), data.size(), flags, destination, destination_length);
    if (sent < 0)
        return Error::from_syscall("sendto"sv, errno);
    return sent;
}

ErrorOr<size_t> recv(int sockfd, Bytes buffer, int flags)
{
    auto received = ::recv(sockfd, buffer.data(), buffer.size(), flags);
    if (received < 0)
        return Error::from_syscall("recv"sv, errno);
    return received;
}

ErrorOr<size_t> recvmsg(int sockfd, struct msghdr* message, int flags)
{
    auto received = ::recvmsg(sockfd, message, flags);
    if (received < 0)
        return Error::from_syscall("recvmsg"sv, errno);
    return received;
}

ErrorOr<size_t> recvfrom(int sockfd, Bytes buffer, int flags, struct sockaddr* address, socklen_t* address_length)
{
    auto received = ::recvfrom(sockfd, buffer.data(), buffer.size(), flags, address, address_length);
    if (received < 0)
        return Error::from_syscall("recvfrom"sv, errno);
    return received;
}

ErrorOr<AddressInfoVector> getaddrinfo(char const* nodename, char const* servname, struct addrinfo const& hints)
{
    struct addrinfo* results = nullptr;

    int const rc = ::getaddrinfo(nodename, servname, &hints, &results);
    if (rc != 0) {
        if (rc == EAI_SYSTEM) {
            return Error::from_syscall("getaddrinfo"sv, errno);
        }

        auto const* error_string = gai_strerror(rc);
        return Error::from_string_view({ error_string, strlen(error_string) });
    }

    Vector<struct addrinfo> addresses;

    for (auto* result = results; result != nullptr; result = result->ai_next)
        TRY(addresses.try_append(*result));

    return AddressInfoVector { move(addresses), results };
}

ErrorOr<void> getsockopt(int sockfd, int level, int option, void* value, socklen_t* value_size)
{
    if (::getsockopt(sockfd, level, option, value, value_size) < 0)
        return Error::from_syscall("getsockopt"sv, errno);
    return {};
}

ErrorOr<void> setsockopt(int sockfd, int level, int option, void const* value, socklen_t value_size)
{
    if (::setsockopt(sockfd, level, option, value, value_size) < 0)
        return Error::from_syscall("setsockopt"sv, errno);
    return {};
}

ErrorOr<void> getsockname(int sockfd, struct sockaddr* address, socklen_t* address_length)
{
    if (::getsockname(sockfd, address, address_length) < 0)
        return Error::from_syscall("getsockname"sv, errno);
    return {};
}

ErrorOr<void> getpeername(int sockfd, struct sockaddr* address, socklen_t* address_length)
{
    if (::getpeername(sockfd, address, address_length) < 0)
        return Error::from_syscall("getpeername"sv, errno);
    return {};
}

ErrorOr<Array<SocketHandle, 2>> socketpair(int domain, int type, int protocol)
{
    int sv[2] {};
    if (::socketpair(domain, type, protocol, sv) < 0)
        return Error::from_syscall("socketpair"sv, errno);
    return Array<SocketHandle, 2> { SocketHandle::adopt(sv[0]), SocketHandle::adopt(sv[1]) };
}

static ErrorOr<Array<int, 2>> create_pipe(int flags)
{
    Array<int, 2> fds;

#if defined(__unix__)
    if (::pipe2(fds.data(), flags) < 0)
        return Error::from_syscall("pipe2"sv, errno);
#else
#    if defined(AK_OS_MACOS) && __MAC_OS_X_VERSION_MAX_ALLOWED >= 270000
    if (__builtin_available(macOS 27.0, *)) {
        if (::pipe2(fds.data(), flags) < 0)
            return Error::from_syscall("pipe2"sv, errno);
        return fds;
    }
#    endif

    if (::pipe(fds.data()) < 0)
        return Error::from_syscall("pipe2"sv, errno);

    // Ensure we don't leak the fds if any of the system calls below fail.
    AK::ArmedScopeGuard close_fds { [&]() {
        MUST(close(fds[0]));
        MUST(close(fds[1]));
    } };

    if ((flags & O_CLOEXEC) != 0) {
        TRY(fcntl(fds[0], F_SETFD, FD_CLOEXEC));
        TRY(fcntl(fds[1], F_SETFD, FD_CLOEXEC));
    }
    if ((flags & O_NONBLOCK) != 0) {
        TRY(fcntl(fds[0], F_SETFL, TRY(fcntl(fds[0], F_GETFL)) | O_NONBLOCK));
        TRY(fcntl(fds[1], F_SETFL, TRY(fcntl(fds[1], F_GETFL)) | O_NONBLOCK));
    }

    close_fds.disarm();
#endif

    return fds;
}

ErrorOr<Array<Handle, 2>> pipe2(int flags, PipeReadEnd)
{
    auto fds = TRY(create_pipe(flags));
    return Array<Handle, 2> { Handle::adopt(fds[0]), Handle::adopt(fds[1]) };
}

ErrorOr<void> access(StringView pathname, int mode, int flags)
{
    ByteString path_string = pathname;
    (void)flags;

    if (::access(path_string.characters(), mode) < 0)
        return Error::from_syscall("access"sv, errno);
    return {};
}

ErrorOr<ByteString> readlink(StringView pathname)
{
    // FIXME: Try again with a larger buffer.
#if defined(AK_OS_GNU_HURD)
    // PATH_MAX is not defined, nor is there an upper limit on path lengths.
    // Let's do this the right way.
    int fd = TRY(open(pathname, O_READ | O_NOLINK));
    auto file = TRY(File::adopt_fd(fd, File::OpenMode::Read));
    auto buffer = TRY(file->read_until_eof());
    // TODO: Get rid of this copy here.
    return ByteString::copy(buffer);
#else
    char data[PATH_MAX];
    ByteString path_string = pathname;
    int rc = ::readlink(path_string.characters(), data, sizeof(data));
    if (rc == -1)
        return Error::from_syscall("readlink"sv, errno);

    return ByteString(data, rc);
#endif
}

ErrorOr<int> poll(Span<struct pollfd> poll_fds, int timeout)
{
    for (auto& poll_fd : poll_fds)
        poll_fd.revents = 0;

    auto const rc = ::poll(poll_fds.data(), poll_fds.size(), timeout);
    if (rc < 0)
        return Error::from_syscall("poll"sv, errno);

    return rc;
}

unsigned hardware_concurrency()
{
    // A count the system can't report is one processor, rather than the failure's -1 cast to a huge count.
    auto count = sysconf(_SC_NPROCESSORS_ONLN);
    return count < 1 ? 1 : count;
}

u64 physical_memory_bytes()
{
    return sysconf(_SC_PHYS_PAGES) * PAGE_SIZE;
}

ErrorOr<ByteString> current_executable_path()
{
    char path[4096] = {};
#if defined(AK_OS_LINUX) || defined(AK_OS_ANDROID)
    auto ret = ::readlink("/proc/self/exe", path, sizeof(path) - 1);
    // Ignore error if it wasn't a symlink
    if (ret == -1 && errno != EINVAL)
        return Error::from_syscall("readlink"sv, errno);
#elif defined(AK_OS_GNU_HURD)
    // We could read /proc/self/exe, but why rely on procfs being mounted
    // if we can do the same thing procfs does and ask the proc server directly?
    process_t proc = getproc();
    if (!MACH_PORT_VALID(proc))
        return Error::from_syscall("getproc"sv, errno);
    kern_return_t err = proc_get_exe(proc, getpid(), path);
    mach_port_deallocate(mach_task_self(), proc);
    if (err) {
        __hurd_fail(static_cast<error_t>(err));
        return Error::from_syscall("proc_get_exe"sv, errno);
    }
#elif defined(AK_OS_DRAGONFLY)
    return TRY(readlink("/proc/curproc/file"sv));
#elif defined(AK_OS_SOLARIS)
    return TRY(readlink("/proc/self/path/a.out"sv));
#elif defined(AK_OS_FREEBSD)
    int mib[4] = { CTL_KERN, KERN_PROC, KERN_PROC_PATHNAME, -1 };
    size_t len = sizeof(path);
    if (sysctl(mib, 4, path, &len, nullptr, 0) < 0)
        return Error::from_syscall("sysctl"sv, errno);
#elif defined(AK_OS_NETBSD)
    int mib[4] = { CTL_KERN, KERN_PROC_ARGS, -1, KERN_PROC_PATHNAME };
    size_t len = sizeof(path);
    if (sysctl(mib, 4, path, &len, nullptr, 0) < 0)
        return Error::from_syscall("sysctl"sv, errno);
#elif defined(AK_OS_MACOS) || defined(AK_OS_IOS)
    u32 size = sizeof(path);
    auto ret = _NSGetExecutablePath(path, &size);
    if (ret != 0)
        return Error::from_errno(ENAMETOOLONG);
#elif defined(AK_OS_HAIKU)
    image_info info = {};
    for (int32 cookie { 0 }; get_next_image_info(B_CURRENT_TEAM, &cookie, &info) == B_OK && info.type != B_APP_IMAGE;)
        ;
    if (info.type != B_APP_IMAGE)
        return Error::from_string_literal("current_executable_path() failed");
    if (sizeof(info.name) > sizeof(path))
        return Error::from_errno(ENAMETOOLONG);
    strlcpy(path, info.name, sizeof(path) - 1);
#else
#    warning "Not sure how to get current_executable_path on this platform!"
    // GetModuleFileName on Windows, unsure about OpenBSD.
    return Error::from_string_literal("current_executable_path unknown");
#endif
    path[sizeof(path) - 1] = '\0';
    return ByteString { path, strlen(path) };
}

ErrorOr<rlimit> get_resource_limits(int resource)
{
    rlimit limits;

    if (::getrlimit(resource, &limits) != 0)
        return Error::from_syscall("getrlimit"sv, errno);

    return limits;
}

ErrorOr<void> set_resource_limits(int resource, rlim_t limit)
{
    auto limits = TRY(get_resource_limits(resource));
    limits.rlim_cur = min(limit, limits.rlim_max);

    if (::setrlimit(resource, &limits) != 0)
        return Error::from_syscall("setrlimit"sv, errno);

    return {};
}

int getpid()
{
    return ::getpid();
}

bool is_socket(int fd)
{
    auto result = fstat(fd);
    return !result.is_error() && S_ISSOCK(result.value().st_mode);
}

ErrorOr<void> sleep_ms(u32 milliseconds)
{
    if (usleep(1000 * milliseconds) != 0)
        return Error::from_syscall("usleep"sv, errno);
    return {};
}

ErrorOr<void> set_close_on_exec(int fd, bool enabled)
{
    int flags = TRY(fcntl(fd, F_GETFD));

    if (enabled)
        flags |= FD_CLOEXEC;
    else
        flags &= ~FD_CLOEXEC;

    TRY(fcntl(fd, F_SETFD, flags));
    return {};
}

ErrorOr<void> set_close_on_exec(Handle const& handle, bool enabled)
{
    return set_close_on_exec(handle.fd(), enabled);
}

ErrorOr<void> set_close_on_exec(SocketHandle const& socket, bool enabled)
{
    return set_close_on_exec(socket.fd(), enabled);
}

ErrorOr<size_t> transfer_file_through_socket(int source_fd, int target_fd, size_t source_offset, size_t source_length)
{
#if defined(AK_OS_LINUX)
    auto sent = ::sendfile(target_fd, source_fd, reinterpret_cast<off_t*>(&source_offset), source_length);
    if (sent < 0)
        return Error::from_syscall("sendfile"sv, errno);
    return sent;
#elif defined(AK_OS_MACOS)
    auto sent_length = static_cast<off_t>(source_length);
    if (sent_length == 0)
        return 0;
    auto result = ::sendfile(source_fd, target_fd, static_cast<off_t>(source_offset), &sent_length, nullptr, 0);
    if (result != 0) {
        if ((errno != EAGAIN && errno != EINTR) || sent_length == 0)
            return Error::from_syscall("sendfile"sv, errno);
    }
    return sent_length;
#else
    static auto page_size = PAGE_SIZE;

    // mmap requires the offset to be page-aligned, so we must handle that here.
    auto aligned_source_offset = (source_offset / page_size) * page_size;
    auto offset_adjustment = source_offset - aligned_source_offset;
    auto mapped_source_length = source_length + offset_adjustment;

    // FIXME: We could use MappedFile here if we update it to support offsets and not auto-close the source fd.
    auto* mapped = TRY(mmap(nullptr, mapped_source_length, PROT_READ, MAP_SHARED, source_fd, aligned_source_offset));
    ScopeGuard guard { [&]() { (void)munmap(mapped, mapped_source_length); } };

    return write(target_fd, { static_cast<u8*>(mapped) + offset_adjustment, source_length });
#endif
}

}
