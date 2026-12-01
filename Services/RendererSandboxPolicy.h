/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace RendererSandbox {

// The process that launches a renderer reads this as well as the renderer itself.
// NB: No renderer reaches the audio stack: playback, capture and device enumeration all go through the
//     AudioServer. Media decodes in the MediaServer.
inline Sandbox::Policy sandbox_policy(StringView resource_root)
{
    Sandbox::Policy policy {
        .name = "render"sv,
        // Every renderer draws and runs WebAssembly.
        .system_services = Sandbox::SystemService::Fonts | Sandbox::SystemService::SharedSurfaces | Sandbox::SystemService::JIT,
    };
    policy.allow(resource_root, Sandbox::Access::ReadOnly);
    return policy;
}

}
