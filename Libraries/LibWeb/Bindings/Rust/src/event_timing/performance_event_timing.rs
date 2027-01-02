/*
 * Copyright (c) 2024, Noah Bright <noah.bright.1@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PerformanceEventTiming, https://w3c.github.io/event-timing/#sec-performance-event-timing

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicU64, Ordering};

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_rule::wrap_cpp_cell;
use crate::paint_timing::paint_timing::is_exposed_for_paint_timing;
use crate::performance_timeline::performance_entry::{AnyPerformanceEntry, PerformanceEntry};
use crate::performance_timeline::performance_observer::PerformanceObserverInit;

/// https://w3c.github.io/event-timing/#sec-performance-event-timing
#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct PerformanceEventTiming {
    // NB: An entry is "event", unless it is the copy of an entry that is queued as the first input.
    #[snapshot("entry")]
    entry: PerformanceEntry,
    #[snapshot("processing start")]
    processing_start: f64,
    #[snapshot("processing end")]
    processing_end: Cell<f64>,
    #[snapshot("cancelable")]
    cancelable: bool,
    /// https://w3c.github.io/event-timing/#eventtarget
    #[snapshot("target")]
    event_target: GcRefCell<Option<CppCell>>,
    #[gc(untraced)]
    #[snapshot("target selector")]
    target_selector: RefCell<Utf16String>,
    #[snapshot("interaction ID")]
    interaction_id: u64,
    /// The order in which the entries were created, which is the order in which their events were dispatched.
    #[snapshot("dispatch order", with = SavedDispatchOrder)]
    dispatch_order: u64,
}

/// What a PerformanceEventTiming holds while it waits for the next rendering update to set its duration, in window's
/// entries to be queued, pending key downs or pending pointer downs.
/// OPTIMIZATION: Most entries are never exposed: an entry is only queued if its duration is at least 16, and then only
///               observers of "event" entries and the performance entry buffer take it, which takes none shorter than
///               the default duration threshold, and none once it is full. So these lists hold what the entries hold,
///               and dispatching pending Event Timing entries makes a PerformanceEventTiming only for an entry that can
///               be exposed. A task that dispatches many events then keeps a small record for each until the next
///               rendering update, instead of an object.
#[derive(Snapshot, Trace)]
pub(crate) struct PendingEventTiming {
    #[gc(untraced)]
    #[snapshot("name")]
    pub(crate) name: Utf16String,
    #[snapshot("start time")]
    pub(crate) start_time: f64,
    #[snapshot("processing start")]
    processing_start: f64,
    #[snapshot("processing end")]
    processing_end: f64,
    /// The duration that setting the event timing entry duration gave the entry, if it has.
    #[gc(untraced)]
    #[snapshot("duration")]
    pub(crate) duration: Option<f64>,
    #[snapshot("cancelable")]
    cancelable: bool,
    #[snapshot("target")]
    event_target: Option<CppCell>,
    #[gc(untraced)]
    #[snapshot("target selector")]
    target_selector: Utf16String,
    #[snapshot("interaction ID")]
    pub(crate) interaction_id: u64,
    #[snapshot("dispatch order", with = SavedDispatchOrder)]
    pub(crate) dispatch_order: u64,
}

/// The numbers are only compared within a window, so they can stay as they are if all events to come get higher ones.
#[derive(Snapshot)]
struct SavedDispatchOrder(#[snapshot("number")] u64);

impl StandsFor<u64> for SavedDispatchOrder {
    fn of(dispatch_order: &u64, _: &mut Writer<'_>) -> Self {
        Self(*dispatch_order)
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<u64, Refusal> {
        NEXT_DISPATCH_ORDER.fetch_max(self.0.saturating_add(1), Ordering::Relaxed);
        Ok(self.0)
    }
}

/// https://w3c.github.io/event-timing/#should-add-performanceeventtiming
/// If options is not present or if options's durationThreshold is not present, let minDuration be 104.
pub(crate) const DEFAULT_DURATION_THRESHOLD: f64 = 104.0;

static NEXT_DISPATCH_ORDER: AtomicU64 = AtomicU64::new(0);

impl Wrappable for PerformanceEventTiming {}

inherits!(PerformanceEventTiming, PerformanceEntry, entry);

impl PerformanceEventTiming {
    // https://w3c.github.io/event-timing/#initialize-event-timing
    pub(crate) fn create(
        vm: &Vm,
        name: Utf16String,
        start_time: f64,
        processing_start: f64,
        cancelable: bool,
        interaction_id: u64,
    ) -> Ref<Self> {
        // 2. Let timingEntry be a new PerformanceEventTiming object with event's relevant realm.
        // 3. Set timingEntry's name to event's type attribute value.
        // 4. Set timingEntry's entryType to "event".
        // 5. Set timingEntry's startTime to event's timeStamp attribute value.
        // 6. Set timingEntry's processingStart to processingStart.
        // 7. Set timingEntry's cancelable to event's cancelable attribute value.
        // 8. Set timingEntry's interactionId to interactionId.
        let timing_entry = allocate(vm, |_| Self {
            entry: PerformanceEntry::new(name, Utf16String::from_utf8("event"), start_time, 0.0),
            processing_start,
            processing_end: Cell::new(0.0),
            cancelable,
            event_target: GcRefCell::new(None),
            target_selector: RefCell::new(Utf16String::default()),
            interaction_id,
            dispatch_order: NEXT_DISPATCH_ORDER.fetch_add(1, Ordering::Relaxed),
        });
        let any_entry = AnyPerformanceEntry::PerformanceEventTiming(timing_entry);
        any_entry.entry().set_object(any_entry);
        timing_entry
    }

    /// The entry whose entryType is `entry_type` for the pending entry `pending`, which has its duration.
    pub(crate) fn create_from_pending(vm: &Vm, pending: &PendingEventTiming, entry_type: Utf16String) -> Ref<Self> {
        let duration = pending
            .duration
            .expect("an entry is only exposed once it has its duration");
        let timing_entry = allocate(vm, |_| Self {
            entry: PerformanceEntry::new(pending.name.clone(), entry_type, pending.start_time, duration),
            processing_start: pending.processing_start,
            processing_end: Cell::new(pending.processing_end),
            cancelable: pending.cancelable,
            event_target: GcRefCell::new(pending.event_target.clone()),
            target_selector: RefCell::new(pending.target_selector.clone()),
            interaction_id: pending.interaction_id,
            dispatch_order: pending.dispatch_order,
        });
        let any_entry = AnyPerformanceEntry::PerformanceEventTiming(timing_entry);
        any_entry.entry().set_object(any_entry);
        timing_entry
    }

    /// What the entry holds, to wait for its duration.
    pub(crate) fn to_pending(&self) -> PendingEventTiming {
        let entry = self.entry.object();
        PendingEventTiming {
            name: entry.name(),
            start_time: entry.start_time(),
            processing_start: self.processing_start,
            processing_end: self.processing_end.get(),
            duration: None,
            cancelable: self.cancelable,
            event_target: self.event_target.borrow().clone(),
            target_selector: self.target_selector.borrow().clone(),
            interaction_id: self.interaction_id,
            dispatch_order: self.dispatch_order,
        }
    }

    pub(crate) fn processing_start(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.processing_start)
    }

    pub(crate) fn processing_end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.processing_end.get())
    }

    pub(crate) fn cancelable(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<bool> {
        Ok(self.cancelable)
    }

    // https://w3c.github.io/event-timing/#dom-performanceeventtiming-target
    pub(crate) fn target(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Option<CppInterface>> {
        let event_target = self.event_target.borrow();

        // 1. If this's eventTarget is not exposed for paint timing given null, return null.
        let Some(event_target) = event_target
            .as_ref()
            .filter(|target| is_exposed_for_paint_timing(target, None))
        else {
            return Ok(None);
        };

        // 2. Return this's eventTarget.
        Ok(Some(wrap_cpp_cell(cx, event_target)))
    }

    pub(crate) fn target_selector(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.target_selector.borrow().clone())
    }

    pub(crate) fn interaction_id(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(self.interaction_id)
    }

    // https://w3c.github.io/event-timing/#should-add-performanceeventtiming
    pub(crate) fn should_add_entry(&self, options: Option<&PerformanceObserverInit>) -> bool {
        // 1. If entry's entryType attribute value equals to "first-input", return true.
        let entry = self.entry.object();
        if entry.entry_type() == "first-input" {
            return true;
        }

        // 2. Assert that entry's entryType attribute value equals "event".
        assert!(entry.entry_type() == "event");

        // 3. Let minDuration be computed as follows:
        let min_duration = match options.and_then(|options| options.duration_threshold) {
            // 1. If options is not present or if options's durationThreshold is not present, let minDuration be 104.
            None => DEFAULT_DURATION_THRESHOLD,
            // 2. Otherwise, let minDuration be the maximum between 16 and options's durationThreshold value.
            Some(duration_threshold) => f64::max(16.0, duration_threshold),
        };

        // 4. If entry's duration attribute value is greater than or equal to minDuration, return true.
        // 5. Otherwise, return false.
        entry.duration() >= min_duration
    }

    pub(crate) fn set_processing_end(&self, processing_end: f64) {
        self.processing_end.set(processing_end);
    }

    pub(crate) fn set_event_target(&self, vm: &Vm, event_target: Option<CppCell>) {
        *self.event_target.borrow_mut(vm) = event_target;
    }

    pub(crate) fn set_target_selector(&self, target_selector: Utf16String) {
        *self.target_selector.borrow_mut() = target_selector;
    }
}
