/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibSandbox/Policy.h>

namespace AudioServer {

// The process that launches the AudioServer reads this as well as the AudioServer itself.
inline Sandbox::Policy sandbox_policy()
{
    return {
        .name = "audio"sv,
        .system_services = Sandbox::SystemService::Audio,
    };
}

}
