/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! RTCPeerConnectionIceEvent, https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceevent

use core::mem::offset_of;

use ak::Utf16String;
use libjs_rust::api::{Gc, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::event::{Event, EventInit};
use crate::web_rtc::rtc_ice_candidate::RTCIceCandidate;

/// The dictionary RTCPeerConnectionIceEventInit of WebRTC/RTCPeerConnectionIceEvent.idl.
pub(crate) struct RTCPeerConnectionIceEventInit {
    pub(crate) parent: EventInit,
    pub(crate) candidate: Option<Ref<RTCIceCandidate>>,
    pub(crate) url: Option<Option<Utf16String>>,
}

// https://w3c.github.io/webrtc-pc/#rtcpeerconnectioniceevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct RTCPeerConnectionIceEvent {
    event: Event,
    candidate: Option<Ref<RTCIceCandidate>>,
    url: Option<Utf16String>,
}

impl Inherits<Event> for RTCPeerConnectionIceEvent {
    const PARENT_IS_AT_START: bool = offset_of!(Self, event) == 0;

    fn parent(&self) -> &Event {
        &self.event
    }
}

impl Wrappable for RTCPeerConnectionIceEvent {}

impl RTCPeerConnectionIceEvent {
    pub(super) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: RTCPeerConnectionIceEventInit,
    ) -> Ref<RTCPeerConnectionIceEvent> {
        let event = Event::new::<RTCPeerConnectionIceEvent>(realm, event_name, &event_init.parent);
        allocate(vm, |_| RTCPeerConnectionIceEvent {
            event,
            candidate: event_init.candidate,
            url: event_init.url.flatten(),
        })
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectioniceevent-constructor
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: RTCPeerConnectionIceEventInit,
    ) -> WebIdlResult<Ref<RTCPeerConnectionIceEvent>> {
        Ok(Self::create(cx.vm(), cx.realm(), &r#type, event_init_dict))
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectioniceevent-candidate
    pub(crate) fn candidate(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Ref<RTCIceCandidate>>> {
        Ok(self.candidate)
    }

    // https://w3c.github.io/webrtc-pc/#dom-rtcpeerconnectioniceevent-url
    pub(crate) fn url(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<Utf16String>> {
        Ok(self.url.clone())
    }
}
