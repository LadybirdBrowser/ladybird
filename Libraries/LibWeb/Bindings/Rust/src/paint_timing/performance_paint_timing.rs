/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PerformancePaintTiming, https://w3c.github.io/paint-timing/#sec-PerformancePaintTiming

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::Snapshot;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::world::BrandedCallContext;
use crate::paint_timing::paint_timing_mixin::{PaintTimingInfo, PaintTimingMixin, default_paint_timestamp};
use crate::performance_timeline::performance_entry::{AnyPerformanceEntry, PerformanceEntry};

/// https://w3c.github.io/paint-timing/#sec-PerformancePaintTiming
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct PerformancePaintTiming {
    #[snapshot("entry")]
    entry: PerformanceEntry,
    #[gc(untraced)]
    #[snapshot("paint timing")]
    paint_timing_mixin: PaintTimingMixin,
}

impl Wrappable for PerformancePaintTiming {}

inherits!(PerformancePaintTiming, PerformanceEntry, entry);

impl PerformancePaintTiming {
    // https://w3c.github.io/paint-timing/#report-paint-timing
    pub(crate) fn create(vm: &Vm, paint_type: Utf16String, paint_timing_info: PaintTimingInfo) -> Ref<Self> {
        let new_entry = allocate(vm, |_| Self {
            // 1. Set newEntry's name attribute to paintType.
            // 3. Set newEntry's startTime attribute to the default paint timestamp given paintTimingInfo.
            // 4. Set newEntry's duration attribute to 0.
            entry: PerformanceEntry::new(
                paint_type,
                Utf16String::from_utf8("paint"),
                default_paint_timestamp(&paint_timing_info),
                0.0,
            ),
            // 2. Set newEntry's paint timing info to paintTimingInfo.
            paint_timing_mixin: PaintTimingMixin::new(paint_timing_info),
        });
        let any_entry = AnyPerformanceEntry::PerformancePaintTiming(new_entry);
        any_entry.entry().set_object(any_entry);
        new_entry
    }

    pub(crate) fn paint_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.paint_timing_mixin.paint_time())
    }

    pub(crate) fn presentation_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        Ok(self.paint_timing_mixin.presentation_time())
    }
}
