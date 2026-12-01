/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace ImageDecoder {

// The process that launches the ImageDecoder reads this as well as the ImageDecoder itself. It reaches no file, and
// gets what it decodes and gives what it decoded over its connections alone.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "image"sv,
        .system_services = Sandbox::SystemService::SharedSurfaces,
    };
}

}
