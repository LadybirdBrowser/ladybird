/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <ImageDecoder/SandboxPolicy.h>

#if !defined(AK_OS_LINUX) && !defined(AK_OS_MACOS)
#    include <LibSandbox/Sandbox.h>
#endif

namespace ImageDecoder {

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS)
// Linux and macOS have a process confine itself, and each has the ImageDecoder reach things of its own.
[[nodiscard]] ErrorOr<void> apply_sandbox(StringView mach_server_name);
#else
[[nodiscard]] inline ErrorOr<void> apply_sandbox(StringView)
{
    return Sandbox::enter(sandbox_policy());
}
#endif

}
