/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Platform.h>
#include <LibSandbox/Policy.h>

namespace ScreenCaptureServer {

// The process that launches the ScreenCaptureServer reads this as well as the ScreenCaptureServer itself. On macOS it
// presents the system's picker and captures with ScreenCaptureKit, which lends it frames in shared surfaces. Elsewhere
// its sources are synthetic ones for now, which need nothing beyond the memory it shares with its renderer.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "screen"sv,
#if defined(AK_OS_MACOS)
        .system_services = Sandbox::SystemService::ScreenCapture | Sandbox::SystemService::SharedSurfaces,
#endif
    };
}

}
