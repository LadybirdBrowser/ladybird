/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libcore_rust::event_loop_handle::EventLoopHandle;

pub(crate) fn run_on_control_loop(control_loop: &EventLoopHandle, function: impl FnOnce() + Send + 'static) {
    // Control may come from any thread, and the IPC behind it may only be sent from the connection's loop.
    if control_loop.is_current() {
        function();
        return;
    }
    control_loop.deferred_invoke(function);
}
