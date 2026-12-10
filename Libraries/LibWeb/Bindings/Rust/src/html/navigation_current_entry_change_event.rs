/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationCurrentEntryChangeEvent,
//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-navigationcurrententrychangeevent-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::CppEvent;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::EventInit;
use crate::html::navigation_history_entry::NavigationHistoryEntry;
use crate::html::navigation_type::NavigationType;

/// The dictionary NavigationCurrentEntryChangeEventInit of HTML/NavigationCurrentEntryChangeEvent.idl.
pub(crate) struct NavigationCurrentEntryChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) navigation_type: Option<NavigationType>,
    pub(crate) from: Ref<NavigationHistoryEntry>,
}

// https://html.spec.whatwg.org/multipage/nav-history-apis.html#navigationcurrententrychangeevent
#[derive(Trace)]
pub(crate) struct NavigationCurrentEntryChangeEvent {
    event: CppEvent,
    #[gc(untraced)]
    navigation_type: Option<NavigationType>,
    from: Ref<NavigationHistoryEntry>,
}

impl Wrappable for NavigationCurrentEntryChangeEvent {
    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event.as_cpp_parent()
    }
}

impl NavigationCurrentEntryChangeEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        navigation_type: Option<NavigationType>,
        from: Ref<NavigationHistoryEntry>,
    ) -> Ref<NavigationCurrentEntryChangeEvent> {
        let event = CppEvent::create_for_owner(
            realm,
            event_name,
            event_init.bubbles,
            event_init.cancelable,
            event_init.composed,
        );
        let object = allocate(vm, |_| NavigationCurrentEntryChangeEvent {
            event,
            navigation_type,
            from,
        });
        object.event.set_owner(object);
        object
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: NavigationCurrentEntryChangeEventInit,
    ) -> WebIdlResult<Ref<NavigationCurrentEntryChangeEvent>> {
        Ok(Self::create(
            cx.vm(),
            cx.realm(),
            &r#type,
            &event_init_dict.parent,
            event_init_dict.navigation_type,
            event_init_dict.from,
        ))
    }

    pub(crate) fn event(&self) -> &CppEvent {
        &self.event
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationcurrententrychangeevent-navigationtype
    pub(crate) fn navigation_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<NavigationType>> {
        Ok(self.navigation_type)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationcurrententrychangeevent-from
    pub(crate) fn from(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NavigationHistoryEntry>> {
        Ok(self.from)
    }
}
