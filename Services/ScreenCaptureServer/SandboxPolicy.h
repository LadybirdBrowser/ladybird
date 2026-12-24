/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace ScreenCaptureServer {

// The process that launches the ScreenCaptureServer reads this as well as the ScreenCaptureServer itself. Its sources
// are synthetic ones for now, which need nothing beyond the memory it shares with its renderer.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "screen"sv,
    };
}

}
