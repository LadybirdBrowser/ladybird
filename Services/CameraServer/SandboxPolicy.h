/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace CameraServer {

// The process that launches the CameraServer reads this as well as the CameraServer itself.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "camera"sv,
        .system_services = Sandbox::SystemService::Camera,
    };
}

}
