/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The timers of the window.

use libsnapshot_rust::{Refusal, Snapshot};

use super::scripts::ReferenceToClassicScript;
use super::window::window_of;
use super::{PageLoader, PageWriter, Stage};
use crate::bindings::world::StoredValue;
use crate::html::timers::{GlobalTimers, TaskHandler, timers_of, timers_of_window_if_any};

#[derive(Snapshot)]
pub(crate) struct SavedTimers {
    #[snapshot("ID of the next timer")]
    pub(crate) next_timer_id: i32,
    #[snapshot("timers")]
    pub(crate) timers: Vec<SavedTimer>,
}

/// A timer of setTimeout() or setInterval().
#[derive(Snapshot)]
pub(crate) struct SavedTimer {
    #[snapshot("ID")]
    pub(crate) id: i32,
    #[snapshot("handler")]
    pub(crate) handler: TaskHandler,
    #[snapshot("arguments")]
    pub(crate) arguments: Option<Vec<StoredValue>>,
    #[snapshot("timeout")]
    pub(crate) timeout: i32,
    #[snapshot("repeat")]
    pub(crate) repeat: bool,
    #[snapshot("initiating script")]
    pub(crate) initiating_script: Option<ReferenceToClassicScript>,
    /// https://html.spec.whatwg.org/multipage/timers-and-user-prompts.html#timer-nesting-level
    #[snapshot("timer nesting level")]
    pub(crate) nesting_level: u32,
    /// Until the deadline. It is negative if the timer came due while the page was frozen.
    #[snapshot("milliseconds left")]
    pub(crate) milliseconds_left: f64,
}

impl SavedTimers {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        match timers_of_window_if_any(page.vm, &window_of(page.realm)) {
            Some(timers) => Self {
                next_timer_id: timers.next_timer_id(),
                timers: timers.saved_timers(),
            },
            None => Self {
                next_timer_id: 1,
                timers: Vec::new(),
            },
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        page.in_stage(Stage::Timers, move |page| {
            if self.next_timer_id <= 0 {
                return Err(Refusal::damaged("no timer has this ID"));
            }
            let timers = timers_of(page.vm, page.realm.global_object());
            timers.set_next_timer_id(self.next_timer_id);
            GlobalTimers::restore_timers(timers, page.vm, self.timers)
        });
    }
}
