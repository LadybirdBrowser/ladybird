/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The timers of the window.

use libsnapshot_rust::{Refusal, Snapshot};

use super::window::window_of;
use super::{PageLoader, PageWriter, Stage};
use crate::html::timers::{timers_of, timers_of_window_if_any};

/// FIXME: Have the timers themselves in the file. Until then, GlobalTimers::timers refuses a page with any.
#[derive(Snapshot)]
pub(crate) struct SavedTimers {
    #[snapshot("ID of the next timer")]
    pub(crate) next_timer_id: u32,
}

impl SavedTimers {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        let timers = timers_of_window_if_any(page.vm, &window_of(page.realm));
        Self {
            next_timer_id: timers.map_or(1, |timers| timers.next_timer_id() as u32),
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        page.in_stage(Stage::Timers, move |page| {
            let next_timer_id = i32::try_from(self.next_timer_id)
                .ok()
                .filter(|&id| id > 0)
                .ok_or_else(|| Refusal::damaged("no timer has this ID"))?;
            timers_of(page.vm, page.realm.global_object()).set_next_timer_id(next_timer_id);
            Ok(())
        });
    }
}
