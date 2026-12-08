/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Types.h>
#include <LibCore/EventLoop.h>
#include <LibCore/Export.h>

// The event loop as Rust posts to it. Libraries/LibCore/Rust/src/core_event_loop.rs declares the same structure and
// functions.

extern "C" {

// The loop's thread runs the task at most once. The context is destroyed after that, or on any thread if the loop
// goes away without running the task.
struct LadybirdCoreEventLoopTask {
    void* context;
    void (*run)(void* context);
    void (*destroy_context)(void* context);
};

// One reference to the event loop of the calling thread, which may outlive the loop.
CORE_API Core::WeakEventLoopReference* ladybird_core_event_loop_reference_to_current();
CORE_API void ladybird_core_event_loop_reference_release(Core::WeakEventLoopReference*);

// These may be called on any thread, and return whether the loop still exists to run the task.
CORE_API bool ladybird_core_event_loop_post(Core::WeakEventLoopReference*, LadybirdCoreEventLoopTask);
CORE_API bool ladybird_core_event_loop_post_after(Core::WeakEventLoopReference*, i64 delay_in_milliseconds, LadybirdCoreEventLoopTask);

// For a thread of a Rust host that has no C++ to make its event loop, such as that of a unit test.
CORE_API Core::EventLoop* ladybird_core_event_loop_create_for_current_thread();
CORE_API void ladybird_core_event_loop_destroy(Core::EventLoop*);
CORE_API size_t ladybird_core_event_loop_pump(Core::EventLoop*);
}
