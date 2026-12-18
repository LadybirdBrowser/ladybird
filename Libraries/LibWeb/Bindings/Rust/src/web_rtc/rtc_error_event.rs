/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCErrorEvent, https://w3c.github.io/webrtc-pc/#rtcerrorevent-interface

use core::mem::offset_of;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::world::StoredValue;
use crate::dom::event::{Event, EventInit};
use ak::Utf16String;
use libjs_rust::api::Trace;

/// The dictionary RTCErrorEventInit of WebRTC/RTCErrorEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct RTCErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) error: StoredValue,
}

// https://w3c.github.io/webrtc-pc/#rtcerrorevent-interface
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCErrorEvent {
    event: Event,
}

impl Inherits<Event> for RTCErrorEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCErrorEvent {}

impl RTCErrorEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCErrorEventInit,
    ) -> WebIdlResult<Ref<RTCErrorEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = Event::new::<RTCErrorEvent>(cx.realm(), &r#type, event_init);
        let object = allocate(cx.vm(), |_| RTCErrorEvent { event });
        Ok(object)
    }
}
