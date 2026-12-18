/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCPeerConnectionIceErrorEvent, https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceerrorevent

use core::mem::offset_of;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use ak::Utf16String;
use libjs_rust::api::Trace;

/// The dictionary RTCPeerConnectionIceErrorEventInit of WebRTC/RTCPeerConnectionIceErrorEvent.idl.
#[cfg_attr(
    web_idl_bindings,
    expect(dead_code, reason = "the event keeps none of the members yet")
)]
pub(crate) struct RTCPeerConnectionIceErrorEventInit {
    pub(crate) parent: EventInit,
    pub(crate) address: Option<Option<Utf16String>>,
    pub(crate) port: Option<Option<u16>>,
    pub(crate) url: Option<Utf16String>,
    pub(crate) error_code: u16,
    pub(crate) error_text: Option<UsvString>,
}

// https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceerrorevent
// NB: Only its constructor makes one, which keeps none of what it is given yet.
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCPeerConnectionIceErrorEvent {
    event: Event,
}

impl Inherits<Event> for RTCPeerConnectionIceErrorEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCPeerConnectionIceErrorEvent {}

impl RTCPeerConnectionIceErrorEvent {
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCPeerConnectionIceErrorEventInit,
    ) -> WebIdlResult<Ref<RTCPeerConnectionIceErrorEvent>> {
        let event_init: &EventInit = &event_init_dict.parent;
        let event = Event::new::<RTCPeerConnectionIceErrorEvent>(cx.realm(), &r#type, event_init);
        let object = allocate(cx.vm(), |_| RTCPeerConnectionIceErrorEvent { event });
        Ok(object)
    }
}
