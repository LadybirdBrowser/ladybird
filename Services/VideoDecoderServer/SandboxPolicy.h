/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace VideoDecoderServer {

// The process that launches the VideoDecoderServer reads this as well as the VideoDecoderServer itself.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "video"sv,
        .system_services = Sandbox::SystemService::VideoDecoding | Sandbox::SystemService::SharedSurfaces,
    };
}

}
