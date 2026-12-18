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

#if defined(AK_OS_MACOS)

// Blocks submitted to the main dispatch queue run on this thread's event loop from then on. Only a run loop drains the
// queue otherwise, and system frameworks such as AVFoundation do nothing until their blocks there have run. Must be
// called on the main thread, once its event loop exists.
CORE_API ErrorOr<void> drain_main_dispatch_queue_in_event_loop();

#endif

}
