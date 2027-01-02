/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The event listeners and event handlers of nodes, of the document and of the window.

use core::ffi::c_void;
use core::ptr::NonNull;

use libsnapshot_rust::{Loader, Refusal, SnapshotField, Wire, Writer};

use super::PageLoader;

/// FIXME: Have them in the file. Until then, EventTargetData::listener_list and EventTargetData::event_handlers refuse a
///        page with any, which refuse_what_files_lack() of every event target asks for.
pub(super) struct SavedListeners;

impl SavedListeners {
    /// Those of an event target, which starts at `target`.
    pub(super) fn of(_target: NonNull<c_void>) -> Self {
        Self
    }

    /// Gives them back in Stage::Listeners.
    pub(super) fn restore(self, _page: &PageLoader<'_>, _target: NonNull<c_void>) {}
}

impl SnapshotField for SavedListeners {
    fn wire() -> Wire {
        Wire::NOTHING
    }

    fn write(&self, _: &mut Writer<'_>) {}

    fn read(_: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self)
    }
}
