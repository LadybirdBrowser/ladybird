/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Forward.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibCore/Export.h>
#include <LibCore/File.h>
#include <LibCore/InheritedHandles.h>

#if defined(AK_OS_WINDOWS)
#    include <AK/AtomicRefCounted.h>
#    include <AK/NonnullRefPtr.h>
#    include <LibCore/AccessBroker.h>
#endif

namespace Core {

#if !defined(AK_OS_WINDOWS)
namespace FileAction {

struct OpenFile {
    ByteString path;
    File::OpenMode mode = File::OpenMode::NotOpen;
    int fd = -1;
    mode_t permissions = 0600;
};

struct CloseFile {
    int fd { -1 };
};

struct DupFd {
    int write_fd { -1 };
    int fd { -1 };
};

}
#endif

#if defined(AK_OS_WINDOWS)
// The files that a sandbox lets a process read. The sandbox may keep the process from opening anything by name, and
// then the process that launched it opens these for it, on whichever thread it serves the process.
class ProcessFileAccess : public AtomicRefCounted<ProcessFileAccess> {
public:
    virtual ~ProcessFileAccess() = default;

    // Opens the file or directory at the path, if the process may read it. The handle belongs to this process, and
    // allows what was asked for and nothing else.
    virtual ErrorOr<Handle> open(StringView path, AccessBroker::File) const = 0;
};
#endif

// What confines a new process from outside, on a system that has the process that starts another decide what the other
// may do. LibSandbox makes these from a helper's policy, and a spawn that is given one starts the process within it.
class ProcessLaunchSandbox : public RefCounted<ProcessLaunchSandbox> {
public:
    virtual ~ProcessLaunchSandbox() = default;

#if defined(AK_OS_WINDOWS)
    // What the system is told about the process as it creates it. The handles belong to the sandbox, which outlives the
    // spawn.
    struct WindowsAttributes {
        // The token that the process runs on, or null for it to run on the token of this process.
        void* primary_token { nullptr };
        // A job that the process is in from the start, or null for none.
        void* job { nullptr };
        // The mitigations that the process is created with, as PROCESS_CREATION_MITIGATION_POLICY flags.
        Array<u64, 2> mitigation_policy {};
        // Whether the process is kept from creating processes of its own.
        bool forbids_child_processes { false };
    };
    virtual WindowsAttributes const& windows_attributes() const = 0;

    // Called once the process exists, and before its first thread has run, with handles to the two that the spawn
    // closes afterwards. A failure ends the process.
    virtual ErrorOr<void> did_create_suspended_process(void* process, void* first_thread) = 0;

    // The files that the process may have opened for it. This is apart from the sandbox, so that what serves the
    // process can hold on to it without also keeping the process running.
    virtual NonnullRefPtr<ProcessFileAccess const> file_access() const = 0;
#endif
};

class StandardStream {
public:
    enum class Kind : u8 {
        Inherited,
        NullDevice,
        Handle,
    };

    StandardStream() = default;

    static StandardStream inherited() { return {}; }
    static StandardStream null_device() { return StandardStream { Kind::NullDevice, nullptr }; }
    static StandardStream handle(Handle const& handle) { return StandardStream { Kind::Handle, &handle }; }
    static StandardStream handle(Handle&&) = delete;

    Kind kind() const { return m_kind; }
    bool is_inherited() const { return m_kind == Kind::Inherited; }
    Handle const& given_handle() const
    {
        VERIFY(m_kind == Kind::Handle);
        return *m_handle;
    }

private:
    StandardStream(Kind kind, Handle const* handle)
        : m_kind(kind)
        , m_handle(handle)
    {
    }

    Kind m_kind { Kind::Inherited };
    Handle const* m_handle { nullptr };
};

struct ProcessSpawnOptions {
    StringView name {};
    ByteString executable {};
#if defined(AK_OS_LINUX)
    // Execute this close-on-exec descriptor, keeping the executable path as argv[0].
    Optional<int> executable_fd {};
#endif
    bool search_for_executable_in_path { false };
    // On supported platforms, ask the kernel to terminate this process when its parent dies.
    bool die_with_parent { false };
    // Start this process in a process group of its own, so that the signals a terminal sends to its foreground job,
    // such as SIGINT for Ctrl+C, do not reach it. SIGTTOU starts out blocked, so that writing to a terminal with tostop
    // set does not stop it. On Windows, the new process group only keeps Ctrl+C from it.
    bool new_process_group { false };
    // On Windows, start this process without a console, where it would otherwise share the one of this process. A
    // process on a console can read what is typed into it and type into it, whatever else it is kept from, so a
    // process that is to be confined must not be on the one that a shell reads its commands from. Its standard streams
    // are then only of use to it if they are files or pipes.
    bool without_console { false };
    ReadonlySpan<ByteString> arguments {};
    // The child's whole environment, as NAME=value strings. Without it, the child inherits the environment of this
    // process.
    Optional<Vector<ByteString>> environment {};

    StandardStream standard_input {};
    StandardStream standard_output {};
    StandardStream standard_error {};
    Vector<InheritedHandle> inherited_handles {};

#if !defined(AK_OS_WINDOWS)
    using FileActionType = Variant<FileAction::OpenFile, FileAction::CloseFile, FileAction::DupFd>;
    Vector<FileActionType> file_actions {};
#endif

    // Where the system confines a process from outside, the sandbox to start this one in.
    RefPtr<ProcessLaunchSandbox> sandbox {};
};

class CORE_API Process {
    AK_MAKE_NONCOPYABLE(Process);

public:
    Process(Process&& other);
    Process& operator=(Process&& other);
    ~Process();

    static ErrorOr<Process> spawn(ProcessSpawnOptions const& options);

    static ErrorOr<Process> spawn(StringView path, ReadonlySpan<ByteString> arguments);
    static ErrorOr<Process> spawn(StringView path, ReadonlySpan<StringView> arguments);

    static ErrorOr<String> get_name();

    [[noreturn]] static void terminate_immediately(int status);
#if defined(LADYBIRD_PGO_GENERATE)
    static void write_profile_counters();
    static void stop_writing_profile_counters();
#endif

    enum class TerminationMode {
        Graceful,
        Forceful,
    };
#if !defined(AK_OS_WINDOWS)
    static ErrorOr<void> terminate_process(pid_t, TerminationMode);
#endif

    static void wait_for_debugger_and_break();
    static ErrorOr<bool> is_being_debugged();

    pid_t pid() const;
#if defined(AK_OS_WINDOWS)
    Handle const& handle() const { return m_handle; }
#endif

    ErrorOr<void> terminate(TerminationMode) const;
    ErrorOr<int> wait_for_termination() const;

    struct TerminationStatus {
        u32 exit_code { 0 };
        int signal { 0 };
        ByteString signal_name {};
    };
    // A status means the child has been reaped, so its PID may already belong to another process.
    ErrorOr<Optional<TerminationStatus>> poll_for_termination() const;

private:
#ifndef AK_OS_WINDOWS
    friend class Zygote;

    Process(pid_t pid = -1)
        : m_pid(pid)
    {
    }

    pid_t m_pid;
#else
    explicit Process(Handle handle)
        : m_handle(move(handle))
    {
    }

    Handle m_handle;
#endif
};

}

#if defined(LADYBIRD_PGO_GENERATE)
extern "C" void ladybird_core_process_write_profile_counters();
#endif
