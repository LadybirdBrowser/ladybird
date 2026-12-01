/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace Compositor {

// The process that launches the Compositor reads this as well as the Compositor itself.
inline Sandbox::Policy sandbox_policy(StringView resource_root)
{
    Sandbox::Policy policy {
        .name = "gpu"sv,
        // Display: the vsync scheduler follows the refresh of each display.
        .system_services = Sandbox::SystemService::Fonts | Sandbox::SystemService::GPU | Sandbox::SystemService::SharedSurfaces | Sandbox::SystemService::Display,
    };
    policy.allow(ByteString::formatted("{}/fonts", resource_root), Sandbox::Access::ReadOnly);
    return policy;
}

}
