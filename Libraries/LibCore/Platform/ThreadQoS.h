/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Platform.h>
#include <AK/Types.h>
#include <LibCore/Export.h>

#if defined(AK_OS_MACOS)
#    include <pthread.h>
#endif

namespace Core::Platform {

// What a thread is for, which decides how soon it gets a core and how fast that core runs. AK/Rust/src/thread_qos.rs
// mirrors this, and says what each platform makes of it. Linux ignores it for now.
enum class ThreadQoS : u8 {
    UserInteractive,
    UserInitiated,
    Default,
    Utility,
    Background,
};

// relative_priority is 0 or negative, down to -15, and places the thread below others of its class.
// Calling pthread_setschedparam() on the same thread resets its QoS class.
CORE_API ErrorOr<void> set_current_thread_qos(ThreadQoS, int relative_priority = 0);

#if defined(AK_OS_MACOS)
// Applied at pthread_create() time, so the thread already waits for its first core at its own class.
CORE_API ErrorOr<void> apply_thread_qos_to_pthread_attributes(pthread_attr_t&, ThreadQoS, int relative_priority = 0);
#endif

}
