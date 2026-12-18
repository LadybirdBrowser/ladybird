/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InstallEvent, https://w3c.github.io/ServiceWorker/#installevent-interface

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::Event;
use crate::service_worker::extendable_event::{ExtendableEvent, ExtendableEventInit};

// https://w3c.github.io/ServiceWorker/#installevent-interface
#[derive(Trace)]
#[repr(C)]
pub(crate) struct InstallEvent {
    extendable_event: ExtendableEvent,
}

impl Wrappable for InstallEvent {}

impl Inherits<ExtendableEvent> for InstallEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, extendable_event) == 0;

    fn parent(&self) -> &ExtendableEvent {
        &self.extendable_event
    }
}

impl InstallEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_type: &Utf16String,
        event_init: &ExtendableEventInit,
    ) -> Ref<Self> {
        let event = Event::new::<Self>(realm, event_type, &event_init.parent);
        allocate(vm, |_| Self {
            extendable_event: ExtendableEvent::new(event),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: ExtendableEventInit,
    ) -> WebIdlResult<Ref<Self>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, &event_init_dict))
    }
}
