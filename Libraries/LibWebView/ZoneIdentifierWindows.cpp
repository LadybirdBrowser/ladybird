/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/StringView.h>
#include <LibCore/File.h>
#include <LibWebView/ZoneIdentifierWindows.h>

#include <AK/Windows.h>

namespace WebView {

static bool user_policy_forbids_zone_information()
{
    static constexpr DWORD do_not_save_zone_information = 1;

    DWORD value = 0;
    DWORD value_size = sizeof(value);
    auto status = RegGetValueW(HKEY_CURRENT_USER, L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Attachments", L"SaveZoneInformation", RRF_RT_REG_DWORD, nullptr, &value, &value_size);
    return status == ERROR_SUCCESS && value == do_not_save_zone_information;
}

static bool volume_lacks_named_streams(HANDLE file)
{
    DWORD file_system_flags = 0;
    if (!GetVolumeInformationByHandleW(file, nullptr, 0, nullptr, nullptr, &file_system_flags, nullptr, 0))
        return false;
    return (file_system_flags & FILE_NAMED_STREAMS) == 0;
}

ErrorOr<void> mark_as_from_internet_zone(Core::File const& file)
{
    static constexpr auto internet_zone_identifier = "[ZoneTransfer]\r\nZoneId=3\r\n"sv;

    auto file_handle = file.handle().native();
    if (user_policy_forbids_zone_information() || volume_lacks_named_streams(file_handle))
        return {};

    wchar_t stream_name[] = L":Zone.Identifier";
    UNICODE_STRING stream_name_relative_to_file;
    RtlInitUnicodeString(&stream_name_relative_to_file, stream_name);
    OBJECT_ATTRIBUTES attributes;
    InitializeObjectAttributes(&attributes, &stream_name_relative_to_file, 0, file_handle, nullptr);

    HANDLE stream = nullptr;
    IO_STATUS_BLOCK io_status {};
    auto status = NtCreateFile(&stream, FILE_GENERIC_WRITE, &attributes, &io_status, nullptr, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, FILE_OVERWRITE_IF, FILE_SYNCHRONOUS_IO_NONALERT | FILE_NON_DIRECTORY_FILE, nullptr, 0);
    if (!NT_SUCCESS(status))
        return Error::from_windows_error(RtlNtStatusToDosError(status));
    ScopeGuard close_stream = [&] { CloseHandle(stream); };

    DWORD bytes_written = 0;
    if (!WriteFile(stream, internet_zone_identifier.characters_without_null_termination(), static_cast<DWORD>(internet_zone_identifier.length()), &bytes_written, nullptr))
        return Error::from_windows_error();
    return {};
}

}
