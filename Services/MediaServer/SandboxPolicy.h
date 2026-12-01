/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace MediaServer {

// The process that launches the MediaServer reads this as well as the MediaServer itself. It decodes, and plays
// nothing: audio goes out through the AudioServer.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "media"sv,
        .system_services = Sandbox::SystemService::AudioDecoding | Sandbox::SystemService::SharedSurfaces,
    };
}

}
