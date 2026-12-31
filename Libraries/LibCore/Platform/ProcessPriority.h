/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <LibCore/Export.h>

namespace Core::Platform {

enum class RunInBackground : bool {
    No,
    Yes,
};

// Lets everything else on the system go before the process, whatever the QoS of its threads, or ends that. A busy
// system can hold such a process up for seconds, so nothing should wait for it. Linux ignores this, as only its service
// manager can do it there, which LibWebView asks.
CORE_API ErrorOr<void> set_process_in_background(pid_t, RunInBackground);

}
