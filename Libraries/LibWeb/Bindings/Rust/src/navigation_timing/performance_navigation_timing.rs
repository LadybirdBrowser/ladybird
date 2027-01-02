/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! PerformanceNavigationTiming, https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::{Snapshot, SnapshotInParts};
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Wrappable, allocate, inherits, realm_of_node_document};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::document::{CppDocument, document_of};
use crate::fetch::infrastructure::fetch_timing_info::CppFetchTimingInfo;
use crate::performance_timeline::performance_entry::AnyPerformanceEntry;
use crate::performance_timeline::performance_timeline::PerformanceTimeline;
use crate::resource_timing::performance_resource_timing::{
    CacheState, PerformanceResourceTiming, ResponseBodyInfo, SavedResourceTiming,
};

/// https://w3c.github.io/navigation-timing/#dom-navigationtimingtype
#[derive(Clone, Copy, Snapshot)]
pub(crate) enum NavigationTimingType {
    #[snapshot("navigate")]
    Navigate,
    #[snapshot("reload")]
    Reload,
    #[snapshot("back_forward")]
    BackForward,
}

impl NavigationTimingType {
    pub(crate) fn from_abi(navigation_type: u8) -> Self {
        match navigation_type {
            0 => Self::Navigate,
            1 => Self::Reload,
            2 => Self::BackForward,
            _ => unreachable!("C++ passes a navigation timing type"),
        }
    }
}

/// https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub(crate) struct PerformanceNavigationTiming {
    #[snapshot(in_part = SavedNavigationTiming::resource_timing)]
    resource_timing: PerformanceResourceTiming,
    #[snapshot(made_again = "with the document, which the entry reads the rest from")]
    document: CppDocument,
    #[snapshot(in_part = SavedNavigationTiming::redirect_count)]
    redirect_count: u16,
    #[gc(untraced)]
    #[snapshot(in_part = SavedNavigationTiming::navigation_type)]
    navigation_type: NavigationTimingType,
}

/// What the file of a page has of the entry for the navigation that loaded it first.
#[derive(Snapshot)]
pub(crate) struct SavedNavigationTiming {
    #[snapshot("resource timing")]
    resource_timing: SavedResourceTiming,
    #[snapshot("redirect count")]
    redirect_count: u16,
    #[snapshot("navigation type")]
    navigation_type: NavigationTimingType,
}

impl Wrappable for PerformanceNavigationTiming {}

inherits!(PerformanceNavigationTiming, PerformanceResourceTiming, resource_timing);

impl PerformanceNavigationTiming {
    // https://w3c.github.io/navigation-timing/#performanceentry
    pub(crate) fn entry_type(&self) -> Utf16String {
        // The entryType getter step is to return the DOMString "navigation".
        Utf16String::from_utf8("navigation")
    }

    // https://w3c.github.io/navigation-timing/#performanceentry
    pub(crate) fn start_time(&self) -> f64 {
        // The startTime getter step is to return a DOMHighResTimeStamp with a time value of 0.
        0.0
    }

    // https://w3c.github.io/navigation-timing/#performanceentry
    pub(crate) fn duration(&self) -> f64 {
        // The duration getter step is to return a DOMHighResTimeStamp equal to the difference between loadEventEnd and
        // this's startTime.
        self.document.load_timing_info().load_event_end_time - self.start_time()
    }

    // https://w3c.github.io/navigation-timing/#PerformanceResourceTiming
    pub(crate) fn redirect_start(&self) -> f64 {
        // 1. If this's redirect count is 0, return 0.
        if self.redirect_count == 0 {
            return 0.0;
        }

        // 2. Otherwise return this's redirectStart.
        self.resource_timing.resource_timing_redirect_start()
    }

    // https://w3c.github.io/navigation-timing/#PerformanceResourceTiming
    pub(crate) fn redirect_end(&self) -> f64 {
        // 1. If this's redirect count is 0, return 0.
        if self.redirect_count == 0 {
            return 0.0;
        }

        // 2. Otherwise return this's redirectEnd.
        self.resource_timing.resource_timing_redirect_end()
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-unloadeventstart
    pub(crate) fn unload_event_start(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The unloadEventStart getter steps are to return this's previous document unload timing's unload event start
        // time.
        Ok(self.document.previous_document_unload_timing().unload_event_start_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-unloadeventend
    pub(crate) fn unload_event_end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The unloadEventEnd getter steps are to return this's previous document unload timing's unload event end time.
        Ok(self.document.previous_document_unload_timing().unload_event_end_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-dominteractive
    pub(crate) fn dom_interactive(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The domInteractive getter steps are to return this's document load timing's DOM interactive time.
        Ok(self.document.load_timing_info().dom_interactive_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-domcontentloadedeventstart
    pub(crate) fn dom_content_loaded_event_start(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The domContentLoadedEventStart getter steps are to return this's document load timing's DOM content loaded
        // event start time.
        Ok(self.document.load_timing_info().dom_content_loaded_event_start_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-domcontentloadedeventend
    pub(crate) fn dom_content_loaded_event_end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The domContentLoadedEventEnd getter steps are to return this's document load timing's DOM content loaded event
        // end time.
        Ok(self.document.load_timing_info().dom_content_loaded_event_end_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-domcomplete
    pub(crate) fn dom_complete(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The domComplete getter steps are to return this's document load timing's DOM complete time.
        Ok(self.document.load_timing_info().dom_complete_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-loadeventstart
    pub(crate) fn load_event_start(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The loadEventStart getter steps are to return this's document load timing's load event start time.
        Ok(self.document.load_timing_info().load_event_start_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-loadeventend
    pub(crate) fn load_event_end(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The loadEventEnd getter steps are to return this's document load timing's load event end time.
        Ok(self.document.load_timing_info().load_event_end_time)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<NavigationTimingType> {
        // The type getter steps are to run the this's navigation type.
        Ok(self.navigation_type)
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-redirectcount
    pub(crate) fn redirect_count(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // The redirectCount getter steps are to return this's redirect count.
        Ok(self.redirect_count)
    }

    pub(crate) fn saved(&self) -> SavedNavigationTiming {
        SavedNavigationTiming {
            resource_timing: self.resource_timing.saved(),
            redirect_count: self.redirect_count,
            navigation_type: self.navigation_type,
        }
    }

    // https://w3c.github.io/navigation-timing/#dom-performancenavigationtiming-criticalchrestart
    pub(crate) fn critical_ch_restart(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        // The criticalCHRestart getter steps are to return this's `Critical-CH` restart time.
        // FIXME: Implement the `Critical-CH` restart time.
        Ok(0.0)
    }
}

/// See WindowHooks.
pub(crate) fn queue_navigation_timing_entry(document: &NodeCell) {
    let vm = Vm::of_this_thread();
    // AD-HOC: Documents that were not created from a navigation response (such as the initial about:blank Document)
    //         have no navigation timing entry.
    let Some(entry) = document_of(vm, document).navigation_timing_entry() else {
        return;
    };

    // Queue document's navigation timing entry.
    // NB: The spec links "queue" to an HTML "queue a navigation PerformanceEntry" algorithm that HTML no longer
    //     defines; the intended target is Performance Timeline's "queue a PerformanceEntry".
    PerformanceTimeline::of(vm, realm_of_node_document(document))
        .queue_performance_entry(vm, &AnyPerformanceEntry::PerformanceNavigationTiming(entry));
}

// https://w3c.github.io/navigation-timing/#dfn-create-the-navigation-timing-entry
#[expect(clippy::too_many_arguments, reason = "these are the inputs of the algorithm")]
pub(crate) fn create_the_navigation_timing_entry(
    vm: &Vm,
    document: &CppDocument,
    timing_info: CppFetchTimingInfo,
    redirect_count: u16,
    navigation_type: NavigationTimingType,
    cache_mode: Option<CacheState>,
    body_info: ResponseBodyInfo,
    response_status: u16,
) {
    // 1. Let global be document's relevant global object.
    let realm = document.relevant_settings_object().realm();

    // 2. Let navigationTimingEntry be a new PerformanceNavigationTiming object in global's realm.
    // NB: add_navigation_timing_entry() creates it from what step 3 sets up.
    // 3. Setup the resource timing entry for navigationTimingEntry given "navigation", document's URL, fetchTiming,
    //    cacheMode, and bodyInfo.
    let resource_timing = PerformanceResourceTiming::setup_the_resource_timing_entry(
        realm,
        Utf16String::from_utf8("navigation"),
        dom_bindings::serialized_document_url(on_main_thread(vm), document.cell()),
        timing_info,
        cache_mode,
        body_info,
        response_status,
        Utf16String::default(),
    );
    add_navigation_timing_entry(vm, document, resource_timing, redirect_count, navigation_type);
}

/// Gives a loaded page the entry of the navigation that loaded it first, in place of the one that it has.
pub(crate) fn restore_navigation_timing_entry(vm: &Vm, document: &CppDocument, saved: SavedNavigationTiming) {
    let timeline = PerformanceTimeline::of(vm, document.relevant_settings_object().realm());
    timeline.clear_performance_entry_buffer(vm, &Utf16String::from_utf8("navigation"));
    let resource_timing = PerformanceResourceTiming::from_saved(saved.resource_timing);
    add_navigation_timing_entry(
        vm,
        document,
        resource_timing,
        saved.redirect_count,
        saved.navigation_type,
    );
}

fn add_navigation_timing_entry(
    vm: &Vm,
    document: &CppDocument,
    resource_timing: PerformanceResourceTiming,
    redirect_count: u16,
    navigation_type: NavigationTimingType,
) {
    // 4. Set navigationTimingEntry's document load timing to document's load timing info
    // 5. Set navigationTimingEntry's previous document unload timing to document's previous document unload timing.
    // NB: The entry reads both from the document, which it keeps.
    // 6. Set navigationTimingEntry's redirect count to redirectCount.
    // 7. Set navigationTimingEntry's navigation type to navigationType.
    // 8. Set navigationTimingEntry's service worker timing to serviceWorkerTiming.
    // FIXME: Implement service worker timing.
    let navigation_timing_entry = allocate(vm, |_| PerformanceNavigationTiming {
        resource_timing,
        document: document.clone(),
        redirect_count,
        navigation_type,
    });
    let entry = AnyPerformanceEntry::PerformanceNavigationTiming(navigation_timing_entry);
    entry.entry().set_object(entry);

    // 9. Set document's navigation timing entry to navigationTimingEntry.
    document.set_navigation_timing_entry(navigation_timing_entry);

    // 10. Set navigationTimingEntry's `Critical-CH` restart time to criticalCHRestart.
    // FIXME: Implement the `Critical-CH` restart time.
    // 11. Set navigationTimingEntry's not restored reasons to the result of creating a NotRestoredReasons object given
    //     document's not restored reasons.
    // FIXME: Implement not restored reasons.

    // 12. Add navigationTimingEntry to global's performance entry buffer.
    PerformanceTimeline::of(vm, document.relevant_settings_object().realm()).add_performance_entry(vm, &entry, false);
}
