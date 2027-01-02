/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationActivation, https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationactivation

use core::cell::Cell;

use libjs_rust::api::{RecordedCell, Trace, Vm};
use libsnapshot_rust::SnapshotInParts;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::html::navigation_history_entry::NavigationHistoryEntry;
use crate::html::navigation_type::NavigationType;

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationactivation
#[derive(Trace, SnapshotInParts)]
pub(crate) struct NavigationActivation {
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#nav-activation-old-entry
    #[snapshot(in_parts)]
    from: RecordedCell<Option<Ref<NavigationHistoryEntry>>>,
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#nav-activation-new-entry
    #[snapshot(in_parts)]
    entry: RecordedCell<Ref<NavigationHistoryEntry>>,
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#nav-activation-navigation-type
    #[gc(untraced = "an enum holds no cells")]
    #[snapshot(made_again = "by the navigation to the loaded page")]
    navigation_type: Cell<NavigationType>,
}

impl Wrappable for NavigationActivation {}

impl NavigationActivation {
    pub(crate) fn create(
        vm: &Vm,
        from: Option<Ref<NavigationHistoryEntry>>,
        entry: Ref<NavigationHistoryEntry>,
        navigation_type: NavigationType,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            from: RecordedCell::new(from),
            entry: RecordedCell::new(entry),
            navigation_type: Cell::new(navigation_type),
        })
    }

    pub(crate) fn set(
        &self,
        from: Option<Ref<NavigationHistoryEntry>>,
        entry: Ref<NavigationHistoryEntry>,
        navigation_type: NavigationType,
    ) {
        self.from.set(from);
        self.entry.set(entry);
        self.navigation_type.set(navigation_type);
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationactivation-from
    pub(crate) fn from(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<NavigationHistoryEntry>>> {
        // The from getter steps are to return this's old entry.
        Ok(self.from.get())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationactivation-entry
    pub(crate) fn entry(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NavigationHistoryEntry>> {
        // The entry getter steps are to return this's new entry.
        Ok(self.entry.get())
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationactivation-navigationtype
    pub(crate) fn navigation_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<NavigationType> {
        // The navigationType getter steps are to return this's navigation type.
        Ok(self.navigation_type.get())
    }
}
