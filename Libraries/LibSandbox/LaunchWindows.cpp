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
    virtual ErrorOr<void> did_create_suspended_process(void*, void*) override { return {}; }
    virtual NonnullRefPtr<Core::ProcessFileAccess const> file_access() const override { return m_readable_paths; }

private:
    explicit WindowsLaunchSandbox(NonnullRefPtr<Core::ProcessFileAccess const> readable_paths)
        : m_readable_paths(move(readable_paths))
    {
    }

    WindowsAttributes m_attributes;
    NonnullRefPtr<Core::ProcessFileAccess const> m_readable_paths;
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
static u64 mitigations_at_creation()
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

    return mitigations;
}

ErrorOr<NonnullRefPtr<WindowsLaunchSandbox>> WindowsLaunchSandbox::create(Policy const& policy)
{
    auto readable_paths = TRY(readable_paths_of(policy));
    auto sandbox = TRY(adopt_nonnull_ref_or_enomem(new (nothrow) WindowsLaunchSandbox(move(readable_paths))));
    sandbox->m_attributes.job = TRY(create_job(policy));
    sandbox->m_attributes.mitigation_policy[0] = mitigations_at_creation();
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
