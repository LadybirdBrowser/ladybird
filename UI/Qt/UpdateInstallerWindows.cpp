/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibCore/Process.h>
#include <LibWebView/SystemDescription.h>
#include <UI/Qt/UpdateInstaller.h>

#include <AK/Windows.h>
#include <softpub.h>
#include <wintrust.h>

namespace Ladybird {

// The installer creates this mutex once it is elevated. It then waits for the browser to exit.
static constexpr auto mutex_of_installer = L"org.ladybird.Ladybird.Installing";

static constexpr auto publisher = L"Ladybird Browser Initiative";

// Opening a mutex that exists can also fail with ERROR_ACCESS_DENIED.
static bool mutex_exists(wchar_t const* name)
{
    if (auto* mutex = OpenMutexW(SYNCHRONIZE, FALSE, name)) {
        CloseHandle(mutex);
        return true;
    }
    return GetLastError() == ERROR_ACCESS_DENIED;
}

static ErrorOr<void> check_publisher(HANDLE file, wchar_t const* path)
{
    WINTRUST_FILE_INFO file_info {};
    file_info.cbStruct = sizeof(file_info);
    file_info.pcwszFilePath = path;
    file_info.hFile = file;

    WINTRUST_DATA trust {};
    trust.cbStruct = sizeof(trust);
    trust.dwUIChoice = WTD_UI_NONE;
    trust.fdwRevocationChecks = WTD_REVOKE_NONE;
    trust.dwUnionChoice = WTD_CHOICE_FILE;
    trust.pFile = &file_info;
    trust.dwStateAction = WTD_STATEACTION_VERIFY;

    GUID policy = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    auto* no_window = static_cast<HWND>(INVALID_HANDLE_VALUE);
    auto status = WinVerifyTrust(no_window, &policy, &trust);
    ScopeGuard free_state = [&] {
        trust.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(no_window, &policy, &trust);
    };
    if (status != ERROR_SUCCESS)
        return Error::from_string_literal("Windows does not trust the signature of the installer");

    auto* provider_data = WTHelperProvDataFromStateData(trust.hWVTStateData);
    auto* signer = provider_data ? WTHelperGetProvSignerFromChain(provider_data, 0, FALSE, 0) : nullptr;
    auto* certificate = signer ? WTHelperGetProvCertFromChain(signer, 0) : nullptr;
    if (!certificate || !certificate->pCert)
        return Error::from_string_literal("The installer has no signer");

    Array<wchar_t, 256> name {};
    char common_name[] = szOID_COMMON_NAME;
    CertGetNameStringW(certificate->pCert, CERT_NAME_ATTR_TYPE, 0, common_name, name.data(), name.size());
    if (wcscmp(name.data(), publisher) != 0)
        return Error::from_string_literal("The installer is signed by someone else");
    return {};
}

static ErrorOr<void> check_version(wchar_t const* path, StringView expected_version)
{
    DWORD ignored = 0;
    auto size = GetFileVersionInfoSizeW(path, &ignored);
    if (size == 0)
        return Error::from_windows_error();
    Vector<u8> resource;
    TRY(resource.try_resize(size));
    if (!GetFileVersionInfoW(path, 0, size, resource.data()))
        return Error::from_windows_error();

    VS_FIXEDFILEINFO* info = nullptr;
    UINT info_size = 0;
    if (!VerQueryValueW(resource.data(), L"\\", reinterpret_cast<void**>(&info), &info_size) || !info || info_size < sizeof(*info))
        return Error::from_string_literal("The installer has no version");

    // A file version has four numbers. A release version has fewer, and the missing ones count as zero.
    Array<u64, 4> version { HIWORD(info->dwFileVersionMS), LOWORD(info->dwFileVersionMS), HIWORD(info->dwFileVersionLS), LOWORD(info->dwFileVersionLS) };
    Array<u64, 4> expected {};
    auto parts = expected_version.split_view('.', SplitBehavior::KeepEmpty);
    for (size_t i = 0; i < parts.size(); ++i) {
        auto part = parts[i].to_number<u64>(TrimWhitespace::No);
        if (i >= expected.size() || !part.has_value())
            return Error::from_string_literal("The version of the update does not fit in a file version");
        expected[i] = *part;
    }
    if (version != expected)
        return Error::from_string_literal("The installer has another version than the update");
    return {};
}

ErrorOr<RunningUpdateInstaller> RunningUpdateInstaller::start(ByteString const& path, StringView version)
{
    if (mutex_exists(mutex_of_installer))
        return Error::from_string_literal("Another installer is running");

    // An all-users and a per-user installation can exist side by side, so the installer is told which one to update.
    auto scope = WebView::scope_of_installation();
    if (!scope.has_value())
        return Error::from_string_literal("The installer did not install this copy");

    // The file stays open without write sharing, so nobody can change or replace it between the checks and its start.
    auto wide_path = TRY(to_wide_string(path));
    auto* file = CreateFileW(wide_path.data(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE)
        return Error::from_windows_error();
    ScopeGuard close_file = [&] { CloseHandle(file); };

    TRY(check_publisher(file, wide_path.data()));
    TRY(check_version(wide_path.data(), version));

    Array<ByteString, 5> arguments { "/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/LADYBIRDUPDATE=1", *scope == WebView::InstallationScope::AllUsers ? "/ALLUSERS" : "/CURRENTUSER" };
    auto process = TRY(Core::Process::spawn({ .executable = path, .arguments = arguments }));
    return RunningUpdateInstaller {
        .waits_for_browser_to_end = [] { return mutex_exists(mutex_of_installer); },
        .has_ended = [process = move(process)] { return WaitForSingleObject(process.handle().native(), 0) == WAIT_OBJECT_0; },
    };
}

}
