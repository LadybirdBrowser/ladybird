/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/StringView.h>
#include <Services/RendererSandboxPolicy.h>

#if !defined(AK_OS_LINUX) && !defined(AK_OS_MACOS) && !defined(AK_OS_WINDOWS)
#    include <LibSandbox/Sandbox.h>
#    include <LibWebCommon/WebView/Utilities.h>
#endif

namespace RendererSandbox {

#if defined(AK_OS_LINUX) || defined(AK_OS_MACOS) || defined(AK_OS_WINDOWS)
// Linux and macOS have a process confine itself, and each has a renderer reach things of its own. On Windows, a
// renderer has something to get ready for the sandbox that it is launched in.
[[nodiscard]] ErrorOr<void> apply_sandbox(StringView mach_server_name);
#else
[[nodiscard]] inline ErrorOr<void> apply_sandbox(StringView)
{
    return Sandbox::enter(sandbox_policy(WebView::s_ladybird_resource_root));
}
#endif

}
