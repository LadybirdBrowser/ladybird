/*
 * Copyright (c) 2025, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CookieChangeEvent, https://cookiestore.spec.whatwg.org/#cookiechangeevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::cookie_store::cookie_store::CookieListItem;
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
    #[gc(untraced)]
    deleted: Vec<CookieListItem>,
}

impl Inherits<Event> for CookieChangeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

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
            deleted: event_init.deleted.unwrap_or_default(),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: CookieChangeEventInit,
    ) -> WebIdlResult<Ref<CookieChangeEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    pub(crate) fn changed(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<CookieListItem>> {
        Ok(self.changed.clone())
    }

    pub(crate) fn deleted(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Vec<CookieListItem>> {
        Ok(self.deleted.clone())
    }
}
