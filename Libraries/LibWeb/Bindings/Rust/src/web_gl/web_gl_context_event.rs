/*
 * Copyright (c) 2022, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! WebGLContextEvent, https://registry.khronos.org/webgl/specs/latest/1.0/#5.15

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

pub(crate) struct WebGLContextEventInit {
    pub(crate) parent: EventInit,
    pub(crate) status_message: Utf16String,
}

#[derive(Trace)]
#[repr(C)]
pub(crate) struct WebGLContextEvent {
    event: Event,
    status_message: Utf16String,
}

impl Inherits<Event> for WebGLContextEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for WebGLContextEvent {}

impl WebGLContextEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: &WebGLContextEventInit,
    ) -> Ref<WebGLContextEvent> {
        let event = Event::new::<WebGLContextEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| WebGLContextEvent {
            event,
            status_message: event_init.status_message.clone(),
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init: WebGLContextEventInit,
    ) -> WebIdlResult<Ref<WebGLContextEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, &event_init))
    }

    pub(crate) fn status_message(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.status_message.clone())
    }
}
