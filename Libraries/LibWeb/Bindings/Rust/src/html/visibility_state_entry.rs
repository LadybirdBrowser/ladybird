/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! VisibilityStateEntry, https://html.spec.whatwg.org/multipage/interaction.html#visibilitystateentry

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::interface::{Wrappable, allocate, inherits};
use crate::dom::document::document_of;
use crate::html::visibility_state::VisibilityState;
use crate::performance_timeline::performance_entry::{AnyPerformanceEntry, PerformanceEntry};
use crate::performance_timeline::performance_timeline::PerformanceTimeline;

/// https://html.spec.whatwg.org/multipage/interaction.html#visibilitystateentry
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct VisibilityStateEntry {
    #[snapshot("entry")]
    entry: PerformanceEntry,
}

impl Wrappable for VisibilityStateEntry {}

inherits!(VisibilityStateEntry, PerformanceEntry, entry);

impl VisibilityStateEntry {
    fn create(vm: &Vm, visibility_state: VisibilityState, timestamp: f64) -> AnyPerformanceEntry {
        let entry = allocate(vm, |_| Self {
            // The name getter steps are to return this's visibility state.
            // The entryType getter steps are to return "visibility-state".
            // The startTime getter steps are to return this's timestamp.
            // The duration getter steps are to return zero.
            entry: PerformanceEntry::new(
                Utf16String::from_utf8(visibility_state.as_str()),
                Utf16String::from_utf8("visibility-state"),
                timestamp,
                0.0,
            ),
        });
        let any_entry = AnyPerformanceEntry::VisibilityStateEntry(entry);
        any_entry.entry().set_object(any_entry);
        any_entry
    }
}

/// See WindowHooks.
pub(super) fn queue_visibility_state_entry(document: &NodeCell, timestamp: Option<f64>) {
    let vm = Vm::of_this_thread();
    let document = document_of(vm, document);
    let Some(window) = document.window() else {
        return;
    };
    let realm = window.realm();
    let timestamp = timestamp.unwrap_or_else(|| window.relevant_settings_object().current_high_resolution_time());

    // https://w3c.github.io/performance-timeline/#dfn-queue-a-performanceentry
    let entry = VisibilityStateEntry::create(vm, document.visibility_state(), timestamp);
    let timeline = PerformanceTimeline::of(vm, realm);
    timeline.queue_performance_entry(vm, &entry);
    timeline.add_performance_entry(vm, &entry, true);
}
