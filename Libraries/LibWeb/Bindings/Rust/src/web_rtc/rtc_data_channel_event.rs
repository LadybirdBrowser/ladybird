/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCDataChannelEvent, https://w3c.github.io/webrtc-pc/#rtcdatachannelevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::web_rtc::rtc_data_channel::RTCDataChannel;

/// The dictionary RTCDataChannelEventInit of WebRTC/RTCDataChannelEvent.idl.
pub(crate) struct RTCDataChannelEventInit {
    pub(crate) parent: EventInit,
    pub(crate) channel: Ref<RTCDataChannel>,
}

// https://w3c.github.io/webrtc-pc/#rtcdatachannelevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCDataChannelEvent {
    event: Event,
    channel: Ref<RTCDataChannel>,
}

impl Inherits<Event> for RTCDataChannelEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCDataChannelEvent {}

impl RTCDataChannelEvent {
    pub(super) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: RTCDataChannelEventInit,
    ) -> Ref<RTCDataChannelEvent> {
        let event = Event::new::<RTCDataChannelEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| RTCDataChannelEvent {
            event,
            channel: event_init.channel,
        })
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcdatachannelevent-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCDataChannelEventInit,
    ) -> WebIdlResult<Ref<RTCDataChannelEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    // https://w3c.github.io/webrtc-pc/#dom-datachannelevent-channel
    pub(crate) fn channel(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<RTCDataChannel>> {
        Ok(self.channel)
    }
}
