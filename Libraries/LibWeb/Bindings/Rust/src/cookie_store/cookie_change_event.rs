/*
 * Copyright (c) 2025, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CookieChangeEvent, https://cookiestore.spec.whatwg.org/#cookiechangeevent

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
#[cfg(web_idl_bindings)]
use crate::bindings::conversions::FrozenArray;
use crate::bindings::conversions::WorldArrays;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::cookie_store::cookie_store::CookieListItem;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary CookieChangeEventInit of CookieStore/CookieChangeEvent.idl.
pub(crate) struct CookieChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) changed: Option<Vec<CookieListItem>>,
    pub(crate) deleted: Option<Vec<CookieListItem>>,
}

// https://cookiestore.spec.whatwg.org/#cookiechangeevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct CookieChangeEvent {
    event: Event,
    #[gc(untraced)]
    changed: Vec<CookieListItem>,
    changed_arrays: WorldArrays,
    #[gc(untraced)]
    deleted: Vec<CookieListItem>,
    deleted_arrays: WorldArrays,
}

inherits_event!(CookieChangeEvent, Event, event);

impl Wrappable for CookieChangeEvent {}

impl CookieChangeEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: CookieChangeEventInit,
    ) -> Ref<CookieChangeEvent> {
        let event = Event::new::<CookieChangeEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| CookieChangeEvent {
            event,
            changed: event_init.changed.unwrap_or_default(),
            changed_arrays: WorldArrays::default(),
            deleted: event_init.deleted.unwrap_or_default(),
            deleted_arrays: WorldArrays::default(),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CookieChangeEventInit,
    ) -> WebIdlResult<Ref<CookieChangeEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    #[cfg(web_idl_bindings)]
    pub(crate) fn changed(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.changed_arrays
            .get_or_create(cx, || FrozenArray::from_values(cx, self.changed.clone()))
    }

    #[cfg(web_idl_bindings)]
    pub(crate) fn deleted(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.deleted_arrays
            .get_or_create(cx, || FrozenArray::from_values(cx, self.deleted.clone()))
    }
}
