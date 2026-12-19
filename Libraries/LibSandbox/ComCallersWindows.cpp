/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/OwnPtr.h>
#include <AK/kmalloc.h>
#include <LibSandbox/ComCallersWindows.h>
#include <LibSandbox/TokenWindows.h>

#include <AK/Windows.h>
#include <objbase.h>

namespace Sandbox {

namespace {

// Who may call the objects of this process. COM keeps using it for as long as the process runs.
struct ComCallers {
    AK_ALLOC_WITH_KMALLOC;

    static constexpr DWORD rights_to_call = COM_RIGHTS_EXECUTE | COM_RIGHTS_EXECUTE_LOCAL;
    static constexpr size_t access_list_size = sizeof(ACL) + 4 * (sizeof(ACCESS_ALLOWED_ACE) + Sid::maximum_size);
    static constexpr size_t label_list_size = sizeof(ACL) + sizeof(SYSTEM_MANDATORY_LABEL_ACE) + Sid::maximum_size;

    Sid helpers_of_policy;
    Sid every_helper { Sid::of_every_helper() };
    Sid user;
    Array<u8, Sid::maximum_size> system {};
    Array<u8, Sid::maximum_size> low_integrity {};
    alignas(DWORD) Array<u8, access_list_size> access_list {};
    alignas(DWORD) Array<u8, label_list_size> label_list {};
    SECURITY_DESCRIPTOR descriptor {};
};

}

static ErrorOr<NonnullOwnPtr<ComCallers>> describe_com_callers(Policy const& policy)
{
    auto user = TRY(Sid::of_this_user());
    auto callers = TRY(adopt_nonnull_own_or_enomem(new (nothrow) ComCallers { .helpers_of_policy = Sid::of_policy_named(policy.name), .user = user }));

    DWORD size = Sid::maximum_size;
    if (!CreateWellKnownSid(WinLocalSystemSid, nullptr, callers->system.data(), &size))
        return Error::from_windows_error();
    size = Sid::maximum_size;
    if (!CreateWellKnownSid(WinLowLabelSid, nullptr, callers->low_integrity.data(), &size))
        return Error::from_windows_error();

    // A restricted token is held to the list twice: once for who it is, and once for what it is restricted to. A helper
    // is the user in the first, as every other process of the user is, so only the second tells the helpers apart. In
    // that one, the helpers of the policy get in by the first entry, and every other helper is kept out by the second.
    auto* access_list = reinterpret_cast<ACL*>(callers->access_list.data());
    if (!InitializeAcl(access_list, static_cast<DWORD>(callers->access_list.size()), ACL_REVISION)
        || !AddAccessAllowedAce(access_list, ACL_REVISION, ComCallers::rights_to_call, callers->helpers_of_policy.get())
        || !AddAccessDeniedAce(access_list, ACL_REVISION, ComCallers::rights_to_call, callers->every_helper.get())
        || !AddAccessAllowedAce(access_list, ACL_REVISION, ComCallers::rights_to_call, callers->user.get())
        || !AddAccessAllowedAce(access_list, ACL_REVISION, ComCallers::rights_to_call, callers->system.data()))
        return Error::from_windows_error();

    // Low integrity is what a helper has once it is in its sandbox, unless it is in lockdown, and those are kept out
    // by the list above anyway.
    auto* label_list = reinterpret_cast<ACL*>(callers->label_list.data());
    if (!InitializeAcl(label_list, static_cast<DWORD>(callers->label_list.size()), ACL_REVISION)
        || !AddMandatoryAce(label_list, ACL_REVISION, 0, SYSTEM_MANDATORY_LABEL_NO_EXECUTE_UP, callers->low_integrity.data()))
        return Error::from_windows_error();

    // NB: COM refuses a descriptor that names no owner and no group.
    auto* descriptor = &callers->descriptor;
    if (!InitializeSecurityDescriptor(descriptor, SECURITY_DESCRIPTOR_REVISION)
        || !SetSecurityDescriptorOwner(descriptor, callers->user.get(), FALSE)
        || !SetSecurityDescriptorGroup(descriptor, callers->user.get(), FALSE)
        || !SetSecurityDescriptorDacl(descriptor, TRUE, access_list, FALSE)
        || !SetSecurityDescriptorSacl(descriptor, TRUE, label_list, FALSE))
        return Error::from_windows_error();
    return callers;
}

ErrorOr<void> admit_helpers_to_com_objects_of_this_process(Policy const& policy)
{
    if (auto result = CoInitializeEx(nullptr, COINIT_MULTITHREADED); FAILED(result))
        return Error::from_windows_error(static_cast<u32>(result));

    auto callers = TRY(describe_com_callers(policy));

    // COM encrypts the calls that this process makes and takes, and the objects that this process calls may identify
    // it and not act as it. A caller could pass this process an object whose marshalled form names code for this
    // process to load and run to unmarshal it, so only the marshallers that the system trusts are loaded.
    auto result = CoInitializeSecurity(&callers->descriptor, -1, nullptr, nullptr, RPC_C_AUTHN_LEVEL_PKT_PRIVACY, RPC_C_IMP_LEVEL_IDENTIFY, nullptr, EOAC_NO_CUSTOM_MARSHAL, nullptr);
    if (result == RPC_E_TOO_LATE)
        return Error::from_string_literal("Something in this process used COM before it said who may call its objects");
    if (FAILED(result))
        return Error::from_windows_error(static_cast<u32>(result));
    (void)callers.leak_ptr();
    return {};
}

}
