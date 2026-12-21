/*
 * Copyright (c) 2024, Andrew Kaster <akaster@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AllocationTrace.h>
#include <AK/AnyOf.h>
#include <AK/Array.h>
#include <AK/NeverDestroyed.h>
#include <AK/ScopeGuard.h>
#include <LibCore/Environment.h>
#include <LibCore/File.h>
#include <LibCore/Process.h>
#include <LibCore/Socket.h>
#include <LibCore/StandardPaths.h>
#include <LibCore/StatsLog.h>
#include <LibCore/System.h>
#include <LibFileSystem/FileSystem.h>
#include <LibWebView/Application.h>
#include <LibWebView/Process.h>
#include <LibWebView/ProcessManager.h>

#include <fcntl.h>

#if defined(AK_OS_LINUX)
#    include <LibCore/Zygote.h>
#endif

#if defined(AK_OS_MACOS)
#    include <LibIPC/TransportBootstrapMach.h>
#    include <LibWebView/ProcessReaper.h>
#    include <LibWebView/Utilities.h>
#endif

#if defined(AK_OS_WINDOWS)
#    include <AK/Utf16View.h>
#    include <AK/Windows.h>
#    include <LibIPC/HandleBrokerServer.h>
#    include <LibWebView/HelperOutputRelay.h>
#endif

namespace WebView {

Process::Process(ProcessType type, RefPtr<IPC::ConnectionBase> connection, Core::Process process)
    : m_pid(process.pid())
    , m_process(move(process))
    , m_type(type)
    , m_connection(move(connection))
{
}

Process::Process(ProcessType type, pid_t pid)
    : m_pid(pid)
    , m_type(type)
{
}

Process Process::for_browser()
{
    return Process { ProcessType::Browser, Core::System::getpid() };
}

void Process::did_register(Badge<ProcessManager>, u64 child_id)
{
    m_child_id = child_id;
}

void Process::save_crash_report(Optional<int> exit_status)
{
    auto keeps_reports = Application::settings().crash_report_sending() != CrashReportSending::NeverSend;
    if (m_crash_report && exit_status.has_value() && keeps_reports) {
        if (auto result = m_crash_report->save(*exit_status); result.is_error())
            warnln("Could not save {} crash report: {}", process_name_from_type(m_type), result.error());
        else
            m_saved_crash_report_name = m_crash_report->saved_name();
    }
    m_crash_report = nullptr;
}

ErrorOr<void> Process::terminate(Core::Process::TerminationMode mode) const
{
    if (!m_process.has_value())
        return Error::from_errno(ESRCH);
    return m_process->terminate(mode);
}

Process::~Process()
{
    // NB: A helper that never made it into the ProcessManager would run on untracked, so it is ended instead.
    if (m_process.has_value() && m_child_id == 0) {
        (void)m_process->terminate(Core::Process::TerminationMode::Forceful);
#if defined(AK_OS_MACOS)
        Application::transport_bootstrap_server().unregister_child_transport(m_pid);
#endif
    }

    // shutdown() can release the connection's last owner while dispatching die().
    if (auto connection = m_connection.strong_ref())
        connection->shutdown();
}

Vector<ByteString> Process::helper_process_environment(ProcessType type)
{
    static constexpr Array allowed_names {
        "HOME"sv,
        "LANG"sv,
        "LANGUAGE"sv,
        "LLVM_PROFILE_FILE"sv,
        "LOGNAME"sv,
        "PATH"sv,
        "TMPDIR"sv,
        "TZ"sv,
        "USER"sv,
        "XDG_CACHE_HOME"sv,
        "XDG_CONFIG_DIRS"sv,
        "XDG_CONFIG_HOME"sv,
        "XDG_DATA_DIRS"sv,
        "XDG_DATA_HOME"sv,
        "XDG_RUNTIME_DIR"sv,
        "FONTCONFIG_FILE"sv,
        "FONTCONFIG_PATH"sv,
        "__CF_USER_TEXT_ENCODING"sv,
    };
    static constexpr Array allowed_prefixes {
        "ASAN_"sv,
        "LADYBIRD_"sv,
        "LC_"sv,
        "LIBGC_"sv,
        "LIBJS_"sv,
        "LIBWASM_"sv,
        "LIBWEB_"sv,
        "LSAN_"sv,
        "RUST_"sv,
        "TSAN_"sv,
        "UBSAN_"sv,
    };
    // OpenSSL reads these to find the system's certificates. OPENSSL_CONF is not here on purpose: a configuration file
    // can load providers and engines into the process.
    static constexpr Array certificate_names {
        "SSL_CERT_DIR"sv,
        "SSL_CERT_FILE"sv,
    };
    // libpulse reads these to find the audio server, and the Browser uses them to decide which server the audio
    // clients may connect to.
    static constexpr Array audio_names {
        "PULSE_RUNTIME_PATH"sv,
        "PULSE_SERVER"sv,
    };
    // PipeWire's library reads these to find its daemon, and the Browser uses them to decide which daemon the camera
    // clients may connect to.
    static constexpr Array camera_names {
        "PIPEWIRE_REMOTE"sv,
        "PIPEWIRE_RUNTIME_DIR"sv,
    };
    // Mesa, its drivers, libva, NVIDIA's driver and the Vulkan loader read these to select and configure the GPU driver.
    static constexpr Array gpu_prefixes {
        "ACO_"sv,
        "AMD_"sv,
        "ANV_"sv,
        "DRI_PRIME"sv,
        "INTEL_"sv,
        "LIBVA_"sv,
        "MESA_"sv,
        "NAK_"sv,
        "NVK_"sv,
        "RADV_"sv,
        "VK_"sv,
        "__EGL_"sv,
        "__GLX_"sv,
        "__GL_"sv,
        "__NV_"sv,
        "__VK_"sv,
    };
    // Other programs of the user load what a driver's shader cache on disk holds.
    static constexpr Array driver_shader_cache_prefixes {
        "MESA_DISK_CACHE_"sv,
        "MESA_GLSL_CACHE_"sv,
        "MESA_SHADER_CACHE_"sv,
        "__GL_SHADER_DISK_CACHE"sv,
    };
    static constexpr Array driver_shader_cache_settings {
        "MESA_GLSL_CACHE_DISABLE=true"sv,
        "MESA_SHADER_CACHE_DISABLE=true"sv,
        "__GL_SHADER_DISK_CACHE=0"sv,
    };

#if defined(AK_OS_WINDOWS)
    // The system's own libraries read these to find the system, the directories of the user and what the machine is.
    // Winsock, for one, does not start without SystemRoot.
    static constexpr Array system_names {
        "ALLUSERSPROFILE"sv,
        "APPDATA"sv,
        "CommonProgramFiles"sv,
        "CommonProgramFiles(x86)"sv,
        "CommonProgramW6432"sv,
        "LOCALAPPDATA"sv,
        "NUMBER_OF_PROCESSORS"sv,
        "OS"sv,
        "PROCESSOR_ARCHITECTURE"sv,
        "ProgramData"sv,
        "ProgramFiles"sv,
        "ProgramFiles(x86)"sv,
        "ProgramW6432"sv,
        "SystemDrive"sv,
        "SystemRoot"sv,
        "TEMP"sv,
        "TMP"sv,
        "USERNAME"sv,
        "USERPROFILE"sv,
        "windir"sv,
    };

    // A name is the same name in any case there.
    auto is_one_of = [](StringView name, auto const& names) {
        return any_of(names, [&](auto candidate) { return name.equals_ignoring_ascii_case(candidate); });
    };
    auto starts_with_one_of = [](StringView name, auto const& prefixes) {
        return any_of(prefixes, [&](auto prefix) { return name.starts_with(prefix, CaseSensitivity::CaseInsensitive); });
    };
#else
    auto is_one_of = [](StringView name, auto const& names) {
        return names.contains_slow(name);
    };
    auto starts_with_one_of = [](StringView name, auto const& prefixes) {
        return any_of(prefixes, [&](auto prefix) { return name.starts_with(prefix); });
    };
#endif

    auto uses_gpu_driver = first_is_one_of(type, ProcessType::Compositor, ProcessType::VideoDecoderServer);
    Vector<ByteString> environment;
    auto keep_if_allowed = [&](Core::Environment::Entry const& entry) {
        auto is_allowed = is_one_of(entry.name, allowed_names) || starts_with_one_of(entry.name, allowed_prefixes);
#if defined(AK_OS_WINDOWS)
        is_allowed |= is_one_of(entry.name, system_names);
#endif
        if (type == ProcessType::RequestServer)
            is_allowed |= is_one_of(entry.name, certificate_names);
        if (type == ProcessType::AudioServer)
            is_allowed |= is_one_of(entry.name, audio_names);
        if (type == ProcessType::CameraServer)
            is_allowed |= is_one_of(entry.name, camera_names);
        if (first_is_one_of(type, ProcessType::WebContent, ProcessType::Compositor))
            is_allowed |= entry.name == "XDG_CURRENT_DESKTOP"sv;
        if (uses_gpu_driver) {
            is_allowed |= starts_with_one_of(entry.name, gpu_prefixes);
            is_allowed &= !starts_with_one_of(entry.name, driver_shader_cache_prefixes);
        }
        if (is_allowed)
            environment.append(entry.full_entry);
    };

#if defined(AK_OS_WINDOWS)
    // NB: The C runtime keeps its copy of the environment in the code page of the system, which cannot hold every name
    //     that a user or a directory may have. The system's own copy can.
    auto* block = GetEnvironmentStringsW();
    if (!block)
        return environment;
    ScopeGuard free_block = [&] { FreeEnvironmentStringsW(block); };
    for (auto const* variable = block; *variable; variable += wcslen(variable) + 1) {
        // The command interpreter keeps the current directory of each drive under a name that begins with an equals
        // sign, which no helper has a use for.
        if (*variable == L'=')
            continue;
        auto utf8_variable = Utf16View { reinterpret_cast<char16_t const*>(variable), wcslen(variable) }.to_utf8();
        if (utf8_variable.is_error())
            continue;
        keep_if_allowed(Core::Environment::Entry::from_string(utf8_variable.value()));
    }
#else
    for (auto** variable = Core::Environment::raw_environ(); *variable; ++variable)
        keep_if_allowed(Core::Environment::Entry::from_chars(*variable));
#endif
    if (uses_gpu_driver) {
        for (auto setting : driver_shader_cache_settings)
            environment.append(setting);
    }
    return environment;
}

#if defined(AK_OS_MACOS)
// The kernel does not kill our helpers when we exit or die on macOS, so the ProcessReaper helper does it for us.
static void watch_with_process_reaper(pid_t pid)
{
    // Never destroyed: the pipe to the reaper has to stay open until this process is gone.
    static ProcessReaper* s_process_reaper = nullptr;
    static bool s_tried_to_start_process_reaper = false;

    if (!s_tried_to_start_process_reaper) {
        s_tried_to_start_process_reaper = true;
        auto candidate_paths = get_paths_for_helper_process("ladybird-reaper"sv);
        if (!candidate_paths.is_error()) {
            for (auto const& path : candidate_paths.value()) {
                if (!FileSystem::exists(path))
                    continue;
                if (auto process_reaper = ProcessReaper::start(path); !process_reaper.is_error()) {
                    s_process_reaper = process_reaper.release_value().leak_ptr();
                    break;
                }
            }
        }
        if (!s_process_reaper)
            warnln("Could not start the ProcessReaper, so helper processes may outlive this process");
    }

    if (s_process_reaper) {
        if (auto result = s_process_reaper->watch(pid); result.is_error())
            warnln("Could not ask the ProcessReaper to watch process {}: {}", pid, result.error());
    }
}
#endif

ErrorOr<Process::ProcessAndTransport> Process::spawn_with_transport(ProcessType type, Core::ProcessSpawnOptions const& options, bool capture_output)
{
    auto [core_process, transport, output_capture] = TRY(spawn_and_connect_to_process(type, options, capture_output));

    Process process { type, nullptr, move(core_process) };
    process.m_output_capture = move(output_capture);
    return ProcessAndTransport { move(process), move(transport) };
}

// The lifetime, environment and input that every helper is spawned with, whether or not it is connected to over IPC.
static void apply_helper_spawn_options([[maybe_unused]] ProcessType type, Core::ProcessSpawnOptions& spawn_options)
{
#if defined(LADYBIRD_PGO_GENERATE)
    // Dying with its parent would keep an instrumented helper from writing its profile at exit.
    spawn_options.die_with_parent = false;
#else
    spawn_options.die_with_parent = true;
#endif
    // Ctrl+C in the terminal that the Browser was started from must reach only the Browser, which ends its helpers once
    // it has quit. A helper that died of it first would look like a crash to a Browser that is still running.
    spawn_options.new_process_group = true;
#if defined(AK_OS_MACOS) || defined(AK_OS_LINUX) || defined(AK_OS_WINDOWS)
    spawn_options.environment = Process::helper_process_environment(type);
#endif

#if defined(AK_OS_WINDOWS)
    // A helper on the console of the Browser could read what is typed into that console, and type into it, whatever
    // its sandbox keeps it from. The shell that started the Browser reads its commands from there.
    spawn_options.without_console = true;
#endif

    // Helpers must not read the terminal or pipe that the Browser was started from.
    spawn_options.standard_input = Core::StandardStream::null_device();
}

#if defined(AK_OS_WINDOWS)
// Gives a helper the standard output and error that its launcher has not given it already. A helper has no console, so
// it can only print to a console of the Browser through the Browser.
static void give_helper_its_other_standard_streams(Core::ProcessSpawnOptions& spawn_options)
{
    if (spawn_options.standard_output.is_inherited())
        spawn_options.standard_output = Application::helper_output_relay().stream_for_helpers(HelperOutputRelay::Stream::Output);
    if (spawn_options.standard_error.is_inherited())
        spawn_options.standard_error = Application::helper_output_relay().stream_for_helpers(HelperOutputRelay::Stream::Error);
}
#endif

ErrorOr<Core::Process> Process::spawn_without_transport(ProcessType type, Core::ProcessSpawnOptions const& options)
{
    auto spawn_options = options;
    apply_helper_spawn_options(type, spawn_options);
#if defined(AK_OS_WINDOWS)
    give_helper_its_other_standard_streams(spawn_options);
#endif
    auto process = TRY(Core::Process::spawn(spawn_options));
#if defined(AK_OS_MACOS)
    watch_with_process_reaper(process.pid());
#endif
    return process;
}

#if defined(AK_OS_LINUX)
// Makes a renderer as a copy of the zygote, which is started for the first one. Returns nothing for a process that the
// zygote does not make, which is then spawned from its executable.
static Optional<Core::Process> fork_from_zygote(ProcessType type, Core::ProcessSpawnOptions const& options)
{
    static NeverDestroyed<OwnPtr<Core::Zygote>> s_zygote_storage;
    auto& s_zygote = *s_zygote_storage;
    static bool s_tried_to_start_zygote = false;

    if (type != ProcessType::WebContent || Application::browser_options().disable_zygote == DisableZygote::Yes)
        return {};
    // A trace must start before the renderer's first allocation. Forking
    // would inherit both the zygote's live objects and its open trace file.
    if (AK::AllocationTrace::is_requested())
        return {};
    // NB: A renderer that runs under another program, such as a profiler, is not a copy of anything.
    if (options.search_for_executable_in_path)
        return {};

    if (!s_tried_to_start_zygote) {
        s_tried_to_start_zygote = true;
        auto zygote = Core::Zygote::start(options);
        if (zygote.is_error())
            warnln("Could not start the zygote: {}", zygote.error());
        else
            s_zygote = zygote.release_value();
    }
    if (!s_zygote || !s_zygote->makes_the_process_of(options))
        return {};

    auto process = s_zygote->fork_process(options);
    if (process.is_error()) {
        warnln("Could not fork a renderer from the zygote: {}", process.error());
        s_zygote = nullptr;
        return {};
    }
    return process.release_value();
}
#endif

ErrorOr<Process::ProcessAndIPCTransport> Process::spawn_and_connect_to_process(ProcessType type, Core::ProcessSpawnOptions const& options, bool capture_output)
{
    // Set up pipes for stdout/stderr capture if requested
    ProcessOutputCapture output_capture;
    Array<Core::Handle, 2> stdout_pipe;
    Array<Core::Handle, 2> stderr_pipe;

    auto spawn_options = options;
    apply_helper_spawn_options(type, spawn_options);
    Vector<ByteString> arguments_with_stats;
    if (auto* stats_log = Core::StatsLog::the()) {
        arguments_with_stats = Vector<ByteString> { options.arguments };
        arguments_with_stats.append(ByteString::formatted("--stats-log-dir={}", stats_log->directory()));
        spawn_options.arguments = arguments_with_stats;
    }

    if (capture_output) {
        stdout_pipe = TRY(Core::System::pipe2(O_CLOEXEC));
        stderr_pipe = TRY(Core::System::pipe2(O_CLOEXEC));

        // The write ends stay close-on-exec, so no other process that is spawned meanwhile inherits them. The child
        // gets its copies from the spawn.
        spawn_options.standard_output = Core::StandardStream::handle(stdout_pipe[1]);
        spawn_options.standard_error = Core::StandardStream::handle(stderr_pipe[1]);
    }
#if defined(AK_OS_WINDOWS)
    give_helper_its_other_standard_streams(spawn_options);
#endif

    // NB: A helper that we fail to connect to is ended rather than left running untracked.
    Optional<Core::Process> process;
    ArmedScopeGuard terminate_process_on_failure { [&] {
        if (!process.has_value())
            return;
        (void)process->terminate(Core::Process::TerminationMode::Forceful);
#if defined(AK_OS_MACOS)
        Application::transport_bootstrap_server().unregister_child_transport(process->pid());
#endif
    } };

#if defined(AK_OS_MACOS)
    auto port_a_recv = TRY(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
    auto port_a_send = TRY(port_a_recv.insert_right(Core::MachPort::MessageRight::MakeSend));
    auto port_b_recv = TRY(Core::MachPort::create_with_right(Core::MachPort::PortRight::Receive));
    auto port_b_send = TRY(port_b_recv.insert_right(Core::MachPort::MessageRight::MakeSend));

    // The child may receive startup messages before it has constructed its transport.
    IPC::Transport::raise_receive_queue_limit(port_b_recv);

    MutexLocker child_registration_locker(Application::transport_bootstrap_server().child_registration_lock());
    process = TRY(Core::Process::spawn(spawn_options));
    watch_with_process_reaper(process->pid());

    Application::transport_bootstrap_server().register_child_transport(process->pid(), IPC::TransportBootstrapMachPorts { move(port_b_recv), move(port_a_send) });

    auto transport = TRY(IPC::Transport::create(move(port_a_recv), move(port_b_send)));
#elif defined(AK_OS_WINDOWS)
    // A Windows pipe cannot carry a handle, so the helper also gets a line to the Browser's handle broker.
    auto channel = TRY(Core::System::duplex_pipe());
    auto broker_channel = TRY(Core::System::duplex_pipe());

    // Only the helper's ends reach the helper, and only this helper.
    spawn_options.inherited_handles.append({ "ipc"sv, channel[1] });
    spawn_options.inherited_handles.append({ "handle-broker"sv, broker_channel[1] });

    process = TRY(Core::Process::spawn(spawn_options));

    auto transport = TRY(IPC::Transport::adopt_pipe(move(channel[0])));

    // A helper in a sandbox may be kept from opening anything by name, and then the broker opens what its sandbox
    // lets it read.
    RefPtr<Core::ProcessFileAccess const> files_of_helper;
    if (spawn_options.sandbox)
        files_of_helper = spawn_options.sandbox->file_access();
    Application::handle_broker_server().add_child(process->handle(), move(broker_channel[0]), move(files_of_helper));
#else
    auto sockets = TRY(Core::System::socketpair(AF_LOCAL, SOCK_STREAM | SOCK_CLOEXEC, 0));

    // Only the helper's end reaches the helper, and only this helper.
    spawn_options.inherited_handles.append({ "ipc"sv, sockets[1] });

#    if defined(AK_OS_LINUX)
    process = fork_from_zygote(type, spawn_options);
    if (!process.has_value())
#    endif
        process = TRY(Core::Process::spawn(spawn_options));

    auto transport = TRY(IPC::Transport::adopt_socket(move(sockets[0])));
#endif

    if (capture_output) {
        // Close write ends in parent
        stdout_pipe[1].close();
        stderr_pipe[1].close();

        // Wrap read ends in File objects
        output_capture.stdout_file = TRY(Core::File::adopt_handle(move(stdout_pipe[0]), Core::File::OpenMode::Read));
        output_capture.stderr_file = TRY(Core::File::adopt_handle(move(stderr_pipe[0]), Core::File::OpenMode::Read));
    }

    terminate_process_on_failure.disarm();
    return ProcessAndIPCTransport { process.release_value(), move(transport), move(output_capture) };
}

ErrorOr<Optional<pid_t>> Process::get_process_pid(StringView process_name, StringView pid_path)
{
    if (!FileSystem::exists(pid_path))
        return OptionalNone {};

    Optional<pid_t> pid;
    {
        auto pid_file = Core::File::open(pid_path, Core::File::OpenMode::Read);
        if (pid_file.is_error()) {
            warnln("Could not open {} PID file '{}': {}", process_name, pid_path, pid_file.error());
            return pid_file.release_error();
        }

        auto contents = pid_file.value()->read_until_eof();
        if (contents.is_error()) {
            warnln("Could not read {} PID file '{}': {}", process_name, pid_path, contents.error());
            return contents.release_error();
        }

        pid = StringView { contents.value() }.to_number<pid_t>();
    }

    if (!pid.has_value()) {
        warnln("{} PID file '{}' exists, but with an invalid PID", process_name, pid_path);
        TRY(FileSystem::remove(pid_path, FileSystem::RecursionMode::Disallowed));
        return OptionalNone {};
    }

    bool const process_not_found = [&pid]() {
#if defined(AK_OS_WINDOWS)
        HANDLE process_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, *pid);
        if (process_handle == nullptr)
            return true;

        // FIXME: We should create an RAII wrapper around HANDLE objects.
        ScopeGuard handle_guard = [&process_handle] { CloseHandle(process_handle); };
        DWORD exit_code = 0;

        if (GetExitCodeProcess(process_handle, &exit_code) == 0)
            return true;

        return exit_code != STILL_ACTIVE;
#else
        return kill(*pid, 0) < 0;
#endif
    }();

    if (process_not_found) {
        warnln("{} PID file '{}' exists with PID {}, but process cannot be found", process_name, pid_path, *pid);
        TRY(FileSystem::remove(pid_path, FileSystem::RecursionMode::Disallowed));
        return OptionalNone {};
    }

    return pid;
}

// This is heavily based on how SystemServer's Service creates its socket.
ErrorOr<Core::SocketHandle> Process::create_ipc_socket(ByteString const& socket_path)
{
    auto socket_address_un = Core::SocketAddress::local(socket_path).to_sockaddr_un();
    if (!socket_address_un.has_value())
        return Error::from_string_literal("IPC socket path does not fit in sockaddr_un; the runtime directory path is too long");

    if (FileSystem::exists(socket_path))
        TRY(FileSystem::remove(socket_path, FileSystem::RecursionMode::Disallowed));

#if defined(AK_OS_WINDOWS)
    auto socket = TRY(Core::System::socket(AF_LOCAL, SOCK_STREAM, 0));
    TRY(Core::System::set_socket_blocking(socket.native(), false));
    TRY(Core::System::set_close_on_exec(socket, true));
#else
#    ifdef SOCK_NONBLOCK
    auto socket = TRY(Core::System::socket(AF_LOCAL, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 0));
#    else
    auto socket = TRY(Core::System::socket(AF_LOCAL, SOCK_STREAM, 0));

    int option = 1;
    TRY(Core::System::ioctl(socket.fd(), FIONBIO, &option));
    TRY(Core::System::fcntl(socket.fd(), F_SETFD, FD_CLOEXEC));
#    endif

#    if !defined(AK_OS_BSD_GENERIC) && !defined(AK_OS_GNU_HURD)
    TRY(Core::System::fchmod(socket.fd(), 0600));
#    endif
#endif

    TRY(Core::System::bind(socket.native(), reinterpret_cast<sockaddr*>(&*socket_address_un), sizeof(*socket_address_un)));
    TRY(Core::System::listen(socket.native(), 16));

    return socket;
}

ErrorOr<Process::ProcessPaths> Process::paths_for_process(StringView process_name, StringView runtime_directory)
{
    auto socket_path = ByteString::formatted("{}/{}.socket", runtime_directory, process_name);
    auto pid_path = ByteString::formatted("{}/{}.pid", runtime_directory, process_name);

    return ProcessPaths { move(socket_path), move(pid_path) };
}

}
