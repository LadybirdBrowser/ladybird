/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/LexicalPath.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibCore/System.h>
#include <LibSandbox/ReadablePathsWindows.h>
#include <LibSandbox/TokenWindows.h>

#include <AK/Windows.h>
#include <aclapi.h>
#include <sddl.h>

// A helper that is not in lockdown opens its own files, so the system has to let its token open them. The system
// decides that by what is written on a file or directory: who it is open to, and how much integrity it asks of its
// writers. What a policy allows and the token of the helper is not allowed already is marked here.

namespace Sandbox {

static DWORD rights_of(Access access)
{
    switch (access) {
    case Access::ReadOnly:
        return FILE_GENERIC_READ;
    case Access::ReadAndExecute:
        return FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    case Access::ReadWrite:
        // Everything but changing who the file is open to, or who owns it.
        return FILE_ALL_ACCESS & ~(WRITE_DAC | WRITE_OWNER);
    }
    VERIFY_NOT_REACHED();
}

static ErrorOr<void> make_directories(Vector<wchar_t> const& path)
{
    auto attributes = GetFileAttributesW(path.data());
    if (attributes != INVALID_FILE_ATTRIBUTES)
        return {};

    // NB: The path is absolute, so the root that it starts at exists, and ends this.
    auto parent = path;
    parent.take_last();
    while (!parent.is_empty() && parent.last() != L'\\')
        parent.take_last();
    if (parent.size() > 1) {
        parent.last() = L'\0';
        TRY(make_directories(parent));
    }

    if (!CreateDirectoryW(path.data(), nullptr) && GetLastError() != ERROR_ALREADY_EXISTS)
        return Error::from_windows_error();
    return {};
}

// Whether the system lets a token do something with what is at a path. It holds two things against the token: how much
// integrity the path asks of its writers, and who the path is open to.
static ErrorOr<bool> token_is_allowed(HANDLE token, wchar_t const* path, DWORD rights)
{
    // NB: A path whose label is left out is taken to ask for medium integrity, whatever is written on it.
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    auto error = GetNamedSecurityInfoW(path, SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION, nullptr, nullptr, nullptr, nullptr, &descriptor);
    if (error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    ScopeGuard free_descriptor = [&] { LocalFree(descriptor); };

    GENERIC_MAPPING mapping { FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_GENERIC_EXECUTE, FILE_ALL_ACCESS };
    PRIVILEGE_SET privileges {};
    DWORD privileges_size = sizeof(privileges);
    DWORD rights_granted = 0;
    BOOL is_allowed = FALSE;
    if (!AccessCheck(descriptor, token, rights, &mapping, &privileges, &privileges_size, &rights_granted, &is_allowed))
        return Error::from_windows_error();
    return is_allowed;
}

// Opens what is at a path, and everything that is made under it from now on, to an identifier.
static ErrorOr<void> open_to(wchar_t const* path, Sid const& sid, DWORD rights, bool is_directory)
{
    PACL access_list = nullptr;
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    auto error = GetNamedSecurityInfoW(path, SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, nullptr, nullptr, &access_list, nullptr, &descriptor);
    if (error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    ScopeGuard free_descriptor = [&] { LocalFree(descriptor); };

    EXPLICIT_ACCESS_W entry {};
    entry.grfAccessPermissions = rights;
    entry.grfAccessMode = GRANT_ACCESS;
    entry.grfInheritance = is_directory ? SUB_CONTAINERS_AND_OBJECTS_INHERIT : NO_INHERITANCE;
    entry.Trustee.TrusteeForm = TRUSTEE_IS_SID;
    entry.Trustee.TrusteeType = TRUSTEE_IS_UNKNOWN;
    entry.Trustee.ptstrName = static_cast<LPWSTR>(const_cast<void*>(sid.get()));

    PACL new_access_list = nullptr;
    error = SetEntriesInAclW(1, &entry, access_list, &new_access_list);
    if (error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    ScopeGuard free_new_access_list = [&] { LocalFree(new_access_list); };

    error = SetNamedSecurityInfoW(const_cast<LPWSTR>(path), SE_FILE_OBJECT, DACL_SECURITY_INFORMATION, nullptr, nullptr, new_access_list, nullptr);
    if (error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    return {};
}

// Whether a path is on another machine. That machine decides who may open what is there, by who it takes the user
// for, which this machine can neither tell from a token nor change.
static bool is_on_another_machine(Vector<wchar_t> const& path)
{
    if (path.size() >= 2 && path[0] == L'\\' && path[1] == L'\\')
        return true;
    wchar_t const drive[] = { path[0], L':', L'\\', L'\0' };
    return GetDriveTypeW(drive) == DRIVE_REMOTE;
}

// The system does not let a process write to what asks for more integrity than the process has, whoever it is open to,
// and what says nothing asks for medium. A helper has low integrity.
static ErrorOr<void> open_to_writers_of_low_integrity(wchar_t const* path, Sid const& user_sid)
{
    PACL labels = nullptr;
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    auto error = GetNamedSecurityInfoW(path, SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION, nullptr, nullptr, nullptr, &labels, &descriptor);
    if (error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    ScopeGuard free_descriptor = [&] { LocalFree(descriptor); };
    if (auto level = integrity_level_in_labels(labels); level.has_value() && *level <= to_underlying(IntegrityLevel::Low))
        return {};

    // A label of low integrity that no writer has to be above, which everything made under the path gets as well.
    PSECURITY_DESCRIPTOR low_label_descriptor = nullptr;
    if (!ConvertStringSecurityDescriptorToSecurityDescriptorW(L"S:(ML;OICI;NW;;;LW)", SDDL_REVISION_1, &low_label_descriptor, nullptr))
        return Error::from_windows_error();
    ScopeGuard free_low_label_descriptor = [&] { LocalFree(low_label_descriptor); };

    PACL low_label = nullptr;
    BOOL has_label = FALSE;
    BOOL label_is_defaulted = FALSE;
    if (!GetSecurityDescriptorSacl(low_label_descriptor, &has_label, &low_label, &label_is_defaulted))
        return Error::from_windows_error();
    auto write_label = [&] {
        return SetNamedSecurityInfoW(const_cast<LPWSTR>(path), SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION, nullptr, nullptr, nullptr, low_label);
    };
    error = write_label();
    if (error == ERROR_ACCESS_DENIED) {
        // The label is only changed by who may change the owner. Owning a directory does not come with that, and a
        // drive for data does not give it to its users either. An owner may change who is allowed what, though, so
        // the user can give it to themselves. The helper is not given it: both the user and the identifier of its
        // policy would have to be.
        TRY(open_to(path, user_sid, WRITE_OWNER, false));
        error = write_label();
    }
    if (error != ERROR_SUCCESS)
        return Error::from_windows_error(error);
    return {};
}

ErrorOr<void> mark_paths_for_helper(Policy const& policy, HelperTokens const& tokens)
{
    // NB: The system only says what a token is allowed to one that a thread could take on.
    HANDLE token = nullptr;
    if (!DuplicateTokenEx(tokens.primary.get(), TOKEN_QUERY | TOKEN_IMPERSONATE | TOKEN_ADJUST_DEFAULT, nullptr, SecurityIdentification, TokenImpersonation, &token))
        return Error::from_windows_error();
    OwnedHandle close_token { token };

    // The helper is to be allowed its paths once it is in its sandbox, and it may start with more integrity than it
    // has there. So the token that is asked about is given the integrity that the helper ends up with.
    auto final_integrity_level = final_integrity_level_of(confinement_of(policy));
    if (TRY(integrity_level_of_token(token)) > to_underlying(final_integrity_level))
        TRY(set_integrity_level_of_token(token, final_integrity_level));

    auto policy_sid = Sid::of_policy_named(policy.name);
    auto user_sid = TRY(Sid::of_this_user());

    auto try_to_mark = [&](StringView path, Access access) -> ErrorOr<void> {
        auto wide_path = TRY(absolute_path(path));
        TRY(wide_path.try_append(L'\0'));
        if (is_on_another_machine(wide_path))
            return {};

        // NB: What a helper writes to is a directory of its own, which it may be the first to use.
        if (access == Access::ReadWrite)
            TRY(make_directories(wide_path));
        auto attributes = GetFileAttributesW(wide_path.data());
        if (attributes == INVALID_FILE_ATTRIBUTES)
            return {};
        auto is_directory = (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;

        // NB: The system refuses a writer with too little integrity whoever the path is open to, so this comes before
        //     the token is asked about.
        if (access == Access::ReadWrite)
            TRY(open_to_writers_of_low_integrity(wide_path.data(), user_sid));

        // The system holds the token of a helper against who a path is open to twice, and the token has to be allowed
        // both times. Once it counts for what the policy of the helper is allowed. The other time it counts for the
        // user, and for little else that the user is: not for a group that the user may only be allowed through, as
        // on a drive for data, which is open to whoever is logged on.
        if (!TRY(token_is_allowed(token, wide_path.data(), rights_of(access)))) {
            TRY(open_to(wide_path.data(), policy_sid, rights_of(access), is_directory));
            if (!TRY(token_is_allowed(token, wide_path.data(), rights_of(access))))
                TRY(open_to(wide_path.data(), user_sid, rights_of(access), is_directory));
            if (!TRY(token_is_allowed(token, wide_path.data(), rights_of(access))))
                return Error::from_string_literal("The path is still not open to the helper");
        }
        return {};
    };

    // NB: A mark only ever gives the helper more than its token allows. A helper that goes without one is no less
    //     confined, so it is launched without what the path would have given it.
    auto mark = [&](StringView path, Access access) {
        if (auto result = try_to_mark(path, access); result.is_error())
            warnln("Could not open '{}' to the '{}' helper, which goes without it: {}", path, policy.name, result.error());
    };

    // A helper loads libraries after it has started as well, from where its own executable is. That is where the
    // executable of this process is.
    mark(LexicalPath::dirname(TRY(Core::System::current_executable_path())), Access::ReadAndExecute);

    for (auto const& path : policy.paths) {
        if (!path.path.is_empty())
            mark(path.path, path.access);
    }
    return {};
}

}
