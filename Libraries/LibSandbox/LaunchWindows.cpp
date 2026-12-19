/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/NonnullRefPtr.h>
#include <AK/Vector.h>
#include <LibCore/Process.h>
#include <LibSandbox/ReadablePathsWindows.h>
#include <LibSandbox/Sandbox.h>
#include <LibSandbox/TokenWindows.h>

#include <AK/Windows.h>

// Windows decides what a process may do when the process is created, so this is where most of a helper's sandbox is:
// in what the process that launches the helper tells the system about it.

namespace Sandbox {

namespace {

class WindowsLaunchSandbox final : public Core::ProcessLaunchSandbox {
public:
    static ErrorOr<NonnullRefPtr<WindowsLaunchSandbox>> create(Policy const&);
    virtual ~WindowsLaunchSandbox() override;

    virtual WindowsAttributes const& windows_attributes() const override { return m_attributes; }
    virtual ErrorOr<void> did_create_suspended_process(void* process, void* first_thread) override;
    virtual NonnullRefPtr<Core::ProcessFileAccess const> file_access() const override { return m_readable_paths; }

private:
    explicit WindowsLaunchSandbox(NonnullRefPtr<Core::ProcessFileAccess const> readable_paths)
        : m_readable_paths(move(readable_paths))
    {
    }

    WindowsAttributes m_attributes;
    NonnullRefPtr<Core::ProcessFileAccess const> m_readable_paths;
    // The tokens that the helper is launched with.
    HelperTokens m_tokens;
    Confinement m_confinement { Confinement::Limited };
    bool m_may_be_kept_from_the_desktop_apart_from_windows_of_other_programs { false };
};

}

// A job that ends the helper once nothing holds the job anymore. The process that launched the helper holds it for as
// long as it keeps track of the helper, so a helper does not outlive that process, however that process ends.
static ErrorOr<HANDLE> create_job(Policy const& policy)
{
    auto* job = CreateJobObjectW(nullptr, nullptr);
    if (!job)
        return Error::from_windows_error();

    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits {};
    // NB: An exception that nothing handles ends the helper with the code of the exception, without the system asking
    //     the user what to do about it first.
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    if (policy.child_executables.is_empty()) {
        // The helper is the one process the job may have.
        limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
    }
    if (!SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits, sizeof(limits))) {
        auto error = Error::from_windows_error();
        CloseHandle(job);
        return error;
    }
    return job;
}

// Whether the executables of this application are on another machine, as they are when it is run from a share.
static bool application_is_on_a_remote_drive()
{
    Vector<wchar_t> path;
    path.resize(MAX_PATH);
    for (;;) {
        auto length = GetModuleFileNameW(nullptr, path.data(), static_cast<DWORD>(path.size()));
        if (length == 0)
            return false;
        if (length < path.size())
            break;
        path.resize(path.size() * 2);
    }

    Vector<wchar_t> root;
    root.resize(path.size());
    if (!GetVolumePathNameW(path.data(), root.data(), static_cast<DWORD>(root.size())))
        return false;
    return GetDriveTypeW(root.data()) == DRIVE_REMOTE;
}

// What the system is told to hold the helper to from its first instruction.
static u64 mitigations_at_creation(Policy const& policy)
{
    // Nothing loads itself into the helper that the helper did not ask for: no library that the system is configured
    // to load into every process, no hook that another program set, no input method and no Winsock provider.
    u64 mitigations = PROCESS_CREATION_MITIGATION_POLICY_EXTENSION_POINT_DISABLE_ALWAYS_ON;

    // The helper only runs code that a process of at least its own integrity put on this machine. A helper is given
    // places to write to, and what is written from a sandbox must not be loaded into one.
    mitigations |= PROCESS_CREATION_MITIGATION_POLICY_IMAGE_LOAD_NO_LOW_LABEL_ALWAYS_ON;

    // NB: The helper's own libraries are on another machine if the application is run from a share.
    if (!application_is_on_a_remote_drive())
        mitigations |= PROCESS_CREATION_MITIGATION_POLICY_IMAGE_LOAD_NO_REMOTE_ALWAYS_ON;

    if (may_be_kept_from_the_window_system(policy))
        mitigations |= PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON;

    return mitigations;
}

// The system keeps a process from writing to what has more integrity than it has, and a helper has less than this
// process. It does not keep a helper from everything else, though: a helper that this process is open to could end it,
// and one that the token of this process is open to could read who the user is from it. A token is something that can
// be opened, like a file. So both now ask for the integrity of this process of whoever would read them or act on them
// as well.
static void keep_helpers_from_this_process()
{
    static bool s_did_so = false;
    if (s_did_so)
        return;
    s_did_so = true;

    auto result = [&]() -> ErrorOr<void> {
        HANDLE token = nullptr;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | READ_CONTROL | WRITE_OWNER, &token))
            return Error::from_windows_error();
        OwnedHandle close_token { token };

        auto integrity_level = TRY(integrity_level_of_token(token));
        TRY(set_integrity_label_of_object(token, integrity_level, LabelAlsoKeepsFrom::ReadingAndActing));
        TRY(set_integrity_label_of_object(GetCurrentProcess(), integrity_level, LabelAlsoKeepsFrom::ReadingAndActing));
        return {};
    }();
    if (result.is_error())
        dbgln("Could not keep helpers from this process: {}", result.error());
}

// A process loads the libraries it starts with on several threads at once, and only its first thread starts on the
// token that may open them. So the process is told to load them on that thread alone. The system leaves it to the
// process that starts another to say so, in what it passes the new process, and has no call for it.
static ErrorOr<void> have_libraries_loaded_on_the_first_thread(HANDLE process)
{
    // NB: These are where the fields are in every 64-bit version of Windows that has the last of them.
    static_assert(sizeof(void*) == 8);
    static constexpr size_t offset_of_process_parameters_in_environment_block = 0x20;
    static constexpr size_t offset_of_size_in_process_parameters = 0x4;
    static constexpr size_t offset_of_loader_threads_in_process_parameters = 0x40c;

    PROCESS_BASIC_INFORMATION information {};
    if (auto status = NtQueryInformationProcess(process, ProcessBasicInformation, &information, sizeof(information), nullptr); !NT_SUCCESS(status))
        return Error::from_windows_error(RtlNtStatusToDosError(status));
    auto* environment_block = reinterpret_cast<u8 const*>(information.PebBaseAddress);

    u8 const* process_parameters = nullptr;
    u32 size_of_process_parameters = 0;
    if (!ReadProcessMemory(process, environment_block + offset_of_process_parameters_in_environment_block, &process_parameters, sizeof(process_parameters), nullptr)
        || !ReadProcessMemory(process, process_parameters + offset_of_size_in_process_parameters, &size_of_process_parameters, sizeof(size_of_process_parameters), nullptr))
        return Error::from_windows_error();
    if (size_of_process_parameters < offset_of_loader_threads_in_process_parameters + sizeof(u32))
        return Error::from_string_literal("This version of Windows cannot be told how many threads a process loads its libraries on");

    u32 one_thread = 1;
    if (!WriteProcessMemory(process, const_cast<u8*>(process_parameters) + offset_of_loader_threads_in_process_parameters, &one_thread, sizeof(one_thread), nullptr))
        return Error::from_windows_error();
    return {};
}

// A helper is at the desktop of the user like every other process there, whatever its token is refused. It could read
// what is on the clipboard and put something there, tell the windows of other programs what to do, and change how the
// system looks and behaves for the user. A job can keep its processes from all of that. The helpers that are kept
// from it are the ones in lockdown, which have no use for the desktop, and the ones that capture windows, which are
// kept from all of it but the windows of other programs. The others reach devices through it.
//
// The system does not let a job that does this be inside another job, and a helper is inside every job that the
// Browser is in, as it is where a debugger, a terminal or a CI runner started the Browser in one. Whether that is so
// cannot be told before the helper is in its job, so this is done then, and where it cannot be done, the helper goes
// without.
enum class WindowsOfOtherPrograms : u8 {
    KeptFrom,
    LeftReachable,
};
static void keep_helper_from_the_desktop(HANDLE job, WindowsOfOtherPrograms windows_of_other_programs)
{
    JOBOBJECT_BASIC_UI_RESTRICTIONS restrictions {};
    restrictions.UIRestrictionsClass = JOB_OBJECT_UILIMIT_READCLIPBOARD
        | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
        | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
        | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
        | JOB_OBJECT_UILIMIT_GLOBALATOMS
        | JOB_OBJECT_UILIMIT_DESKTOP
        | JOB_OBJECT_UILIMIT_EXITWINDOWS;
    if (windows_of_other_programs == WindowsOfOtherPrograms::KeptFrom)
        restrictions.UIRestrictionsClass |= JOB_OBJECT_UILIMIT_HANDLES;
    (void)SetInformationJobObject(job, JobObjectBasicUIRestrictions, &restrictions, sizeof(restrictions));
}

ErrorOr<void> WindowsLaunchSandbox::did_create_suspended_process(void* process, void* first_thread)
{
    if (m_confinement == Confinement::Lockdown)
        keep_helper_from_the_desktop(m_attributes.job, WindowsOfOtherPrograms::KeptFrom);
    else if (m_may_be_kept_from_the_desktop_apart_from_windows_of_other_programs)
        keep_helper_from_the_desktop(m_attributes.job, WindowsOfOtherPrograms::LeftReachable);

    TRY(have_libraries_loaded_on_the_first_thread(process));

    if (!SetThreadToken(&first_thread, m_tokens.initial.get()))
        return Error::from_windows_error();

    // The system does not refuse a token that the thread may not act on. It quietly gives the thread one that it can
    // only be identified by, and the helper would then fail to start in ways that are hard to tell apart.
    HANDLE token_of_first_thread = nullptr;
    if (!OpenThreadToken(first_thread, TOKEN_QUERY, TRUE, &token_of_first_thread))
        return Error::from_windows_error();
    OwnedHandle close_token { token_of_first_thread };
    SECURITY_IMPERSONATION_LEVEL level {};
    DWORD size = 0;
    if (!GetTokenInformation(token_of_first_thread, TokenImpersonationLevel, &level, sizeof(level), &size))
        return Error::from_windows_error();
    if (level < SecurityImpersonation)
        return Error::from_string_literal("The system did not let the helper start on the token that it starts on");
    return {};
}

ErrorOr<NonnullRefPtr<WindowsLaunchSandbox>> WindowsLaunchSandbox::create(Policy const& policy)
{
    auto readable_paths = TRY(readable_paths_of(policy));
    auto sandbox = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) WindowsLaunchSandbox(move(readable_paths))));
    sandbox->m_attributes.job = TRY(create_job(policy));
    sandbox->m_confinement = confinement_of(policy);
    sandbox->m_may_be_kept_from_the_desktop_apart_from_windows_of_other_programs = may_be_kept_from_the_desktop_apart_from_windows_of_other_programs(policy);
    sandbox->m_tokens = TRY(create_tokens_for_helper(policy));
    sandbox->m_attributes.primary_token = sandbox->m_tokens.primary.get();

    // NB: A helper in lockdown opens nothing by name, whatever is written on it. The Browser opens its files.
    if (sandbox->m_confinement != Confinement::Lockdown)
        TRY(mark_paths_for_helper(policy, sandbox->m_tokens));
    keep_helpers_from_this_process();
    sandbox->m_attributes.mitigation_policy[0] = mitigations_at_creation(policy);
    sandbox->m_attributes.forbids_child_processes = policy.child_executables.is_empty();
    return sandbox;
}

WindowsLaunchSandbox::~WindowsLaunchSandbox()
{
    if (m_attributes.job)
        CloseHandle(m_attributes.job);
}

ErrorOr<RefPtr<Core::ProcessLaunchSandbox>> prepare_launch(Policy const& policy)
{
    return RefPtr<Core::ProcessLaunchSandbox> { TRY(WindowsLaunchSandbox::create(policy)) };
}

}
