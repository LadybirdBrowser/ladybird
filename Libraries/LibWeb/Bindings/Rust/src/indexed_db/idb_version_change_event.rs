/*
 * Copyright (c) 2024, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! IDBVersionChangeEvent, https://w3c.github.io/IndexedDB/#events

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

/// The dictionary IDBVersionChangeEventInit of IndexedDB/IDBVersionChangeEvent.idl.
pub(crate) struct IDBVersionChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) new_version: Option<u64>,
    pub(crate) old_version: u64,
}

// https://w3c.github.io/IndexedDB/#events
#[derive(Trace)]
#[repr(C)]
pub(crate) struct IDBVersionChangeEvent {
    event: Event,
    old_version: u64,
    new_version: Option<u64>,
}

impl Inherits<Event> for IDBVersionChangeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for IDBVersionChangeEvent {}

impl IDBVersionChangeEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &IDBVersionChangeEventInit,
    ) -> Ref<IDBVersionChangeEvent> {
        let event = Event::new::<IDBVersionChangeEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| IDBVersionChangeEvent {
            event,
            old_version: event_init.old_version,
            new_version: event_init.new_version,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: IDBVersionChangeEventInit,
    ) -> WebIdlResult<Ref<IDBVersionChangeEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, &event_init_dict))
    }

    pub(crate) fn old_version(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u64> {
        Ok(self.old_version)
    }

    pub(crate) fn new_version(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<u64>> {
        Ok(self.new_version)
    }
}
