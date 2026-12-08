/*
 * Copyright (c) 2023, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://html.spec.whatwg.org/multipage/media.html#time-ranges

use core::ffi::c_void;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// A range of a TimeRanges object, which C++ hands over as it creates one.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct TimeRange {
    pub start: f64,
    pub end: f64,
}

// https://html.spec.whatwg.org/multipage/media.html#time-ranges
#[derive(Trace)]
pub(crate) struct TimeRanges {
    #[gc(untraced)]
    ranges: Box<[TimeRange]>,
}

impl Wrappable for TimeRanges {}

impl TimeRanges {
    pub(crate) fn create(vm: &Vm, ranges: Box<[TimeRange]>) -> Ref<Self> {
        allocate(vm, |_| Self { ranges })
    }
}

fn index_size_error() -> Exception {
    Exception::Dom(
        "IndexSizeError",
        Utf16String::from_ascii(
            b"Index argument is greater than or equal to the number of ranges represented by this TimeRanges object",
        ),
    )
}

impl TimeRanges {
    fn range(&self, index: u32) -> WebIdlResult<TimeRange> {
        // These methods must throw "IndexSizeError" DOMExceptions if called with an index argument greater than or
        // equal to the number of ranges represented by the object.
        self.ranges.get(index as usize).copied().ok_or_else(index_size_error)
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-timeranges-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // NB: C++ counted the ranges with a size_t, which the bindings converted to an unsigned long.
        Ok(self.ranges.len() as u32)
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-timeranges-start
    pub(crate) fn start(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<f64> {
        // The start(index) method must return the position of the start of the indexth range represented by the
        // object, in seconds measured from the start of the timeline that the object covers.
        Ok(self.range(index)?.start)
    }

    // https://html.spec.whatwg.org/multipage/media.html#dom-timeranges-end
    pub(crate) fn end(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<f64> {
        // The end(index) method must return the position of the end of the indexth range represented by the object,
        // in seconds measured from the start of the timeline that the object covers.
        Ok(self.range(index)?.end)
    }
}

/// Creates a TimeRanges object with the `count` ranges at `ranges`.
///
/// # Safety
/// `ranges` points to `count` ranges.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_rust_time_ranges_create(ranges: *const TimeRange, count: usize) -> *mut c_void {
    let vm = Vm::of_this_thread();
    // SAFETY: The caller passes `count` ranges at `ranges`.
    let ranges: Box<[TimeRange]> = unsafe { ak::slice_from_raw_parts(ranges, count) }.into();
    cell_into_abi(TimeRanges::create(vm, ranges))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_rust_time_ranges_length(time_ranges: &InterfaceCell) -> usize {
    time_ranges.implementation::<TimeRanges>().ranges.len()
}

/// The range at `index` of a TimeRanges object, which has more than `index` ranges.
#[unsafe(no_mangle)]
pub extern "C" fn web_rust_time_ranges_range(time_ranges: &InterfaceCell, index: usize) -> TimeRange {
    time_ranges.implementation::<TimeRanges>().ranges[index]
}
