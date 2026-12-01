/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <WebRTCClient/SandboxPolicy.h>

#if !defined(AK_OS_LINUX) && !defined(AK_OS_MACOS)
#    include <LibSandbox/Sandbox.h>
#endif

namespace WebRTCClient {

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
// Linux and macOS have a process confine itself, and each has the helper reach things of its own.
[[nodiscard]] ErrorOr<void> apply_sandbox(StringView mach_server_name, NetworkAccess);
#else
[[nodiscard]] inline ErrorOr<void> apply_sandbox(StringView, NetworkAccess network_access)
{
    return Sandbox::enter(sandbox_policy(network_access));
}
#endif

}
