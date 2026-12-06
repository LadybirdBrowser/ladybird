/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationTransition, https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationtransition

use libjs_rust::api::{Trace, Vm};

use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::promise::WebIdlPromise;
use crate::bindings::world_value::promise_for_world_of_call;
use crate::bindings::{CallContext, WebIdlResult};
use crate::html::navigation_destination::NavigationDestination;
use crate::html::navigation_history_entry::NavigationHistoryEntry;
use crate::html::navigation_type::NavigationType;

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationtransition
#[derive(Trace)]
pub(crate) struct NavigationTransition {
    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationtransition-navigationtype
    // Each NavigationTransition has an associated navigation type, which is a NavigationType.
    #[gc(untraced = "an enum holds no cells")]
    navigation_type: NavigationType,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationtransition-from
    // Each NavigationTransition has an associated from entry, which is a NavigationHistoryEntry.
    from_entry: Ref<NavigationHistoryEntry>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationtransition-destination
    // Each NavigationTransition has an associated destination, which is a NavigationDestination.
    destination: Ref<NavigationDestination>,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationtransition-committed
    // Each NavigationTransition has an associated committed promise, which is a promise.
    committed_promise: WebIdlPromise,

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#concept-navigationtransition-finished
    // Each NavigationTransition has an associated finished promise, which is a promise.
    finished_promise: WebIdlPromise,
}

impl Wrappable for NavigationTransition {}

impl NavigationTransition {
    pub(crate) fn create(
        vm: &Vm,
        navigation_type: NavigationType,
        from_entry: Ref<NavigationHistoryEntry>,
        destination: Ref<NavigationDestination>,
        committed_promise: WebIdlPromise,
        finished_promise: WebIdlPromise,
    ) -> Ref<Self> {
        allocate(vm, |_| Self {
            navigation_type,
            from_entry,
            destination,
            committed_promise,
            finished_promise,
        })
    }

    pub(crate) fn committed_promise(&self) -> WebIdlPromise {
        self.committed_promise
    }

    pub(crate) fn finished_promise(&self) -> WebIdlPromise {
        self.finished_promise
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationtransition-navigationtype
    pub(crate) fn navigation_type(&self, _: &mut CallContext) -> WebIdlResult<NavigationType> {
        // The navigationType getter steps are to return this's navigation type.
        Ok(self.navigation_type)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationtransition-from
    pub(crate) fn from(&self, _: &mut CallContext) -> WebIdlResult<Ref<NavigationHistoryEntry>> {
        // The from getter steps are to return this's from entry.
        Ok(self.from_entry)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationtransition-to
    pub(crate) fn to(&self, _: &mut CallContext) -> WebIdlResult<Ref<NavigationDestination>> {
        // The to getter steps are to return this's destination.
        Ok(self.destination)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationtransition-committed
    pub(crate) fn committed(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        // The committed getter steps are to return this's committed promise.
        Ok(promise_for_world_of_call(cx, self.committed_promise))
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationtransition-finished
    pub(crate) fn finished(&self, cx: &mut CallContext) -> WebIdlResult<WebIdlPromise> {
        // The finished getter steps are to return this's finished promise.
        Ok(promise_for_world_of_call(cx, self.finished_promise))
    }
}
