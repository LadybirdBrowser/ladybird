/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ScopeGuard.h>
#include <AK/Utf16View.h>
#include <AK/Vector.h>
#include <UI/Qt/WindowsAssociations.h>

namespace Ladybird {

Optional<ByteString> from_wide_string(wchar_t const* text, size_t length)
{
    auto utf8 = Utf16View { reinterpret_cast<char16_t const*>(text), length }.to_utf8();
    if (utf8.is_error())
        return {};
    return utf8.value().to_byte_string();
}

static Optional<BY_HANDLE_FILE_INFORMATION> identity_of_file(StringView path)
{
    auto wide_path = to_wide_string(path);
    if (wide_path.is_error())
        return {};

    auto* file = CreateFileW(wide_path.value().data(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, nullptr, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, nullptr);
    if (file == INVALID_HANDLE_VALUE)
        return {};
    ScopeGuard close_file = [&] {
        CloseHandle(file);
    };

    BY_HANDLE_FILE_INFORMATION information {};
    if (!GetFileInformationByHandle(file, &information))
        return {};
    return information;
}

bool are_same_file(StringView first_path, StringView second_path)
{
    auto first = identity_of_file(first_path);
    auto second = identity_of_file(second_path);
    if (!first.has_value() || !second.has_value())
        return false;

    return first->dwVolumeSerialNumber == second->dwVolumeSerialNumber
        && first->nFileIndexHigh == second->nFileIndexHigh
        && first->nFileIndexLow == second->nFileIndexLow;
}

Optional<ByteString> query_association(ASSOCF flags, ASSOCSTR string, StringView association)
{
    auto wide_association = to_wide_string(association);
    if (wide_association.is_error())
        return {};

    DWORD length = 0;
    if (AssocQueryStringW(flags, string, wide_association.value().data(), L"open", nullptr, &length) != S_FALSE)
        return {};

    Vector<wchar_t> value;
    value.resize(length);
    if (AssocQueryStringW(flags, string, wide_association.value().data(), L"open", value.data(), &length) != S_OK || length == 0)
        return {};

    return from_wide_string(value.data(), length - 1);
}

}
