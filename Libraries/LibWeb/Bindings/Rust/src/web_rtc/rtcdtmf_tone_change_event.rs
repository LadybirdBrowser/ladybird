/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDTMFToneChangeEvent, https://w3c.github.io/webrtc-pc/#rtcdtmftonechangeevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

/// The dictionary RTCDTMFToneChangeEventInit of WebRTC/RTCDTMFToneChangeEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct RTCDTMFToneChangeEventInit {
    pub(crate) parent: EventInit,
    pub(crate) tone: Utf16String,
}

// https://w3c.github.io/webrtc-pc/#rtcdtmftonechangeevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCDTMFToneChangeEvent {
    event: Event,
}

impl Inherits<Event> for RTCDTMFToneChangeEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCDTMFToneChangeEvent {}

impl RTCDTMFToneChangeEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCDTMFToneChangeEventInit,
    ) -> WebIdlResult<Ref<RTCDTMFToneChangeEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = Event::new::<RTCDTMFToneChangeEvent>(cx.realm(), &r#type, event_init);
        let object = allocate(cx.vm(), |_| RTCDTMFToneChangeEvent { event });
        Ok(object)
    }
}
