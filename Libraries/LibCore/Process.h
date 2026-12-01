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
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/Span.h>
#include <AK/String.h>
#include <AK/Vector.h>
#include <LibCore/Export.h>
#include <LibCore/File.h>

namespace Core {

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
#endif
};

struct ProcessSpawnOptions {
    StringView name {};
    ByteString executable {};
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

    using FileActionType = Variant<FileAction::OpenFile, FileAction::CloseFile, FileAction::DupFd>;
    Vector<FileActionType> file_actions {};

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

    enum class TerminationMode {
        Graceful,
        Forceful,
    };
    static ErrorOr<void> terminate_process(pid_t, TerminationMode);

    static void wait_for_debugger_and_break();
    static ErrorOr<bool> is_being_debugged();

    pid_t pid() const;

    ErrorOr<int> wait_for_termination() const;

private:
#ifndef AK_OS_WINDOWS
    Process(pid_t pid = -1)
        : m_pid(pid)
    {
    }

    pid_t m_pid;
#else
    Process(void* handle = 0)
        : m_handle(handle)
    {
    }

    void* m_handle;
#endif
};

}
