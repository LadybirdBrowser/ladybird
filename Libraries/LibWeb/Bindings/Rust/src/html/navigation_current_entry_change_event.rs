/*
 * Copyright (c) 2023, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! NavigationCurrentEntryChangeEvent,
//! https://html.spec.whatwg.org/multipage/nav-history-apis.html#the-navigationcurrententrychangeevent-interface

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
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
#[repr(C)]
pub(crate) struct NavigationCurrentEntryChangeEvent {
    event: Event,
    #[gc(untraced)]
    navigation_type: Option<NavigationType>,
    from: Ref<NavigationHistoryEntry>,
}

impl Inherits<Event> for NavigationCurrentEntryChangeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for NavigationCurrentEntryChangeEvent {}

impl NavigationCurrentEntryChangeEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &EventInit,
        navigation_type: Option<NavigationType>,
        from: Ref<NavigationHistoryEntry>,
    ) -> Ref<NavigationCurrentEntryChangeEvent> {
        let event = Event::new::<NavigationCurrentEntryChangeEvent>(realm, event_name, event_init);
        allocate(vm, |_| NavigationCurrentEntryChangeEvent {
            event,
            navigation_type,
            from,
        })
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

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationcurrententrychangeevent-navigationtype
    pub(crate) fn navigation_type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<NavigationType>> {
        Ok(self.navigation_type)
    }

    // https://html.spec.whatwg.org/multipage/nav-history-apis.html#dom-navigationcurrententrychangeevent-from
    pub(crate) fn from(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<NavigationHistoryEntry>> {
        Ok(self.from)
    }
}
