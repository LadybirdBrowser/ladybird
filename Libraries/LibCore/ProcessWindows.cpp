/*
 * Copyright (c) 2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 * Copyright (c) 2023-2024, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2024, stasoid <stasoid@yahoo.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Assertions.h>
#include <AK/ByteBuffer.h>
#include <AK/QuickSort.h>
#include <AK/ScopeGuard.h>
#include <AK/String.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <AK/Windows.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>

namespace Core {

Process::Process(Process&& other) = default;
Process& Process::operator=(Process&& other) = default;
Process::~Process() = default;

static ErrorOr<HANDLE> duplicate_inheritable_handle(HANDLE handle)
{
    HANDLE duplicate = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), handle, GetCurrentProcess(), &duplicate, 0, TRUE, DUPLICATE_SAME_ACCESS))
        return Error::from_windows_error();
    return duplicate;
}

// Quotes an argument so that the C runtime of the child reads it back as it is. Backslashes stand for themselves, except
// in front of a quote: there, each pair of them is one backslash, and one more makes the quote part of the argument.
static void append_quoted_argument(StringBuilder& builder, StringView argument)
{
    builder.append('"');
    size_t pending_backslashes = 0;
    for (auto character : argument) {
        if (character == '\\') {
            ++pending_backslashes;
            continue;
        }
        if (character == '"') {
            builder.append_repeated('\\', pending_backslashes * 2 + 1);
        } else {
            builder.append_repeated('\\', pending_backslashes);
        }
        pending_backslashes = 0;
        builder.append(character);
    }
    // The backslashes that end the argument are followed by the closing quote.
    builder.append_repeated('\\', pending_backslashes * 2);
    builder.append('"');
}

static ErrorOr<Vector<wchar_t>> command_line_for(ProcessSpawnOptions const& options)
{
    StringBuilder builder;
    // NB: The system finds the program by the first token, which it reads up to its closing quote. A name without a
    //     directory would be searched for, so it is given the current one where no search is asked for.
    if (!options.search_for_executable_in_path && !options.executable.find_any_of("\\/:"sv).has_value())
        builder.appendff("\"./{}\"", options.executable);
    else
        builder.appendff("\"{}\"", options.executable);

    for (auto const& argument : options.arguments) {
        builder.append(' ');
        append_quoted_argument(builder, argument);
    }
    return to_wide_string(builder.string_view());
}

static ErrorOr<Vector<Vector<wchar_t>>> environment_of_this_process()
{
    auto* block = GetEnvironmentStringsW();
    if (!block)
        return Error::from_windows_error();
    ScopeGuard free_block = [&] { FreeEnvironmentStringsW(block); };

    Vector<Vector<wchar_t>> entries;
    for (auto const* variable = block; *variable; variable += wcslen(variable) + 1) {
        Vector<wchar_t> entry;
        TRY(entry.try_append(variable, wcslen(variable) + 1));
        TRY(entries.try_append(move(entry)));
    }
    return entries;
}

static bool is_inherited_handles_environment_entry(Vector<wchar_t> const& entry)
{
    auto utf8_entry = Utf16View { reinterpret_cast<char16_t const*>(entry.data()), entry.size() - 1 }.to_utf8();
    return !utf8_entry.is_error() && is_inherited_handles_environment_entry(utf8_entry.value().bytes_as_string_view());
}

// The environment of a process is a run of NAME=value strings, each ended by a null, with another null after the last.
static ErrorOr<Vector<wchar_t>> environment_block_for(ProcessSpawnOptions const& options)
{
    Vector<Vector<wchar_t>> entries;
    if (options.environment.has_value()) {
        TRY(entries.try_ensure_capacity(options.environment->size() + 1));
        for (auto const& entry : *options.environment) {
            if (!is_inherited_handles_environment_entry(entry))
                entries.unchecked_append(TRY(to_wide_string(entry)));
        }
    } else {
        entries = TRY(environment_of_this_process());
        entries.remove_all_matching([](auto const& entry) { return is_inherited_handles_environment_entry(entry); });
    }
    if (!options.inherited_handles.is_empty())
        TRY(entries.try_append(TRY(to_wide_string(TRY(inherited_handles_environment_entry(options.inherited_handles))))));

    // NB: A name may begin with an equals sign, as the names do that the command interpreter keeps the current directory
    //     of each drive under.
    auto name_length = [](Vector<wchar_t> const& entry) {
        for (size_t index = 1; index + 1 < entry.size(); ++index) {
            if (entry[index] == L'=')
                return static_cast<int>(index);
        }
        return static_cast<int>(entry.size() - 1);
    };
    // The system looks a variable up in a block that is sorted by name, without regard to case.
    quick_sort(entries, [&](auto const& a, auto const& b) {
        return CompareStringOrdinal(a.data(), name_length(a), b.data(), name_length(b), TRUE) == CSTR_LESS_THAN;
    });

    Vector<wchar_t> block;
    for (auto const& entry : entries)
        TRY(block.try_append(entry.data(), entry.size()));
    if (entries.is_empty())
        TRY(block.try_append(L'\0'));
    TRY(block.try_append(L'\0'));
    return block;
}

static ErrorOr<Handle> open_null_device(DWORD access)
{
    auto* handle = CreateFileW(L"NUL", access, FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, OPEN_EXISTING, 0, nullptr);
    if (handle == INVALID_HANDLE_VALUE)
        return Error::from_windows_error();
    return Handle::adopt(handle);
}

// A job that this process holds for as long as it lives. The system ends the processes of a job once nothing holds the
// job anymore, so a child in this one does not outlive this process, however this process ends.
static HANDLE job_that_ends_with_this_process()
{
    static HANDLE s_job = []() -> HANDLE {
        auto* job = CreateJobObjectW(nullptr, nullptr);
        if (!job)
            return nullptr;
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits {};
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits, sizeof(limits))) {
            CloseHandle(job);
            return nullptr;
        }
        return job;
    }();
    return s_job;
}

ErrorOr<Process> Process::spawn(ProcessSpawnOptions const& options)
{
    // The child inherits only the handles listed for it, as posix_spawn's file actions give a child only the
    // descriptors they name, so a handle passed to one child never reaches another spawned meanwhile.
    Vector<HANDLE> inherited_handles;
    Vector<HANDLE> handles_to_make_uninheritable;
    Vector<HANDLE> duplicates_to_close;
    ScopeGuard clean_up_handles = [&] {
        for (auto* handle : handles_to_make_uninheritable)
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
        for (auto* handle : duplicates_to_close)
            CloseHandle(handle);
    };
    auto let_child_inherit = [&](HANDLE handle) -> ErrorOr<void> {
        if (inherited_handles.contains_slow(handle))
            return {};
        DWORD flags = 0;
        if (!GetHandleInformation(handle, &flags))
            return Error::from_windows_error();
        if (!(flags & HANDLE_FLAG_INHERIT)) {
            if (!SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT))
                return Error::from_windows_error();
            handles_to_make_uninheritable.append(handle);
        }
        TRY(inherited_handles.try_append(handle));
        return {};
    };

    Array<Handle, 3> null_devices_for_child;
    auto standard_handle_for = [&](StandardStream const& stream, DWORD own_stream, DWORD null_device_access, Handle& null_device) -> ErrorOr<HANDLE> {
        switch (stream.kind()) {
        case StandardStream::Kind::Inherited:
            return GetStdHandle(own_stream);
        case StandardStream::Kind::NullDevice:
            null_device = TRY(open_null_device(null_device_access));
            return null_device.native();
        case StandardStream::Kind::Handle:
            return stream.given_handle().native();
        }
        VERIFY_NOT_REACHED();
    };
    Array<HANDLE, 3> standard_handles {
        TRY(standard_handle_for(options.standard_input, STD_INPUT_HANDLE, GENERIC_READ, null_devices_for_child[0])),
        TRY(standard_handle_for(options.standard_output, STD_OUTPUT_HANDLE, GENERIC_WRITE, null_devices_for_child[1])),
        TRY(standard_handle_for(options.standard_error, STD_ERROR_HANDLE, GENERIC_WRITE, null_devices_for_child[2])),
    };
    // The standard descriptor numbers are this process's own standard handles, which all share one value where it has
    // none, so an action takes the first matching stream that no earlier action took.
    Array<int, 3> standard_fds { STDIN_FILENO, STDOUT_FILENO, STDERR_FILENO };
    Array<bool, 3> standard_handle_is_redirected { !options.standard_input.is_inherited(), !options.standard_output.is_inherited(), !options.standard_error.is_inherited() };
    auto redirect_standard_stream = [&](int fd, HANDLE handle) {
        for (size_t index : { 1uz, 2uz, 0uz }) {
            if (fd != standard_fds[index] || standard_handle_is_redirected[index])
                continue;
            standard_handles[index] = handle;
            standard_handle_is_redirected[index] = true;
            return true;
        }
        return false;
    };
    // The files that are opened for the child, which stay open here until the child has its copies of them.
    Vector<NonnullOwnPtr<File>> files_opened_for_child;
    for (auto const& file_action : options.file_actions) {
        TRY(file_action.visit(
            [&](FileAction::DupFd const& action) -> ErrorOr<void> {
                auto handle = to_handle(action.write_fd);
                if (redirect_standard_stream(action.fd, handle))
                    return {};
                // A handle cannot be renumbered, but an inherited handle keeps its value in the child.
                if (action.fd != action.write_fd)
                    return Error::from_string_literal("A handle can only reach a child process under its own value");
                return let_child_inherit(handle);
            },
            [&](FileAction::OpenFile const& action) -> ErrorOr<void> {
                // A handle gets whatever value the system gives it, so only a standard stream, which the child finds by
                // what it is for, can be opened for the child.
                auto file = TRY(File::open(action.path, action.mode));
                if (!redirect_standard_stream(action.fd, to_handle(file->fd())))
                    return Error::from_string_literal("Only a standard stream can be opened for a child process on Windows");
                TRY(files_opened_for_child.try_append(move(file)));
                return {};
            },
            [](FileAction::CloseFile const&) -> ErrorOr<void> {
                return Error::from_string_literal("This file action is not supported on Windows");
            }));
    }

    for (auto const& inherited_handle : options.inherited_handles) {
        TRY(let_child_inherit(inherited_handle.handle().visit(
            [](NonnullRawPtr<Handle const> handle) { return handle->native(); },
            [](NonnullRawPtr<SocketHandle const> socket) { return reinterpret_cast<HANDLE>(socket->native()); })));
    }

    // The child finds its standard handles in its startup info, so each is passed as a duplicate that is inheritable
    // for this spawn alone.
    bool has_standard_handles = false;
    for (auto& handle : standard_handles) {
        if (!handle || handle == INVALID_HANDLE_VALUE)
            continue;
        handle = TRY(duplicate_inheritable_handle(handle));
        TRY(duplicates_to_close.try_append(handle));
        TRY(inherited_handles.try_append(handle));
        has_standard_handles = true;
    }

    auto command_line = TRY(command_line_for(options));

    // Without an environment of its own, the child inherits the one of this process, which then has the table of its
    // inherited handles added.
    auto has_environment_block = options.environment.has_value() || !options.inherited_handles.is_empty();
    Vector<wchar_t> environment;
    if (has_environment_block)
        environment = TRY(environment_block_for(options));

    STARTUPINFOEXW startup_info = {};
    startup_info.StartupInfo.cb = sizeof(startup_info);
    if (has_standard_handles) {
        startup_info.StartupInfo.dwFlags |= STARTF_USESTDHANDLES;
        startup_info.StartupInfo.hStdInput = standard_handles[0];
        startup_info.StartupInfo.hStdOutput = standard_handles[1];
        startup_info.StartupInfo.hStdError = standard_handles[2];
    }

    // What the system is told about the child as it creates it: the handles it inherits, and what a sandbox has it
    // start in. The system reads each of these where it is, so they stay in place until the child exists.
    ProcessLaunchSandbox::WindowsAttributes sandbox_attributes;
    if (options.sandbox)
        sandbox_attributes = options.sandbox->windows_attributes();

    Vector<HANDLE, 1> jobs;
    if (sandbox_attributes.job) {
        jobs.append(static_cast<HANDLE>(sandbox_attributes.job));
    } else if (options.die_with_parent) {
        // NB: The job of a sandbox ends the child with the one that holds the sandbox, so the child needs no other.
        if (auto* job = job_that_ends_with_this_process())
            jobs.append(job);
    }
    Array<DWORD64, 2> mitigation_policy { sandbox_attributes.mitigation_policy[0], sandbox_attributes.mitigation_policy[1] };
    auto has_mitigation_policy = mitigation_policy[0] != 0 || mitigation_policy[1] != 0;
    DWORD child_process_policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;

    DWORD attribute_count = 0;
    if (!inherited_handles.is_empty())
        ++attribute_count;
    if (!jobs.is_empty())
        ++attribute_count;
    if (has_mitigation_policy)
        ++attribute_count;
    if (sandbox_attributes.forbids_child_processes)
        ++attribute_count;

    ByteBuffer attribute_list_storage;
    if (attribute_count > 0) {
        SIZE_T attribute_list_size = 0;
        InitializeProcThreadAttributeList(nullptr, attribute_count, 0, &attribute_list_size);
        attribute_list_storage = TRY(ByteBuffer::create_zeroed(attribute_list_size));
        startup_info.lpAttributeList = reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(attribute_list_storage.data());
        if (!InitializeProcThreadAttributeList(startup_info.lpAttributeList, attribute_count, 0, &attribute_list_size))
            return Error::from_windows_error();
    }
    ScopeGuard delete_attribute_list = [&] {
        if (startup_info.lpAttributeList)
            DeleteProcThreadAttributeList(startup_info.lpAttributeList);
    };
    auto set_attribute = [&](DWORD_PTR attribute, void* value, size_t size) -> ErrorOr<void> {
        if (!UpdateProcThreadAttribute(startup_info.lpAttributeList, 0, attribute, value, size, nullptr, nullptr))
            return Error::from_windows_error();
        return {};
    };
    if (!inherited_handles.is_empty())
        TRY(set_attribute(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, inherited_handles.data(), inherited_handles.size() * sizeof(HANDLE)));
    if (!jobs.is_empty())
        TRY(set_attribute(PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.data(), jobs.size() * sizeof(HANDLE)));
    if (has_mitigation_policy)
        TRY(set_attribute(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, mitigation_policy.data(), sizeof(mitigation_policy)));
    if (sandbox_attributes.forbids_child_processes)
        TRY(set_attribute(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &child_process_policy, sizeof(child_process_policy)));

    PROCESS_INFORMATION process_info = {};

    DWORD creation_flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT;
    if (options.new_process_group)
        creation_flags |= CREATE_NEW_PROCESS_GROUP;
    if (options.without_console)
        creation_flags |= DETACHED_PROCESS;
    // A sandbox finishes what it has the child start in before the child runs anything.
    if (options.sandbox)
        creation_flags |= CREATE_SUSPENDED;

    auto* environment_block = has_environment_block ? environment.data() : nullptr;
    BOOL result = FALSE;
    if (sandbox_attributes.primary_token) {
        result = CreateProcessAsUserW(
            static_cast<HANDLE>(sandbox_attributes.primary_token),
            NULL,
            command_line.data(),
            NULL, // process security attributes
            NULL, // primary thread security attributes
            !inherited_handles.is_empty(),
            creation_flags,
            environment_block,
            NULL, // working directory
            &startup_info.StartupInfo,
            &process_info);
    } else {
        result = CreateProcessW(
            NULL,
            command_line.data(),
            NULL, // process security attributes
            NULL, // primary thread security attributes
            !inherited_handles.is_empty(),
            creation_flags,
            environment_block,
            NULL, // working directory
            &startup_info.StartupInfo,
            &process_info);
    }

    if (!result)
        return Error::from_windows_error();

    ScopeGuard close_thread = [&] { CloseHandle(process_info.hThread); };

    if (options.sandbox) {
        // NB: A child that could not be put in its sandbox is ended rather than left to run without it.
        ArmedScopeGuard end_child = [&] {
            TerminateProcess(process_info.hProcess, 1);
            CloseHandle(process_info.hProcess);
        };
        TRY(options.sandbox->did_create_suspended_process(process_info.hProcess, process_info.hThread));
        if (ResumeThread(process_info.hThread) == static_cast<DWORD>(-1))
            return Error::from_windows_error();
        end_child.disarm();
    }

    return Process(Handle::adopt(process_info.hProcess));
}

ErrorOr<Process> Process::spawn(StringView path, ReadonlySpan<ByteString> arguments)
{
    return spawn({
        .executable = path,
        .arguments = arguments,
    });
}

ErrorOr<Process> Process::spawn(StringView path, ReadonlySpan<StringView> arguments)
{
    Vector<ByteString> backing_strings;
    backing_strings.ensure_capacity(arguments.size());
    for (auto argument : arguments)
        backing_strings.append(argument);

    return spawn({
        .executable = path,
        .arguments = backing_strings,
    });
}

void Process::terminate_immediately(int status)
{
    // TerminateProcess() is stronger than the CRT's _exit(), since it skips
    // DLL detach notifications and the other ExitProcess() teardown paths.
    TerminateProcess(GetCurrentProcess(), static_cast<UINT>(status));
    VERIFY_NOT_REACHED();
}

static ErrorOr<void> ask_windows_of_process_to_close(pid_t pid)
{
    // There is no SIGTERM equivalent on Windows; the closest honest approximation is
    // asking every top-level window of the process to close. Console or windowless
    // processes will not observe this.
    if (!EnumWindows([](HWND hwnd, LPARAM l_param) -> BOOL {
            DWORD window_pid = 0;
            GetWindowThreadProcessId(hwnd, &window_pid);
            if (window_pid == static_cast<DWORD>(l_param))
                PostMessage(hwnd, WM_CLOSE, 0, 0);
            return TRUE;
        },
            pid))
        return Error::from_windows_error();
    return {};
}

// Get the full path of the executable file of the current process
ErrorOr<String> Process::get_name()
{
    Vector<wchar_t, MAX_PATH> path;
    path.resize(MAX_PATH);

    DWORD length = GetModuleFileNameW(NULL, path.data(), MAX_PATH);

    if (length == path.size() && GetLastError() == ERROR_INSUFFICIENT_BUFFER) {
        path.resize(UNICODE_STRING_MAX_CHARS);
        length = GetModuleFileNameW(NULL, path.data(), UNICODE_STRING_MAX_CHARS);
    }

    if (!length)
        return Error::from_windows_error();

    return MUST(Utf16View { reinterpret_cast<char16_t const*>(path.data()), length }.to_utf8());
}

ErrorOr<bool> Process::is_being_debugged()
{
    return IsDebuggerPresent();
}

// Forces the process to sleep until a debugger is attached, then breaks.
void Process::wait_for_debugger_and_break()
{
    bool print_message = true;
    for (;;) {
        if (IsDebuggerPresent()) {
            DebugBreak();
            return;
        }
        if (print_message) {
            dbgln("Process {} with pid {} is sleeping, waiting for debugger.", Process::get_name(), GetCurrentProcessId());
            print_message = false;
        }
        Sleep(100);
    }
}

pid_t Process::pid() const
{
    return GetProcessId(m_handle.native());
}

ErrorOr<void> Process::terminate(TerminationMode mode) const
{
    if (mode == TerminationMode::Graceful)
        return ask_windows_of_process_to_close(pid());

    if (TerminateProcess(m_handle.native(), 1))
        return {};
    auto error = Error::from_windows_error();
    if (WaitForSingleObject(m_handle.native(), 0) == WAIT_OBJECT_0)
        return {};
    return error;
}

ErrorOr<int> Process::wait_for_termination() const
{
    auto result = WaitForSingleObject(m_handle.native(), INFINITE);
    if (result == WAIT_FAILED)
        return Error::from_windows_error();

    DWORD exit_code = 0;
    if (!GetExitCodeProcess(m_handle.native(), &exit_code))
        return Error::from_windows_error();

    return exit_code;
}

}
