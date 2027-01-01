/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How many navigations and history updates a navigable may do within a short timespan, so that a page cannot flood the
//! session history or keep the event loop busy navigating.

use core::cell::Cell;

use ak::time::MonotonicTime;

const WINDOW_DURATION_MS: i64 = 10_000;
const MAX_UPDATES_IN_WINDOW: u32 = 200;

/// The updates that a navigable did in the current window of time. The first update after a window ends begins the
/// next.
#[repr(C)]
pub struct NavigationRateLimit {
    /// In milliseconds of the monotonic clock.
    window_end: Cell<i64>,
    updates_in_window: Cell<u32>,
}

impl NavigationRateLimit {
    /// https://html.spec.whatwg.org/multipage/document-sequences.html#allowed-to-perform-a-navigation-or-history-update
    pub fn allows_update(&self) -> bool {
        // An allowed to perform a navigation or history update algorithm, which is implementation-defined and returns
        // either allowed or blocked.
        let now = MonotonicTime::now_coarse().milliseconds();
        if now > self.window_end.get() {
            self.window_end.set(now + WINDOW_DURATION_MS);
            self.updates_in_window.set(0);
        }

        if self.updates_in_window.get() >= MAX_UPDATES_IN_WINDOW {
            return false;
        }
        self.updates_in_window.set(self.updates_in_window.get() + 1);
        true
    }

    /// Allows no more updates, in a window that only the reset between tests ends.
    pub fn exhaust_for_testing(&self) {
        self.window_end.set(i64::MAX);
        self.updates_in_window.set(MAX_UPDATES_IN_WINDOW);
    }
}
