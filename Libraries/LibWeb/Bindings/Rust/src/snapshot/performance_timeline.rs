/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The performance timeline of a page, https://w3c.github.io/performance-timeline/#performance-timeline

use ak::Utf16String;
use libsnapshot_rust::{Refusal, Snapshot};

use super::PageLoader;
use crate::performance_timeline::performance_entry::AnyPerformanceEntry;
use crate::performance_timeline::performance_entry_tuple::PerformanceEntryTuple;
use crate::performance_timeline::performance_timeline::PerformanceTimeline;

#[derive(Snapshot)]
pub(crate) struct SavedPerformanceTimeline {
    #[snapshot("entries")]
    entries: Vec<SavedPerformanceEntries>,
    #[snapshot("resource timing buffer size limit")]
    pub(crate) resource_timing_buffer_size_limit: u32,
}

/// A tuple of the performance entry buffer map.
#[derive(Snapshot)]
pub(crate) struct SavedPerformanceEntries {
    #[snapshot("entry type")]
    pub(crate) entry_type: Utf16String,
    #[snapshot("entries")]
    pub(crate) entries: Vec<AnyPerformanceEntry>,
    #[snapshot("dropped entries count")]
    pub(crate) dropped_entries_count: u64,
}

impl SavedPerformanceTimeline {
    pub(super) fn of(timeline: &PerformanceTimeline) -> Self {
        let saved = |tuple: &PerformanceEntryTuple| SavedPerformanceEntries {
            entry_type: tuple.entry_type.clone(),
            entries: tuple.performance_entry_buffer.clone(),
            dropped_entries_count: tuple.dropped_entries_count,
        };
        Self {
            entries: timeline
                .performance_entry_buffer_map
                .borrow()
                .iter()
                .map(saved)
                .collect(),
            resource_timing_buffer_size_limit: timeline.resource_timing_buffer_size_limit.get(),
        }
    }

    /// Gives a loaded page the entries that it had, in place of those of the navigation that has loaded it.
    pub(super) fn restore(self, page: &PageLoader<'_>) -> Result<(), Refusal> {
        let timeline = PerformanceTimeline::of(page.vm, page.realm);
        timeline
            .resource_timing_buffer_size_limit
            .set(self.resource_timing_buffer_size_limit);
        let mut map = timeline.performance_entry_buffer_map.borrow_mut(page.vm);
        for saved in self.entries {
            for entry in &saved.entries {
                if let AnyPerformanceEntry::PerformanceNavigationTiming(entry) = entry {
                    page.document.set_navigation_timing_entry(*entry);
                }
            }
            let tuple = map.iter_mut().find(|tuple| tuple.entry_type == saved.entry_type);
            let tuple = tuple.ok_or_else(|| Refusal::damaged("there are no performance entries of such a type"))?;
            tuple.performance_entry_buffer = saved.entries;
            tuple.dropped_entries_count = saved.dropped_entries_count;
        }
        Ok(())
    }
}
