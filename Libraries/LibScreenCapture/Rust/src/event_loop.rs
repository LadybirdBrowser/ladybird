/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::event_loop_handle::EventLoopHandle;

// The event loop of the calling thread.
pub(crate) fn current_event_loop() -> EventLoopHandle {
    #[cfg(not(test))]
    {
        libcore_rust::core_event_loop::CoreEventLoop::current()
    }
    #[cfg(test)]
    {
        testing::TEST_EVENT_LOOP.with(|event_loop| event_loop.handle())
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use libcore_rust::test_support::{ManuallyPumpedEventLoop, TEST_TIME_LIMIT};
    use std::sync::Arc;

    thread_local! {
        pub(super) static TEST_EVENT_LOOP: Arc<ManuallyPumpedEventLoop> = ManuallyPumpedEventLoop::create();
    }

    pub(crate) fn pump() -> usize {
        TEST_EVENT_LOOP.with(|event_loop| event_loop.pump())
    }

    pub(crate) fn pump_until(condition: impl FnMut() -> bool) -> bool {
        TEST_EVENT_LOOP.with(|event_loop| event_loop.pump_until(condition, TEST_TIME_LIMIT))
    }
}
