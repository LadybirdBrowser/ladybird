/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibSandbox/Sandbox.h>
#include <LibSandbox/TokenWindows.h>

#include <AK/Windows.h>
#include <LibCore/Process.h>

// Windows confines a helper from outside, as the helper is created, so most of its sandbox is already around a helper
// when it gets here: see LaunchWindows.cpp. What is left to the helper is to give up what it was only given to start
// with.

namespace Sandbox {

static HANDLE take_hold_of_token_of_this_thread()
{
    HANDLE token = nullptr;
    if (!OpenThreadToken(GetCurrentThread(), TOKEN_QUERY | TOKEN_IMPERSONATE, FALSE, &token))
        return nullptr;
    return token;
}

static HANDLE s_token_that_the_first_thread_started_on = take_hold_of_token_of_this_thread();

static ErrorOr<bool> this_thread_runs_on_a_token()
{
    HANDLE token = nullptr;
    if (OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, FALSE, &token)) {
        CloseHandle(token);
        return true;
    }
    if (GetLastError() == ERROR_NO_TOKEN)
        return false;
    return Error::from_windows_error();
}

static ErrorOr<void> put_back_token_that_a_library_took_off_this_thread(HANDLE token)
{
    if (!SetThreadToken(nullptr, token))
        return Error::from_windows_error();
    if (!TRY(this_thread_runs_on_a_token()))
        return Error::from_string_literal("The system did not let this process take back the token that it started on");
    return {};
}

static void attach_to_the_window_system()
{
    (void)LoadLibraryW(L"user32.dll");
}

ErrorOr<void> enter(Policy const& policy)
{
    // The process runs on the token that it is confined by, which is too little to start a process on. So its launcher
    // has its first thread start on another, which is allowed what the Browser is. That thread is this one.
    OwnedHandle token_that_this_thread_started_on { exchange(s_token_that_the_first_thread_started_on, nullptr) };
    if (!TRY(this_thread_runs_on_a_token())) {
        if (!token_that_this_thread_started_on)
            return Error::from_string_literal("This process was not launched in a sandbox, and Windows has no way for a process to enter one by itself");
        TRY(put_back_token_that_a_library_took_off_this_thread(token_that_this_thread_started_on.get()));
    }
    token_that_this_thread_started_on.close();

#if defined(LADYBIRD_PGO_GENERATE)
    // A sandboxed process cannot write its profile.
    Core::Process::stop_writing_profile_counters();
#endif

    // What says where a helper crashed loads the library that walks the stack when it first needs it, which would be
    // too late for a helper that may not open a file anymore. A crash would then end in a second one.
    (void)LoadLibraryW(L"dbghelp.dll");

    if (!may_be_kept_from_the_window_system(policy))
        attach_to_the_window_system();

    // Winsock sets itself up the first time that a socket is used, from what it finds in the registry and in a library
    // that it loads then. A helper in lockdown is handed sockets to use, and by then it is too late for that as well,
    // so Winsock would not know such a socket for one. Making a socket now has it set itself up.
    if (auto first_socket = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP); first_socket != INVALID_SOCKET)
        closesocket(first_socket);

    // The helper may have started with more integrity than it is to have, where the system would not have let it start
    // with less. It can lower its own, for good.
    {
        HANDLE token_of_this_process = nullptr;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &token_of_this_process))
            return Error::from_windows_error();
        OwnedHandle close_token { token_of_this_process };

        auto integrity_level = final_integrity_level_of(confinement_of(policy));
        if (TRY(integrity_level_of_token(token_of_this_process)) > to_underlying(integrity_level)) {
            // The system wrote the integrity that the process started with on the process, and keeps whatever has
            // less from opening it. That is about to include the process itself, which Winsock for one opens to copy
            // a socket. So the process first writes the integrity that it is to have on itself, while it still may.
            TRY(set_integrity_label_of_object(GetCurrentProcess(), to_underlying(integrity_level), LabelAlsoKeepsFrom::Reading));
            TRY(set_integrity_level_of_token(token_of_this_process, integrity_level));
        }
    }

    // From here on, this thread runs on the token of the process, like every other thread of it.
    if (!RevertToSelf())
        return Error::from_windows_error();

#if !defined(HAS_ADDRESS_SANITIZER)
    // What gets a helper to run code of its choosing often does so by having it make memory that it wrote executable.
    // A helper that has no need to do that is kept from it.
    // NB: The address sanitizer does need to.
    if (may_be_kept_from_generating_code(policy)) {
        PROCESS_MITIGATION_DYNAMIC_CODE_POLICY dynamic_code {};
        dynamic_code.ProhibitDynamicCode = 1;
        if (!SetProcessMitigationPolicy(ProcessDynamicCodePolicy, &dynamic_code, sizeof(dynamic_code)))
            return Error::from_windows_error();
    }
#endif

    return {};
}

}
