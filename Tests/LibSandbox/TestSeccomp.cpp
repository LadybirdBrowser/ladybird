/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Atomic.h>
#include <AK/OwnPtr.h>
#include <AK/StringBuilder.h>
#include <AK/Time.h>
#include <LibCore/DirIterator.h>
#include <LibSandbox/ConnectBroker.h>
#include <LibSandbox/ControlMessages.h>
#include <LibSandbox/LinuxFcntl.h>
#include <LibSandbox/Sandbox.h>
#include <LibSandbox/Seccomp.h>
#include <LibTest/TestCase.h>
#include <dirent.h>
#include <errno.h>
#include <ifaddrs.h>
#include <linux/filter.h>
#include <linux/landlock.h>
#include <linux/netlink.h>
#include <netinet/in.h>
#include <netinet/tcp.h>
#include <netinet/udp.h>
#include <poll.h>
#include <pthread.h>
#include <signal.h>
#include <spawn.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/ipc.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/resource.h>
#include <sys/sem.h>
#include <sys/shm.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/statvfs.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <sys/uio.h>
#include <sys/un.h>
#include <sys/wait.h>
#include <termios.h>
#include <unistd.h>

#if defined(__NR_newfstatat) && defined(__NR_fstat)
TEST_CASE(fstatat_queries_descriptors_without_allowing_path_queries)
{
    int pipe_fds[2];
    VERIFY(pipe(pipe_fds) == 0);
    struct stat expected_metadata {};
    VERIFY(syscall(__NR_fstat, pipe_fds[0], &expected_metadata) == 0);

    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0) {
        MUST(Sandbox::install_no_new_privileges());
        Sandbox::SeccompPolicy policy;
        policy.deny_readonly_filesystem_probes();
        policy.allow_file_descriptor_operations();
        policy.allow_common_runtime();
        MUST(policy.install());

        struct stat metadata {};
        for (u64 i = 0; i < 2; ++i) {
            errno = EDOM;
            VERIFY(syscall(__NR_newfstatat, pipe_fds[0], "", &metadata, AT_EMPTY_PATH) == 0);
            VERIFY(errno == EDOM);
            VERIFY(metadata.st_ino == expected_metadata.st_ino);
            VERIFY(metadata.st_dev == expected_metadata.st_dev);
            VERIFY(metadata.st_mode == expected_metadata.st_mode);
        }

        VERIFY(syscall(__NR_newfstatat, pipe_fds[0], nullptr, &metadata, AT_EMPTY_PATH) == 0);
        VERIFY(metadata.st_ino == expected_metadata.st_ino);
        VERIFY(syscall(__NR_newfstatat, AT_FDCWD, "", &metadata, AT_EMPTY_PATH) == -1);
        VERIFY(errno == EBADF);
        VERIFY(syscall(__NR_newfstatat, -1, "", &metadata, AT_EMPTY_PATH) == -1);
        VERIFY(errno == EBADF);
        VERIFY(syscall(__NR_newfstatat, pipe_fds[0], "", nullptr, AT_EMPTY_PATH) == -1);
        VERIFY(errno == EFAULT);
        VERIFY(syscall(__NR_newfstatat, AT_FDCWD, "/", &metadata, AT_EMPTY_PATH) == -1);
        VERIFY(errno == EACCES);
        VERIFY(syscall(__NR_newfstatat, AT_FDCWD, ".", &metadata, AT_EMPTY_PATH) == -1);
        VERIFY(errno == EACCES);
        VERIFY(syscall(__NR_newfstatat, AT_FDCWD, "/", &metadata, 0) == -1);
        VERIFY(errno == EACCES);
        VERIFY(syscall(__NR_newfstatat, pipe_fds[0], "", &metadata, AT_EMPTY_PATH | AT_SYMLINK_NOFOLLOW) == -1);
        VERIFY(errno == EACCES);
        VERIFY(close(pipe_fds[0]) == 0);
        VERIFY(close(pipe_fds[1]) == 0);
        _exit(0);
    }

    VERIFY(close(pipe_fds[0]) == 0);
    VERIFY(close(pipe_fds[1]) == 0);
    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}
#endif

template<typename Configure, typename Body>
static int run_with_policy(Configure configure, Body body)
{
    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0) {
        rlimit limit { 0, 0 };
        setrlimit(RLIMIT_CORE, &limit);
        MUST(Sandbox::install_no_new_privileges());
        Sandbox::SeccompPolicy policy;
        policy.allow_file_descriptor_operations();
        policy.allow_common_runtime();
        configure(policy);
        MUST(policy.install());

        body();
        _exit(0);
    }

    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    return status;
}

TEST_CASE(file_descriptor_policy_allows_open_file_description_queries)
{
    auto body = [] {
        int descriptors[2];
        VERIFY(pipe(descriptors) == 0);
        auto result = fcntl(descriptors[0], F_DUPFD_QUERY, descriptors[0]);
        if (result == -1) {
            // Kernels before Linux 6.10 don't implement F_DUPFD_QUERY.
            VERIFY(errno == EINVAL);
            return;
        }
        VERIFY(result == 1);
        VERIFY(fcntl(descriptors[0], F_DUPFD_QUERY, descriptors[1]) == 0);
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(file_descriptor_policy_answers_both_terminal_queries_isatty_makes)
{
    auto body = [] {
        int descriptors[2];
        VERIFY(pipe(descriptors) == 0);
        termios attributes {};
        VERIFY(ioctl(descriptors[0], TCGETS, &attributes) == -1);
        VERIFY(errno == ENOTTY);
        winsize size {};
        VERIFY(ioctl(descriptors[0], TIOCGWINSZ, &size) == -1);
        VERIFY(errno == ENOTTY);
        VERIFY(!isatty(descriptors[0]));
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

#ifdef __NR_pwritev2
#    ifndef RWF_NOAPPEND
#        define RWF_NOAPPEND 0x00000020
#    endif

TEST_CASE(file_descriptor_policy_sends_pwritev2_to_the_pwrite64_fallback)
{
    char path[] = "/tmp/ladybird-pwritev2-XXXXXX";
    int fd = mkstemp(path);
    VERIFY(fd >= 0);
    VERIFY(unlink(path) == 0);

    auto body = [&] {
        char byte = 'x';
        iovec io { .iov_base = &byte, .iov_len = 1 };
        VERIFY(syscall(__NR_pwritev2, fd, &io, 1, 4, 0, RWF_NOAPPEND) == -1);
        VERIFY(errno == ENOSYS);
        VERIFY(pwrite(fd, &byte, 1, 4) == 1);
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    struct stat metadata {};
    VERIFY(fstat(fd, &metadata) == 0);
    EXPECT_EQ(metadata.st_size, 5);
    VERIFY(close(fd) == 0);
}
#endif

#ifdef __NR_lstat
TEST_CASE(filesystem_metadata_policy_answers_the_lstat_musl_makes)
{
    char directory[] = "/tmp/ladybird-lstat-XXXXXX";
    VERIFY(mkdtemp(directory));
    auto link = ByteString::formatted("{}/link", directory);
    VERIFY(symlink("missing", link.characters()) == 0);
    auto missing = ByteString::formatted("{}/missing", directory);

    auto status = run_with_policy(
        [](auto& policy) { policy.allow_filesystem_metadata_queries(); },
        [&] {
            struct stat metadata {};
            VERIFY(syscall(__NR_lstat, link.characters(), &metadata) == 0);
            VERIFY(S_ISLNK(metadata.st_mode));
            VERIFY(syscall(__NR_lstat, missing.characters(), &metadata) == -1);
            VERIFY(errno == ENOENT);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    VERIFY(unlink(link.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}
#endif

#ifdef __NR_pipe
TEST_CASE(file_descriptor_policy_answers_the_pipe_musl_makes)
{
    auto body = [] {
        int descriptors[2];
        VERIFY(syscall(__NR_pipe, descriptors) == 0);
        VERIFY(write(descriptors[1], "x", 1) == 1);
        char byte = 0;
        VERIFY(read(descriptors[0], &byte, 1) == 1 && byte == 'x');
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}
#endif

TEST_CASE(runtime_policy_refuses_other_processes_and_resource_limit_changes)
{
    auto parent = getpid();
    auto body = [&] {
        rlimit limit {};
        VERIFY(getrlimit(RLIMIT_NOFILE, &limit) == 0);
        VERIFY(syscall(__NR_prlimit64, getpid(), RLIMIT_NOFILE, nullptr, &limit) == 0);
        VERIFY(syscall(__NR_prlimit64, parent, RLIMIT_NOFILE, nullptr, &limit) == -1);
        VERIFY(errno == EPERM);
        VERIFY(syscall(__NR_prlimit64, parent, RLIMIT_NOFILE, &limit, nullptr) == -1);
        VERIFY(errno == EPERM);
        VERIFY(syscall(__NR_prlimit64, 0, RLIMIT_NOFILE, &limit, nullptr) == -1);
        VERIFY(errno == EPERM);
        VERIFY(syscall(__NR_prlimit64, 0, RLIMIT_NOFILE, reinterpret_cast<void*>(1ULL << 32), nullptr) == -1);
        VERIFY(errno == EPERM);

        // Signal 0 checks permission without delivering a signal to the test runner.
        VERIFY(syscall(__NR_tgkill, parent, parent, 0) == -1);
        VERIFY(errno == EPERM);
        VERIFY(syscall(__NR_tgkill, getpid(), syscall(__NR_gettid), 0) == 0);
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(runtime_policy_allows_thread_self_signals)
{
    auto body = [] {
        VERIFY(signal(SIGUSR1, [](int) { }) != SIG_ERR);
        pthread_t thread;
        VERIFY(pthread_create(&thread, nullptr, [](void*) -> void* {
            VERIFY(pthread_kill(pthread_self(), SIGUSR1) == 0);
            return nullptr; }, nullptr) == 0);
        VERIFY(pthread_join(thread, nullptr) == 0);
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

#ifdef __NR_tkill
static Atomic<int> s_signals_received;

TEST_CASE(runtime_policy_sends_tkill_only_within_the_process)
{
    // A process outside the sandbox, whose ID is also its main thread's ID.
    auto outsider = fork();
    VERIFY(outsider >= 0);
    if (outsider == 0) {
        pause();
        _exit(0);
    }

    auto body = [&] {
        VERIFY(signal(SIGUSR1, [](int) { s_signals_received++; }) != SIG_ERR);
        pthread_t thread;
        VERIFY(pthread_create(&thread, nullptr, [](void*) -> void* {
            VERIFY(syscall(__NR_tkill, gettid(), SIGUSR1) == 0);
            return nullptr; }, nullptr) == 0);
        VERIFY(pthread_join(thread, nullptr) == 0);
        VERIFY(s_signals_received == 1);

#    if !defined(AK_LIBC_GLIBC)
        // musl's raise() makes its tkill() with every signal blocked, SIGSYS included.
        sigset_t all_signals;
        sigfillset(&all_signals);
        VERIFY(pthread_sigmask(SIG_BLOCK, &all_signals, nullptr) == 0);
        VERIFY(syscall(__NR_tkill, gettid(), SIGUSR1) == 0);
        VERIFY(pthread_sigmask(SIG_UNBLOCK, &all_signals, nullptr) == 0);
        VERIFY(s_signals_received == 2);
#    endif

        VERIFY(syscall(__NR_tkill, outsider, SIGKILL) == -1);
        VERIFY(errno == ESRCH);
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    int outsider_status = 0;
    EXPECT_EQ(waitpid(outsider, &outsider_status, WNOHANG), 0);
    VERIFY(kill(outsider, SIGKILL) == 0);
    VERIFY(waitpid(outsider, &outsider_status, 0) == outsider);
}
#endif

#ifdef __NR_tkill
static Atomic<int> s_signals_received_with_the_signal_policy_alone;

TEST_CASE(signal_policy_alone_sends_tkill_within_the_process)
{
    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0) {
        rlimit limit { 0, 0 };
        setrlimit(RLIMIT_CORE, &limit);
        // A forked child's only thread has the process's ID as its thread ID.
        auto tid = getpid();
        MUST(Sandbox::install_no_new_privileges());
        Sandbox::SeccompPolicy policy;
        policy.allow_signals();
        policy.allow_exit();
        MUST(policy.install());

        VERIFY(signal(SIGUSR1, [](int) { s_signals_received_with_the_signal_policy_alone++; }) != SIG_ERR);
        VERIFY(syscall(__NR_tkill, tid, SIGUSR1) == 0);
        VERIFY(s_signals_received_with_the_signal_policy_alone == 1);

        // The crash handler re-raises a fatal signal at the thread it found with gettid().
        VERIFY(syscall(__NR_gettid) == tid);
        _exit(0);
    }

    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}
#endif

TEST_CASE(runtime_policy_limits_prctl_operations)
{
    auto body = [] {
        VERIFY(prctl(PR_SET_NAME, "sandbox-test", 0ul, 0ul, 0ul) == 0);
        char name[16] {};
        VERIFY(prctl(PR_GET_NAME, name, 0ul, 0ul, 0ul) == 0);
        VERIFY(strcmp(name, "sandbox-test") == 0);
        VERIFY(prctl(PR_CAPBSET_READ, 0ul, 0ul, 0ul, 0ul) >= 0);
        VERIFY(prctl(PR_SET_DUMPABLE, 0ul, 0ul, 0ul, 0ul) == -1);
        VERIFY(errno == EPERM);
        VERIFY(prctl(PR_SET_PDEATHSIG, SIGKILL, 0ul, 0ul, 0ul) == -1);
        VERIFY(errno == EPERM);
        VERIFY(prctl(PR_SET_PTRACER, PR_SET_PTRACER_ANY, 0ul, 0ul, 0ul) == -1);
        VERIFY(errno == EPERM);
#if defined(PR_SET_VMA) && defined(PR_SET_VMA_ANON_NAME)
        auto page_size = static_cast<size_t>(sysconf(_SC_PAGESIZE));
        auto* mapping = mmap(nullptr, page_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
        VERIFY(mapping != MAP_FAILED);
        auto result = prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME, mapping, page_size, "sandbox-test");
        // Older kernels do not implement anonymous mapping names.
        VERIFY(result == 0 || (result == -1 && errno == EINVAL));
        VERIFY(munmap(mapping, page_size) == 0);
        VERIFY(prctl(PR_SET_VMA, PR_SET_VMA_ANON_NAME + 1, 0ul, 0ul, 0ul) == -1);
        VERIFY(errno == EPERM);
#endif
    };
    auto status = run_with_policy([](auto&) { }, body);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(process_creation_policy_allows_parent_death_signal)
{
    auto status = run_with_policy(
        [](auto& policy) { policy.allow_process_creation(); },
        [] {
            VERIFY(prctl(PR_SET_PDEATHSIG, SIGKILL, 0ul, 0ul, 0ul) == 0);
            VERIFY(prctl(PR_SET_PDEATHSIG, SIGUSR1, 0ul, 0ul, 0ul) == -1);
            VERIFY(errno == EPERM);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(filesystem_metadata_policy_answers_the_statvfs_that_mesa_uses)
{
    // Mesa calls statvfs() on its shader cache directory while a GPU driver starts up, and glibc implements it
    // with the statfs syscall.
    auto status = run_with_policy(
        [](auto& policy) { policy.allow_filesystem_metadata_queries(); },
        [] {
            struct statvfs metadata {};
            VERIFY(statvfs("/tmp", &metadata) == 0);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(sandbox_debugging_logs_refused_syscalls)
{
    for (auto debugging : { false, true }) {
        int fds[2];
        VERIFY(pipe(fds) == 0);
        auto status = run_with_policy(
            [&](auto& policy) {
                VERIFY(dup2(fds[1], STDERR_FILENO) == STDERR_FILENO);
                close(fds[0]);
                close(fds[1]);
                if (debugging)
                    VERIFY(setenv("LADYBIRD_SANDBOX_DEBUG", "1", 1) == 0);
                else
                    VERIFY(unsetenv("LADYBIRD_SANDBOX_DEBUG") == 0);
                policy.allow_gpu_device_operations();
            },
            [] {
                // No group asks for packet sockets or for new processes, so the end of the policy refuses them.
                VERIFY(socket(AF_PACKET, SOCK_RAW, 0) == -1);
                VERIFY(errno == EAFNOSUPPORT);
                VERIFY(syscall(__NR_clone, SIGCHLD, nullptr, nullptr, nullptr, nullptr) == -1);
                VERIFY(errno == EPERM);
                // A group's own refusal, not the end of the policy.
                VERIFY(chmod("/", 0755) == -1);
                VERIFY(errno == EPERM);
            });
        close(fds[1]);
        StringBuilder output;
        char buffer[4096];
        ssize_t received = 0;
        while ((received = read(fds[0], buffer, sizeof(buffer))) > 0)
            output.append(StringView { buffer, static_cast<size_t>(received) });
        close(fds[0]);

        EXPECT(WIFEXITED(status));
        if (WIFEXITED(status))
            EXPECT_EQ(WEXITSTATUS(status), 0);
        auto log = output.string_view();
        if (!debugging) {
            EXPECT(!log.contains("Sandbox refusal"sv));
            continue;
        }
        EXPECT(log.contains("for syscall socket ("sv));
        EXPECT(log.contains("for syscall clone ("sv));
        EXPECT(log.contains("for syscall chmod ("sv) || log.contains("for syscall fchmodat ("sv) || log.contains("for syscall fchmodat2 ("sv));
    }
}

TEST_CASE(gpu_policy_allows_graphics_ioctl_families)
{
    auto status = run_with_policy(
        [](auto& policy) { policy.allow_gpu_device_operations(); },
        [] {
            for (auto type : { 'd', 'b', '>', 'u', 'F', 'm' }) {
                // EBADF proves the request reached the kernel without requiring GPU hardware.
                VERIFY(ioctl(-1, _IO(type, 0), nullptr) == -1);
                VERIFY(errno == EBADF);
            }
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(gpu_policy_does_not_allow_unrelated_ioctls)
{
    for (auto request : Array<unsigned long, 3> { TIOCSTI, _IO('f', 2), _IO('X', 0) }) {
        auto status = run_with_policy(
            [](auto& policy) { policy.allow_gpu_device_operations(); },
            [&] { (void)ioctl(-1, request, nullptr); });
        EXPECT(WIFSIGNALED(status));
        if (WIFSIGNALED(status))
            EXPECT_EQ(WTERMSIG(status), SIGSYS);
    }
}

TEST_CASE(process_creation_is_refused_without_killing_the_process)
{
    // NVIDIA's EGL library calls posix_spawn() when it loads, and must see an error that it can recover from.
    auto child = fork();
    VERIFY(child >= 0);
    if (child == 0) {
        rlimit limit { 0, 0 };
        setrlimit(RLIMIT_CORE, &limit);
        MUST(Sandbox::install_no_new_privileges());
        Sandbox::SeccompPolicy policy;
        policy.allow_gpu_device_operations();
        policy.allow_file_descriptor_operations();
        policy.allow_common_runtime();
        MUST(policy.install());

        pid_t pid = 0;
        char const* arguments[] = { "/bin/true", nullptr };
        VERIFY(posix_spawn(&pid, "/bin/true", nullptr, nullptr, const_cast<char**>(arguments), nullptr) == EPERM);
        VERIFY(syscall(__NR_clone, SIGCHLD, nullptr, nullptr, nullptr, nullptr) == -1);
        VERIFY(errno == EPERM);
#ifdef __NR_fork
        VERIFY(syscall(__NR_fork) == -1);
        VERIFY(errno == EPERM);
#endif
#ifdef __NR_vfork
        VERIFY(syscall(__NR_vfork) == -1);
        VERIFY(errno == EPERM);
#endif

        pthread_t thread;
        VERIFY(pthread_create(&thread, nullptr, [](void*) -> void* { return nullptr; }, nullptr) == 0);
        VERIFY(pthread_join(thread, nullptr) == 0);
        _exit(0);
    }

    int status = 0;
    VERIFY(waitpid(child, &status, 0) == child);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(filesystem_write_policy_refuses_timestamp_changes_outside_landlock)
{
    if (syscall(__NR_landlock_create_ruleset, nullptr, 0, LANDLOCK_CREATE_RULESET_VERSION) < 1) {
        warnln("Skipping timestamp confinement test: Landlock is required");
        return;
    }

    char path[] = "/tmp/ladybird-utimensat-XXXXXX";
    auto fd = mkstemp(path);
    VERIFY(fd >= 0);
    timespec original_times[2] { { 123456789, 0 }, { 123456789, 0 } };
    VERIFY(futimens(fd, original_times) == 0);

    auto status = run_with_policy(
        [&](auto& policy) {
            VERIFY(close(fd) == 0);
            MUST(Sandbox::restrict_filesystem());
            policy.allow_filesystem_writes();
        },
        [&] {
            VERIFY(open(path, O_WRONLY) == -1);
            VERIFY(errno == EACCES);
            timespec changed_times[2] { { 987654321, 0 }, { 987654321, 0 } };
            VERIFY(utimensat(AT_FDCWD, path, changed_times, 0) == -1);
            VERIFY(errno == EPERM);
            VERIFY(utimensat(AT_FDCWD, path, nullptr, 0) == -1);
            VERIFY(errno == EPERM);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
    struct stat metadata {};
    VERIFY(fstat(fd, &metadata) == 0);
    EXPECT_EQ(metadata.st_atim.tv_sec, original_times[0].tv_sec);
    EXPECT_EQ(metadata.st_mtim.tv_sec, original_times[1].tv_sec);
    VERIFY(close(fd) == 0);
    VERIFY(unlink(path) == 0);
}

TEST_CASE(gpu_policy_refuses_path_permission_changes_without_crashing)
{
    char path[] = "/tmp/ladybird-chmod-XXXXXX";
    auto fd = mkstemp(path);
    VERIFY(fd >= 0);
    VERIFY(fchmod(fd, 0600) == 0);

    auto status = run_with_policy(
        [](auto& policy) {
            policy.allow_filesystem_writes();
            policy.allow_gpu_device_operations();
        },
        [&] {
#ifdef __NR_chmod
            VERIFY(syscall(__NR_chmod, path, 0666) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_fchmodat
            VERIFY(syscall(__NR_fchmodat, AT_FDCWD, path, 0666) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_fchmodat2
            VERIFY(syscall(__NR_fchmodat2, AT_FDCWD, path, 0666, 0) == -1);
            VERIFY(errno == EPERM);
#endif
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    struct stat metadata {};
    VERIFY(fstat(fd, &metadata) == 0);
    EXPECT_EQ(metadata.st_mode & 0777, 0600u);
    VERIFY(close(fd) == 0);
    VERIFY(unlink(path) == 0);
}

TEST_CASE(gpu_policy_refuses_device_node_creation_without_crashing)
{
    char directory[] = "/tmp/ladybird-mknod-XXXXXX";
    VERIFY(mkdtemp(directory));
    auto path = ByteString::formatted("{}/nvidiactl", directory);

    auto status = run_with_policy(
        [](auto& policy) {
            policy.allow_filesystem_writes();
            policy.allow_gpu_device_operations();
        },
        [&] {
#ifdef __NR_mknod
            VERIFY(syscall(__NR_mknod, path.characters(), S_IFCHR | 0666, makedev(195, 255)) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_mknodat
            VERIFY(syscall(__NR_mknodat, AT_FDCWD, path.characters(), S_IFCHR | 0666, makedev(195, 255)) == -1);
            VERIFY(errno == EPERM);
#endif
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    struct stat metadata {};
    EXPECT_EQ(lstat(path.characters(), &metadata), -1);
    VERIFY(rmdir(directory) == 0);
}

TEST_CASE(common_runtime_refuses_memory_locking_without_crashing)
{
    auto status = run_with_policy(
        [](auto&) { },
        [] {
            // Like libgcrypt's secure memory pool.
            auto size = 0x8000uz;
            auto* pool = mmap(nullptr, size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
            VERIFY(pool != MAP_FAILED);
#ifdef __NR_mlock
            VERIFY(syscall(__NR_mlock, pool, size) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_mlock2
            VERIFY(syscall(__NR_mlock2, pool, size, 0) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_mlockall
            VERIFY(syscall(__NR_mlockall, MCL_CURRENT) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_munlock
            VERIFY(syscall(__NR_munlock, pool, size) == -1);
            VERIFY(errno == EPERM);
#endif
#ifdef __NR_munlockall
            VERIFY(syscall(__NR_munlockall) == -1);
            VERIFY(errno == EPERM);
#endif
            VERIFY(munmap(pool, size) == 0);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

static constexpr key_t intel_media_driver_key = 'D' << 24 | 'V' << 8 | 'X';

TEST_CASE(intel_media_driver_policy_looks_up_only_the_drivers_key)
{
    auto status = run_with_policy(
        [](auto& policy) { policy.allow_intel_media_driver_ipc(); },
        [] {
            VERIFY(semget(intel_media_driver_key, 1, 0) >= 0 || errno == ENOENT);
            VERIFY(shmget(intel_media_driver_key, 0, 0) >= 0 || errno == ENOENT);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    status = run_with_policy(
        [](auto& policy) { policy.allow_intel_media_driver_ipc(); },
        [] { (void)semget(intel_media_driver_key + 1, 1, 0); });
    EXPECT(WIFSIGNALED(status));
    if (WIFSIGNALED(status))
        EXPECT_EQ(WTERMSIG(status), SIGSYS);

    status = run_with_policy(
        [](auto& policy) { policy.allow_intel_media_driver_ipc(); },
        [] { (void)shmget(intel_media_driver_key + 1, 0, 0); });
    EXPECT(WIFSIGNALED(status));
    if (WIFSIGNALED(status))
        EXPECT_EQ(WTERMSIG(status), SIGSYS);
}

TEST_CASE(intel_media_driver_policy_allows_what_the_driver_does_with_its_semaphore_and_segment)
{
    // The policy lets only the driver's key be looked up, so the semaphore and segment are made beforehand.
    auto semaphore = semget(IPC_PRIVATE, 1, 0600);
    VERIFY(semaphore >= 0);
    auto segment = shmget(IPC_PRIVATE, 4096, 0600);
    VERIFY(segment >= 0);

    auto status = run_with_policy(
        [](auto& policy) { policy.allow_intel_media_driver_ipc(); },
        [semaphore, segment] {
            VERIFY(semctl(semaphore, 0, SETVAL, 0) == 0);
            semid_ds semaphore_status {};
            VERIFY(semctl(semaphore, 0, IPC_STAT, &semaphore_status) == 0);

            sembuf lock[2] {};
            lock[1].sem_op = 1;
            lock[1].sem_flg = SEM_UNDO;
            VERIFY(syscall(__NR_semop, semaphore, lock, 2) == 0);

            auto* memory = shmat(segment, nullptr, 0);
            VERIFY(memory != reinterpret_cast<void*>(-1));
            shmid_ds segment_status {};
            VERIFY(shmctl(segment, IPC_STAT, &segment_status) == 0);
            VERIFY(segment_status.shm_nattch == 1);
            VERIFY(shmdt(memory) == 0);
            VERIFY(shmctl(segment, IPC_RMID, nullptr) == 0);

            sembuf unlock {};
            unlock.sem_op = -1;
            unlock.sem_flg = SEM_UNDO;
            VERIFY(syscall(__NR_semtimedop, semaphore, &unlock, 1, nullptr) == 0);
            VERIFY(semctl(semaphore, 0, GETZCNT) == 0);
            VERIFY(semctl(semaphore, 0, IPC_RMID) == 0);
        });

    (void)shmctl(segment, IPC_RMID, nullptr);
    (void)semctl(semaphore, 0, IPC_RMID);
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(intel_media_driver_policy_refuses_other_semaphore_and_shared_memory_commands)
{
    for (auto command : { IPC_SET, IPC_INFO, SEM_STAT, GETALL }) {
        auto status = run_with_policy(
            [](auto& policy) { policy.allow_intel_media_driver_ipc(); },
            [command] { (void)syscall(__NR_semctl, -1, 0, command, 0); });
        EXPECT(WIFSIGNALED(status));
        if (WIFSIGNALED(status))
            EXPECT_EQ(WTERMSIG(status), SIGSYS);
    }
    for (auto command : { IPC_SET, IPC_INFO, SHM_STAT, SHM_LOCK }) {
        auto status = run_with_policy(
            [](auto& policy) { policy.allow_intel_media_driver_ipc(); },
            [command] { (void)syscall(__NR_shmctl, -1, command, 0); });
        EXPECT(WIFSIGNALED(status));
        if (WIFSIGNALED(status))
            EXPECT_EQ(WTERMSIG(status), SIGSYS);
    }
}

TEST_CASE(readonly_open_policy_accepts_the_flags_opendir_and_libpulse_use)
{
    char path[] = "/tmp/ladybird-readonly-open-XXXXXX";
    auto fd = mkstemp(path);
    VERIFY(fd >= 0);
    VERIFY(close(fd) == 0);

    auto status = run_with_policy(
        [](auto& policy) {
            policy.allow_readonly_file_opens();
        },
        [&] {
            auto* directory = opendir("/tmp");
            VERIFY(directory);
            VERIFY(closedir(directory) == 0);
            auto cookie = open(path, O_RDONLY | O_NOCTTY | O_CLOEXEC);
            VERIFY(cookie >= 0);
            VERIFY(close(cookie) == 0);
            auto runtime_directory = open("/tmp", O_RDONLY | O_NOCTTY | O_NOFOLLOW | O_CLOEXEC);
            VERIFY(runtime_directory >= 0);
            VERIFY(close(runtime_directory) == 0);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    status = run_with_policy(
        [](auto& policy) {
            policy.allow_readonly_file_opens();
        },
        [&] {
            (void)open(path, O_WRONLY | O_CLOEXEC);
        });
    EXPECT(WIFSIGNALED(status));
    if (WIFSIGNALED(status))
        EXPECT_EQ(WTERMSIG(status), SIGSYS);

    VERIFY(unlink(path) == 0);
}

TEST_CASE(pulseaudio_client_policy_allows_directory_creation_and_record_locks)
{
    bool has_landlock = syscall(__NR_landlock_create_ruleset, nullptr, 0, LANDLOCK_CREATE_RULESET_VERSION) >= 1;

    char existing_directory[] = "/tmp/ladybird-pulse-runtime-XXXXXX";
    VERIFY(mkdtemp(existing_directory));
    auto new_directory = ByteString::formatted("{}/new", existing_directory);
    char cookie_path[] = "/tmp/ladybird-pulse-cookie-XXXXXX";
    auto cookie = mkstemp(cookie_path);
    VERIFY(cookie >= 0);

    auto status = run_with_policy(
        [&](auto& policy) {
            if (has_landlock)
                MUST(Sandbox::restrict_filesystem());
            policy.allow_pulseaudio_client_file_operations();
        },
        [&] {
            VERIFY(mkdir(existing_directory, 0700) == -1);
            VERIFY(errno == EEXIST);
            if (has_landlock) {
                VERIFY(mkdir(new_directory.characters(), 0700) == -1);
                VERIFY(errno == EACCES);
            }

            flock lock {};
            lock.l_type = F_RDLCK;
            lock.l_whence = SEEK_SET;
            VERIFY(fcntl(cookie, F_SETLKW, &lock) == 0);
            lock.l_type = F_UNLCK;
            VERIFY(fcntl(cookie, F_SETLKW, &lock) == 0);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    status = run_with_policy(
        [](auto&) { },
        [&] {
            (void)mkdir(existing_directory, 0700);
        });
    EXPECT(WIFSIGNALED(status));
    if (WIFSIGNALED(status))
        EXPECT_EQ(WTERMSIG(status), SIGSYS);

    VERIFY(close(cookie) == 0);
    VERIFY(unlink(cookie_path) == 0);
    VERIFY(rmdir(existing_directory) == 0);
}

// A first run has no cookie yet: libpulse tries to create one, and removes the directory it made for it when that
// fails. Both have to fail or succeed as plain calls, since libpulse carries on without a cookie.
TEST_CASE(pulseaudio_client_policy_refuses_cookie_creation_and_allows_directory_removal)
{
    char directory[] = "/tmp/ladybird-pulse-config-XXXXXX";
    VERIFY(mkdtemp(directory));
    auto cookie_path = ByteString::formatted("{}/cookie", directory);
    auto made_directory = ByteString::formatted("{}/made", directory);
    VERIFY(mkdir(made_directory.characters(), 0700) == 0);

    auto status = run_with_policy(
        [](auto& policy) {
            policy.allow_readonly_file_opens();
            policy.allow_pulseaudio_client_file_operations();
        },
        [&] {
            VERIFY(open(cookie_path.characters(), O_RDWR | O_CREAT | O_CLOEXEC, 0600) == -1);
            VERIFY(errno == EACCES);
            VERIFY(open(cookie_path.characters(), O_RDONLY | O_CLOEXEC) == -1);
            VERIFY(errno == ENOENT);
            VERIFY(unlinkat(AT_FDCWD, made_directory.characters(), AT_REMOVEDIR) == 0);
            VERIFY(mkdir(made_directory.characters(), 0700) == 0);
            VERIFY(rmdir(made_directory.characters()) == 0);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    (void)rmdir(made_directory.characters());
    VERIFY(rmdir(directory) == 0);
}

// A domain that no group asked for fails cleanly, so the child survives and sees the error.
template<typename Configure>
static void expect_socket_domain_is_refused(Configure configure, int domain)
{
    auto status = run_with_policy(configure, [domain] {
        VERIFY(socket(domain, SOCK_STREAM, 0) == -1);
        VERIFY(errno == EAFNOSUPPORT);
    });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

// Whether a domain works at all is settled out here, outside the sandbox. A kernel built without
// IPv6 refuses AF_INET6 with the same EAFNOSUPPORT the policy uses, so without this the check would
// pass just as happily when the policy refused the domain it was supposed to permit.
template<typename Configure>
static void expect_socket_domain_is_allowed(Configure configure, int domain, int type, int protocol)
{
    auto supported = socket(domain, type, protocol);
    if (supported < 0)
        return;
    VERIFY(close(supported) == 0);

    auto status = run_with_policy(configure, [domain, type, protocol] {
        auto fd = socket(domain, type, protocol);
        VERIFY(fd >= 0);
        VERIFY(close(fd) == 0);
    });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

#ifdef __NR_close_range
TEST_CASE(process_creation_policy_lets_a_child_close_undeclared_descriptors)
{
    // What Core::Process::spawn() does in the child, just before exec().
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) { policy.allow_process_creation(); },
        [] {
            VERIFY(syscall(__NR_close_range, 1000, ~0U, 0) == 0);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}
#endif

TEST_CASE(ipc_policy_serves_descriptors_the_browser_already_handed_over)
{
    // Made out here and inherited through fork(), which is how a helper comes by the channel the
    // Browser minted for it.
    int handed_over[2];
    VERIFY(socketpair(AF_UNIX, SOCK_STREAM, 0, handed_over) == 0);

    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) { policy.allow_ipc(); },
        [&handed_over] {
            char byte = 'k';
            VERIFY(send(handed_over[0], &byte, 1, 0) == 1);
            VERIFY(recv(handed_over[1], &byte, 1, 0) == 1);
            VERIFY(byte == 'k');
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    VERIFY(close(handed_over[0]) == 0);
    VERIFY(close(handed_over[1]) == 0);
}

TEST_CASE(ipc_policy_alone_does_not_pair_sockets)
{
    // A helper that only uses the channels the Browser handed it has no reason to make sockets of any kind.
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) { policy.allow_ipc(); },
        [] {
            int fds[2];
            (void)socketpair(AF_UNIX, SOCK_STREAM, 0, fds);
        });

    EXPECT(WIFSIGNALED(status));
    if (WIFSIGNALED(status))
        EXPECT_EQ(WTERMSIG(status), SIGSYS);
}

TEST_CASE(socket_pair_policy_lets_a_process_pair_sockets_with_itself)
{
    // LibIPC makes a pair inside a helper whenever it hands one end to another process, so this has
    // to keep working even though creating any other kind of socket does not.
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.allow_socket_pairs();
        },
        [] {
            for (auto type : { SOCK_STREAM, SOCK_SEQPACKET }) {
                for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
                    int fds[2];
                    VERIFY(socketpair(AF_UNIX, type | flags, 0, fds) == 0);

                    char byte = 'k';
                    VERIFY(send(fds[0], &byte, 1, 0) == 1);
                    VERIFY(recv(fds[1], &byte, 1, 0) == 1);
                    VERIFY(byte == 'k');

                    VERIFY(close(fds[0]) == 0);
                    VERIFY(close(fds[1]) == 0);
                }
            }
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(socket_pair_policy_refuses_datagram_socketpairs)
{
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.allow_socket_pairs();
        },
        [] {
            for (auto type : Array<int, 3> { SOCK_DGRAM, SOCK_RAW, SOCK_STREAM | 0x100 }) {
                for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
                    int fds[2];
                    VERIFY(socketpair(AF_UNIX, type | flags, 0, fds) == -1);
                    VERIFY(errno == ESOCKTNOSUPPORT);
                }
            }
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(socket_pair_policy_refuses_socketpairs_outside_the_unix_domain)
{
    // Unfiltered, each of these fails with another error, after the kernel has gone into the domain.
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.allow_socket_pairs();
        },
        [] {
            for (auto domain : Array<int, 4> { AF_INET, AF_INET6, AF_NETLINK, AF_PACKET }) {
                for (auto type : Array<int, 2> { SOCK_STREAM, SOCK_SEQPACKET }) {
                    int fds[2];
                    VERIFY(socketpair(domain, type, 0, fds) == -1);
                    VERIFY(errno == EAFNOSUPPORT);
                }
            }
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(ipc_policy_refuses_addressed_datagrams)
{
    char directory_template[] = "/tmp/ladybird-datagram-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);
    auto path = ByteString::formatted("{}/socket", directory);

    for (bool abstract : { false, true }) {
        sockaddr_un address {};
        address.sun_family = AF_UNIX;
        memcpy(address.sun_path, path.characters(), path.length());
        if (abstract)
            address.sun_path[0] = '\0';

        auto receiver = socket(AF_UNIX, SOCK_DGRAM | SOCK_NONBLOCK, 0);
        VERIFY(receiver >= 0);
        VERIFY(bind(receiver, reinterpret_cast<sockaddr*>(&address), sizeof(address)) == 0);

        // Inherit a datagram socketpair to test sendto() independently of the creation restrictions.
        int sender[2];
        VERIFY(socketpair(AF_UNIX, SOCK_DGRAM, 0, sender) == 0);
        VERIFY(sendto(sender[0], "k", 1, 0, reinterpret_cast<sockaddr*>(&address), sizeof(address)) == 1);
        char byte = 0;
        VERIFY(recv(receiver, &byte, 1, 0) == 1);
        VERIFY(byte == 'k');

        auto status = run_with_policy(
            [](Sandbox::SeccompPolicy& policy) { policy.allow_ipc(); },
            [&] {
                VERIFY(sendto(sender[0], "k", 1, 0, reinterpret_cast<sockaddr*>(&address), sizeof(address)) == -1);
                VERIFY(errno == EPERM);

                // A pointer with a zero low word must not pass the null destination check.
                VERIFY(sendto(sender[0], "k", 1, 0, reinterpret_cast<sockaddr*>(1ULL << 32), sizeof(address)) == -1);
                VERIFY(errno == EPERM);
            });

        EXPECT(WIFEXITED(status));
        if (WIFEXITED(status))
            EXPECT_EQ(WEXITSTATUS(status), 0);

        // The child has exited, so no send is pending and this needs no timeout.
        EXPECT_EQ(recv(receiver, &byte, 1, 0), -1);
        EXPECT_EQ(errno, EAGAIN);
        VERIFY(close(sender[0]) == 0);
        VERIFY(close(sender[1]) == 0);
        VERIFY(close(receiver) == 0);
    }

    VERIFY(unlink(path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}

TEST_CASE(brokered_socket_creation_refuses_datagrams_before_contacting_the_broker)
{
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            Sandbox::set_connect_broker_fd(-1);
            policy.allow_ipc();
            policy.broker_unix_socket_connections();
        },
        [] {
            for (auto type : Array<int, 3> { SOCK_DGRAM, SOCK_RAW, SOCK_STREAM | 0x100 }) {
                for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
                    VERIFY(socket(AF_UNIX, type | flags, 0) == -1);
                    VERIFY(errno == ESOCKTNOSUPPORT);
                }
            }
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(ipc_policy_refuses_to_create_sockets)
{
    expect_socket_domain_is_refused([](Sandbox::SeccompPolicy& policy) { policy.allow_ipc(); }, AF_UNIX);
    expect_socket_domain_is_refused([](Sandbox::SeccompPolicy& policy) { policy.allow_ipc(); }, AF_INET);
}

TEST_CASE(ipc_policy_refuses_socket_options_that_reach_into_the_kernel)
{
    int handed_over[2];
    VERIFY(socketpair(AF_UNIX, SOCK_STREAM, 0, handed_over) == 0);

    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) { policy.allow_ipc(); },
        [&handed_over] {
            // LibIPC sizes its buffers, and that has to keep working.
            int buffer_size = 64 * KiB;
            VERIFY(setsockopt(handed_over[0], SOL_SOCKET, SO_SNDBUF, &buffer_size, sizeof(buffer_size)) == 0);
            VERIFY(setsockopt(handed_over[0], SOL_SOCKET, SO_RCVBUF, &buffer_size, sizeof(buffer_size)) == 0);
            int error = 0;
            socklen_t error_size = sizeof(error);
            VERIFY(getsockopt(handed_over[0], SOL_SOCKET, SO_ERROR, &error, &error_size) == 0);

            // A classic BPF program that accepts every packet. The kernel would take it, if we let it.
            sock_filter accept_all[] = { BPF_STMT(BPF_RET | BPF_K, 0xffffffff) };
            sock_fprog program { .len = 1, .filter = accept_all };
            for (int option : { SO_ATTACH_FILTER, SO_ATTACH_REUSEPORT_CBPF }) {
                VERIFY(setsockopt(handed_over[0], SOL_SOCKET, option, &program, sizeof(program)) == -1);
                VERIFY(errno == EPERM);
            }
            int bpf_fd = -1;
            for (int option : { SO_ATTACH_BPF, SO_ATTACH_REUSEPORT_EBPF }) {
                VERIFY(setsockopt(handed_over[0], SOL_SOCKET, option, &bpf_fd, sizeof(bpf_fd)) == -1);
                VERIFY(errno == EPERM);
            }
            int one = 1;
            for (int option : { SO_LOCK_FILTER, SO_DETACH_FILTER }) {
                VERIFY(setsockopt(handed_over[0], SOL_SOCKET, option, &one, sizeof(one)) == -1);
                VERIFY(errno == EPERM);
            }

            // Options that only the audio connection needs are not part of this group.
            VERIFY(setsockopt(handed_over[0], SOL_SOCKET, SO_PASSCRED, &one, sizeof(one)) == -1);
            VERIFY(errno == EPERM);

            sock_filter filter[1] {};
            socklen_t filter_size = sizeof(filter);
            VERIFY(getsockopt(handed_over[0], SOL_SOCKET, SO_GET_FILTER, filter, &filter_size) == -1);
            VERIFY(errno == EPERM);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    VERIFY(close(handed_over[0]) == 0);
    VERIFY(close(handed_over[1]) == 0);
}

TEST_CASE(brokered_connections_accept_the_options_that_libpulse_sets)
{
    int handed_over[2];
    VERIFY(socketpair(AF_UNIX, SOCK_STREAM, 0, handed_over) == 0);

    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.broker_unix_socket_connections();
        },
        [&handed_over] {
            int one = 1;
            VERIFY(setsockopt(handed_over[0], SOL_SOCKET, SO_PASSCRED, &one, sizeof(one)) == 0);
            int priority = 6;
            VERIFY(setsockopt(handed_over[0], SOL_SOCKET, SO_PRIORITY, &priority, sizeof(priority)) == 0);

            sock_filter accept_all[] = { BPF_STMT(BPF_RET | BPF_K, 0xffffffff) };
            sock_fprog program { .len = 1, .filter = accept_all };
            VERIFY(setsockopt(handed_over[0], SOL_SOCKET, SO_ATTACH_FILTER, &program, sizeof(program)) == -1);
            VERIFY(errno == EPERM);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    VERIFY(close(handed_over[0]) == 0);
    VERIFY(close(handed_over[1]) == 0);
}

TEST_CASE(brokered_unix_socket_connections_refuse_every_other_domain)
{
    auto configure = [](Sandbox::SeccompPolicy& policy) {
        policy.allow_ipc();
        policy.broker_unix_socket_connections();
    };

    // The caller gets no socket of its own, so without a broker to make one there is nothing to
    // hand back. That is an error rather than a death: a renderer started without a broker should
    // lose audio, not fall over.
    auto status = run_with_policy(configure, [] {
        VERIFY(socket(AF_UNIX, SOCK_STREAM, 0) == -1);
        VERIFY(errno == EACCES);
    });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    // Any other domain is refused before a broker would come into it.
    expect_socket_domain_is_refused(configure, AF_INET);
}

TEST_CASE(network_policy_allows_only_the_internet_socket_options_we_use)
{
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.allow_network();
        },
        [] {
            int one = 1;
            auto tcp_socket = socket(AF_INET, SOCK_STREAM, 0);
            VERIFY(tcp_socket >= 0);
            VERIFY(setsockopt(tcp_socket, IPPROTO_TCP, TCP_NODELAY, &one, sizeof(one)) == 0);
            // Attaching an upper layer protocol loads kernel code, such as kTLS.
            VERIFY(setsockopt(tcp_socket, IPPROTO_TCP, TCP_ULP, "tls", 3) == -1);
            VERIFY(errno == EPERM);

            auto udp_socket = socket(AF_INET, SOCK_DGRAM, 0);
            VERIFY(udp_socket >= 0);
            VERIFY(setsockopt(udp_socket, IPPROTO_IP, IP_RECVERR, &one, sizeof(one)) == 0);
            // What libcurl sets on a QUIC socket for HTTP/3.
            int path_mtu_discovery = IP_PMTUDISC_DO;
            VERIFY(setsockopt(udp_socket, IPPROTO_IP, IP_MTU_DISCOVER, &path_mtu_discovery, sizeof(path_mtu_discovery)) == 0);
            VERIFY(setsockopt(udp_socket, IPPROTO_UDP, UDP_GRO, &one, sizeof(one)) == 0);
            sock_filter accept_all[] = { BPF_STMT(BPF_RET | BPF_K, 0xffffffff) };
            sock_fprog program { .len = 1, .filter = accept_all };
            VERIFY(setsockopt(udp_socket, SOL_SOCKET, SO_ATTACH_FILTER, &program, sizeof(program)) == -1);
            VERIFY(errno == EPERM);

            VERIFY(close(tcp_socket) == 0);
            VERIFY(close(udp_socket) == 0);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(network_policy_allows_addressed_datagrams)
{
    auto receiver = socket(AF_INET, SOCK_DGRAM | SOCK_NONBLOCK, 0);
    VERIFY(receiver >= 0);
    sockaddr_in address {};
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    VERIFY(bind(receiver, reinterpret_cast<sockaddr*>(&address), sizeof(address)) == 0);
    socklen_t address_length = sizeof(address);
    VERIFY(getsockname(receiver, reinterpret_cast<sockaddr*>(&address), &address_length) == 0);

    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.allow_network();
        },
        [&] {
            auto sender = socket(AF_INET, SOCK_DGRAM, 0);
            VERIFY(sender >= 0);
            VERIFY(sendto(sender, "k", 1, 0, reinterpret_cast<sockaddr*>(&address), address_length) == 1);
            VERIFY(close(sender) == 0);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
    char byte = 0;
    EXPECT_EQ(recv(receiver, &byte, 1, 0), 1);
    EXPECT_EQ(byte, 'k');
    VERIFY(close(receiver) == 0);
}

TEST_CASE(network_policy_limits_netlink_to_interface_enumeration)
{
    auto status = run_with_policy(
        [](auto& policy) {
            policy.allow_ipc();
            policy.allow_network();
        },
        [] {
            for (auto type : { SOCK_RAW, SOCK_DGRAM }) {
                for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
                    auto fd = socket(AF_NETLINK, type | flags, NETLINK_ROUTE);
                    VERIFY(fd >= 0);
                    VERIFY(close(fd) == 0);
                }
                for (auto protocol : { NETLINK_USERSOCK, NETLINK_AUDIT, NETLINK_KOBJECT_UEVENT, NETLINK_GENERIC }) {
                    VERIFY(socket(AF_NETLINK, type, protocol) == -1);
                    VERIFY(errno == EPERM);
                }
            }
            for (auto type : Array<int, 3> { SOCK_STREAM, SOCK_SEQPACKET, SOCK_RAW | 0x100 }) {
                VERIFY(socket(AF_NETLINK, type, NETLINK_ROUTE) == -1);
                VERIFY(errno == EPERM);
            }
            ifaddrs* interfaces = nullptr;
            VERIFY(getifaddrs(&interfaces) == 0);
            freeifaddrs(interfaces);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(network_policy_is_limited_to_internet_sockets)
{
    auto configure = [](Sandbox::SeccompPolicy& policy) {
        policy.allow_ipc();
        policy.allow_network();
    };

    for (auto domain : { AF_INET, AF_INET6 }) {
        for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
            for (auto protocol : Array<int, 2> { 0, IPPROTO_TCP })
                expect_socket_domain_is_allowed(configure, domain, SOCK_STREAM | flags, protocol);
            for (auto protocol : Array<int, 2> { 0, IPPROTO_UDP })
                expect_socket_domain_is_allowed(configure, domain, SOCK_DGRAM | flags, protocol);
        }
    }
    auto status = run_with_policy(configure, [] {
        for (auto domain : { AF_INET, AF_INET6 }) {
            for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
                for (auto protocol : Array<int, 4> { IPPROTO_ICMP, IPPROTO_ICMPV6, IPPROTO_UDPLITE, IPPROTO_TCP }) {
                    VERIFY(socket(domain, SOCK_DGRAM | flags, protocol) == -1);
                    VERIFY(errno == EPERM);
                }
                for (auto type : { SOCK_RAW, SOCK_SEQPACKET }) {
                    VERIFY(socket(domain, type | flags, 0) == -1);
                    VERIFY(errno == EPERM);
                }
                VERIFY(socket(domain, SOCK_STREAM | flags, IPPROTO_UDP) == -1);
                VERIFY(errno == EPERM);
            }
        }
    });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
    expect_socket_domain_is_allowed(configure, AF_NETLINK, SOCK_RAW, 0);
    expect_socket_domain_is_refused(configure, AF_UNIX);
}

TEST_CASE(network_policy_leaves_other_socket_domains_to_later_groups)
{
    // Without a broker to answer, a brokered socket() fails with EACCES. Getting that rather than
    // EAFNOSUPPORT shows that the request came through the network group to the broker.
    auto status = run_with_policy(
        [](Sandbox::SeccompPolicy& policy) {
            policy.allow_ipc();
            policy.allow_network();
            policy.broker_unix_socket_connections();
        },
        [] {
            VERIFY(socket(AF_UNIX, SOCK_STREAM, 0) == -1);
            VERIFY(errno == EACCES);
        });
    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);
}

TEST_CASE(network_policy_refuses_incoming_connections)
{
    auto listener = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    VERIFY(listener >= 0);
    sockaddr_in address {};
    address.sin_family = AF_INET;
    address.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    VERIFY(bind(listener, reinterpret_cast<sockaddr*>(&address), sizeof(address)) == 0);
    VERIFY(listen(listener, 1) == 0);

    auto configure = [](Sandbox::SeccompPolicy& policy) {
        policy.allow_ipc();
        policy.allow_network();
    };
    for (auto number : {
             SYS_listen,
#ifdef SYS_accept
             SYS_accept,
#endif
#ifdef SYS_accept4
             SYS_accept4,
#endif
         }) {
        auto status = run_with_policy(configure, [listener, number] {
            (void)syscall(number, listener, nullptr, nullptr, 0);
        });
        EXPECT(WIFSIGNALED(status));
        if (WIFSIGNALED(status))
            EXPECT_EQ(WTERMSIG(status), SIGSYS);
    }

    VERIFY(close(listener) == 0);
}

// Waits for a descriptor to become readable. The deadline is far longer than any of this work takes,
// so a slow machine cannot trip it; it is here so that a broker which never answers is reported as a
// failure instead of leaving the test to hang.
static bool wait_until_readable(int fd)
{
    static constexpr int deadline_in_milliseconds = 30'000;

    for (;;) {
        pollfd descriptor { .fd = fd, .events = POLLIN, .revents = 0 };
        auto ready = poll(&descriptor, 1, deadline_in_milliseconds);
        if (ready < 0 && errno == EINTR)
            continue;
        return ready > 0;
    }
}

static ErrorOr<int> listen_on_unix_socket(ByteString const& path)
{
    auto fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (fd < 0)
        return Error::from_syscall("socket"sv, errno);

    sockaddr_un address {};
    address.sun_family = AF_UNIX;
    VERIFY(path.length() < sizeof(address.sun_path));
    memcpy(address.sun_path, path.characters(), path.length());

    if (bind(fd, reinterpret_cast<sockaddr*>(&address), sizeof(address)) < 0)
        return Error::from_syscall("bind"sv, errno);
    if (listen(fd, 4) < 0)
        return Error::from_syscall("listen"sv, errno);
    return fd;
}

static int connect_to_unix_socket(ByteString const& path)
{
    auto fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0)
        return -1;

    sockaddr_un address {};
    address.sun_family = AF_UNIX;
    memcpy(address.sun_path, path.characters(), path.length());

    if (connect(fd, reinterpret_cast<sockaddr*>(&address), sizeof(address)) < 0) {
        close(fd);
        return -1;
    }
    return fd;
}

// A broker whose one name is the path itself, for tests about the mechanics of connecting rather than the lookup.
static NonnullOwnPtr<Sandbox::ConnectBroker> broker_for(ByteString const& path)
{
    return MUST(Sandbox::ConnectBroker::create(path, [path]() -> ErrorOr<ByteString> { return path; }));
}

TEST_CASE(the_broker_connects_only_the_name_it_was_given)
{
    char directory_template[] = "/tmp/ladybird-broker-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);

    // The helper connects to a name nothing listens on; the broker is what knows where that leads.
    auto endpoint_name = ByteString::formatted("{}/endpoint", directory);
    auto endpoint_path = ByteString::formatted("{}/daemon", directory);
    auto denied_path = ByteString::formatted("{}/denied", directory);

    auto endpoint_listener = MUST(listen_on_unix_socket(endpoint_path));
    auto denied_listener = MUST(listen_on_unix_socket(denied_path));

    auto broker = MUST(Sandbox::ConnectBroker::create(endpoint_name, [endpoint_path]() -> ErrorOr<ByteString> { return endpoint_path; }));

    auto status = run_with_policy(
        [&](Sandbox::SeccompPolicy& policy) {
            Sandbox::set_connect_broker_fd(broker->helper_fd());
            policy.allow_ipc();
            policy.broker_unix_socket_connections();
        },
        [&] {
            auto endpoint_fd = connect_to_unix_socket(endpoint_name);
            VERIFY(endpoint_fd >= 0);
            VERIFY(send(endpoint_fd, "k", 1, 0) == 1);
            VERIFY(close(endpoint_fd) == 0);

            // A listener the helper names itself is out of reach, even one that exists.
            VERIFY(connect_to_unix_socket(denied_path) == -1);
            VERIFY(connect_to_unix_socket(endpoint_path) == -1);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    VERIFY(wait_until_readable(endpoint_listener));
    auto accepted = accept4(endpoint_listener, nullptr, nullptr, SOCK_CLOEXEC);
    EXPECT(accepted >= 0);
    if (accepted >= 0) {
        char byte = 0;
        EXPECT_EQ(recv(accepted, &byte, 1, 0), 1);
        EXPECT_EQ(byte, 'k');
        VERIFY(close(accepted) == 0);
    }

    VERIFY(close(endpoint_listener) == 0);
    VERIFY(close(denied_listener) == 0);
    VERIFY(unlink(endpoint_path.characters()) == 0);
    VERIFY(unlink(denied_path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}

// Speaks the broker protocol directly, so the test controls exactly what the broker is asked and
// when. Returns the reply socket to read the answer from.
// A socket of the kind the broker hands out: AF_UNIX, not connected to anything yet.
static int make_unconnected_socket()
{
    auto fd = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    VERIFY(fd >= 0);
    return fd;
}

// Speaks the broker protocol directly, so the test controls exactly what is asked and when. A
// connect carries the socket to connect as well as the channel to answer on.
static int submit_broker_request(int helper_fd, ByteString const& path, int socket_fd, int reply_socket_buffer_size = 0)
{
    Sandbox::Detail::ConnectBrokerRequest request {};
    request.magic = Sandbox::Detail::connect_broker_magic;
    request.operation = static_cast<u32>(Sandbox::Detail::ConnectBrokerOperation::Connect);
    request.socket_domain = AF_UNIX;
    request.socket_type = SOCK_STREAM;
    request.path_length = path.length();
    memcpy(request.path, path.characters(), path.length());

    int reply_fds[2];
    VERIFY(socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, reply_fds) == 0);

    if (reply_socket_buffer_size > 0) {
        // Shrink the buffer so it can be filled, which is what a helper would do to try to make the
        // broker block while answering it.
        VERIFY(setsockopt(reply_fds[1], SOL_SOCKET, SO_SNDBUF, &reply_socket_buffer_size, sizeof(reply_socket_buffer_size)) == 0);
        VERIFY(setsockopt(reply_fds[0], SOL_SOCKET, SO_RCVBUF, &reply_socket_buffer_size, sizeof(reply_socket_buffer_size)) == 0);

        char filler[512] = {};
        while (send(reply_fds[1], filler, sizeof(filler), MSG_DONTWAIT) > 0)
            ;
    }

    int passed_fds[2] = { reply_fds[1], socket_fd };

    iovec io { .iov_base = &request, .iov_len = sizeof(request) };
    union {
        cmsghdr header;
        char space[CMSG_SPACE(2 * sizeof(int))];
    } control {};

    msghdr message {};
    message.msg_iov = &io;
    message.msg_iovlen = 1;
    message.msg_control = &control;
    message.msg_controllen = sizeof(control);

    auto* header = CMSG_FIRSTHDR(&message);
    header->cmsg_level = SOL_SOCKET;
    header->cmsg_type = SCM_RIGHTS;
    header->cmsg_len = CMSG_LEN(2 * sizeof(int));
    memcpy(CMSG_DATA(header), passed_fds, sizeof(passed_fds));

    VERIFY(sendmsg(helper_fd, &message, MSG_NOSIGNAL) == sizeof(request));
    VERIFY(close(reply_fds[1]) == 0);
    return reply_fds[0];
}

static i32 await_broker_error(int reply_fd)
{
    VERIFY(wait_until_readable(reply_fd));

    Sandbox::Detail::ConnectBrokerResponse response {};
    iovec io { .iov_base = &response, .iov_len = sizeof(response) };

    union {
        cmsghdr header;
        char space[CMSG_SPACE(sizeof(int))];
    } control {};

    msghdr message {};
    message.msg_iov = &io;
    message.msg_iovlen = 1;
    message.msg_control = &control;
    message.msg_controllen = sizeof(control);

    ssize_t received = 0;
    do {
        received = recvmsg(reply_fd, &message, MSG_CMSG_CLOEXEC);
    } while (received < 0 && errno == EINTR);

    VERIFY(received == sizeof(response));
    VERIFY(response.magic == Sandbox::Detail::connect_broker_magic);

    // A successful answer carries the connected socket. Close it here rather than leaving it to the
    // kernel, so that a test counting descriptors is counting something it fully accounts for.
    for (auto* header = CMSG_FIRSTHDR(&message); header; header = Sandbox::next_control_message_header(message, header)) {
        if (header->cmsg_level != SOL_SOCKET || header->cmsg_type != SCM_RIGHTS)
            continue;
        auto count = (header->cmsg_len - CMSG_LEN(0)) / sizeof(int);
        for (size_t i = 0; i < count; ++i) {
            int fd = -1;
            memcpy(&fd, CMSG_DATA(header) + i * sizeof(int), sizeof(fd));
            VERIFY(close(fd) == 0);
        }
    }

    return response.error;
}

TEST_CASE(the_broker_refuses_datagrams_even_without_the_seccomp_policy)
{
    auto broker = MUST(Sandbox::ConnectBroker::create(ByteString { "/unused" }, []() -> ErrorOr<ByteString> { return Error::from_string_literal("unused"); }));
    for (auto type : Array<int, 5> { SOCK_DGRAM, SOCK_RAW, SOCK_STREAM | 0x100, SOCK_STREAM, SOCK_SEQPACKET }) {
        for (auto flags : Array<int, 4> { 0, SOCK_CLOEXEC, SOCK_NONBLOCK, SOCK_CLOEXEC | SOCK_NONBLOCK }) {
            Sandbox::Detail::ConnectBrokerRequest request {};
            request.magic = Sandbox::Detail::connect_broker_magic;
            request.operation = static_cast<u32>(Sandbox::Detail::ConnectBrokerOperation::CreateSocket);
            request.socket_domain = AF_UNIX;
            request.socket_type = type | flags;

            int reply_fds[2];
            VERIFY(socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, reply_fds) == 0);
            iovec io { .iov_base = &request, .iov_len = sizeof(request) };
            union {
                cmsghdr header;
                char space[CMSG_SPACE(sizeof(int))];
            } control {};
            msghdr message {};
            message.msg_iov = &io;
            message.msg_iovlen = 1;
            message.msg_control = &control;
            message.msg_controllen = sizeof(control);
            auto* header = CMSG_FIRSTHDR(&message);
            header->cmsg_level = SOL_SOCKET;
            header->cmsg_type = SCM_RIGHTS;
            header->cmsg_len = CMSG_LEN(sizeof(int));
            memcpy(CMSG_DATA(header), &reply_fds[1], sizeof(int));

            VERIFY(sendmsg(broker->helper_fd(), &message, MSG_NOSIGNAL) == sizeof(request));
            VERIFY(close(reply_fds[1]) == 0);
            EXPECT_EQ(await_broker_error(reply_fds[0]), type == SOCK_STREAM || type == SOCK_SEQPACKET ? 0 : ESOCKTNOSUPPORT);
            VERIFY(close(reply_fds[0]) == 0);
        }
    }
}

// The broker closes the connected socket and then the reply channel, both after answering. Waiting
// for the channel to end is therefore the point at which it has finished with the request, and it
// is an event rather than an interval, so nothing here depends on how fast the machine is.
static void await_broker_finishing_with_the_request(int reply_fd)
{
    VERIFY(wait_until_readable(reply_fd));

    char byte = 0;
    ssize_t received = 0;
    do {
        received = recv(reply_fd, &byte, sizeof(byte), 0);
    } while (received < 0 && errno == EINTR);

    VERIFY(received == 0);
}

static Vector<int> fill_listener_backlog(ByteString const& path)
{
    Vector<int> fillers;
    for (int i = 0; i < 64; ++i) {
        auto fd = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
        VERIFY(fd >= 0);

        sockaddr_un address {};
        address.sun_family = AF_UNIX;
        memcpy(address.sun_path, path.characters(), path.length());

        if (connect(fd, reinterpret_cast<sockaddr*>(&address), sizeof(address)) < 0) {
            VERIFY(close(fd) == 0);
            return fillers;
        }
        fillers.append(fd);
    }
    VERIFY_NOT_REACHED();
}

TEST_CASE(a_wedged_endpoint_is_refused_rather_than_waited_on)
{
    char directory_template[] = "/tmp/ladybird-broker-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);

    auto wedged_path = ByteString::formatted("{}/wedged", directory);
    auto listener = MUST(listen_on_unix_socket(wedged_path));

    // Nothing ever accepts here. Once the backlog is full, connecting blocks rather than failing,
    // which is how a UNIX socket differs from a TCP one, and is what used to pin the broker.
    auto fillers = fill_listener_backlog(wedged_path);
    EXPECT(!fillers.is_empty());

    OwnPtr<Sandbox::ConnectBroker> broker = broker_for(wedged_path);

    auto first_socket = make_unconnected_socket();
    auto reply_fd = submit_broker_request(broker->helper_fd(), wedged_path, first_socket);
    EXPECT_EQ(await_broker_error(reply_fd), EAGAIN);
    VERIFY(close(reply_fd) == 0);
    VERIFY(close(first_socket) == 0);

    // The broker is still serving, so it did not lose its thread to that request.
    auto second_socket = make_unconnected_socket();
    auto second_reply_fd = submit_broker_request(broker->helper_fd(), wedged_path, second_socket);
    EXPECT_EQ(await_broker_error(second_reply_fd), EAGAIN);
    VERIFY(close(second_reply_fd) == 0);
    VERIFY(close(second_socket) == 0);

    broker = nullptr;

    for (auto fd : fillers)
        VERIFY(close(fd) == 0);
    VERIFY(close(listener) == 0);
    VERIFY(unlink(wedged_path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}

TEST_CASE(a_reply_socket_that_cannot_be_written_to_does_not_stall_the_broker)
{
    char directory_template[] = "/tmp/ladybird-broker-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);

    auto endpoint_path = ByteString::formatted("{}/endpoint", directory);
    auto listener = MUST(listen_on_unix_socket(endpoint_path));

    OwnPtr<Sandbox::ConnectBroker> broker = broker_for(endpoint_path);

    // A helper is free to hand over a reply socket it has already filled. The broker must give up
    // on answering it rather than hand over its thread.
    auto stalled_socket = make_unconnected_socket();
    auto stalled_reply_fd = submit_broker_request(broker->helper_fd(), endpoint_path, stalled_socket, 1024);

    // If the broker were stuck on the request above, this answer would never arrive.
    auto socket_fd = make_unconnected_socket();
    auto reply_fd = submit_broker_request(broker->helper_fd(), endpoint_path, socket_fd);
    EXPECT_EQ(await_broker_error(reply_fd), 0);

    VERIFY(close(reply_fd) == 0);
    VERIFY(close(socket_fd) == 0);
    VERIFY(close(stalled_reply_fd) == 0);
    VERIFY(close(stalled_socket) == 0);
    broker = nullptr;

    VERIFY(close(listener) == 0);
    VERIFY(unlink(endpoint_path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}

static size_t count_open_descriptors()
{
    // A directory that cannot be opened iterates as an empty one, so without these the count would
    // be zero both times and the comparison that uses it would hold without having looked at
    // anything.
    auto iterator = Core::DirIterator { "/proc/self/fd", Core::DirIterator::SkipDots };
    VERIFY(!iterator.has_error());

    size_t count = 0;
    while (iterator.has_next()) {
        (void)iterator.next_path();
        ++count;
    }

    // The standard descriptors are always there, and so is the one this iteration is using.
    VERIFY(count > 0);
    return count;
}

// A request carrying more descriptors than its operation asks for. Asking for a socket needs only
// the channel to answer on, and the control buffer has room for a second descriptor, so a helper
// can always attach one that is not wanted.
static void submit_request_with_an_unwanted_descriptor(int helper_fd)
{
    Sandbox::Detail::ConnectBrokerRequest request {};
    request.magic = Sandbox::Detail::connect_broker_magic;
    request.operation = static_cast<u32>(Sandbox::Detail::ConnectBrokerOperation::CreateSocket);
    request.socket_domain = AF_UNIX;
    request.socket_type = SOCK_STREAM;

    int reply_fds[2];
    VERIFY(socketpair(AF_UNIX, SOCK_SEQPACKET | SOCK_CLOEXEC, 0, reply_fds) == 0);

    int passed_fds[2] = { reply_fds[1], make_unconnected_socket() };

    iovec io { .iov_base = &request, .iov_len = sizeof(request) };
    union {
        cmsghdr header;
        char space[CMSG_SPACE(2 * sizeof(int))];
    } control {};

    msghdr message {};
    message.msg_iov = &io;
    message.msg_iovlen = 1;
    message.msg_control = &control;
    message.msg_controllen = sizeof(control);

    auto* header = CMSG_FIRSTHDR(&message);
    header->cmsg_level = SOL_SOCKET;
    header->cmsg_type = SCM_RIGHTS;
    header->cmsg_len = CMSG_LEN(2 * sizeof(int));
    memcpy(CMSG_DATA(header), passed_fds, sizeof(passed_fds));

    VERIFY(sendmsg(helper_fd, &message, MSG_NOSIGNAL) == sizeof(request));

    // Our own copies go away, so anything still open afterwards is the broker holding them.
    VERIFY(close(reply_fds[0]) == 0);
    VERIFY(close(reply_fds[1]) == 0);
    VERIFY(close(passed_fds[1]) == 0);
}

TEST_CASE(a_malformed_request_leaves_no_descriptors_behind_and_keeps_the_broker_serving)
{
    char directory_template[] = "/tmp/ladybird-broker-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);

    auto endpoint_path = ByteString::formatted("{}/endpoint", directory);
    auto listener = MUST(listen_on_unix_socket(endpoint_path));

    OwnPtr<Sandbox::ConnectBroker> broker = broker_for(endpoint_path);

    auto descriptors_before = count_open_descriptors();

    submit_request_with_an_unwanted_descriptor(broker->helper_fd());

    // Answering this proves the broker dealt with the request above and is still serving, which is
    // what makes the count below meaningful without waiting on the clock.
    auto socket_fd = make_unconnected_socket();
    auto reply_fd = submit_broker_request(broker->helper_fd(), endpoint_path, socket_fd);
    EXPECT_EQ(await_broker_error(reply_fd), 0);
    await_broker_finishing_with_the_request(reply_fd);
    VERIFY(close(reply_fd) == 0);
    VERIFY(close(socket_fd) == 0);

    EXPECT_EQ(count_open_descriptors(), descriptors_before);

    broker = nullptr;
    VERIFY(close(listener) == 0);
    VERIFY(unlink(endpoint_path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}

TEST_CASE(a_brokered_connection_behaves_like_a_real_one)
{
    char directory_template[] = "/tmp/ladybird-broker-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);

    auto endpoint_path = ByteString::formatted("{}/endpoint", directory);
    auto listener = MUST(listen_on_unix_socket(endpoint_path));

    // Mapped here, so the child does not need to be allowed to map anything itself. The second page
    // is unreadable, which is what lets an address be placed so that it runs off the end of the
    // first one.
    auto page_size = static_cast<size_t>(sysconf(_SC_PAGESIZE));
    auto* pages = mmap(nullptr, page_size * 2, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    VERIFY(pages != MAP_FAILED);
    VERIFY(mprotect(static_cast<char*>(pages) + page_size, page_size, PROT_NONE) == 0);

    OwnPtr<Sandbox::ConnectBroker> broker = broker_for(endpoint_path);

    auto status = run_with_policy(
        [&](Sandbox::SeccompPolicy& policy) {
            Sandbox::set_connect_broker_fd(broker->helper_fd());
            policy.allow_ipc();
            policy.broker_unix_socket_connections();
        },
        [&] {
            auto fd = socket(AF_UNIX, SOCK_STREAM, 0);
            VERIFY(fd >= 0);

            // Asked for a blocking socket, so it must be one, both before and after connecting.
            // Otherwise a later read or write fails with EAGAIN where the caller expected to wait.
            VERIFY((fcntl(fd, F_GETFL) & O_NONBLOCK) == 0);
            VERIFY((fcntl(fd, F_GETFD) & FD_CLOEXEC) == 0);

            // What libpulse does: it sets this on the socket and then connects it.
            int priority = 6;
            VERIFY(setsockopt(fd, SOL_SOCKET, SO_PRIORITY, &priority, sizeof(priority)) == 0);

            struct stat before {};
            VERIFY(fstat(fd, &before) == 0);

            sockaddr_un address {};
            address.sun_family = AF_UNIX;
            memcpy(address.sun_path, endpoint_path.characters(), endpoint_path.length());
            VERIFY(connect(fd, reinterpret_cast<sockaddr*>(&address), sizeof(address)) == 0);

            // The option the caller set before connecting still applies afterwards.
            int connected_priority = 0;
            socklen_t length = sizeof(connected_priority);
            VERIFY(getsockopt(fd, SOL_SOCKET, SO_PRIORITY, &connected_priority, &length) == 0);
            VERIFY(connected_priority == priority);

            VERIFY((fcntl(fd, F_GETFL) & O_NONBLOCK) == 0);
            VERIFY((fcntl(fd, F_GETFD) & FD_CLOEXEC) == 0);

            // And a socket that did ask for those keeps them.
            auto nonblocking_fd = socket(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0);
            VERIFY(nonblocking_fd >= 0);
            VERIFY((fcntl(nonblocking_fd, F_GETFL) & O_NONBLOCK) != 0);
            VERIFY((fcntl(nonblocking_fd, F_GETFD) & FD_CLOEXEC) != 0);
            VERIFY(close(nonblocking_fd) == 0);

            // And it is still the same open file, not a replacement wearing the same number.
            struct stat after {};
            VERIFY(fstat(fd, &after) == 0);
            VERIFY(after.st_ino == before.st_ino);
            VERIFY(after.st_dev == before.st_dev);
            VERIFY(close(fd) == 0);

            // An address the caller cannot read is an error, not a crash. The real syscall reports
            // EFAULT for both of these, and so must anything standing in for it.
            auto bad_fd = socket(AF_UNIX, SOCK_STREAM, 0);
            VERIFY(bad_fd >= 0);

            errno = 0;
            VERIFY(connect(bad_fd, reinterpret_cast<sockaddr*>(1), sizeof(sockaddr_un)) == -1);
            VERIFY(errno == EFAULT);

            // Starts on a readable page and runs off the end of it.
            auto* straddling = static_cast<char*>(pages) + page_size - 4;
            errno = 0;
            VERIFY(connect(bad_fd, reinterpret_cast<sockaddr*>(straddling), sizeof(sockaddr_un)) == -1);
            VERIFY(errno == EFAULT);

            VERIFY(close(bad_fd) == 0);
        });

    EXPECT(WIFEXITED(status));
    if (WIFEXITED(status))
        EXPECT_EQ(WEXITSTATUS(status), 0);

    broker = nullptr;
    VERIFY(munmap(pages, page_size * 2) == 0);
    VERIFY(close(listener) == 0);
    VERIFY(unlink(endpoint_path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}

static bool accept_one_connection(int listener)
{
    if (!wait_until_readable(listener))
        return false;
    auto accepted = accept4(listener, nullptr, nullptr, SOCK_CLOEXEC);
    if (accepted < 0)
        return false;
    VERIFY(close(accepted) == 0);
    return true;
}

TEST_CASE(the_broker_looks_the_endpoint_up_for_every_connect)
{
    char directory_template[] = "/tmp/ladybird-broker-XXXXXX";
    auto* directory = mkdtemp(directory_template);
    VERIFY(directory);

    auto endpoint_name = ByteString::formatted("{}/endpoint", directory);
    auto first_path = ByteString::formatted("{}/first", directory);
    auto second_path = ByteString::formatted("{}/second", directory);
    auto first_listener = MUST(listen_on_unix_socket(first_path));
    auto second_listener = MUST(listen_on_unix_socket(second_path));

    // Stands for a daemon that has moved, or gone away, between two connects. Written here and read on the
    // broker's thread, which passing descriptors back and forth does not order, so the selector does it itself.
    enum class Endpoint {
        First,
        Second,
        Nowhere,
    };
    Atomic<Endpoint> endpoint { Endpoint::First };
    Atomic<size_t> lookup_count { 0 };
    OwnPtr<Sandbox::ConnectBroker> broker = MUST(Sandbox::ConnectBroker::create(endpoint_name, [&]() -> ErrorOr<ByteString> {
        ++lookup_count;
        switch (endpoint.load()) {
        case Endpoint::First:
            return first_path;
        case Endpoint::Second:
            return second_path;
        case Endpoint::Nowhere:
            return Error::from_string_literal("No daemon");
        }
        VERIFY_NOT_REACHED();
    }));

    auto connect_to = [&](ByteString const& name) {
        auto socket_fd = make_unconnected_socket();
        auto reply_fd = submit_broker_request(broker->helper_fd(), name, socket_fd);
        auto error = await_broker_error(reply_fd);
        VERIFY(close(reply_fd) == 0);
        VERIFY(close(socket_fd) == 0);
        return error;
    };

    EXPECT_EQ(connect_to(endpoint_name), 0);
    EXPECT(accept_one_connection(first_listener));

    endpoint.store(Endpoint::Second);
    EXPECT_EQ(connect_to(endpoint_name), 0);
    EXPECT(accept_one_connection(second_listener));

    // A daemon that cannot be found is a refused connection, which is what a library expects of one that is down.
    endpoint.store(Endpoint::Nowhere);
    EXPECT_EQ(connect_to(endpoint_name), ECONNREFUSED);

    // Any other name is refused before the lookup comes into it, so a helper cannot spend the Browser's time on it.
    auto lookups_before = lookup_count.load();
    EXPECT_EQ(connect_to(first_path), EACCES);
    EXPECT_EQ(connect_to(ByteString::formatted("{}/guess", directory)), EACCES);
    EXPECT_EQ(lookup_count.load(), lookups_before);

    // And the broker is still serving afterwards.
    endpoint.store(Endpoint::First);
    EXPECT_EQ(connect_to(endpoint_name), 0);
    EXPECT(accept_one_connection(first_listener));

    broker = nullptr;
    VERIFY(close(first_listener) == 0);
    VERIFY(close(second_listener) == 0);
    VERIFY(unlink(first_path.characters()) == 0);
    VERIFY(unlink(second_path.characters()) == 0);
    VERIFY(rmdir(directory) == 0);
}
