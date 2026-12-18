/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! KeyFrameRequestEvent, https://w3c.github.io/webrtc-encoded-transform/#keyframerequestevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};

// https://w3c.github.io/webrtc-encoded-transform/#keyframerequestevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
#[repr(C)]
pub(crate) struct KeyFrameRequestEvent {
    event: Event,
}

impl Inherits<Event> for KeyFrameRequestEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for KeyFrameRequestEvent {}

impl KeyFrameRequestEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        _rid: Option<Utf16String>,
    ) -> WebIdlResult<Ref<KeyFrameRequestEvent>> {
        let event_init: &EventInit = &EventInit {
            bubbles: false,
            cancelable: false,
            composed: false,
        };
        let event = Event::new::<KeyFrameRequestEvent>(cx.realm(), &r#type, event_init);
        let object = allocate(cx.vm(), |_| KeyFrameRequestEvent { event });
        Ok(object)
    }
}
