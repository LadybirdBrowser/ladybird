/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibCore/CrashHandler.h>
#include <LibCore/Process.h>
#include <LibSandbox/Sandbox.h>
#include <stdlib.h>
#include <string.h>

#if defined(AK_OS_LINUX)
#    include <AK/HashMap.h>
#    include <AK/LexicalPath.h>
#    include <AK/ScopeGuard.h>
#    include <AK/StringBuilder.h>
#    include <AK/Vector.h>
#    include <LibCore/DirIterator.h>
#    include <LibCore/Handle.h>
#    include <LibSandbox/FileBroker.h>
#    include <dirent.h>
#    include <errno.h>
#    include <fcntl.h>
#    include <link.h>
#    include <linux/landlock.h>
#    include <linux/magic.h>
#    include <sys/prctl.h>
#    include <sys/stat.h>
#    include <sys/syscall.h>
#    include <sys/vfs.h>
#    include <unistd.h>
#endif

#if defined(AK_OS_MACOS)
#    include <AK/LexicalPath.h>
#    include <AK/StringBuilder.h>
#    include <LibCore/IOSurface.h>
#    include <LibCore/StatsLog.h>
#    include <errno.h>
#    include <limits.h>
#    include <sandbox.h>
#    include <sys/stat.h>
#    include <unistd.h>

extern "C" {
int sandbox_init_with_parameters(char const* profile, u64 flags, char const* const parameters[], char** errorbuf);
}
#endif

#if defined(__GLIBC__)
#    include <malloc.h>
#endif

#if defined(AK_OS_LINUX) && defined(HAS_ADDRESS_SANITIZER)
#    include <sanitizer/common_interface_defs.h>
#endif

namespace Sandbox {

#if !defined(AK_OS_WINDOWS)
// NB: This system has a process confine itself, so there is nothing to start a helper in.
ErrorOr<RefPtr<Core::ProcessLaunchSandbox>> prepare_launch(Policy const&)
{
    return RefPtr<Core::ProcessLaunchSandbox> {};
}
#endif

#if !defined(AK_OS_LINUX) && !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
ErrorOr<void> enter(Policy const&)
{
    return {};
}
#endif

ErrorOr<void> install_no_new_privileges()
{
#if defined(AK_OS_LINUX)
    if (prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) < 0)
        return Error::from_syscall("prctl(PR_SET_NO_NEW_PRIVS)"sv, errno);
#endif
    return {};
}

bool sandbox_debugging_is_enabled()
{
    auto const* value = getenv("LADYBIRD_SANDBOX_DEBUG");
    return value && *value && StringView { value, strlen(value) } != "0"sv;
}

ErrorOr<void> configure_runtime()
{
#if defined(AK_OS_LINUX) && defined(__GLIBC__) && defined(M_ARENA_MAX) && !defined(HAS_ADDRESS_SANITIZER)
    // NB: This only limits memory use. Other allocators, such as hardened_malloc, do not know this option and return 0,
    //     so we ignore a failure.
    (void)mallopt(M_ARENA_MAX, 4);
#endif
#if defined(AK_OS_LINUX) && defined(HAS_ADDRESS_SANITIZER)
    // The sanitizers symbolize a report through an llvm-symbolizer process they start the first time they need one, but
    // the seccomp filter kills the fork and Landlock refuses the exec once the sandbox is in place, so a report would be
    // lost with its stack. Symbolize one address now so that process is already running when a report needs it.
    char symbolized_pc[64];
    __sanitizer_symbolize_pc(__builtin_return_address(0), "%p %F", symbolized_pc, sizeof(symbolized_pc));
#endif
#if defined(LADYBIRD_PGO_GENERATE)
    // A sandboxed process cannot write its profile, and on Linux the seccomp filter kills one that tries.
    Core::Process::stop_writing_profile_counters();
#endif
    return {};
}

#if defined(AK_OS_LINUX)
ErrorOr<void> add_path_if_exists(Vector<PathRule>& paths, StringView path, PathRule::Access access)
{
    auto path_bytes = path.to_byte_string();

    struct stat statbuf;
    if (stat(path_bytes.characters(), &statbuf) < 0) {
        // NB: A rule cannot give access to a path that the process has none to.
        if (errno == ENOENT || errno == EACCES)
            return {};
        return Error::from_syscall("stat"sv, errno);
    }

    bool is_directory = S_ISDIR(statbuf.st_mode);

    for (auto const& existing_path : paths) {
        if (existing_path.access == access && existing_path.path == path_bytes)
            return {};
    }

    TRY(paths.try_append({ move(path_bytes), access, is_directory }));
    return {};
}

ErrorOr<void> add_loaded_library_directories(Vector<PathRule>& paths, Optional<StringView> root)
{
    Vector<ByteString> directories;
    dl_iterate_phdr([](dl_phdr_info* info, size_t, void* data) {
        auto& directories = *static_cast<Vector<ByteString>*>(data);
        StringView name { info->dlpi_name, strlen(info->dlpi_name) };
        if (name.starts_with('/')) {
            auto directory = LexicalPath::dirname(name);
            if (!directories.contains_slow(directory))
                directories.append(move(directory));
        }
        return 0;
    },
        &directories);

    for (auto const& directory : directories) {
        if (!root.has_value() || LexicalPath { directory }.is_child_of(LexicalPath { root->to_byte_string() }))
            TRY(add_path_if_exists(paths, directory, PathRule::Access::ReadOnly));
    }
    return {};
}
#endif

#if defined(AK_OS_MACOS)
ErrorOr<void> add_seatbelt_path_if_exists(Vector<SeatbeltPath>& paths, StringView path, SeatbeltPath::Access access)
{
    auto path_bytes = path.to_byte_string();

    struct stat statbuf;
    if (stat(path_bytes.characters(), &statbuf) < 0) {
        if (errno == ENOENT)
            return {};
        return Error::from_syscall("stat"sv, errno);
    }

    char resolved_path[PATH_MAX];
    if (realpath(path_bytes.characters(), resolved_path) == nullptr)
        return Error::from_syscall("realpath"sv, errno);
    path_bytes = resolved_path;

    auto is_directory = S_ISDIR(statbuf.st_mode);

    for (auto const& existing_path : paths) {
        if (existing_path.access == access && existing_path.path == path_bytes)
            return {};
    }

    TRY(paths.try_append({ move(path_bytes), access, is_directory }));
    return {};
}

Optional<ByteString> application_bundle_for_executable(StringView executable_path)
{
    LexicalPath path { executable_path };
    auto const& parts = path.parts_view();
    if (parts.size() < 4)
        return {};
    auto bundle_name = parts[parts.size() - 4];
    if (parts[parts.size() - 2] != "MacOS"sv || parts[parts.size() - 3] != "Contents"sv || !bundle_name.ends_with(".app"sv) || bundle_name == ".app"sv)
        return {};
    return LexicalPath::dirname(LexicalPath::dirname(LexicalPath::dirname(path.string())));
}

static void append_sandbox_string_literal(StringBuilder& builder, StringView string)
{
    builder.append('"');
    for (auto ch : string.bytes()) {
        if (ch == '"' || ch == '\\')
            builder.append('\\');
        builder.append(static_cast<char>(ch));
    }
    builder.append('"');
}

// /etc, /tmp and /var are symbolic links into /private. Seatbelt checks some operations, such as file-test-existence,
// against the path before it follows those links, so a rule for a path in /private also has to name the short form.
static Optional<StringView> path_alias_outside_private(StringView path)
{
    for (auto prefix : { "/private/etc"sv, "/private/tmp"sv, "/private/var"sv }) {
        if (path == prefix || path.starts_with(ByteString::formatted("{}/", prefix)))
            return path.substring_view("/private"sv.length());
    }
    return {};
}

static void append_sandbox_path_filter(StringBuilder& builder, StringView filter, StringView path)
{
    builder.appendff("({} ", filter);
    append_sandbox_string_literal(builder, path);
    builder.append(')');

    if (auto alias = path_alias_outside_private(path); alias.has_value()) {
        builder.appendff(" ({} ", filter);
        append_sandbox_string_literal(builder, *alias);
        builder.append(')');
    }
}

static void append_sandbox_path_filter(StringBuilder& builder, SeatbeltPath const& path)
{
    append_sandbox_path_filter(builder, path.is_directory ? "subpath"sv : "literal"sv, path.path);
}

static bool seatbelt_path_allows_access(SeatbeltPath::Access path_access, SeatbeltPath::Access requested_access)
{
    if (requested_access == SeatbeltPath::Access::ReadOnly)
        return true;
    return path_access == requested_access;
}

static ErrorOr<void> append_allowed_paths(StringBuilder& builder, StringView operation, ReadonlySpan<SeatbeltPath> paths, SeatbeltPath::Access access)
{
    bool emitted_header = false;
    for (auto const& path : paths) {
        if (!seatbelt_path_allows_access(path.access, access))
            continue;

        if (!emitted_header) {
            builder.append("(allow "sv);
            builder.append(operation);
            emitted_header = true;
        }
        builder.append(' ');
        append_sandbox_path_filter(builder, path);
    }

    if (emitted_header)
        builder.append(")\n"sv);

    return {};
}

// Resolving a path, as realpath() does, needs the metadata of every directory above it.
static ErrorOr<void> append_allowed_ancestor_directories(StringBuilder& builder, ReadonlySpan<SeatbeltPath> paths)
{
    Vector<ByteString> ancestors;
    for (auto const& path : paths) {
        for (auto ancestor = LexicalPath::dirname(path.path); ancestor != "/"sv && !ancestor.is_empty(); ancestor = LexicalPath::dirname(ancestor)) {
            if (!ancestors.contains_slow(ancestor))
                TRY(ancestors.try_append(ancestor));
        }
    }

    if (ancestors.is_empty())
        return {};

    builder.append("(allow file-read-metadata file-test-existence"sv);
    for (auto const& ancestor : ancestors) {
        builder.append(' ');
        append_sandbox_path_filter(builder, "literal"sv, ancestor);
    }
    builder.append(")\n"sv);

    return {};
}

static ErrorOr<void> append_allowed_path_extensions(StringBuilder& builder, ReadonlySpan<SeatbeltPath> paths, SeatbeltPath::Access access)
{
    auto extension_class = access == SeatbeltPath::Access::ReadWrite ? "com.apple.app-sandbox.read-write"sv : "com.apple.app-sandbox.read"sv;

    bool emitted_header = false;
    for (auto const& path : paths) {
        if (!seatbelt_path_allows_access(path.access, access))
            continue;

        if (!emitted_header) {
            builder.append("(allow file-issue-extension"sv);
            emitted_header = true;
        }
        builder.append(" (require-all (extension-class "sv);
        append_sandbox_string_literal(builder, extension_class);
        builder.append(") (require-any "sv);
        append_sandbox_path_filter(builder, path);
        builder.append("))"sv);
    }

    if (emitted_header)
        builder.append(")\n"sv);

    return {};
}

static ErrorOr<void> append_allowed_executables(StringBuilder& builder, ReadonlySpan<ByteString> executable_paths)
{
    if (executable_paths.is_empty())
        return {};

    builder.append("(allow syscall-unix (syscall-number SYS_posix_spawn SYS_wait4))\n"sv);
    builder.append("(allow process-fork)\n(allow process-exec"sv);
    for (auto const& path : executable_paths) {
        builder.append(" (literal "sv);
        append_sandbox_string_literal(builder, path);
        builder.append(')');
    }
    builder.append(")\n"sv);

    // NB: Child processes inherit the sandbox, and dyld needs F_GETPATH to find the shared library cache during startup.
    builder.append("(allow system-fcntl (fcntl-command F_GETPATH))\n"sv);

    return {};
}

static ErrorOr<void> append_allowed_iokit_user_client_classes(StringBuilder& builder, ReadonlySpan<StringView> iokit_user_client_classes)
{
    for (auto const& user_client_class : iokit_user_client_classes) {
        builder.append("(allow iokit-open-user-client (iokit-user-client-class "sv);
        append_sandbox_string_literal(builder, user_client_class);
        builder.append("))\n"sv);
    }

    return {};
}

static ErrorOr<void> append_allowed_mach_services(StringBuilder& builder, SeatbeltProfile const& options)
{
    // The frameworks behind these services read properties of the GPU, media and audio devices, and of the platform.
    // Keep the properties that identify the machine out of reach.
    if (has_flag(options.system_services, SystemService::GPU) || has_flag(options.system_services, SystemService::VideoDecoding) || has_flag(options.system_services, SystemService::Audio)) {
        builder.append(R"~~~(
(allow iokit-get-properties)
(deny iokit-get-properties
    (iokit-property
        "IOMACAddress"
        "IOPlatformSerialNumber"
        "IOPlatformUUID"
        "mlb-serial-number"
        "serial-number"))
)~~~"sv);
    }

    if (!options.mach_server_name.is_empty()) {
        builder.append("(allow mach-lookup (global-name "sv);
        append_sandbox_string_literal(builder, options.mach_server_name);
        builder.append("))\n"sv);
    }

    if (has_flag(options.system_services, SystemService::Fonts)) {
        builder.append(R"~~~(
(allow mach-lookup
    (global-name "com.apple.fonts")
    (global-name "com.apple.FontObjectsServer"))
)~~~"sv);
    }

    if (has_flag(options.system_services, SystemService::Audio)) {
        builder.append(R"~~~(
(allow mach-lookup
    (global-name "com.apple.audio.audiohald")
    (global-name "com.apple.audio.AudioSession")
    (xpc-service-name "com.apple.audio.SandboxHelper"))
(allow device-microphone)
)~~~"sv);
    }

    // Audio output units and audio decoders alike go through the component registrar.
    if (has_flag(options.system_services, SystemService::Audio) || has_flag(options.system_services, SystemService::AudioDecoding)) {
        builder.append(R"~~~(
(allow mach-lookup
    (global-name "com.apple.audio.AudioComponentRegistrar"))
)~~~"sv);
    }

    if (has_flag(options.system_services, SystemService::VideoDecoding)) {
        builder.append(R"~~~(
(allow mach-lookup
    (xpc-service-name "com.apple.coremedia.videodecoder"))
)~~~"sv);
    }

    // Two frameworks ask for the path behind a descriptor they hold: ANGLE while it sets up an EGL display, and
    // AudioToolbox while it opens an audio unit or creates its first AudioConverter — which fails or crashes with SIGBUS
    // when the command is denied. F_GETPATH also reveals the path of a descriptor that was handed over without one, so
    // only services whose helpers never receive files from the Browser grant it.
    if (has_flag(options.system_services, SystemService::GPU) || has_flag(options.system_services, SystemService::Audio) || has_flag(options.system_services, SystemService::AudioDecoding)) {
        builder.append(R"~~~(
(allow system-fcntl
    (fcntl-command F_GETPATH))
)~~~"sv);
    }

    if (has_flag(options.system_services, SystemService::JIT))
        builder.append("(allow dynamic-code-generation)\n"sv);

    if (has_flag(options.system_services, SystemService::IOSurface)) {
        builder.append(R"~~~(
(allow iokit-open-user-client
    (iokit-user-client-class "IOSurfaceRootUserClient"))
)~~~"sv);
    }

    if (has_flag(options.system_services, SystemService::GPU)) {
        builder.append(R"~~~(
(allow mach-lookup
    (global-name "com.apple.CARenderServer")
    (xpc-service-name "com.apple.MTLCompilerService"))

; Metal loads the driver bundles for some GPUs from here.
(allow file-read* file-test-existence
    (subpath "/Library/GPUBundles"))

)~~~"sv);
    }

    // ScreenCaptureKit presents the system's picker and starts a capture through the daemon of ReplayKit, which lends
    // the frames in surfaces. AppKit, which the picker also sets up, reaches more than this, so a helper that captures
    // sets AppKit up before it applies its sandbox.
    if (has_flag(options.system_services, SystemService::ScreenCapture)) {
        builder.append(R"~~~(
(allow mach-lookup
    (global-name "com.apple.replayd"))
)~~~"sv);
    }

    // CoreGraphics and CoreVideo reach the window server for anything about displays. Without it,
    // CGGetActiveDisplayList() reports no displays and CVDisplayLinkCreateWithCGDisplay() fails with
    // kCVReturnInvalidDisplay. The GPU processes of Chromium and WebKit allow the same service.
    if (has_flag(options.system_services, SystemService::Display)) {
        builder.append(R"~~~(
(allow mach-lookup
    (global-name "com.apple.windowserver.active"))
)~~~"sv);
    }

    return {};
}

ErrorOr<void> apply_macos_sandbox(SeatbeltProfile const& options)
{
    StringBuilder profile;
    TRY(profile.try_append(R"~~~(
(version 1)

; Seatbelt otherwise adds syscalls that it thinks go with the allowed operations, such as fork() with process-fork.
(disable-syscall-inference)
)~~~"sv));

    // sandboxd symbolicates the backtrace of every refusal that it reports through coresymbolicationd, which caches the
    // symbols of each binary that it sees. Every build of Ladybird brings new binaries, so on a machine that builds it
    // often, such as a CI runner, that cache grows by gigabytes a day.
    if (sandbox_debugging_is_enabled())
        TRY(profile.try_append("(deny default (with message \"Ladybird macOS sandbox default deny\"))\n"sv));
    else
        TRY(profile.try_append("(deny default (with no-report))\n"sv));

    TRY(profile.try_append(R"~~~(
; Helpers need neither analytics nor distributed notifications, though their system frameworks try to reach both.
(deny mach-lookup (with no-report)
    (global-name "com.apple.analyticsd")
    (global-name-prefix "com.apple.distributed_notifications"))

(deny process-info*)
(allow process-info-pidinfo process-info-rusage process-info-setcontrol
    (target self))
(allow signal (target self))
(allow sysctl-read
    (sysctl-name
        "hw.activecpu"
        "hw.byteorder"
        "hw.cachelinesize"
        "hw.cachesize"
        "hw.cpufamily"
        "hw.cpusubfamily"
        "hw.cputype"
        "hw.l1dcachesize"
        "hw.l1icachesize"
        "hw.l2cachesize"
        "hw.l3cachesize"
        "hw.logicalcpu"
        "hw.logicalcpu_max"
        "hw.machine"
        "hw.memsize"
        "hw.model"
        "hw.ncpu"
        "hw.nperflevels"
        "hw.pagesize"
        "hw.pagesize_compat"
        "hw.physicalcpu"
        "hw.physicalcpu_max"
        "hw.tbfrequency"
        "hw.tbfrequency_compat"
        "hw.vectorunit"
        "kern.bootargs"
        "kern.hv_vmm_present"
        "kern.maxfilesperproc"
        "kern.osproductversion"
        "kern.osrelease"
        "kern.ostype"
        "kern.osvariant_status"
        "kern.osversion"
        "kern.secure_kernel"
        "kern.usrstack64"
        "kern.version"
        "kern.willshutdown"
        "machdep.cpu.brand_string"
        "sysctl.name2oid"
        "sysctl.proc_cputype"
        "sysctl.proc_translated"
        "vm.malloc_ranges")
    (sysctl-name-prefix "hw.optional.")
    (sysctl-name-prefix "hw.perflevel"))
(allow ipc-posix-shm-write-create ipc-posix-shm-write-unlink
    (ipc-posix-name-prefix "/shm-"))
(allow network-outbound
    (literal "/private/var/run/syslog"))

(deny syscall-unix
    (with send-signal SIGKILL)
    (with message "Ladybird macOS sandbox syscall deny"))

(allow syscall-unix
    (syscall-group-bsdthread)
    (syscall-group-close)
    (syscall-group-fcntl)
    (syscall-group-kevent)
    (syscall-group-kqueue)
    (syscall-group-mkdir)
    (syscall-group-open)
    (syscall-group-open-dprotected)
    (syscall-group-pthread)
    (syscall-group-pthread-cv)
    (syscall-group-pthread-locks)
    (syscall-group-read)
    (syscall-group-recv)
    (syscall-group-rlimit)
    (syscall-group-select)
    (syscall-group-send)
    (syscall-group-signal)
    (syscall-group-sockopt)
    (syscall-group-stat)
    (syscall-group-statfs)
    (syscall-group-ulock)
    (syscall-group-write)
    (syscall-number
        SYS___disable_threadsignal
        SYS___mac_syscall
        SYS___semwait_signal
        SYS___semwait_signal_nocancel
        SYS_abort_with_payload
        SYS_access
        SYS_change_fdguard_np
        SYS_connect
        SYS_connect_nocancel
        SYS_crossarch_trap
        SYS_csops
        SYS_csops_audittoken
        SYS_dup
        SYS_exit
        SYS_faccessat
        SYS_fileport_makefd
        SYS_fileport_makeport
        SYS_fgetattrlist
        SYS_fgetxattr
        SYS_fremovexattr
        SYS_fsetxattr
        SYS_flock
        SYS_fsgetpath
        SYS_fsync
        SYS_ftruncate
        SYS_getaudit_addr
        SYS_getattrlist
        SYS_getattrlistbulk
        SYS_getdirentries64
        SYS_getentropy
        SYS_getegid
        SYS_geteuid
        SYS_getgid
        SYS_getpeername
        SYS_getpid
        SYS_getpriority
        SYS_getrusage
        SYS_getsockname
        SYS_gettid
        SYS_gettimeofday
        SYS_getuid
        SYS_getxattr
        SYS_ioctl
        SYS_issetugid
        SYS_kdebug_trace
        SYS_kdebug_trace64
        SYS_kdebug_trace_string
        SYS_kdebug_typefilter
        SYS_listxattr
        SYS_lseek
        SYS_madvise
        SYS_mlock
        SYS_mmap
        SYS_mprotect
        SYS_mremap_encrypted
        SYS_msync
        SYS_munlock
        SYS_munmap
        SYS_open
        SYS_open_nocancel
        SYS_openat
        SYS_openat_nocancel
        SYS_os_fault_with_payload
        SYS_pathconf
        SYS_persona
        SYS_pipe
        SYS_poll
        SYS_proc_info
        SYS_readlink
        SYS_removexattr
        SYS_rename
        SYS_rmdir
        SYS_sendfile
        SYS_setxattr
        SYS_shm_open
        SYS_shm_unlink
        SYS_shared_region_check_np
        SYS_shared_region_map_and_slide_2_np
        SYS_socket
        SYS_socketpair
        SYS_sysctl
        SYS_sysctlbyname
        SYS_thread_selfid
        SYS_umask
        SYS_unlink
        SYS_unlinkat
        SYS_work_interval_ctl
        SYS_workq_kernreturn
        SYS_workq_open))

; System frameworks ask for the mount table, the host UUID and the System Integrity Protection state while they set
; themselves up, and cope when they cannot have them. Fail these calls instead of killing the helper.
(deny syscall-unix
    (with errno 1)
    (syscall-number
        SYS_csrctl
        SYS_getfsstat
        SYS_getfsstat64
        SYS_gethostuuid))

; Mach vouchers carry attributes through the kernel's voucher attribute managers, which parse recipes that the caller
; provides. The helpers do not create vouchers of their own.
(deny syscall-mach
    (machtrap-number MSC_host_create_mach_voucher_trap))

(deny dynamic-code-generation)
(deny iokit-get-properties)
(deny nvram*)

(deny file-lock)

; NB: dyld needs F_ADDFILESIGS_RETURN to load libraries after the sandbox is in place, for example Metal's GPU plugin.
(deny system-fcntl)
(allow system-fcntl
    (fcntl-command
        F_ADDFILESIGS_RETURN
        F_BARRIERFSYNC
        F_CHECK_LV
        F_DUPFD
        F_DUPFD_CLOEXEC
        F_FULLFSYNC
        F_GETFD
        F_GETFL
        F_GETLK
        F_GETNOSIGPIPE
        F_GETPROTECTIONCLASS
        F_NOCACHE
        F_OFD_GETLK
        F_OFD_SETLK
        F_OFD_SETLKW
        F_RDADVISE
        F_SETFD
        F_SETFL
        F_SETLK
        F_SETLKW
        F_SETNOSIGPIPE))

(deny file-test-existence)

(allow file-read-metadata file-test-existence
    (literal "/Library")
    (literal "/System/Volumes/Data")
    (literal "/etc")
    (literal "/private")
    (literal "/private/etc")
    (literal "/private/tmp")
    (literal "/private/var")
    (literal "/private/var/db")
    (literal "/tmp")
    (literal "/usr")
    (literal "/var"))

(allow file-read* file-test-existence
    (literal "/")
    (literal "/dev/null")
    (literal "/dev/random")
    (literal "/dev/urandom")
    (literal "/etc/localtime")
    (literal "/private/etc/localtime")
    (subpath "/etc/ssl")
    (subpath "/private/etc/ssl")
    (subpath "/System")
    (subpath "/Library/Preferences/Logging")
    (subpath "/private/var/db/timezone")
    (subpath "/var/db/timezone")
    (subpath "/usr/lib")
    (subpath "/usr/share"))

(allow file-map-executable
    (subpath "/System")
    (subpath "/usr/lib"))

)~~~"sv));

    // Core::System::pipe2() uses the native syscall on macOS 27. Older Seatbelt versions do not know this syscall.
    if (__builtin_available(macOS 27.0, *))
        TRY(profile.try_append("(allow syscall-unix (syscall-number SYS_pipe2))\n"sv));

    if (options.network_access == NetworkAccess::Allowed) {
        TRY(profile.try_append(R"~~~(
; Connect to hosts on the network and to the system's network daemons, but not to local sockets of other processes.
(allow network-outbound
    (remote ip)
    (control-name "com.apple.netsrc")
    (literal "/private/var/run/mDNSResponder"))

; SecTrust evaluates TLS certificates through the per-user trust daemon.
(allow mach-lookup
    (global-name "com.apple.trustd.agent"))

; Sharing a port with another socket would let a helper receive traffic that is meant for another process.
(deny socket-option-set
    (require-all
        (socket-option-level SOL_SOCKET)
        (socket-option-name SO_REUSEADDR SO_REUSEPORT)))

(allow sysctl-read
    (sysctl-name-prefix "net.routetable."))
(allow system-socket
    (require-all
        (socket-domain AF_SYSTEM)
        (socket-protocol 2)))
(allow system-necp-client-action)
(allow file-test-existence
    (literal "/private/var/run/mDNSResponder")
    (literal "/var/run/mDNSResponder"))
(allow syscall-unix
    (syscall-number
        SYS___channel_open
        SYS_necp_client_action
        SYS_necp_open))
)~~~"sv));
    }

    if (options.network_access == NetworkAccess::Datagrams) {
        TRY(profile.try_append(R"~~~(
; Exchange datagrams with peers from UDP sockets that the helper binds itself, at the addresses of the local interfaces
; that getifaddrs() lists. The mDNS responder shares its port with the system's.
(allow network-outbound
    (remote udp))
(allow network-bind
    (local udp))
(allow network-inbound
    (local udp))
(allow syscall-unix
    (syscall-number SYS_bind))
(allow system-info
    (info-type "net.link.addr"))
(allow sysctl-read
    (sysctl-name-prefix "net.routetable."))
)~~~"sv));
    }

    TRY(append_allowed_paths(profile, "file-read* file-test-existence"sv, options.paths, SeatbeltPath::Access::ReadOnly));
    TRY(append_allowed_ancestor_directories(profile, options.paths));
    TRY(append_allowed_paths(profile, "file-map-executable"sv, options.paths, SeatbeltPath::Access::ReadAndExecute));
    TRY(append_allowed_paths(profile, "file-write*"sv, options.paths, SeatbeltPath::Access::ReadWrite));
    if (auto* log = Core::StatsLog::the()) {
        Vector<SeatbeltPath> log_paths;
        TRY(add_seatbelt_path_if_exists(log_paths, log->path(), SeatbeltPath::Access::ReadWrite));
        // Only append to this process's already-open log, without granting access to the statistics directory.
        TRY(append_allowed_paths(profile, "file-write-data"sv, log_paths, SeatbeltPath::Access::ReadWrite));
    }
    TRY(append_allowed_paths(profile, "file-lock"sv, options.paths, SeatbeltPath::Access::ReadWrite));
    TRY(append_allowed_path_extensions(profile, options.paths, SeatbeltPath::Access::ReadOnly));
    TRY(append_allowed_path_extensions(profile, options.paths, SeatbeltPath::Access::ReadWrite));
    TRY(append_allowed_executables(profile, options.executable_paths));
    TRY(append_allowed_iokit_user_client_classes(profile, options.iokit_user_client_classes));
    TRY(append_allowed_mach_services(profile, options));

    auto profile_string = profile.to_byte_string();

    // IOSurface loads Launch Services preferences on first use. Do this before sandboxing, since a denied read
    // makes Launch Services log errors whose formatting produces CoreFoundation warnings about URLs without schemes.
    if (has_flag(options.system_services, SystemService::IOSurface))
        Core::IOSurfaceHandle::initialize();

    char* errorbuf = nullptr;
#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
    auto result = sandbox_init_with_parameters(profile_string.characters(), 0, nullptr, &errorbuf);
#    pragma clang diagnostic pop
    if (result < 0) {
        if (errorbuf) {
#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
            sandbox_free_error(errorbuf);
#    pragma clang diagnostic pop
        }
        return Error::from_string_literal("sandbox_init_with_parameters failed");
    }
    return {};
}
#endif

#if defined(AK_OS_LINUX)
static bool task_is_exiting(StringView stat)
{
    auto end_of_name = stat.find_last(')');
    if (!end_of_name.has_value() || *end_of_name + 2 >= stat.length())
        return false;
    auto fields = stat.substring_view(*end_of_name + 2).split_view(' ');
    // Field 9 of /proc/self/task/<tid>/stat. Linux sets PF_EXITING before waking pthread_join(), and removes the
    // task from /proc later. Once the flag is set, the thread can't return to user space.
    constexpr unsigned pf_exiting = 0x00000004;
    return fields.size() > 7 && (fields[6].to_number<unsigned>().value_or(0) & pf_exiting);
}

static ErrorOr<bool> is_only_live_thread()
{
    // Looking up the type of a task that goes away while it's listed would fail, and end the listing.
    auto flags = static_cast<Core::DirIterator::Flags>(Core::DirIterator::SkipDots | Core::DirIterator::NoStat);
    Core::DirIterator directory("/proc/self/task", flags);
    HashMap<pid_t, Core::Handle> exiting;
    auto this_thread = gettid();
    while (directory.has_next()) {
        auto tid = directory.next()->name.to_number<pid_t>();
        if (!tid.has_value())
            return false;
        if (*tid == this_thread)
            continue;

        auto path = ByteString::formatted("{}/stat", *tid);
        auto fd = openat(directory.fd(), path.characters(), O_RDONLY | O_CLOEXEC);
        if (fd < 0) {
            if (errno == ENOENT || errno == ESRCH)
                continue;
            return Error::from_syscall("openat(task/stat)"sv, errno);
        }
        auto handle = Core::Handle::adopt(fd);
        char buffer[512];
        auto length = read(fd, buffer, sizeof(buffer));
        if (length < 0) {
            if (errno == ESRCH)
                continue;
            return Error::from_syscall("read(task/stat)"sv, errno);
        }
        if (!task_is_exiting({ buffer, static_cast<size_t>(length) }))
            return false;
        exiting.set(*tid, move(handle));
    }
    if (directory.has_error())
        return directory.error();

    // Linux counts two directory links plus one per task. Account for every task at the instant of fstat(), even
    // if a thread started another one as it exited. An open stat file stays tied to the same task across TID reuse.
    for (;;) {
        struct stat metadata {};
        if (fstat(directory.fd(), &metadata) < 0)
            return Error::from_syscall("fstat(/proc/self/task)"sv, errno);
        // A /proc that isn't Linux's own may not count them.
        if (metadata.st_nlink < 3)
            return exiting.is_empty();
        if (metadata.st_nlink == 3)
            return true;
        if (metadata.st_nlink > exiting.size() + 3)
            return false;
        Optional<pid_t> gone;
        for (auto const& task : exiting) {
            char byte;
            auto result = pread(task.value.fd(), &byte, 1, 0);
            if (result == 1)
                continue;
            if (result != -1 || errno != ESRCH)
                return false;
            gone = task.key;
            break;
        }
        if (!gone.has_value())
            return metadata.st_nlink == exiting.size() + 3;
        exiting.remove(*gone);
    }
}

// The names of the threads other than this one, which say what started them.
static ByteString describe_other_threads()
{
    auto* directory = opendir("/proc/self/task");
    if (!directory)
        return {};

    StringBuilder builder;
    auto this_thread = gettid();
    while (auto* entry = readdir(directory)) {
        if (entry->d_name[0] == '.' || atoi(entry->d_name) == this_thread)
            continue;
        if (!builder.is_empty())
            builder.append(", "sv);
        char name[16] = {};
        auto path = ByteString::formatted("/proc/self/task/{}/comm", entry->d_name);
        auto fd = open(path.characters(), O_RDONLY | O_CLOEXEC);
        auto length = fd >= 0 ? read(fd, name, sizeof(name) - 1) : -1;
        if (fd >= 0)
            close(fd);
        if (length <= 0) {
            builder.append("(gone)"sv);
            continue;
        }
        builder.append(StringView { name, static_cast<size_t>(length) }.trim_whitespace());
    }
    closedir(directory);
    return builder.to_byte_string();
}

static bool s_signals_stay_within_the_process_tree = false;

bool signals_stay_within_the_process_tree()
{
    return s_signals_stay_within_the_process_tree;
}

static ErrorOr<void> restrict_filesystem_with_landlock(ReadonlySpan<PathRule> paths, long landlock_abi)
{
    // Before ABI 3, Landlock does not handle truncation, so a helper can truncate any file that it can open.
    static bool s_warned_about_truncation = false;
    if (landlock_abi < 3 && !s_warned_about_truncation) {
        s_warned_about_truncation = true;
        warnln("Landlock ABI {} does not restrict file truncation. Linux 6.2 or later is needed for that.", landlock_abi);
    }

    landlock_ruleset_attr ruleset_attributes {};
    ruleset_attributes.handled_access_fs = LANDLOCK_ACCESS_FS_EXECUTE
        | LANDLOCK_ACCESS_FS_WRITE_FILE
        | LANDLOCK_ACCESS_FS_READ_FILE
        | LANDLOCK_ACCESS_FS_READ_DIR
        | LANDLOCK_ACCESS_FS_REMOVE_DIR
        | LANDLOCK_ACCESS_FS_REMOVE_FILE
        | LANDLOCK_ACCESS_FS_MAKE_CHAR
        | LANDLOCK_ACCESS_FS_MAKE_DIR
        | LANDLOCK_ACCESS_FS_MAKE_REG
        | LANDLOCK_ACCESS_FS_MAKE_SOCK
        | LANDLOCK_ACCESS_FS_MAKE_FIFO
        | LANDLOCK_ACCESS_FS_MAKE_BLOCK
        | LANDLOCK_ACCESS_FS_MAKE_SYM;

#    ifdef LANDLOCK_ACCESS_FS_REFER
    if (landlock_abi >= 2)
        ruleset_attributes.handled_access_fs |= LANDLOCK_ACCESS_FS_REFER;
#    endif
#    ifdef LANDLOCK_ACCESS_FS_TRUNCATE
    if (landlock_abi >= 3)
        ruleset_attributes.handled_access_fs |= LANDLOCK_ACCESS_FS_TRUNCATE;
#    endif
#    if defined(LANDLOCK_ACCESS_NET_BIND_TCP) && defined(LANDLOCK_ACCESS_NET_CONNECT_TCP)
    auto ruleset_attributes_size = offsetof(landlock_ruleset_attr, handled_access_net);
#    else
    auto ruleset_attributes_size = sizeof(ruleset_attributes);
#    endif
#    ifdef LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET
    if (landlock_abi >= 6) {
        ruleset_attributes.scoped = LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET;
#        ifdef LANDLOCK_SCOPE_SIGNAL
        ruleset_attributes.scoped |= LANDLOCK_SCOPE_SIGNAL;
#        endif
        ruleset_attributes_size = offsetof(landlock_ruleset_attr, scoped) + sizeof(ruleset_attributes.scoped);
    }
#    endif
    auto ruleset_fd = syscall(__NR_landlock_create_ruleset, &ruleset_attributes, ruleset_attributes_size, 0);
    if (ruleset_fd < 0)
        return Error::from_syscall("landlock_create_ruleset"sv, errno);

    ArmedScopeGuard close_ruleset_fd = [&] {
        close(static_cast<int>(ruleset_fd));
    };

    bool needs_file_broker = false;

    for (auto const& landlock_path : paths) {
        auto path_fd = open(landlock_path.path.characters(), O_PATH | O_CLOEXEC);
        if (path_fd < 0)
            return Error::from_syscall("open(O_PATH)"sv, errno);

        ArmedScopeGuard close_path_fd = [&] {
            close(path_fd);
        };

        if (!needs_file_broker) {
            struct statfs filesystem;
            needs_file_broker = fstatfs(path_fd, &filesystem) == 0 && filesystem.f_type == ECRYPTFS_SUPER_MAGIC;
        }

        landlock_path_beneath_attr path_beneath {};
        switch (landlock_path.access) {
        case PathRule::Access::ReadOnly: {
            path_beneath.allowed_access = LANDLOCK_ACCESS_FS_READ_FILE;

            if (landlock_path.is_directory)
                path_beneath.allowed_access |= LANDLOCK_ACCESS_FS_READ_DIR;
            break;
        }
        case PathRule::Access::ReadAndExecute: {
            path_beneath.allowed_access = LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_EXECUTE;

            if (landlock_path.is_directory)
                path_beneath.allowed_access |= LANDLOCK_ACCESS_FS_READ_DIR;
            break;
        }
        case PathRule::Access::ReadWrite: {
            path_beneath.allowed_access = LANDLOCK_ACCESS_FS_READ_FILE | LANDLOCK_ACCESS_FS_WRITE_FILE;

#    ifdef LANDLOCK_ACCESS_FS_TRUNCATE
            if (landlock_abi >= 3)
                path_beneath.allowed_access |= LANDLOCK_ACCESS_FS_TRUNCATE;
#    endif

            if (landlock_path.is_directory) {
                path_beneath.allowed_access |= LANDLOCK_ACCESS_FS_READ_DIR
                    | LANDLOCK_ACCESS_FS_REMOVE_DIR
                    | LANDLOCK_ACCESS_FS_REMOVE_FILE
                    | LANDLOCK_ACCESS_FS_MAKE_DIR
                    | LANDLOCK_ACCESS_FS_MAKE_REG
                    | LANDLOCK_ACCESS_FS_MAKE_SOCK
                    | LANDLOCK_ACCESS_FS_MAKE_FIFO;

#    ifdef LANDLOCK_ACCESS_FS_REFER
                if (landlock_abi >= 2)
                    path_beneath.allowed_access |= LANDLOCK_ACCESS_FS_REFER;
#    endif
            }
            break;
        }
        }
        path_beneath.parent_fd = path_fd;
        if (syscall(__NR_landlock_add_rule, ruleset_fd, LANDLOCK_RULE_PATH_BENEATH, &path_beneath, 0) < 0)
            return Error::from_syscall("landlock_add_rule"sv, errno);
    }

    // eCryptfs opens its backing directories with the caller's credentials. The broker must start before
    // Landlock is enforced so it can perform those opens using the helper's existing path rules.
    if (needs_file_broker)
        TRY(start_file_broker(paths));

    if (syscall(__NR_landlock_restrict_self, ruleset_fd, 0) < 0)
        return Error::from_syscall("landlock_restrict_self"sv, errno);
#    if defined(LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET) && defined(LANDLOCK_SCOPE_SIGNAL)
    s_signals_stay_within_the_process_tree = landlock_abi >= 6;
#    endif

    return {};
}

ErrorOr<void> restrict_filesystem(ReadonlySpan<PathRule> paths)
{
    // Landlock confines only the calling thread and the threads that it starts later, and forking the broker is only
    // safe with one thread. A thread that already runs would keep full access to the file system.
    if (!TRY(is_only_live_thread())) {
        Core::CrashHandler::set_main_error_detail(ByteString::formatted("other threads: {}", describe_other_threads()));
        return Error::from_string_literal("The file system must be restricted before the process starts a second thread");
    }

    // Any failure means we can't have Landlock here: a kernel without it says ENOSYS or EOPNOTSUPP, and a container's
    // own seccomp filter can say anything.
    auto landlock_abi = syscall(__NR_landlock_create_ruleset, nullptr, 0, LANDLOCK_CREATE_RULESET_VERSION);
    if (landlock_abi > 0 && !sandbox_debugging_is_enabled())
        return restrict_filesystem_with_landlock(paths, landlock_abi);

    return start_file_broker(paths);
}
#endif

}
