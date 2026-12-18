/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/Vector.h>
#include <AK/kmalloc.h>
#include <LibCore/Export.h>
#include <LibCore/Handle.h>
#include <LibCore/Process.h>

namespace Core {

// A process that has done the startup work that every process of its kind does, and that then makes each new process
// of that kind as a copy of itself. The copies share the memory of that work with it for as long as none of them writes
// to it, where a process that starts from its executable does the work again and keeps a copy of its own.
//
// A copy is a child of the process that asked for it, as a spawned process is: the process that starts a zygote becomes
// a subreaper, and the zygote forks twice, so that the copy is handed over to it.
class CORE_API Zygote {
    AK_MAKE_NONCOPYABLE(Zygote);
    AK_ALLOC_WITH_KMALLOC;

public:
    // Starts a zygote for the processes that these options would spawn. It does not get their handles, nor their
    // standard output and error, which belong to one process each.
    static ErrorOr<NonnullOwnPtr<Zygote>> start(ProcessSpawnOptions const&);
    ~Zygote();

    // Whether a copy of the zygote is the process that these options would spawn. Only the handles and the standard
    // output and error of a process may differ from what the zygote was started with.
    bool makes_the_process_of(ProcessSpawnOptions const&) const;

    // Makes the process that these options would spawn, which must be one that makes_the_process_of() accepts. The
    // process is a child of this one by the time this returns.
    ErrorOr<Process> fork_process(ProcessSpawnOptions const&);

    // To be called by a process that may have been started as a zygote, once it has done the work to share, and before
    // it has started a thread or opened anything that two processes cannot share.
    // In a process that was started on its own, this returns at once. In a zygote, it returns once in every copy, with
    // the handles of that copy in place for take_inherited_handle() and take_inherited_socket().
    // A zygote first does `work_worth_doing_only_to_share`: what a process on its own does later, or on another thread.
    // NB: A copy gets a new value to guard its stack with, so this has to be called from main(), through functions
    //     that are all NO_STACK_PROTECTOR: one that is not would find the value changed when it returns.
    enum class StartedFrom : u8 {
        Executable,
        Zygote,
    };
    static StartedFrom serve_if_started_as_zygote(Function<void()> work_worth_doing_only_to_share = {});

    struct ExecutableFile {
        u64 device { 0 };
        u64 inode { 0 };
        // A file that could not be asked about is equal to no file.
        bool is_known { false };

        bool operator==(ExecutableFile const& other) const { return is_known && other.is_known && device == other.device && inode == other.inode; }
    };

private:
    Zygote(SocketHandle, ByteString executable, Optional<ExecutableFile> executable_file, Vector<ByteString> arguments, Optional<Vector<ByteString>> environment, StandardStream::Kind standard_input);

    SocketHandle m_socket;
    ByteString m_executable;
    Optional<ExecutableFile> m_executable_file;
    Vector<ByteString> m_arguments;
    Optional<Vector<ByteString>> m_environment;
    StandardStream::Kind m_standard_input;
};

}
