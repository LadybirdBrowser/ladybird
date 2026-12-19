/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/FixedArray.h>
#include <AK/Random.h>
#include <AK/ScopeGuard.h>
#include <AK/Vector.h>
#include <LibSandbox/TokenWindows.h>

#include <AK/Windows.h>
#include <aclapi.h>

namespace Sandbox {

void OwnedHandle::close()
{
    if (m_handle)
        CloseHandle(m_handle);
    m_handle = nullptr;
}

Confinement confinement_of(Policy const& policy)
{
    // The audio service of the system only serves a client that it can take for the user.
    if (has_flag(policy.system_services, SystemService::Audio))
        return Confinement::Interactive;

    // A helper can do without a name for anything if all it works with is what it is handed and what the Browser
    // opens for it: memory to compute in, memory that it shares with others, and files to read.
    auto services_without_names = SystemService::Fonts | SystemService::SharedSurfaces | SystemService::JIT;
    auto uses_a_service_by_name = (policy.system_services & ~services_without_names) != SystemService::None;
    auto writes_files = any_of(policy.paths, [](auto const& path) { return path.access == Access::ReadWrite; });
    if (policy.network_access == NetworkAccess::Denied && !uses_a_service_by_name && !writes_files && policy.child_executables.is_empty())
        return Confinement::Lockdown;

    return Confinement::Limited;
}

bool may_be_kept_from_generating_code(Policy const& policy)
{
    // A JIT compiler generates code, and so do the drivers and codecs that the system loads into the helpers that
    // draw and decode with them.
    auto services_that_generate_code = SystemService::JIT | SystemService::GPU | SystemService::VideoDecoding | SystemService::AudioDecoding;
    return (policy.system_services & services_that_generate_code) == SystemService::None;
}

bool may_be_kept_from_the_window_system(Policy const& policy)
{
    auto services_that_need_no_window_system = SystemService::Fonts | SystemService::SharedSurfaces | SystemService::JIT;
    return (policy.system_services & ~services_that_need_no_window_system) == SystemService::None;
}

bool may_be_kept_from_the_desktop_apart_from_windows_of_other_programs(Policy const& policy)
{
    auto services_that_need_no_more_of_the_desktop = SystemService::ScreenCapture | SystemService::Fonts | SystemService::SharedSurfaces | SystemService::JIT;
    return has_flag(policy.system_services, SystemService::ScreenCapture)
        && (policy.system_services & ~services_that_need_no_more_of_the_desktop) == SystemService::None;
}

bool is_allowed_what_interactive_users_are(Policy const& policy)
{
    return has_flag(policy.system_services, SystemService::ScreenCapture);
}

IntegrityLevel final_integrity_level_of(Confinement confinement)
{
    return confinement == Confinement::Lockdown ? IntegrityLevel::Untrusted : IntegrityLevel::Low;
}

ErrorOr<Sid> Sid::copy_of(void const* sid)
{
    Sid copy;
    if (!IsValidSid(const_cast<PSID>(sid)) || !CopySid(maximum_size, copy.get(), const_cast<PSID>(sid)))
        return Error::from_string_literal("The system gave an identifier that is not one");
    return copy;
}

bool Sid::operator==(Sid const& other) const
{
    return EqualSid(const_cast<PSID>(get()), const_cast<PSID>(other.get()));
}

// An identifier of our own making. The system has none of its own under the authority that "nobody" is under, so one
// of these stands for nothing but what it is made for here.
static Sid sid_of_our_own(ReadonlySpan<u32> sub_authorities)
{
    Array<u8, Sid::maximum_size> bytes {};
    SID_IDENTIFIER_AUTHORITY authority = SECURITY_NULL_SID_AUTHORITY;
    VERIFY(InitializeSid(bytes.data(), &authority, static_cast<BYTE>(sub_authorities.size())));
    for (size_t i = 0; i < sub_authorities.size(); ++i)
        *GetSidSubAuthority(bytes.data(), static_cast<DWORD>(i)) = sub_authorities[i];
    return MUST(Sid::copy_of(bytes.data()));
}

Sid Sid::unlike_any_other()
{
    auto sub_authorities = get_random<Array<u32, 4>>();
    return sid_of_our_own(sub_authorities);
}

Sid Sid::of_policy_named(StringView name)
{
    // NB: This stays the same from one version of the Browser to the next, as what is marked for it on disk stays
    //     there. So it is not made with a hash function that may change.
    u64 hash = 0xcbf29ce484222325ull;
    for (auto byte : name.bytes()) {
        hash ^= byte;
        hash *= 0x100000001b3ull;
    }
    // "Lady", then the hash of the name.
    Array<u32, 3> sub_authorities { 0x4c616479, static_cast<u32>(hash >> 32), static_cast<u32>(hash) };
    return sid_of_our_own(sub_authorities);
}

Sid Sid::of_every_helper()
{
    // "Lady", "help". The identifier of a policy has one more part, so it is never this one.
    Array<u32, 2> sub_authorities { 0x4c616479, 0x68656c70 };
    return sid_of_our_own(sub_authorities);
}

static Sid well_known_sid(WELL_KNOWN_SID_TYPE type)
{
    Array<u8, Sid::maximum_size> bytes {};
    DWORD size = Sid::maximum_size;
    VERIFY(CreateWellKnownSid(type, nullptr, bytes.data(), &size));
    return MUST(Sid::copy_of(bytes.data()));
}

// NB: The system says who a token is for with pointers to elsewhere in what it wrote. So this is not a ByteBuffer,
//     which keeps a few bytes in itself and takes them along when it is moved, leaving such a pointer behind.
static ErrorOr<FixedArray<u8>> information_of_token(HANDLE token, TOKEN_INFORMATION_CLASS information_class)
{
    DWORD size = 0;
    if (GetTokenInformation(token, information_class, nullptr, 0, &size) || GetLastError() != ERROR_INSUFFICIENT_BUFFER)
        return Error::from_windows_error();
    auto information = TRY(FixedArray<u8>::create(size));
    if (!GetTokenInformation(token, information_class, information.data(), size, &size))
        return Error::from_windows_error();
    return information;
}

ErrorOr<Sid> Sid::of_this_user()
{
    HANDLE token = nullptr;
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token))
        return Error::from_windows_error();
    OwnedHandle close_token { token };
    auto user = TRY(information_of_token(token, TokenUser));
    return copy_of(reinterpret_cast<TOKEN_USER const*>(user.data())->User.Sid);
}

namespace {

// The token that this process runs on, which every token of a helper is made from, and who it says this process is.
struct TokenOfThisProcess {
    static ErrorOr<TokenOfThisProcess> open()
    {
        TokenOfThisProcess token;
        HANDLE handle = nullptr;
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &handle))
            return Error::from_windows_error();
        token.handle = OwnedHandle { handle };
        token.user = TRY(information_of_token(handle, TokenUser));
        token.groups = TRY(information_of_token(handle, TokenGroups));
        token.privileges = TRY(information_of_token(handle, TokenPrivileges));
        return token;
    }

    PSID user_sid() const { return reinterpret_cast<TOKEN_USER const*>(user.data())->User.Sid; }

    ReadonlySpan<SID_AND_ATTRIBUTES> group_list() const
    {
        auto const* list = reinterpret_cast<TOKEN_GROUPS const*>(groups.data());
        return { list->Groups, list->GroupCount };
    }

    ReadonlySpan<LUID_AND_ATTRIBUTES> privilege_list() const
    {
        auto const* list = reinterpret_cast<TOKEN_PRIVILEGES const*>(privileges.data());
        return { list->Privileges, list->PrivilegeCount };
    }

    // The identifier of the session that the user logged on in, which a process that the system started without one
    // lacks.
    PSID logon_sid() const
    {
        for (auto const& group : group_list()) {
            if (group.Attributes & SE_GROUP_LOGON_ID)
                return group.Sid;
        }
        return nullptr;
    }

    OwnedHandle handle;
    FixedArray<u8> user;
    FixedArray<u8> groups;
    FixedArray<u8> privileges;
};

}

// The token that a helper runs on once it is in its sandbox.
static ErrorOr<OwnedHandle> create_final_token(TokenOfThisProcess const& base, Policy const& policy, Sid& process_sid, Sid& policy_sid)
{
    auto confinement = confinement_of(policy);
    auto every_helper = Sid::of_every_helper();
    auto everyone = well_known_sid(WinWorldSid);
    auto users = well_known_sid(WinBuiltinUsersSid);
    auto interactive_users = well_known_sid(WinInteractiveSid);
    auto authenticated_users = well_known_sid(WinAuthenticatedUserSid);
    auto restricted_code = well_known_sid(WinRestrictedCodeSid);
    auto nobody = well_known_sid(WinNullSid);

    // The groups that still count for what the helper is allowed. Every other one only counts for what it is denied.
    Vector<PSID, 4> groups_that_count;
    if (confinement != Confinement::Lockdown) {
        groups_that_count.append(users.get());
        groups_that_count.append(everyone.get());
        groups_that_count.append(interactive_users.get());
    }
    if (confinement == Confinement::Interactive)
        groups_that_count.append(authenticated_users.get());

    Vector<SID_AND_ATTRIBUTES> only_for_denying;
    for (auto const& group : base.group_list()) {
        // NB: The system does not let the integrity of a token or its logon session be turned off this way.
        if (group.Attributes & (SE_GROUP_INTEGRITY | SE_GROUP_LOGON_ID))
            continue;
        if (any_of(groups_that_count, [&](auto* sid) { return EqualSid(sid, group.Sid); }))
            continue;
        TRY(only_for_denying.try_append({ group.Sid, 0 }));
    }
    if (confinement == Confinement::Lockdown)
        TRY(only_for_denying.try_append({ base.user_sid(), 0 }));

    // Whatever the token is allowed by the above, it is only allowed if one of these is allowed as well. Nothing is
    // open to nobody, so the token of a helper in lockdown is allowed what is marked for that one helper.
    Vector<SID_AND_ATTRIBUTES, 10> also_required;
    if (confinement == Confinement::Lockdown) {
        also_required.append({ nobody.get(), 0 });
    } else {
        also_required.append({ users.get(), 0 });
        also_required.append({ everyone.get(), 0 });
        also_required.append({ restricted_code.get(), 0 });
        if (confinement == Confinement::Interactive)
            also_required.append({ base.user_sid(), 0 });
        if (is_allowed_what_interactive_users_are(policy))
            also_required.append({ interactive_users.get(), 0 });
        if (auto* logon_sid = base.logon_sid())
            also_required.append({ logon_sid, 0 });
        also_required.append({ policy_sid.get(), 0 });
    }
    also_required.append({ process_sid.get(), 0 });
    also_required.append({ every_helper.get(), 0 });

    // No privilege is left to a helper in lockdown. The others keep the one that every program has, which lets a
    // path lead through directories that the token may not list.
    DWORD flags = 0;
    Vector<LUID_AND_ATTRIBUTES> privileges_to_remove;
    if (confinement == Confinement::Lockdown) {
        for (auto const& privilege : base.privilege_list())
            TRY(privileges_to_remove.try_append({ privilege.Luid, 0 }));
    } else {
        flags |= DISABLE_MAX_PRIVILEGE;
    }

    HANDLE token = nullptr;
    if (!CreateRestrictedToken(
            base.handle.get(), flags,
            static_cast<DWORD>(only_for_denying.size()), only_for_denying.is_empty() ? nullptr : only_for_denying.data(),
            static_cast<DWORD>(privileges_to_remove.size()), privileges_to_remove.is_empty() ? nullptr : privileges_to_remove.data(),
            static_cast<DWORD>(also_required.size()), also_required.data(),
            &token))
        return Error::from_windows_error();
    return OwnedHandle { token };
}

// The token that the first thread of a helper starts on: allowed what this process is allowed, and still marked as
// restricted, which the system requires of a token that a thread of a restricted process takes on.
static ErrorOr<OwnedHandle> create_initial_token(TokenOfThisProcess const& base, Sid& process_sid)
{
    Vector<SID_AND_ATTRIBUTES> also_required;
    TRY(also_required.try_append({ base.user_sid(), 0 }));
    for (auto const& group : base.group_list()) {
        if (group.Attributes & SE_GROUP_INTEGRITY)
            continue;
        TRY(also_required.try_append({ group.Sid, 0 }));
    }
    TRY(also_required.try_append({ process_sid.get(), 0 }));
    auto every_helper = Sid::of_every_helper();
    TRY(also_required.try_append({ every_helper.get(), 0 }));

    HANDLE restricted_token = nullptr;
    if (!CreateRestrictedToken(base.handle.get(), 0, 0, nullptr, 0, nullptr, static_cast<DWORD>(also_required.size()), also_required.data(), &restricted_token))
        return Error::from_windows_error();
    OwnedHandle close_restricted_token { restricted_token };

    // A thread takes on a token that was made to be taken on, at the level that lets it act as the one it stands for.
    HANDLE token = nullptr;
    if (!DuplicateTokenEx(restricted_token, TOKEN_ALL_ACCESS, nullptr, SecurityImpersonation, TokenImpersonation, &token))
        return Error::from_windows_error();
    return OwnedHandle { token };
}

namespace {

// One entry of a list of who may do what with something.
struct AccessEntry {
    PSID sid { nullptr };
    bool allows { true };
    DWORD access { GENERIC_ALL };
};

}

static ErrorOr<FixedArray<u8>> make_access_list(ReadonlySpan<AccessEntry> entries)
{
    // NB: The entries that allow and the ones that deny have the same layout.
    DWORD size = sizeof(ACL);
    for (auto const& entry : entries)
        size += sizeof(ACCESS_ALLOWED_ACE) - sizeof(DWORD) + GetLengthSid(entry.sid);
    auto buffer = TRY(FixedArray<u8>::create(size));
    auto* access_list = reinterpret_cast<ACL*>(buffer.data());
    if (!InitializeAcl(access_list, size, ACL_REVISION))
        return Error::from_windows_error();
    for (auto const& entry : entries) {
        auto added = entry.allows
            ? AddAccessAllowedAce(access_list, ACL_REVISION, entry.access, entry.sid)
            : AddAccessDeniedAce(access_list, ACL_REVISION, entry.access, entry.sid);
        if (!added)
            return Error::from_windows_error();
    }
    return buffer;
}

// What the helper makes is, unless it says otherwise, open to the system, to the helper itself, and to the user, who
// the Browser is that looks after the helper. That includes the process of the helper, which the system makes with
// the token that the process is to run on.
//
// Another helper is taken for the user as well, as far as it is taken for anyone. So what the helper makes is closed to
// every helper first, by the identifier that all their tokens hold. The system reads these entries in order and stops
// at the first that settles what was asked for, so the helper itself gets in by the entry before that one, with the
// identifier that only its own token holds, and the Browser gets in by the entry after it.
static ErrorOr<void> set_default_access_to_what_the_helper_makes(HANDLE token, PSID user_sid, Sid& process_sid)
{
    auto system = well_known_sid(WinLocalSystemSid);
    auto every_helper = Sid::of_every_helper();
    Array entries {
        AccessEntry { .sid = system.get() },
        AccessEntry { .sid = process_sid.get() },
        AccessEntry { .sid = every_helper.get(), .allows = false },
        AccessEntry { .sid = user_sid },
    };
    auto access_list = TRY(make_access_list(entries.span()));

    TOKEN_DEFAULT_DACL default_access { reinterpret_cast<ACL*>(access_list.data()) };
    if (!SetTokenInformation(token, TokenDefaultDacl, &default_access, sizeof(default_access)))
        return Error::from_windows_error();
    return {};
}

// A token of a helper is open to the system, to the user and, to be read, to the helper itself.
//
// The libraries of the system open the token that a thread runs on to find out who they work for, and they do so as
// the process. The older cryptography of the system does, which OpenSSL seeds its random numbers from, so a helper
// that is refused its own token has no random numbers until it has entered its sandbox.
//
// Left to the system, a token that this process makes is open to whom the token of this process is open to: the user,
// and the session that the user logged on in, which is what a limited token counts for. That is not to be relied on.
// A process that the system started has no such session, and a shell may have replaced the list in the processes that
// it starts, as the one of Git for Windows does, with one that names nobody a limited token counts for.
static ErrorOr<void> set_access_to_token_of_helper(HANDLE token, PSID user_sid, Sid& process_sid)
{
    auto system = well_known_sid(WinLocalSystemSid);
    // NB: The helper gets what the system gives the session of a user: to read the token, to copy it and to take it on.
    Array entries {
        AccessEntry { .sid = system.get() },
        AccessEntry { .sid = process_sid.get(), .access = TOKEN_QUERY | TOKEN_QUERY_SOURCE | TOKEN_DUPLICATE | TOKEN_IMPERSONATE | READ_CONTROL },
        AccessEntry { .sid = user_sid },
    };
    auto access_list = TRY(make_access_list(entries.span()));

    SECURITY_DESCRIPTOR descriptor {};
    if (!InitializeSecurityDescriptor(&descriptor, SECURITY_DESCRIPTOR_REVISION) || !SetSecurityDescriptorDacl(&descriptor, TRUE, reinterpret_cast<ACL*>(access_list.data()), FALSE))
        return Error::from_windows_error();
    if (!SetKernelObjectSecurity(token, DACL_SECURITY_INFORMATION, &descriptor))
        return Error::from_windows_error();
    return {};
}

ErrorOr<void> set_integrity_level_of_token(void* token, IntegrityLevel level)
{
    Array<u8, Sid::maximum_size> sid {};
    SID_IDENTIFIER_AUTHORITY authority = SECURITY_MANDATORY_LABEL_AUTHORITY;
    if (!InitializeSid(sid.data(), &authority, 1))
        return Error::from_windows_error();
    *GetSidSubAuthority(sid.data(), 0) = to_underlying(level);

    TOKEN_MANDATORY_LABEL label {};
    label.Label.Sid = sid.data();
    label.Label.Attributes = SE_GROUP_INTEGRITY;
    if (!SetTokenInformation(token, TokenIntegrityLevel, &label, sizeof(label) + GetLengthSid(sid.data())))
        return Error::from_windows_error();
    return {};
}

ErrorOr<u32> integrity_level_of_token(void* token)
{
    OwnedHandle token_of_this_process;
    if (!token) {
        if (!OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &token))
            return Error::from_windows_error();
        token_of_this_process = OwnedHandle { token };
    }

    auto information = TRY(information_of_token(token, TokenIntegrityLevel));
    auto* sid = reinterpret_cast<TOKEN_MANDATORY_LABEL const*>(information.data())->Label.Sid;
    return static_cast<u32>(*GetSidSubAuthority(sid, *GetSidSubAuthorityCount(sid) - 1));
}

ErrorOr<void> set_integrity_label_of_object(void* object, u32 integrity_level, LabelAlsoKeepsFrom also_keeps_from)
{
    Array<u8, Sid::maximum_size> integrity_sid {};
    SID_IDENTIFIER_AUTHORITY authority = SECURITY_MANDATORY_LABEL_AUTHORITY;
    if (!InitializeSid(integrity_sid.data(), &authority, 1))
        return Error::from_windows_error();
    *GetSidSubAuthority(integrity_sid.data(), 0) = integrity_level;

    DWORD keeps_from = SYSTEM_MANDATORY_LABEL_NO_WRITE_UP | SYSTEM_MANDATORY_LABEL_NO_READ_UP;
    if (also_keeps_from == LabelAlsoKeepsFrom::ReadingAndActing)
        keeps_from |= SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP;

    Array<u8, sizeof(ACL) + sizeof(SYSTEM_MANDATORY_LABEL_ACE) + Sid::maximum_size> label_bytes {};
    auto* label = reinterpret_cast<ACL*>(label_bytes.data());
    if (!InitializeAcl(label, static_cast<DWORD>(label_bytes.size()), ACL_REVISION))
        return Error::from_windows_error();
    if (!AddMandatoryAce(label, ACL_REVISION, 0, keeps_from, integrity_sid.data()))
        return Error::from_windows_error();

    SECURITY_DESCRIPTOR descriptor {};
    if (!InitializeSecurityDescriptor(&descriptor, SECURITY_DESCRIPTOR_REVISION) || !SetSecurityDescriptorSacl(&descriptor, TRUE, label, FALSE))
        return Error::from_windows_error();
    if (!SetKernelObjectSecurity(object, LABEL_SECURITY_INFORMATION, &descriptor))
        return Error::from_windows_error();
    return {};
}

Optional<u32> integrity_level_in_labels(void const* labels)
{
    auto* list = static_cast<PACL>(const_cast<void*>(labels));
    for (DWORD i = 0; list && i < list->AceCount; ++i) {
        void* entry = nullptr;
        if (!GetAce(list, i, &entry))
            continue;
        auto* label = static_cast<SYSTEM_MANDATORY_LABEL_ACE*>(entry);
        if (label->Header.AceType != SYSTEM_MANDATORY_LABEL_ACE_TYPE)
            continue;
        auto* sid = reinterpret_cast<PSID>(&label->SidStart);
        return static_cast<u32>(*GetSidSubAuthority(sid, *GetSidSubAuthorityCount(sid) - 1));
    }
    return {};
}

// Whether a process of low integrity may use a window station or a desktop. A process attaches to the ones of the
// user while it starts, whether or not it ever shows a window, and it does not start if it may not.
static bool admits_low_integrity(HANDLE window_station_or_desktop)
{
    PACL labels = nullptr;
    PSECURITY_DESCRIPTOR descriptor = nullptr;
    if (GetSecurityInfo(window_station_or_desktop, SE_WINDOW_OBJECT, LABEL_SECURITY_INFORMATION, nullptr, nullptr, nullptr, &labels, &descriptor) != ERROR_SUCCESS)
        return false;
    ScopeGuard free_descriptor = [&] { LocalFree(descriptor); };

    // NB: What has no label is taken to be of medium integrity.
    auto level = integrity_level_in_labels(labels);
    return level.has_value() && *level <= to_underlying(IntegrityLevel::Low);
}

// The integrity that a helper starts with. The lower the better, but no lower than it can start with: where the user
// is at a desktop, the system lets a process of low integrity attach to it, and where a service started the Browser,
// it may not.
static ErrorOr<IntegrityLevel> starting_integrity_level(TokenOfThisProcess const& base)
{
    auto integrity_of_this_process = TRY(integrity_level_of_token(base.handle.get()));
    if (integrity_of_this_process <= to_underlying(IntegrityLevel::Low))
        return static_cast<IntegrityLevel>(integrity_of_this_process);

    auto* window_station = GetProcessWindowStation();
    auto* desktop = GetThreadDesktop(GetCurrentThreadId());
    if (window_station && desktop && admits_low_integrity(window_station) && admits_low_integrity(desktop))
        return IntegrityLevel::Low;
    return static_cast<IntegrityLevel>(integrity_of_this_process);
}

ErrorOr<HelperTokens> create_tokens_for_helper(Policy const& policy)
{
    auto base = TRY(TokenOfThisProcess::open());
    auto policy_sid = Sid::of_policy_named(policy.name);

    HelperTokens tokens;
    tokens.primary = TRY(create_final_token(base, policy, tokens.process_sid, policy_sid));
    tokens.initial = TRY(create_initial_token(base, tokens.process_sid));
    for (auto* token : { tokens.primary.get(), tokens.initial.get() }) {
        TRY(set_default_access_to_what_the_helper_makes(token, base.user_sid(), tokens.process_sid));
        TRY(set_access_to_token_of_helper(token, base.user_sid(), tokens.process_sid));
    }

    // NB: A thread may only take on a token whose integrity is no higher than that of its process.
    tokens.starting_integrity_level = TRY(starting_integrity_level(base));
    if (to_underlying(tokens.starting_integrity_level) < TRY(integrity_level_of_token(base.handle.get()))) {
        for (auto* token : { tokens.primary.get(), tokens.initial.get() })
            TRY(set_integrity_level_of_token(token, tokens.starting_integrity_level));
    }
    return tokens;
}

}
